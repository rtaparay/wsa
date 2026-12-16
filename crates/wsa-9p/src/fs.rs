// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The file system the server serves. The Windows implementation (a share is a folder or a
//! drive, a [`RelPath`] is joined below it with `\`) comes with the host; [`crate::memfs`] is
//! one in memory, for tests.

use crate::errno::Errno;
use crate::name::RelPath;

/// What a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// A directory.
    Directory,
    /// A plain file.
    File,
    /// A symbolic link (shown, never followed or made by this server).
    Symlink,
    /// Anything else (a device, a socket).
    Other,
}

impl FileKind {
    /// The `S_IF*` bits of a Linux mode.
    #[must_use]
    pub fn mode_bits(self) -> u32 {
        match self {
            Self::Directory => 0o040_000,
            Self::File => 0o100_000,
            Self::Symlink => 0o120_000,
            Self::Other => 0,
        }
    }

    /// The `qid.type` bits.
    #[must_use]
    pub fn qid_type(self) -> u8 {
        match self {
            Self::Directory => crate::message::qid_type::DIR,
            Self::Symlink => crate::message::qid_type::SYMLINK,
            Self::File | Self::Other => crate::message::qid_type::FILE,
        }
    }

    /// The `d_type` of a directory entry.
    #[must_use]
    pub fn dirent_type(self) -> u8 {
        match self {
            Self::Directory => 4,
            Self::File => 8,
            Self::Symlink => 10,
            Self::Other => 0,
        }
    }
}

/// A point in time: seconds and nanoseconds since 1970.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time {
    /// Seconds.
    pub sec: u64,
    /// Nanoseconds (below 10^9).
    pub nsec: u64,
}

/// A file's attributes as the file system knows them. Owner and group come from the share's
/// options, not from here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    /// What it is.
    pub kind: FileKind,
    /// A number unique per file in the share and stable while it exists (the qid's path).
    pub ino: u64,
    /// Permission bits (`0o7777`); the share's masks are applied on top.
    pub mode: u32,
    /// Hard links.
    pub nlink: u64,
    /// Size in bytes.
    pub size: u64,
    /// 512-byte blocks allocated.
    pub blocks: u64,
    /// Preferred I/O size.
    pub blksize: u64,
    /// Last access.
    pub atime: Time,
    /// Last change of the content.
    pub mtime: Time,
    /// Last change of the attributes.
    pub ctime: Time,
    /// Creation.
    pub btime: Time,
    /// Changes when the file does (the qid's version; 0 when not tracked).
    pub version: u32,
}

/// A time to set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetTime {
    /// The server's clock.
    Now,
    /// This time.
    At(Time),
}

/// The attribute changes of a `Tsetattr`, after the server's checks (owner and group are fixed
/// by the share's options and never reach the file system).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetAttr {
    /// New permission bits.
    pub mode: Option<u32>,
    /// New size (truncate or extend).
    pub size: Option<u64>,
    /// New access time.
    pub atime: Option<SetTime>,
    /// New modification time.
    pub mtime: Option<SetTime>,
}

/// One entry of a directory, as the file system lists it (without `.` and `..`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// Its name.
    pub name: String,
    /// What it is.
    pub kind: FileKind,
    /// Its [`Attr::ino`].
    pub ino: u64,
}

/// File system statistics (`Rstatfs`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatFs {
    /// Block size.
    pub bsize: u32,
    /// Blocks in all.
    pub blocks: u64,
    /// Free blocks.
    pub bfree: u64,
    /// Free blocks for the user.
    pub bavail: u64,
    /// Files in all.
    pub files: u64,
    /// Free file slots.
    pub ffree: u64,
    /// File system identifier.
    pub fsid: u64,
}

/// Linux open flags of `Tlopen` / `Tlcreate` (9P2000.L uses Linux's x86 values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenFlags(pub u32);

