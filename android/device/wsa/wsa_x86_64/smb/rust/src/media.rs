// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! MediaStore notifications for files written over SMB. ksmbd writes directly to /data/media/0,
//! bypassing MediaProvider's FUSE, so Gallery and file pickers would miss changes made from Windows.
//! While the drive is on, one thread watches the user's folders there with inotify (skipping
//! Android/, Windows/, PC/, dot-folders and .nomedia subtrees) and streams paths touched during
//! recent SMB traffic to StorageManagerService over /dev/socket/wsa_smbd, so that it calls
//! MediaStore.scanFile() on them.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, ReadDir};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use log::warn;
use wsa_guest::poll::{entry, poll, POLLIN};
use wsa_guest::socket::Socket;

use crate::server::held;
use crate::sys::{Event, Inotify};
use crate::watch::{self, Action, Watches};

/// The most folders that are watched.
const MAX_WATCHES: usize = 2048;
/// How long after the last SMB traffic a change counts as made from Windows.
const SMB_ACTIVITY_WINDOW: Duration = Duration::from_secs(3);
/// How long the paths wait for more.
const DEBOUNCE_MS: i32 = 300;
/// The most paths that wait.
const MAX_PENDING: usize = 64;

/// What the daemon's threads share about MediaStore.
pub struct Media {
    epoch: Instant,
    /// Of the last SMB traffic, in milliseconds since `epoch`, plus one; 0: none yet.
    traffic: AtomicU64,
    /// StorageManagerService's connection.
    client: Mutex<Option<Socket>>,
    /// Raised when the drive is turned on or off. `None`: nothing is watched.
    changed: Option<Event>,
}

impl Media {
    /// Without a client.
    pub fn new() -> Self {
        Self {
            epoch: Instant::now(),
            traffic: AtomicU64::new(0),
            client: Mutex::new(None),
            changed: Event::new().ok(),
        }
    }

    /// Tells the watching thread that the drive was turned on or off.
    pub fn wake(&self) {
        if let Some(changed) = &self.changed {
            changed.raise();
        }
    }

    /// Windows sent something over SMB just now.
    pub fn note_traffic(&self) {
        let now = u64::try_from(self.epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.traffic.store(now.saturating_add(1), Ordering::Relaxed);
    }

    fn had_traffic(&self) -> bool {
        match self.traffic.load(Ordering::Relaxed) {
            0 => false,
            at => self.epoch.elapsed().saturating_sub(Duration::from_millis(at - 1)) <= SMB_ACTIVITY_WINDOW,
        }
    }

    /// Takes StorageManagerService's connections, the newest in place of an older one.
    pub fn serve_clients(&self, listener: &Socket) {
        loop {
            if let Ok(client) = listener.accept() {
                *held(&self.client) = Some(client);
            }
        }
    }

    /// Sends the lines that wait; without a client they are dropped.
    fn flush(&self, pending: &mut BTreeSet<Vec<u8>>) {
        if pending.is_empty() {
            return;
        }
        let lines: Vec<u8> = std::mem::take(pending).into_iter().flatten().collect();
        let mut client = held(&self.client);
        if client.as_ref().is_some_and(|client| client.send_all(&lines).is_err()) {
            *client = None;
        }
    }

    /// Watches the folder `share` while `is_on` says the drive is, for as long as the daemon runs.
    pub fn watch(&self, share: &[u8], is_on: &dyn Fn() -> bool) {
        let Some(changed) = &self.changed else { return };
        let mut tree: Option<Tree> = None;
        let mut pending = BTreeSet::new();
        let mut buffer = [0u8; 8192];
        loop {
            let on = is_on();
            if on {
                tree = tree.or_else(|| Tree::new(share));
                if let Some(tree) = tree.as_mut().filter(|tree| tree.watches.is_empty()) {
                    tree.add(Vec::new());
                }
            } else if tree.take().is_some() {
                self.flush(&mut pending);
            }

            let inotify = tree.as_ref().map_or(-1, |tree| tree.inotify.as_raw_fd());
            let mut fds = [entry(changed.as_raw_fd(), POLLIN), entry(inotify, POLLIN)];
            let nothing = tree.as_ref().map_or(true, |tree| tree.watches.is_empty());
            let timeout = match (pending.is_empty(), on && nothing) {
                (false, _) => DEBOUNCE_MS,
                (true, true) => 2000, // the storage is not there yet
                (true, false) => -1,
            };
            match poll(&mut fds, timeout) {
                Err(_) => continue,
                Ok(0) => {
                    self.flush(&mut pending);
                    continue;
                }
                Ok(_) => {}
            }
            if fds[0].revents & POLLIN != 0 {
                changed.clear();
            }
            let Some(watched) = tree.as_mut().filter(|_| fds[1].revents & POLLIN != 0) else {
                continue;
            };
            let from_windows = is_on() && self.had_traffic();
            if !self.take_events(watched, from_windows, &mut pending, &mut buffer) {
                // Events (and maybe new folders) were lost: start over with a fresh instance and tree.
                warn!("inotify queue overflowed: some changes in /sdcard were not told to MediaStore");
                tree = None;
            }
        }
    }

    /// Takes the events that are there; false when the kernel dropped some.
    fn take_events(
        &self,
        tree: &mut Tree,
        from_windows: bool,
        pending: &mut BTreeSet<Vec<u8>>,
        buffer: &mut [u8],
    ) -> bool {
        let mut whole = true;
        loop {
            let events = tree.inotify.read(buffer);
            if events.is_empty() {
                return whole;
            }
            for event in watch::Event::all(events) {
                let path = match tree.watches.take(&event) {
                    Action::None => continue,
                    Action::StartOver => {
                        whole = false;
                        continue;
                    }
                    Action::Add(path) => {
                        tree.add(path.clone());
                        path
                    }
                    Action::Remove(path) => {
                        tree.remove(&path);
                        path
                    }
                    Action::Tell(path) => path,
                };
                if from_windows {
                    pending.extend(watch::line(&path));
                }
                if pending.len() >= MAX_PENDING {
                    self.flush(pending);
                }
            }
        }
    }
}

fn path(bytes: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(bytes))
}

