// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the daemon watches below the share and what each inotify event means. Paths are relative to
//! the share, bytes without a leading slash; the share itself is the empty path.

use std::collections::BTreeMap;

// linux/inotify.h
const CLOSE_WRITE: u32 = 0x8;
const MOVED_FROM: u32 = 0x40;
const MOVED_TO: u32 = 0x80;
const CREATE: u32 = 0x100;
const DELETE: u32 = 0x200;
const DELETE_SELF: u32 = 0x400;
const QUEUE_OVERFLOW: u32 = 0x4000;
const IGNORED: u32 = 0x8000;
const ONLY_DIRECTORIES: u32 = 0x0100_0000;
const DO_NOT_FOLLOW: u32 = 0x0200_0000;
const IS_DIRECTORY: u32 = 0x4000_0000;

/// What a watch reports; never a link's target.
pub const MASK: u32 =
    CLOSE_WRITE | MOVED_TO | MOVED_FROM | DELETE | CREATE | DELETE_SELF | ONLY_DIRECTORIES | DO_NOT_FOLLOW;

/// The path apps see the share at.
const EMULATED_PREFIX: &[u8] = b"/storage/emulated/0/";

/// Folders at the top of the share that are not watched: apps' own folders, which MediaStore does
/// not scan, and the mounts of Windows' folders.
pub fn is_skipped(folder: &[u8], name: &[u8]) -> bool {
    name.is_empty() || name.starts_with(b".") || (folder.is_empty() && matches!(name, b"Android" | b"Windows" | b"PC"))
}

/// A name in a folder.
pub fn join(folder: &[u8], name: &[u8]) -> Vec<u8> {
    if folder.is_empty() {
        name.to_vec()
    } else {
        [folder, b"/", name].concat()
    }
}

/// One inotify event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event<'a> {
    watch: i32,
    mask: u32,
    name: &'a [u8],
}

impl<'a> Event<'a> {
    /// The events in what one `read` gave.
    pub fn all(mut data: &'a [u8]) -> impl Iterator<Item = Self> {
        const HEADER: usize = 16; // sizeof(inotify_event): wd, mask, cookie, len
        std::iter::from_fn(move || {
            let (header, rest) = (data.get(..HEADER)?, data.get(HEADER..)?);
            let number = |at: usize| Some(u32::from_ne_bytes(header.get(at..at + 4)?.try_into().ok()?));
            let length = usize::try_from(number(12)?).ok()?;
            let name = rest.get(..length)?;
            data = &rest[length..];
            let name = name.split(|&b| b == 0).next().unwrap_or_default();
            Some(Self {
                watch: number(0)? as i32,
                mask: number(4)?,
                name,
            })
        })
    }
}

/// What to do about an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing.
    None,
    /// The kernel dropped events, and maybe new folders: start over.
    StartOver,
    /// Watch this folder and those below it, and tell MediaStore of it.
    Add(Vec<u8>),
    /// Stop watching this folder and those below it, and tell MediaStore of it.
    Remove(Vec<u8>),
    /// Tell MediaStore of this file.
    Tell(Vec<u8>),
}

/// The watched folders, by watch descriptor.
#[derive(Default)]
pub struct Watches(BTreeMap<i32, Vec<u8>>);

impl Watches {
    /// How many there are.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The paths of all.
    #[cfg(test)]
    pub fn paths(&self) -> Vec<Vec<u8>> {
        self.0.values().cloned().collect()
    }

    /// Adds one, or gives it its new path.
    pub fn insert(&mut self, watch: i32, folder: Vec<u8>) {
        self.0.insert(watch, folder);
    }

    /// Forgets a folder that left the watched tree (deleted, or moved out of it) and those below
    /// it: their watches, for inotify to remove. Without this they keep reporting under the old
    /// path. A folder moved inside the tree comes back with `IN_MOVED_TO`, which watches it again
    /// under its new path.
    pub fn remove_tree(&mut self, folder: &[u8]) -> Vec<i32> {
        let mut gone = Vec::new();
        self.0.retain(|&watch, path| {
            let below = path
                .strip_prefix(folder)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"));
            if below {
                gone.push(watch);
            }
            !below
        });
        gone
    }

    /// What to do about an event; forgets the watch of a folder that is gone.
    pub fn take(&mut self, event: &Event<'_>) -> Action {
        if event.mask & QUEUE_OVERFLOW != 0 {
            return Action::StartOver;
        }
        if event.mask & (IGNORED | DELETE_SELF) != 0 {
            self.0.remove(&event.watch);
            return Action::None;
        }
        let Some(folder) = self.0.get(&event.watch) else {
            return Action::None;
        };
        if is_skipped(folder, event.name) {
            return Action::None;
        }
        let path = join(folder, event.name);
        if event.mask & IS_DIRECTORY != 0 {
            if event.mask & (CREATE | MOVED_TO) != 0 {
                return Action::Add(path);
            }
            if event.mask & (MOVED_FROM | DELETE) != 0 {
                return Action::Remove(path);
            }
        } else if event.mask & (CLOSE_WRITE | MOVED_TO | MOVED_FROM | DELETE) != 0 {
            return Action::Tell(path);
        }
        Action::None
    }
}

