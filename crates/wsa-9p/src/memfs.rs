// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A [`FileSystem`] in memory, for tests: named shares, directories and files, POSIX-like
//! errors. Removed files stay readable through the files open on them, as on Linux.

use crate::errno::Errno;
use crate::fs::{Attr, DirEntry, FileKind, FileSystem, OpenFlags, SetAttr, SetTime, StatFs, Time};
use crate::name::RelPath;
use std::collections::BTreeMap;

/// The largest file this file system holds.
pub const MAX_FILE_SIZE: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone)]
struct Node {
    kind: FileKind,
    mode: u32,
    data: Vec<u8>,
    children: BTreeMap<String, usize>,
    atime: Time,
    mtime: Time,
    ctime: Time,
    btime: Time,
}

/// An open file of [`MemFs`].
#[derive(Debug)]
pub struct MemFile {
    node: usize,
    flags: OpenFlags,
}

/// The in-memory file system.
#[derive(Debug, Clone, Default)]
pub struct MemFs {
    nodes: Vec<Node>,
    shares: BTreeMap<String, usize>,
    clock: u64,
    open_files: usize,
    /// Every name passed to the file system, for tests that check what reached it.
    pub seen: Vec<String>,
}

impl MemFs {
    /// An empty file system without shares.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn tick(&mut self) -> Time {
        self.clock += 1;
        Time {
            sec: 1_700_000_000 + self.clock,
            nsec: 0,
        }
    }

    fn new_node(&mut self, kind: FileKind, mode: u32, data: Vec<u8>) -> usize {
        let now = self.tick();
        self.nodes.push(Node {
            kind,
            mode,
            data,
            children: BTreeMap::new(),
            atime: now,
            mtime: now,
            ctime: now,
            btime: now,
        });
        self.nodes.len() - 1
    }

    /// Adds the share `name` (an empty directory); returns its root.
    pub fn add_share(&mut self, name: &str) -> usize {
        let root = self.new_node(FileKind::Directory, 0o777, Vec::new());
        self.shares.insert(name.to_owned(), root);
        root
    }

    /// Puts an entry named `name` in the directory `dir` (`a/b`) of `share`, without any check
    /// of the name (a file Windows could hold that Android must not reach).
    pub fn insert_raw(&mut self, share: &str, dir: &str, name: &str, kind: FileKind, data: &[u8]) {
        let root = self.shares[share];
        let mut node = root;
        for part in dir.split('/').filter(|p| !p.is_empty()) {
            node = self.nodes[node].children[part];
        }
        let mode = if kind == FileKind::Directory { 0o777 } else { 0o666 };
        let child = self.new_node(kind, mode, data.to_vec());
        self.nodes[node].children.insert(name.to_owned(), child);
    }

    /// Makes the directories of `path` (`a/b/c`) in `share`.
    pub fn mkdir_all(&mut self, share: &str, path: &str) {
        let mut node = self.shares[share];
        for part in path.split('/').filter(|p| !p.is_empty()) {
            node = match self.nodes[node].children.get(part) {
                Some(&child) => child,
                None => {
                    let child = self.new_node(FileKind::Directory, 0o777, Vec::new());
                    self.nodes[node].children.insert(part.to_owned(), child);
                    child
                }
            };
        }
    }

    /// Writes the file `path` (`a/b/name`) in `share`, making its directories.
    pub fn put_file(&mut self, share: &str, path: &str, data: &[u8]) {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        self.mkdir_all(share, dir);
        self.insert_raw(share, dir, name, FileKind::File, data);
    }

    fn lookup(&self, root: usize, path: &str) -> Option<usize> {
        let mut node = root;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            node = *self.nodes[node].children.get(part)?;
        }
        Some(node)
    }

    /// The content of the file `path` in `share`.
    #[must_use]
    pub fn file(&self, share: &str, path: &str) -> Option<Vec<u8>> {
        let node = self.lookup(*self.shares.get(share)?, path)?;
        (self.nodes[node].kind == FileKind::File).then(|| self.nodes[node].data.clone())
    }

    /// What `path` in `share` is, if it exists.
    #[must_use]
    pub fn kind(&self, share: &str, path: &str) -> Option<FileKind> {
        Some(self.nodes[self.lookup(*self.shares.get(share)?, path)?].kind)
    }

    /// The permission bits of `path` in `share`.
    #[must_use]
    pub fn mode(&self, share: &str, path: &str) -> Option<u32> {
        Some(self.nodes[self.lookup(*self.shares.get(share)?, path)?].mode)
    }

    /// Files open now.
    #[must_use]
    pub fn open_files(&self) -> usize {
        self.open_files
    }

    fn resolve(&mut self, root: usize, path: &RelPath) -> Result<usize, Errno> {
        let mut node = root;
        for name in path.components() {
            self.seen.push(name.clone());
            let n = &self.nodes[node];
            if n.kind != FileKind::Directory {
                return Err(Errno::ENOTDIR);
            }
            node = *n.children.get(name).ok_or(Errno::ENOENT)?;
        }
        Ok(node)
    }

    fn resolve_dir(&mut self, root: usize, path: &RelPath) -> Result<usize, Errno> {
        let node = self.resolve(root, path)?;
        if self.nodes[node].kind != FileKind::Directory {
            return Err(Errno::ENOTDIR);
        }
        Ok(node)
    }

    /// The parent directory and the name of a path that is not the root.
    fn split(&mut self, root: usize, path: &RelPath) -> Result<(usize, String), Errno> {
        let name = path.name().ok_or(Errno::EBUSY)?.to_owned();
        Ok((self.resolve_dir(root, &path.parent())?, name))
    }

    fn set_time(&mut self, set: SetTime) -> Time {
        match set {
            SetTime::Now => self.tick(),
            SetTime::At(t) => t,
        }
    }
}