/// The watched folders of the share.
struct Tree {
    share: Vec<u8>,
    inotify: Inotify,
    watches: Watches,
    limit_logged: bool,
}

impl Tree {
    fn new(share: &[u8]) -> Option<Self> {
        let inotify = Inotify::new().ok()?;
        Some(Self {
            share: share.to_vec(),
            inotify,
            watches: Watches::default(),
            limit_logged: false,
        })
    }

    /// Watches a folder, then those in it, each with all that is below it before the next one.
    /// Links are never followed.
    fn add(&mut self, folder: Vec<u8>) {
        let mut open: Vec<(Vec<u8>, ReadDir)> = Vec::new();
        let mut next = Some(folder);
        loop {
            if let Some(folder) = next.take() {
                if let Some(entries) = self.add_one(&folder) {
                    open.push((folder, entries));
                }
            }
            let Some((folder, entries)) = open.last_mut() else {
                return;
            };
            let Some(Ok(entry)) = entries.next() else {
                open.pop();
                continue;
            };
            let name = entry.file_name();
            // The entry's own type: a link to a folder is not one.
            let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if is_folder && !watch::is_skipped(folder, name.as_bytes()) {
                next = Some(watch::join(folder, name.as_bytes()));
            }
        }
    }

    /// Watches one folder; what is in it, unless it is not to be watched.
    fn add_one(&mut self, folder: &[u8]) -> Option<ReadDir> {
        if self.watches.len() >= MAX_WATCHES {
            self.log_limit(&format!(
                "{MAX_WATCHES} directories are watched: files Windows writes in the others are not told to MediaStore"
            ));
            return None;
        }
        let full = if folder.is_empty() {
            self.share.clone()
        } else {
            watch::join(&self.share, folder)
        };
        if !folder.is_empty() && fs::symlink_metadata(path(&full).join(".nomedia")).is_ok() {
            return None;
        }
        match self.inotify.add(&full, watch::MASK) {
            Ok(watch) => self.watches.insert(watch, folder.to_vec()),
            Err(e) => {
                if e.raw_os_error() == Some(libc::ENOSPC) {
                    self.log_limit("The system's limit of inotify watches is reached: some folders are not watched");
                }
                return None;
            }
        }
        fs::read_dir(path(&full)).ok()
    }

    /// Once for each time the drive is turned on.
    fn log_limit(&mut self, text: &str) {
        if !std::mem::replace(&mut self.limit_logged, true) {
            warn!("{text}");
        }
    }

    fn remove(&mut self, folder: &[u8]) {
        for watch in self.watches.remove_tree(folder) {
            self.inotify.remove(watch);
        }
    }
}

#[cfg(test)]
mod tests;
