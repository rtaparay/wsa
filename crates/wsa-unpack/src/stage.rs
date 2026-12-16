// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Where unpacked files go: the [`Sink`] trait, the pure switch planner, and a `std::fs`
//! implementation (port of `NewFile` and `Staged` in `legacy/src/install/Unpack.cpp`).
//!
//! Nothing replaces an existing file before the whole release is unpacked: every file is written
//! as `<name>.new` and flushed, and only [`Staged::commit`] renames them over the old ones, after
//! every component has unpacked. A failure or a cancellation midway leaves the previous release
//! as it was, and a [`Staged`] dropped uncommitted deletes its `.new` files.
//!
//! The Windows layer is meant to bring its own [`Sink`] (the C++ kept each `.new` open without
//! sharing from creation until it was renamed through the same handle, so nobody could swap the
//! bytes in between); [`FsSink`] is the portable version, by name, for tests and tools.

use crate::error::UnpackError;
use crate::path::SafeRelPath;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Receives what the unpacker writes. Paths are relative to the install folder and checked.
pub trait Sink {
    /// A file being written.
    type File: Write;

    /// Creates a folder (and its parents); it may exist already.
    fn create_dir(&mut self, path: &SafeRelPath) -> io::Result<()>;

    /// Creates the file that will become `path` once committed (its parents created as needed).
    fn create_file(&mut self, path: &SafeRelPath) -> io::Result<Self::File>;

    /// The file is complete and verified: flush it and keep it for the switch.
    fn finish_file(&mut self, path: &SafeRelPath, file: Self::File) -> io::Result<()>;

    /// The file failed (size, digest, damaged input ...): remove it.
    fn abandon_file(&mut self, path: &SafeRelPath, file: Self::File);
}

/// The switch from staged files to the release: which `<name>.new` is renamed to which name, in
/// order. Pure: refuses the same file twice (compared without case, as Windows does) and a file
/// named like another file's `.new`, which would make the renames step on each other.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwitchPlan {
    targets: Vec<SafeRelPath>,
    /// Case-folded targets.
    keys: HashSet<String>,
    /// Case-folded `<target>.new` names.
    staged_keys: HashSet<String>,
}

impl SwitchPlan {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether `target` could be added.
    pub fn check(&self, target: &SafeRelPath) -> Result<(), UnpackError> {
        let key = target.fold_key();
        let staged = format!("{key}.new");
        if target.is_root()
            || self.keys.contains(&key)
            || self.keys.contains(&staged)
            || self.staged_keys.contains(&key)
        {
            return Err(UnpackError::StagingConflict(target.to_string()));
        }
        Ok(())
    }

    pub fn add(&mut self, target: SafeRelPath) -> Result<(), UnpackError> {
        self.check(&target)?;
        let key = target.fold_key();
        self.staged_keys.insert(format!("{key}.new"));
        self.keys.insert(key);
        self.targets.push(target);
        Ok(())
    }

    /// Adds every target of `other`, in order; on a conflict nothing is added.
    pub fn append(&mut self, other: SwitchPlan) -> Result<(), UnpackError> {
        let mut merged = self.clone();
        other.targets.into_iter().try_for_each(|t| merged.add(t))?;
        *self = merged;
        Ok(())
    }

    pub fn targets(&self) -> &[SafeRelPath] {
        &self.targets
    }

    pub fn len(&self) -> usize {
        self.targets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    /// `(from, to)` renames, in order: `<target>.new` to `<target>`.
    pub fn renames(&self) -> impl Iterator<Item = (SafeRelPath, &SafeRelPath)> {
        self.targets.iter().map(|t| (t.staged(), t))
    }
}

/// Files staged as `<name>.new` under a root folder, not in place yet.
#[derive(Debug)]
pub struct Staged {
    root: PathBuf,
    plan: SwitchPlan,
    /// How many of `plan`'s files are in place already.
    placed: usize,
}

impl Staged {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            plan: SwitchPlan::new(),
            placed: 0,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn plan(&self) -> &SwitchPlan {
        &self.plan
    }

    /// Files still waiting for the switch.
    pub fn pending(&self) -> &[SafeRelPath] {
        &self.plan.targets()[self.placed..]
    }

    /// Takes over the files `other` staged (under the same root).
    pub fn append(&mut self, mut other: Staged) -> Result<(), UnpackError> {
        if other.root != self.root {
            return Err(UnpackError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "staged under another folder",
            )));
        }
        let mut pending = SwitchPlan::new();
        for target in other.pending() {
            pending.add(target.clone())?;
        }
        // On a conflict `other` keeps its files (and deletes them when dropped).
        self.plan.append(pending)?;
        // `other` must not delete what it handed over.
        other.placed = other.plan.len();
        Ok(())
    }

    /// Renames every pending `.new` over its target, in order. Stops at the first failure: the
    /// files after it stay staged (a later call goes on from there).
    pub fn commit(&mut self) -> io::Result<()> {
        let renames: Vec<_> = self
            .plan
            .renames()
            .skip(self.placed)
            .map(|(f, t)| (f, t.clone()))
            .collect();
        for (from, to) in renames {
            let (from, to) = (from.under(&self.root), to.under(&self.root));
            // A read-only target (copied from a read-only source) blocks the rename on Windows
            // (elsewhere the rename does not care, and the file must not become writable to all).
            if cfg!(windows)
                && let Ok(meta) = fs::symlink_metadata(&to)
                && meta.is_file()
                && meta.permissions().readonly()
            {
                let mut permissions = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = fs::set_permissions(&to, permissions);
            }
            fs::rename(&from, &to)?;
            self.placed += 1;
        }
        Ok(())
    }

    /// Deletes every pending `.new` (what dropping it does).
    pub fn discard(&mut self) {
        for target in self.pending() {
            let _ = fs::remove_file(target.staged().under(&self.root));
        }
        self.placed = self.plan.len();
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        self.discard();
    }
}

/// A [`Sink`] on `std::fs`: files go to `<root>/<path>.new`, folders are created directly.
#[derive(Debug)]
pub struct FsSink {
    staged: Staged,
}

impl FsSink {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            staged: Staged::new(root),
        }
    }

    pub fn root(&self) -> &Path {
        self.staged.root()
    }

    /// What was staged so far.
    pub fn staged(&self) -> &Staged {
        &self.staged
    }

    /// The staged files, to commit once every component is unpacked.
    pub fn into_staged(self) -> Staged {
        self.staged
    }
}

impl Sink for FsSink {
    type File = File;

    fn create_dir(&mut self, path: &SafeRelPath) -> io::Result<()> {
        fs::create_dir_all(path.under(self.root()))
    }

    fn create_file(&mut self, path: &SafeRelPath) -> io::Result<File> {
        self.staged.plan.check(path)?;
        fs::create_dir_all(path.parent().under(self.root()))?;
        File::create(path.staged().under(self.root()))
    }

    fn finish_file(&mut self, path: &SafeRelPath, mut file: File) -> io::Result<()> {
        let flushed = file.flush().and_then(|()| file.sync_all());
        drop(file);
        let staged = flushed.and_then(|()| self.staged.plan.add(path.clone()).map_err(io::Error::from));
        if staged.is_err() {
            let _ = fs::remove_file(path.staged().under(self.root()));
        }
        staged
    }

    fn abandon_file(&mut self, path: &SafeRelPath, file: File) {
        drop(file);
        let _ = fs::remove_file(path.staged().under(self.root()));
    }
}