impl FileSystem for MemFs {
    type Share = usize;
    type File = MemFile;

    fn attach(&mut self, name: &str) -> Result<usize, Errno> {
        self.shares.get(name).copied().ok_or(Errno::ENOENT)
    }

    fn getattr(&mut self, share: &usize, path: &RelPath) -> Result<Attr, Errno> {
        let node = self.resolve(*share, path)?;
        let n = &self.nodes[node];
        let size = if n.kind == FileKind::Directory {
            4096
        } else {
            n.data.len() as u64
        };
        Ok(Attr {
            kind: n.kind,
            ino: node as u64 + 1,
            mode: n.mode,
            nlink: if n.kind == FileKind::Directory { 2 } else { 1 },
            size,
            blocks: size.div_ceil(512),
            blksize: 4096,
            atime: n.atime,
            mtime: n.mtime,
            ctime: n.ctime,
            btime: n.btime,
            version: 0,
        })
    }

    fn setattr(
        &mut self,
        share: &usize,
        path: &RelPath,
        file: Option<&mut MemFile>,
        set: &SetAttr,
    ) -> Result<(), Errno> {
        let node = match file {
            Some(file) => file.node,
            None => self.resolve(*share, path)?,
        };
        if let Some(size) = set.size {
            if self.nodes[node].kind == FileKind::Directory {
                return Err(Errno::EISDIR);
            }
            if size > MAX_FILE_SIZE {
                return Err(Errno::EFBIG);
            }
            self.nodes[node].data.resize(size as usize, 0);
            self.nodes[node].mtime = self.tick();
        }
        if let Some(mode) = set.mode {
            self.nodes[node].mode = mode & 0o7777;
        }
        if let Some(t) = set.atime {
            self.nodes[node].atime = self.set_time(t);
        }
        if let Some(t) = set.mtime {
            self.nodes[node].mtime = self.set_time(t);
        }
        self.nodes[node].ctime = self.tick();
        Ok(())
    }

    fn open(&mut self, share: &usize, path: &RelPath, flags: OpenFlags) -> Result<MemFile, Errno> {
        let node = self.resolve(*share, path)?;
        match self.nodes[node].kind {
            FileKind::Directory => return Err(Errno::EISDIR),
            FileKind::File => {}
            _ => return Err(Errno::EOPNOTSUPP),
        }
        if flags.has(OpenFlags::TRUNC) && flags.writable() {
            self.nodes[node].data.clear();
        }
        self.open_files += 1;
        Ok(MemFile { node, flags })
    }

    fn create(
        &mut self,
        share: &usize,
        dir: &RelPath,
        name: &str,
        flags: OpenFlags,
        mode: u32,
    ) -> Result<MemFile, Errno> {
        self.seen.push(name.to_owned());
        let dir_node = self.resolve_dir(*share, dir)?;
        let node = match self.nodes[dir_node].children.get(name) {
            Some(_) if flags.has(OpenFlags::EXCL) => return Err(Errno::EEXIST),
            Some(&existing) => {
                if self.nodes[existing].kind == FileKind::Directory {
                    return Err(Errno::EISDIR);
                }
                if flags.has(OpenFlags::TRUNC) && flags.writable() {
                    self.nodes[existing].data.clear();
                }
                existing
            }
            None => {
                let node = self.new_node(FileKind::File, mode & 0o7777, Vec::new());
                self.nodes[dir_node].children.insert(name.to_owned(), node);
                node
            }
        };
        self.open_files += 1;
        Ok(MemFile { node, flags })
    }

