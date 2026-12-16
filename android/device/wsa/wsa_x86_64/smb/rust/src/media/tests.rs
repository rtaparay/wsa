// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The watching thread on a real folder, with the test as Windows and as StorageManagerService.

use std::io::{BufRead, BufReader};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;

use super::*;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = PathBuf::from(format!("/tmp/wsa-smbd-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn watched(tree: &Tree) -> Vec<String> {
    let mut watches = tree.watches.paths();
    watches.sort();
    watches
        .into_iter()
        .map(|path| String::from_utf8(path).unwrap())
        .collect()
}

#[test]
fn watches_the_users_folders_only() {
    let share = Folder::new("tree");
    let outside = Folder::new("outside");
    outside.folder("secret");
    for name in [
        "DCIM/Camera",
        "DCIM/.thumbnails",
        "Android/data",
        "Windows/x",
        "PC",
        ".hidden",
        "Music/PC",
        "Skip/x",
    ] {
        share.folder(name);
    }
    fs::write(share.0.join("Skip/.nomedia"), "").unwrap();
    fs::write(share.0.join("file"), "").unwrap();
    // Links: to a folder outside, to one inside, and to the share itself.
    for (name, target) in [
        ("out", outside.0.as_path()),
        ("in", &share.0.join("DCIM")),
        ("loop", &share.0),
    ] {
        std::os::unix::fs::symlink(target, share.0.join(name)).unwrap();
    }
    let mut tree = Tree::new(share.0.as_os_str().as_bytes()).unwrap();
    tree.add(Vec::new());
    assert_eq!(watched(&tree), ["", "DCIM", "DCIM/Camera", "Music", "Music/PC"]);
    // Not even when asked for one by name: a folder may have become a link meanwhile.
    for link in [&b"out"[..], b"in", b"loop"] {
        tree.add(link.to_vec());
    }
    assert_eq!(tree.watches.len(), 5);
    tree.remove(b"DCIM");
    assert_eq!(watched(&tree), ["", "Music", "Music/PC"]);
}

#[test]
fn the_number_of_watches_has_a_limit() {
    let share = Folder::new("limit");
    for a in 0..50 {
        for b in 0..45 {
            share.folder(&format!("{a}/{b}"));
        }
    }
    // The system's own limit may be lower.
    let mut tree = Tree::new(share.0.as_os_str().as_bytes()).unwrap();
    tree.add(Vec::new());
    assert!(tree.watches.len() <= MAX_WATCHES && tree.limit_logged);
}

#[test]
fn tells_the_service_what_windows_wrote() {
    let share = Folder::new("tell");
    let camera = share.folder("DCIM/Camera");
    let media = Arc::new(Media::new());
    let on = Arc::new(AtomicBool::new(false));
    let (service, daemons) = UnixStream::pair().unwrap();
    service.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    *held(&media.client) = Some(Socket::from(OwnedFd::from(daemons)));
    let (watching, is_on, root) = (Arc::clone(&media), Arc::clone(&on), share.0.clone());
    thread::spawn(move || watching.watch(root.as_os_str().as_bytes(), &|| is_on.load(Ordering::SeqCst)));
    let mut lines = BufReader::new(service).lines().map(Result::unwrap);
    let mut next = || lines.next().unwrap();

    fs::write(camera.join("before"), "").unwrap(); // the drive is off: not told
    on.store(true, Ordering::SeqCst);
    media.wake();
    thread::sleep(Duration::from_millis(300)); // the tree is watched
    fs::write(camera.join("android.jpg"), "").unwrap(); // no SMB traffic: Android wrote it
    thread::sleep(Duration::from_millis(100));
    media.note_traffic();
    fs::write(camera.join("windows.jpg"), "").unwrap();
    assert_eq!(next(), "/storage/emulated/0/DCIM/Camera/windows.jpg");

    // A new folder is watched too, and each path is told once.
    media.note_traffic();
    let new = share.folder("New");
    thread::sleep(Duration::from_millis(100));
    for _ in 0..3 {
        fs::write(new.join("a"), "x").unwrap();
    }
    fs::rename(new.join("a"), new.join("b")).unwrap();
    fs::write(new.join("x\n/storage/emulated/0/y"), "").unwrap_err(); // "x\n" is no folder
    fs::write(new.join("x\ny"), "").unwrap(); // cannot be said in a line
    fs::write(new.join(".hidden"), "").unwrap();
    assert_eq!(
        [next(), next(), next()],
        [
            "/storage/emulated/0/New",
            "/storage/emulated/0/New/a",
            "/storage/emulated/0/New/b"
        ]
    );
    media.note_traffic();
    fs::rename(&new, share.0.join("Moved")).unwrap();
    assert_eq!(
        [next(), next()],
        ["/storage/emulated/0/Moved", "/storage/emulated/0/New"]
    );
    media.note_traffic();
    fs::remove_file(share.0.join("Moved/b")).unwrap();
    assert_eq!(next(), "/storage/emulated/0/Moved/b");
    on.store(false, Ordering::SeqCst);
    media.wake();
}