/// The line that tells MediaStore of a path. `None` for a path with a line break, which would read
/// as two others: Windows cannot write such a name.
pub fn line(path: &[u8]) -> Option<Vec<u8>> {
    (!path.contains(&b'\n')).then(|| [EMULATED_PREFIX, path, b"\n"].concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netlink::tests::Random;

    fn event(watch: i32, mask: u32, name: &str) -> Vec<u8> {
        let padded = if name.is_empty() {
            0
        } else {
            (name.len() + 1).next_multiple_of(16)
        };
        let mut out = Vec::new();
        for number in [watch as u32, mask, 0, padded as u32] {
            out.extend(number.to_ne_bytes());
        }
        out.extend(name.bytes());
        out.resize(16 + padded, 0);
        out
    }

    fn watches() -> Watches {
        let mut watches = Watches::default();
        for (watch, folder) in [(1, ""), (2, "DCIM"), (3, "DCIM/Camera"), (4, "DCIM2"), (5, "Movies")] {
            watches.insert(watch, folder.into());
        }
        watches
    }

    fn take(watches: &mut Watches, watch: i32, mask: u32, name: &str) -> Action {
        let data = event(watch, mask, name);
        let mut events = Event::all(&data);
        let action = watches.take(&events.next().unwrap());
        assert!(events.next().is_none());
        action
    }

    #[test]
    fn files_are_told() {
        let mut w = watches();
        for mask in [CLOSE_WRITE, MOVED_TO, MOVED_FROM, DELETE] {
            assert_eq!(
                take(&mut w, 3, mask, "a.jpg"),
                Action::Tell(b"DCIM/Camera/a.jpg".into())
            );
        }
        assert_eq!(take(&mut w, 1, CLOSE_WRITE, "a.jpg"), Action::Tell(b"a.jpg".into()));
        assert_eq!(take(&mut w, 3, CREATE, "a.jpg"), Action::None); // its end of writing follows
        assert_eq!(take(&mut w, 9, CLOSE_WRITE, "a.jpg"), Action::None);
        assert_eq!(take(&mut w, 3, CLOSE_WRITE, ".a.jpg"), Action::None);
        assert_eq!(take(&mut w, 3, CLOSE_WRITE, ""), Action::None);
    }

    #[test]
    fn folders_are_watched_and_forgotten() {
        let mut w = watches();
        assert_eq!(
            take(&mut w, 2, CREATE | IS_DIRECTORY, "x"),
            Action::Add(b"DCIM/x".into())
        );
        assert_eq!(
            take(&mut w, 1, MOVED_TO | IS_DIRECTORY, "Android2"),
            Action::Add(b"Android2".into())
        );
        for name in ["Android", "Windows", "PC", ".x"] {
            assert_eq!(take(&mut w, 1, CREATE | IS_DIRECTORY, name), Action::None);
        }
        assert_eq!(
            take(&mut w, 2, CREATE | IS_DIRECTORY, "PC"),
            Action::Add(b"DCIM/PC".into())
        );
        assert_eq!(
            take(&mut w, 1, MOVED_FROM | IS_DIRECTORY, "DCIM"),
            Action::Remove(b"DCIM".into())
        );
        assert_eq!(w.remove_tree(b"DCIM"), [2, 3]); // not DCIM2
        assert_eq!(take(&mut w, 2, CLOSE_WRITE, "a"), Action::None);
        assert_eq!(take(&mut w, 5, DELETE_SELF, ""), Action::None);
        assert_eq!(take(&mut w, 4, IGNORED, ""), Action::None);
        assert_eq!(w.len(), 1);
        assert_eq!(take(&mut w, -1, QUEUE_OVERFLOW, ""), Action::StartOver);
    }

    #[test]
    fn lines() {
        assert_eq!(line(b"DCIM/a b.jpg").unwrap(), b"/storage/emulated/0/DCIM/a b.jpg\n");
        assert_eq!(line(b"a\n/storage/emulated/0/x"), None);
    }

    #[test]
    fn several_events_in_one_read() {
        let data = [
            event(1, DELETE, "a"),
            event(2, DELETE_SELF, ""),
            event(3, DELETE, "a-name-of-seventeen"),
        ]
        .concat();
        let names: Vec<_> = Event::all(&data).map(|e| e.name).collect();
        assert_eq!(names, [&b"a"[..], b"", b"a-name-of-seventeen"]);
        for n in 0..data.len() {
            assert!(Event::all(&data[..n]).count() < 3);
        }
    }

    #[test]
    fn random_events_never_panic() {
        let mut random = Random::new(3);
        for _ in 0..20_000 {
            let mut data = random.bytes(100);
            for at in (0..data.len().saturating_sub(16)).step_by(32) {
                data[at] %= 6;
                data[at + 1..at + 4].fill(0);
                data[at + 12..at + 16].copy_from_slice(&(random.next() as u32 % 40).to_ne_bytes());
            }
            let mut w = watches();
            for event in Event::all(&data) {
                if let Action::Remove(path) = w.take(&event) {
                    w.remove_tree(&path);
                }
            }
        }
    }
}