    fn read(&mut self, file: &mut MemFile, offset: u64, buf: &mut [u8]) -> Result<usize, Errno> {
        let data = &self.nodes[file.node].data;
        let start = usize::try_from(offset).unwrap_or(usize::MAX).min(data.len());
        let n = buf.len().min(data.len() - start);
        buf[..n].copy_from_slice(&data[start..start + n]);
        Ok(n)
    }

    fn write(&mut self, file: &mut MemFile, offset: u64, data: &[u8]) -> Result<usize, Errno> {
        let now = self.tick();
        let node = &mut self.nodes[file.node];
        let offset = if file.flags.has(OpenFlags::APPEND) {
            node.data.len() as u64
        } else {
            offset
        };
        let end = offset.checked_add(data.len() as u64).ok_or(Errno::EFBIG)?;
        if end > MAX_FILE_SIZE {
            return Err(Errno::EFBIG);
        }
        let (offset, end) = (offset as usize, end as usize);
        if node.data.len() < end {
            node.data.resize(end, 0);
        }
        node.data[offset..end].copy_from_slice(data);
        node.mtime = now;
        Ok(data.len())
    }

    fn fsync(&mut self, _file: &mut MemFile, _datasync: bool) -> Result<(), Errno> {
        Ok(())
    }

    fn close(&mut self, _file: MemFile) {
        self.open_files -= 1;
    }

    fn read_dir(&mut self, share: &usize, path: &RelPath) -> Result<Vec<DirEntry>, Errno> {
        let node = self.resolve_dir(*share, path)?;
        Ok(self.nodes[node]
            .children
            .iter()
            .map(|(name, &child)| DirEntry {
                name: name.clone(),
                kind: self.nodes[child].kind,
                ino: child as u64 + 1,
            })
            .collect())
    }

    fn mkdir(&mut self, share: &usize, dir: &RelPath, name: &str, mode: u32) -> Result<(), Errno> {
        self.seen.push(name.to_owned());
        let dir_node = self.resolve_dir(*share, dir)?;
        if self.nodes[dir_node].children.contains_key(name) {
            return Err(Errno::EEXIST);
        }
        let node = self.new_node(FileKind::Directory, mode & 0o7777, Vec::new());
        self.nodes[dir_node].children.insert(name.to_owned(), node);
        Ok(())
    }

    fn remove(&mut self, share: &usize, path: &RelPath, directory: bool) -> Result<(), Errno> {
        let (dir, name) = self.split(*share, path)?;
        let node = *self.nodes[dir].children.get(&name).ok_or(Errno::ENOENT)?;
        let n = &self.nodes[node];
        match (n.kind == FileKind::Directory, directory) {
            (true, false) => return Err(Errno::EISDIR),
            (false, true) => return Err(Errno::ENOTDIR),
            (true, true) if !n.children.is_empty() => return Err(Errno::ENOTEMPTY),
            _ => {}
        }
        self.nodes[dir].children.remove(&name);
        Ok(())
    }

    fn rename(&mut self, share: &usize, from: &RelPath, to: &RelPath) -> Result<(), Errno> {
        let (from_dir, from_name) = self.split(*share, from)?;
        let (to_dir, to_name) = self.split(*share, to)?;
        let node = *self.nodes[from_dir].children.get(&from_name).ok_or(Errno::ENOENT)?;
        if from == to {
            return Ok(());
        }
        let is_dir = self.nodes[node].kind == FileKind::Directory;
        if is_dir && to.starts_with(from) {
            return Err(Errno::EINVAL); // into itself
        }
        if let Some(&target) = self.nodes[to_dir].children.get(&to_name) {
            let t = &self.nodes[target];
            match (is_dir, t.kind == FileKind::Directory) {
                (true, false) => return Err(Errno::ENOTDIR),
                (false, true) => return Err(Errno::EISDIR),
                (true, true) if !t.children.is_empty() => return Err(Errno::ENOTEMPTY),
                _ => {}
            }
        }
        self.nodes[from_dir].children.remove(&from_name);
        self.nodes[to_dir].children.insert(to_name, node);
        Ok(())
    }

    fn statfs(&mut self, share: &usize, path: &RelPath) -> Result<StatFs, Errno> {
        self.resolve(*share, path)?;
        Ok(StatFs {
            bsize: 4096,
            blocks: 1 << 20,
            bfree: 1 << 19,
            bavail: 1 << 19,
            files: 1 << 16,
            ffree: (1 << 16) - self.nodes.len() as u64,
            fsid: 0x5753_5039,
        })
    }
}
