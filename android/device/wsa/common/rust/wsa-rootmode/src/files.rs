// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The shell's file commands that `std` does not have as such.

use std::fs::{self, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Not an error when the file was not there (`rm -f`).
fn or_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// `rm -f`.
pub fn remove(file: &Path) -> io::Result<()> {
    or_missing(fs::remove_file(file))
}

/// `rm -rf` of a folder.
pub fn remove_dir(dir: &Path) -> io::Result<()> {
    or_missing(fs::remove_dir_all(dir))
}

/// `rm -rf` and `mkdir -p`: an empty folder.
pub fn fresh_dir(dir: &Path) -> io::Result<()> {
    remove_dir(dir)?;
    fs::create_dir_all(dir)
}

/// `chmod`.
pub fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, Permissions::from_mode(mode))
}

/// `cp -f` and `chmod`. A file that cannot be written, such as a program that is running, is
/// replaced instead.
pub fn copy(from: &Path, to: &Path, mode: u32) -> io::Result<()> {
    if fs::copy(from, to).is_err() {
        remove(to)?;
        fs::copy(from, to)?;
    }
    set_mode(to, mode)
}

/// `cmp -s`: whether both files are there and have the same bytes.
#[must_use]
pub fn same(a: &Path, b: &Path) -> bool {
    matches!((fs::read(a), fs::read(b)), (Ok(a), Ok(b)) if a == b)
}

/// `[ -x file ]` for root: a file that somebody may execute.
#[must_use]
pub fn executable(file: &Path) -> bool {
    fs::metadata(file).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The shell's `dir/*`: what is in the folder, without hidden names, sorted. Empty when the folder
/// cannot be read.
#[must_use]
pub fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| !entry.file_name().as_bytes().starts_with(b"."))
        .map(|entry| entry.path())
        .collect();
    found.sort_unstable();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wsa-rootmode-{}-{name}", std::process::id()));
        fresh_dir(&dir).unwrap();
        dir
    }

    fn mode(file: &Path) -> u32 {
        fs::metadata(file).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn copies_have_the_mode_asked_for() {
        let dir = temp("copy");
        let (a, b) = (dir.join("a"), dir.join("b"));
        fs::write(&a, "new").unwrap();
        set_mode(&a, 0o600).unwrap();
        assert!(!same(&a, &b));
        fs::write(&b, "the old one").unwrap();
        set_mode(&b, 0o400).unwrap();
        copy(&a, &b, 0o755).unwrap();
        assert_eq!(fs::read(&b).unwrap(), b"new");
        assert_eq!(mode(&b), 0o755);
        assert!(same(&a, &b) && executable(&b) && !executable(&a) && !executable(&dir));
        assert!(copy(&dir.join("missing"), &b, 0o755).is_err());
        remove_dir(&dir).unwrap();
        remove_dir(&dir).unwrap();
        remove(&a).unwrap();
    }

    #[test]
    fn a_running_program_is_replaced() {
        let dir = temp("busy");
        let program = dir.join("sleep");
        copy(Path::new("/bin/sleep"), &program, 0o755).unwrap();
        let mut running = std::process::Command::new(&program).arg("5").spawn().unwrap();
        fs::write(dir.join("new"), "new").unwrap();
        copy(&dir.join("new"), &program, 0o755).unwrap();
        assert_eq!(fs::read(&program).unwrap(), b"new");
        running.kill().unwrap();
        running.wait().unwrap();
        remove_dir(&dir).unwrap();
    }

    #[test]
    fn entries_are_the_shell_s() {
        let dir = temp("entries");
        for name in ["b", ".hidden", "a", "c"] {
            fs::write(dir.join(name), "").unwrap();
        }
        assert_eq!(entries(&dir), [dir.join("a"), dir.join("b"), dir.join("c")]);
        assert!(entries(&dir.join("missing")).is_empty());
        remove_dir(&dir).unwrap();
    }
}