impl OpenFlags {
    /// `O_ACCMODE`.
    pub const ACCMODE: u32 = 0o3;
    /// `O_RDONLY`.
    pub const RDONLY: u32 = 0;
    /// `O_WRONLY`.
    pub const WRONLY: u32 = 1;
    /// `O_RDWR`.
    pub const RDWR: u32 = 2;
    /// `O_CREAT`.
    pub const CREAT: u32 = 0o100;
    /// `O_EXCL`.
    pub const EXCL: u32 = 0o200;
    /// `O_TRUNC`.
    pub const TRUNC: u32 = 0o1000;
    /// `O_APPEND`.
    pub const APPEND: u32 = 0o2000;
    /// `O_DIRECTORY`.
    pub const DIRECTORY: u32 = 0o200_000;

    /// Opened for reading.
    #[must_use]
    pub fn readable(self) -> bool {
        matches!(self.0 & Self::ACCMODE, Self::RDONLY | Self::RDWR)
    }
    /// Opened for writing.
    #[must_use]
    pub fn writable(self) -> bool {
        matches!(self.0 & Self::ACCMODE, Self::WRONLY | Self::RDWR)
    }
    /// True when `flag` is set.
    #[must_use]
    pub fn has(self, flag: u32) -> bool {
        self.0 & flag != 0
    }
}

/// The files the server serves. Every [`RelPath`] holds checked names only (see
/// [`crate::name`]); the server never asks for anything above a share's root. Errors are Linux
/// errnos, sent to Android as they are.
pub trait FileSystem {
    /// A share's root (a Windows folder or drive).
    type Share: Clone + PartialEq;
    /// An open file.
    type File;

    /// The share named `name` (the part of the attach's `aname` before `;`).
    fn attach(&mut self, name: &str) -> Result<Self::Share, Errno>;
    /// The attributes of `path` (not following a final symbolic link).
    fn getattr(&mut self, share: &Self::Share, path: &RelPath) -> Result<Attr, Errno>;
    /// Changes attributes of `path`; `file` is its open file when the fid has one.
    fn setattr(
        &mut self,
        share: &Self::Share,
        path: &RelPath,
        file: Option<&mut Self::File>,
        set: &SetAttr,
    ) -> Result<(), Errno>;
    /// Opens the plain file `path` (`O_CREAT` and `O_EXCL` are not set; `O_TRUNC`, `O_APPEND`
    /// may be).
    fn open(&mut self, share: &Self::Share, path: &RelPath, flags: OpenFlags) -> Result<Self::File, Errno>;
    /// Creates (or with `O_EXCL` unset, opens) `name` in the directory `dir`.
    fn create(
        &mut self,
        share: &Self::Share,
        dir: &RelPath,
        name: &str,
        flags: OpenFlags,
        mode: u32,
    ) -> Result<Self::File, Errno>;
    /// Reads at `offset` into `buf`: the bytes read (0 at the end).
    fn read(&mut self, file: &mut Self::File, offset: u64, buf: &mut [u8]) -> Result<usize, Errno>;
    /// Writes `data` at `offset` (at the end with `O_APPEND`): the bytes written.
    fn write(&mut self, file: &mut Self::File, offset: u64, data: &[u8]) -> Result<usize, Errno>;
    /// Flushes `file` to disk.
    fn fsync(&mut self, file: &mut Self::File, datasync: bool) -> Result<(), Errno>;
    /// Closes `file`.
    fn close(&mut self, file: Self::File);
    /// The entries of the directory `path`, without `.` and `..`.
    fn read_dir(&mut self, share: &Self::Share, path: &RelPath) -> Result<Vec<DirEntry>, Errno>;
    /// Makes the directory `name` in `dir`.
    fn mkdir(&mut self, share: &Self::Share, dir: &RelPath, name: &str, mode: u32) -> Result<(), Errno>;
    /// Removes `path`: an empty directory when `directory`, otherwise anything but a directory.
    fn remove(&mut self, share: &Self::Share, path: &RelPath, directory: bool) -> Result<(), Errno>;
    /// Moves `from` to `to` (replacing `to` as POSIX `rename` does). Neither is the root.
    fn rename(&mut self, share: &Self::Share, from: &RelPath, to: &RelPath) -> Result<(), Errno>;
    /// Statistics of the volume that holds `path`.
    fn statfs(&mut self, share: &Self::Share, path: &RelPath) -> Result<StatFs, Errno>;
}
