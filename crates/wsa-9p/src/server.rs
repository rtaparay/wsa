// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The 9P2000.L server of one connection, without the socket: whole messages in, whole replies
//! out ([`Server::handle`]), or a byte stream cut into messages ([`Server::receive`]).
//!
//! Android's kernel mounts each share with `trans=fd,version=9p2000.L,msize=262144,
//! cache=mmap,access=client,aname=<share>;uid=1023;gid=1023;dmask=007;fmask=117`
//! (`device/wsa/wsa_x86_64/folders/folders.cpp`), one connection per share.
//!
//! Served: `Tversion Tattach Tflush Twalk Tlopen Tlcreate Tread Twrite Tclunk Tremove
//! Treaddir Tgetattr Tsetattr Tmkdir Tunlinkat Trenameat Trename Tstatfs Tfsync Tlock Tgetlock`.
//! `Tauth` and everything else (symlinks, device nodes, hard links, extended attributes, the
//! 9P2000 messages) answer `EOPNOTSUPP`.

use crate::errno::Errno;
use crate::fs::{Attr, FileKind, FileSystem, OpenFlags, SetAttr, SetTime, Time};
use crate::message::{
    self, DirEntry, GETATTR_BASIC, GETATTR_BTIME, Getattr, LOCK_SUCCESS, NOFID, Qid, READ_OVERHEAD, Rmessage, Setattr,
    Statfs, Tmessage, VERSION_9P2000_L, VERSION_UNKNOWN, lock_type, setattr,
};
use crate::name::{self, RelPath};
use crate::wire::DecodeError;
use std::collections::HashMap;
use std::fmt;

/// The largest message size this server agrees to by default: what Android's mount asks.
pub const DEFAULT_MAX_MSIZE: u32 = 262_144;
/// The smallest message size taken (the Linux client's own minimum).
pub const MIN_MSIZE: u32 = 4096;
/// Fids one connection may hold by default.
pub const DEFAULT_MAX_FIDS: usize = 4096;
/// `Rstatfs.type`: V9FS_MAGIC.
pub const V9FS_MAGIC: u32 = 0x0102_1997;
/// `Tunlinkat.flags`: remove a directory.
pub const AT_REMOVEDIR: u32 = 0x200;

/// Limits of a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// The largest `msize` agreed to (at least [`MIN_MSIZE`]).
    pub max_msize: u32,
    /// The most fids at once.
    pub max_fids: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_msize: DEFAULT_MAX_MSIZE,
            max_fids: DEFAULT_MAX_FIDS,
        }
    }
}

/// A byte stream that is not 9P: the connection must end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// A size below the 7-byte header.
    TooShort(u32),
    /// A size above the negotiated (or, before `Tversion`, the largest) `msize`.
    TooLarge {
        /// The message's size.
        size: u32,
        /// The limit.
        max: u32,
    },
    /// A frame whose size field is not its length.
    Malformed,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(size) => write!(f, "9P message of {size} bytes is shorter than its header"),
            Self::TooLarge { size, max } => write!(f, "9P message of {size} bytes is larger than msize {max}"),
            Self::Malformed => f.write_str("9P frame does not match its size"),
        }
    }
}

impl std::error::Error for FrameError {}

/// The options after the share's name in the attach's `aname` (WSL's Plan9 share options):
/// what the files show as in Android. Masks are octal in the `aname`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShareOptions {
    /// Owner of every file.
    pub uid: u32,
    /// Group of every file.
    pub gid: u32,
    /// Bits removed from every mode.
    pub umask: u32,
    /// Bits removed from directories' modes.
    pub dmask: u32,
    /// Bits removed from other files' modes.
    pub fmask: u32,
}

impl ShareOptions {
    /// The mode Android sees for a file of `kind` whose permission bits are `mode`.
    #[must_use]
    pub fn mode(&self, kind: FileKind, mode: u32) -> u32 {
        let mask = self.umask
            | if kind == FileKind::Directory {
                self.dmask
            } else {
                self.fmask
            };
        kind.mode_bits() | (mode & 0o7777 & !mask)
    }
}

/// An attach's `aname`: `<share>[;key=value]...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aname {
    /// The share's name: letters, digits, `-`, `_`, `.` (the guest's `ValidShare`).
    pub share: String,
    /// Its options.
    pub options: ShareOptions,
}

impl Aname {
    /// Parses an `aname`; `EINVAL` for an empty or invalid share name, an unknown option or a
    /// bad value.
    pub fn parse(aname: &str) -> Result<Self, Errno> {
        let mut parts = aname.split(';');
        let share = parts.next().unwrap_or_default();
        if !crate::control::valid_share(share) {
            return Err(Errno::EINVAL);
        }
        let mut options = ShareOptions::default();
        for option in parts {
            let (key, value) = option.split_once('=').ok_or(Errno::EINVAL)?;
            let parse = |radix: u32| u32::from_str_radix(value, radix).map_err(|_| Errno::EINVAL);
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Errno::EINVAL);
            }
            match key {
                "uid" => options.uid = parse(10)?,
                "gid" => options.gid = parse(10)?,
                "umask" => options.umask = parse(8)? & 0o7777,
                "dmask" => options.dmask = parse(8)? & 0o7777,
                "fmask" => options.fmask = parse(8)? & 0o7777,
                _ => return Err(Errno::EINVAL),
            }
        }
        Ok(Self {
            share: share.to_owned(),
            options,
        })
    }
}

enum Open<H> {
    Directory { listing: Vec<DirEntry> },
    File { handle: H, flags: OpenFlags },
}

struct Fid<F: FileSystem> {
    share: F::Share,
    share_name: String,
    options: ShareOptions,
    path: RelPath,
    kind: FileKind,
    open: Option<Open<F::File>>,
}

/// The server of one connection.
pub struct Server<F: FileSystem> {
    fs: F,
    config: Config,
    msize: u32,
    negotiated: bool,
    fids: HashMap<u32, Fid<F>>,
}

impl<F: FileSystem> fmt::Debug for Server<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server")
            .field("config", &self.config)
            .field("msize", &self.msize)
            .field("negotiated", &self.negotiated)
            .field("fids", &self.fids.len())
            .finish_non_exhaustive()
    }
}

impl<F: FileSystem> Drop for Server<F> {
    fn drop(&mut self) {
        self.clunk_all();
    }
}

fn qid_of(attr: &Attr) -> Qid {
    Qid {
        kind: attr.kind.qid_type(),
        version: attr.version,
        path: attr.ino,
    }
}

fn decode_errno(error: DecodeError) -> Errno {
    match error {
        DecodeError::InvalidUtf8 | DecodeError::TooManyWalkElements => Errno::EINVAL,
        _ => Errno::EPROTO,
    }
}

/// Expected a fid that does not hold an open file.
fn not_open<F: FileSystem>(fid: &Fid<F>) -> Result<(), Errno> {
    if fid.open.is_some() { Err(Errno::EBADF) } else { Ok(()) }
}

fn directory<F: FileSystem>(fid: &Fid<F>) -> Result<(), Errno> {
    if fid.kind == FileKind::Directory {
        Ok(())
    } else {
        Err(Errno::ENOTDIR)
    }
}

impl<F: FileSystem> Server<F> {
    /// A server of `fs` with the default [`Config`].
    pub fn new(fs: F) -> Self {
        Self::with_config(fs, Config::default())
    }

    /// A server of `fs` with these limits.
    pub fn with_config(fs: F, config: Config) -> Self {
        let config = Config {
            max_msize: config.max_msize.max(MIN_MSIZE),
            ..config
        };
        Self {
            fs,
            config,
            msize: config.max_msize,
            negotiated: false,
            fids: HashMap::new(),
        }
    }

    /// The file system.
    pub fn fs(&self) -> &F {
        &self.fs
    }

    /// The file system, to change it.
    pub fn fs_mut(&mut self) -> &mut F {
        &mut self.fs
    }

    /// The message size in force: the negotiated one, or before `Tversion` the largest.
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// Fids in use.
    pub fn fid_count(&self) -> usize {
        self.fids.len()
    }

    /// The length of the first message in `buf`: `None` until it is all there.
    pub fn frame_len(&self, buf: &[u8]) -> Result<Option<usize>, FrameError> {
        let Some(head) = buf.get(..4) else { return Ok(None) };
        let size = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        if (size as usize) < message::HEADER_SIZE {
            return Err(FrameError::TooShort(size));
        }
        if size > self.msize {
            return Err(FrameError::TooLarge { size, max: self.msize });
        }
        let size = size as usize;
        Ok((buf.len() >= size).then_some(size))
    }

    /// Takes the whole messages at the start of `input` (what remains is the start of the
    /// next one) and gives their replies, in order.
    pub fn receive(&mut self, input: &mut Vec<u8>) -> Result<Vec<Vec<u8>>, FrameError> {
        let mut replies = Vec::new();
        while let Some(size) = self.frame_len(input)? {
            let frame: Vec<u8> = input.drain(..size).collect();
            replies.push(self.handle(&frame)?);
        }
        Ok(replies)
    }

    /// One whole message: its reply.
    pub fn handle(&mut self, frame: &[u8]) -> Result<Vec<u8>, FrameError> {
        if self.frame_len(frame)? != Some(frame.len()) {
            return Err(FrameError::Malformed);
        }
        let (kind, tag, body) = message::decode_header(frame).map_err(|_| FrameError::Malformed)?;
        let reply = match Tmessage::decode_body(kind, body) {
            Ok(request) => self
                .dispatch(request)
                .unwrap_or_else(|e| Rmessage::Lerror { ecode: e.0 }),
            Err(error) => Rmessage::Lerror {
                ecode: decode_errno(error).0,
            },
        };
        Ok(reply.encode(tag))
    }

    /// Clunks every fid (closing their files), as a new `Tversion` or the connection's end does.
    pub fn clunk_all(&mut self) {
        for (_, fid) in self.fids.drain() {
            if let Some(Open::File { handle, .. }) = fid.open {
                self.fs.close(handle);
            }
        }
    }

    /// One request: its reply or the error for `Rlerror`.
    pub fn dispatch(&mut self, request: Tmessage) -> Result<Rmessage, Errno> {
        if let Tmessage::Version { msize, version } = request {
            return Ok(self.version(msize, &version));
        }
        if !self.negotiated {
            return Err(Errno::EPROTO);
        }
        match request {
            Tmessage::Version { .. } => unreachable!("handled above"),
            Tmessage::Auth { .. } | Tmessage::Unsupported { .. } => Err(Errno::EOPNOTSUPP),
            Tmessage::Attach { fid, afid, aname, .. } => self.attach(fid, afid, &aname),
            Tmessage::Flush { .. } => Ok(Rmessage::Flush), // requests are answered in order
            Tmessage::Walk { fid, newfid, names } => self.walk(fid, newfid, &names),
            Tmessage::Lopen { fid, flags } => self.lopen(fid, OpenFlags(flags)),
            Tmessage::Lcreate {
                fid, name, flags, mode, ..
            } => self.lcreate(fid, &name, OpenFlags(flags), mode),
            Tmessage::Read { fid, offset, count } => self.read(fid, offset, count),
            Tmessage::Write { fid, offset, data } => self.write(fid, offset, &data),
            Tmessage::Clunk { fid } => {
                let fid = self.fids.remove(&fid).ok_or(Errno::EBADF)?;
                if let Some(Open::File { handle, .. }) = fid.open {
                    self.fs.close(handle);
                }
                Ok(Rmessage::Clunk)
            }
            Tmessage::Remove { fid } => self.remove(fid),
            Tmessage::Readdir { fid, offset, count } => self.readdir(fid, offset, count),
            Tmessage::Getattr { fid, .. } => self.getattr(fid),
            Tmessage::Setattr { fid, attr } => self.setattr(fid, &attr),
            Tmessage::Mkdir { dfid, name, mode, .. } => self.mkdir(dfid, &name, mode),
            Tmessage::Unlinkat { dirfid, name, flags } => self.unlinkat(dirfid, &name, flags),
            Tmessage::Renameat {
                olddirfid,
                oldname,
                newdirfid,
                newname,
            } => {
                let from = self.child(olddirfid, &oldname, name::check_lookup)?;
                let to = self.child(newdirfid, &newname, name::check_name)?;
                self.rename(olddirfid, newdirfid, &from, &to)?;
                Ok(Rmessage::Renameat)
            }
            Tmessage::Rename { fid, dfid, name } => {
                let from = self.fid(fid)?.path.clone();
                if from.is_root() {
                    return Err(Errno::EBUSY);
                }
                let to = self.child(dfid, &name, name::check_name)?;
                self.rename(fid, dfid, &from, &to)?;
                Ok(Rmessage::Rename)
            }
            Tmessage::Statfs { fid } => {
                let fid = self.fids.get(&fid).ok_or(Errno::EBADF)?;
                let s = self.fs.statfs(&fid.share, &fid.path)?;
                Ok(Rmessage::Statfs(Statfs {
                    kind: V9FS_MAGIC,
                    bsize: s.bsize,
                    blocks: s.blocks,
                    bfree: s.bfree,
                    bavail: s.bavail,
                    files: s.files,
                    ffree: s.ffree,
                    fsid: s.fsid,
                    namelen: name::MAX_NAME_BYTES as u32,
                }))
            }
            Tmessage::Fsync { fid, datasync } => {
                let fid = self.fids.get_mut(&fid).ok_or(Errno::EBADF)?;
                match &mut fid.open {
                    Some(Open::File { handle, .. }) => self.fs.fsync(handle, datasync != 0)?,
                    Some(Open::Directory { .. }) => {}
                    None => return Err(Errno::EBADF),
                }
                Ok(Rmessage::Fsync)
            }
            // Advisory locks are granted: Windows checks sharing itself, and Android's apps on
            // /sdcard/PC only need fcntl locks not to fail.
            Tmessage::Lock { fid, .. } => {
                self.fid(fid)?;
                Ok(Rmessage::Lock { status: LOCK_SUCCESS })
            }
            Tmessage::Getlock { fid, mut lock } => {
                self.fid(fid)?;
                lock.kind = lock_type::UNLCK;
                Ok(Rmessage::Getlock(lock))
            }
        }
    }

    fn fid(&self, fid: u32) -> Result<&Fid<F>, Errno> {
        self.fids.get(&fid).ok_or(Errno::EBADF)
    }

    /// The path of `name` in the directory of `dirfid`, the name checked with `check`.
    fn child(&self, dirfid: u32, name: &str, check: fn(&str) -> Result<(), Errno>) -> Result<RelPath, Errno> {
        let dir = self.fid(dirfid)?;
        directory(dir)?;
        check(name)?;
        dir.path.join(name)
    }

    fn version(&mut self, msize: u32, version: &str) -> Rmessage {
        self.clunk_all();
        self.negotiated = false;
        self.msize = self.config.max_msize;
        let msize = msize.min(self.config.max_msize);
        if msize < MIN_MSIZE || version != VERSION_9P2000_L {
            return Rmessage::Version {
                msize: msize.max(MIN_MSIZE),
                version: VERSION_UNKNOWN.to_owned(),
            };
        }
        self.negotiated = true;
        self.msize = msize;
        Rmessage::Version {
            msize,
            version: VERSION_9P2000_L.to_owned(),
        }
    }

    fn check_new_fid(&self, newfid: u32) -> Result<(), Errno> {
        if newfid == NOFID || self.fids.contains_key(&newfid) {
            return Err(Errno::EBADF);
        }
        if self.fids.len() >= self.config.max_fids {
            return Err(Errno::EMFILE);
        }
        Ok(())
    }

    fn attach(&mut self, fid: u32, afid: u32, aname: &str) -> Result<Rmessage, Errno> {
        self.check_new_fid(fid)?;
        if afid != NOFID {
            return Err(Errno::EBADF); // no authentication fids
        }
        let aname = Aname::parse(aname)?;
        let share = self.fs.attach(&aname.share)?;
        let root = RelPath::root();
        let attr = self.fs.getattr(&share, &root)?;
        if attr.kind != FileKind::Directory {
            return Err(Errno::ENOTDIR);
        }
        self.fids.insert(
            fid,
            Fid {
                share,
                share_name: aname.share,
                options: aname.options,
                path: root,
                kind: attr.kind,
                open: None,
            },
        );
        Ok(Rmessage::Attach { qid: qid_of(&attr) })
    }

    fn walk(&mut self, fid: u32, newfid: u32, names: &[String]) -> Result<Rmessage, Errno> {
        let source = self.fid(fid)?;
        not_open(source)?;
        if newfid != fid {
            self.check_new_fid(newfid)?;
        }
        let (share, share_name, options) = (source.share.clone(), source.share_name.clone(), source.options);
        let mut path = source.path.clone();
        let mut kind = source.kind;
        let mut qids = Vec::with_capacity(names.len());
        for (i, name) in names.iter().enumerate() {
            let step = (|| {
                if kind != FileKind::Directory {
                    return Err(Errno::ENOTDIR);
                }
                let next = match name.as_str() {
                    "." => path.clone(),
                    ".." => path.parent(), // the share's root is its own parent
                    _ => {
                        name::check_lookup(name)?;
                        path.join(name)?
                    }
                };
                let attr = self.fs.getattr(&share, &next)?;
                Ok((next, attr))
            })();
            match step {
                Ok((next, attr)) => {
                    qids.push(qid_of(&attr));
                    path = next;
                    kind = attr.kind;
                }
                Err(e) if i == 0 => return Err(e),
                Err(_) => break, // a partial walk: the qids so far, newfid untouched
            }
        }
        if qids.len() == names.len() {
            self.fids.insert(
                newfid,
                Fid {
                    share,
                    share_name,
                    options,
                    path,
                    kind,
                    open: None,
                },
            );
        }
        Ok(Rmessage::Walk { qids })
    }

    fn lopen(&mut self, fid: u32, flags: OpenFlags) -> Result<Rmessage, Errno> {
        let f = self.fids.get(&fid).ok_or(Errno::EBADF)?;
        not_open(f)?;
        let attr = self.fs.getattr(&f.share, &f.path)?;
        let open = match attr.kind {
            FileKind::Directory => {
                if flags.writable() {
                    return Err(Errno::EISDIR);
                }
                Open::Directory { listing: Vec::new() }
            }
            FileKind::File => {
                let flags = OpenFlags(flags.0 & !(OpenFlags::CREAT | OpenFlags::EXCL));
                let handle = self.fs.open(&f.share, &f.path, flags)?;
                Open::File { handle, flags }
            }
            // Never followed: a link could lead out of the share.
            FileKind::Symlink => return Err(Errno::ELOOP),
            FileKind::Other => return Err(Errno::EOPNOTSUPP),
        };
        let f = self.fids.get_mut(&fid).ok_or(Errno::EBADF)?;
        f.kind = attr.kind;
        f.open = Some(open);
        Ok(Rmessage::Lopen {
            qid: qid_of(&attr),
            iounit: 0,
        })
    }

    fn lcreate(&mut self, fid: u32, name: &str, flags: OpenFlags, mode: u32) -> Result<Rmessage, Errno> {
        let f = self.fids.get(&fid).ok_or(Errno::EBADF)?;
        not_open(f)?;
        directory(f)?;
        name::check_name(name)?;
        let path = f.path.join(name)?;
        let handle = self.fs.create(&f.share, &f.path, name, flags, mode & 0o7777)?;
        let attr = match self.fs.getattr(&f.share, &path) {
            Ok(attr) => attr,
            Err(e) => {
                self.fs.close(handle);
                return Err(e);
            }
        };
        let f = self.fids.get_mut(&fid).ok_or(Errno::EBADF)?;
        f.path = path;
        f.kind = attr.kind;
        f.open = Some(Open::File { handle, flags });
        Ok(Rmessage::Lcreate {
            qid: qid_of(&attr),
            iounit: 0,
        })
    }

    fn read(&mut self, fid: u32, offset: u64, count: u32) -> Result<Rmessage, Errno> {
        let limit = self.msize - READ_OVERHEAD;
        let f = self.fids.get_mut(&fid).ok_or(Errno::EBADF)?;
        match &mut f.open {
            Some(Open::File { handle, flags }) if flags.readable() => {
                let mut data = vec![0u8; count.min(limit) as usize];
                let n = self.fs.read(handle, offset, &mut data)?;
                data.truncate(n);
                Ok(Rmessage::Read { data })
            }
            Some(Open::Directory { .. }) => Err(Errno::EISDIR),
            _ => Err(Errno::EBADF),
        }
    }

    fn write(&mut self, fid: u32, offset: u64, data: &[u8]) -> Result<Rmessage, Errno> {
        let f = self.fids.get_mut(&fid).ok_or(Errno::EBADF)?;
        match &mut f.open {
            Some(Open::File { handle, flags }) if flags.writable() => {
                let n = self.fs.write(handle, offset, data)?.min(data.len());
                Ok(Rmessage::Write { count: n as u32 })
            }
            Some(Open::Directory { .. }) => Err(Errno::EISDIR),
            _ => Err(Errno::EBADF),
        }
    }

    fn remove(&mut self, fid: u32) -> Result<Rmessage, Errno> {
        // The fid goes whether or not the file does.
        let f = self.fids.remove(&fid).ok_or(Errno::EBADF)?;
        if let Some(Open::File { handle, .. }) = f.open {
            self.fs.close(handle);
        }
        if f.path.is_root() {
            return Err(Errno::EBUSY);
        }
        self.fs.remove(&f.share, &f.path, f.kind == FileKind::Directory)?;
        Ok(Rmessage::Remove)
    }

    fn listing(&mut self, share: &F::Share, path: &RelPath) -> Result<Vec<DirEntry>, Errno> {
        let own = self.fs.getattr(share, path)?;
        let parent = if path.is_root() {
            own.clone()
        } else {
            self.fs.getattr(share, &path.parent())?
        };
        let mut entries = vec![
            (".".to_owned(), qid_of(&own), own.kind),
            ("..".to_owned(), qid_of(&parent), parent.kind),
        ];
        for entry in self.fs.read_dir(share, path)? {
            // Names a walk would refuse are not listed either.
            if name::check_lookup(&entry.name).is_err() {
                continue;
            }
            let qid = Qid {
                kind: entry.kind.qid_type(),
                version: 0,
                path: entry.ino,
            };
            entries.push((entry.name, qid, entry.kind));
        }
        Ok(entries
            .into_iter()
            .enumerate()
            .map(|(i, (name, qid, kind))| DirEntry {
                qid,
                offset: i as u64 + 1,
                kind: kind.dirent_type(),
                name,
            })
            .collect())
    }

    fn readdir(&mut self, fid: u32, offset: u64, count: u32) -> Result<Rmessage, Errno> {
        let limit = (count.min(self.msize - READ_OVERHEAD)) as usize;
        let f = self.fids.get(&fid).ok_or(Errno::EBADF)?;
        let fresh = match &f.open {
            Some(Open::Directory { listing }) => offset == 0 || listing.is_empty(),
            Some(Open::File { .. }) => return Err(Errno::ENOTDIR),
            None => return Err(Errno::EBADF),
        };
        if fresh {
            let (share, path) = (f.share.clone(), f.path.clone());
            let entries = self.listing(&share, &path)?;
            if let Some(Fid {
                open: Some(Open::Directory { listing }),
                ..
            }) = self.fids.get_mut(&fid)
            {
                *listing = entries;
            }
        }
        let Some(Fid {
            open: Some(Open::Directory { listing }),
            ..
        }) = self.fids.get(&fid)
        else {
            return Err(Errno::EBADF);
        };
        let mut data = Vec::new();
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        for entry in listing.iter().skip(start) {
            if data.len() + entry.size() > limit {
                break;
            }
            entry.encode_into(&mut data);
        }
        Ok(Rmessage::Readdir { data })
    }

    fn getattr(&mut self, fid: u32) -> Result<Rmessage, Errno> {
        let f = self.fids.get(&fid).ok_or(Errno::EBADF)?;
        let a = self.fs.getattr(&f.share, &f.path)?;
        let time = |t: Time| (t.sec, t.nsec);
        let (atime_sec, atime_nsec) = time(a.atime);
        let (mtime_sec, mtime_nsec) = time(a.mtime);
        let (ctime_sec, ctime_nsec) = time(a.ctime);
        let (btime_sec, btime_nsec) = time(a.btime);
        Ok(Rmessage::Getattr(Getattr {
            valid: GETATTR_BASIC | GETATTR_BTIME,
            qid: qid_of(&a),
            mode: f.options.mode(a.kind, a.mode),
            uid: f.options.uid,
            gid: f.options.gid,
            nlink: a.nlink,
            rdev: 0,
            size: a.size,
            blksize: a.blksize,
            blocks: a.blocks,
            atime_sec,
            atime_nsec,
            mtime_sec,
            mtime_nsec,
            ctime_sec,
            ctime_nsec,
            btime_sec,
            btime_nsec,
            generation: 0,
            data_version: 0,
        }))
    }

    fn setattr(&mut self, fid: u32, request: &Setattr) -> Result<Rmessage, Errno> {
        let f = self.fids.get_mut(&fid).ok_or(Errno::EBADF)?;
        let v = request.valid;
        // Owner and group are the share's: changing them to anything else is not permitted.
        if (v & setattr::UID != 0 && request.uid != f.options.uid)
            || (v & setattr::GID != 0 && request.gid != f.options.gid)
        {
            return Err(Errno::EPERM);
        }
        let time = |set: u32, sec: u64, nsec: u64| {
            if v & set != 0 {
                SetTime::At(Time { sec, nsec })
            } else {
                SetTime::Now
            }
        };
        let set = SetAttr {
            mode: (v & setattr::MODE != 0).then_some(request.mode & 0o7777),
            size: (v & setattr::SIZE != 0).then_some(request.size),
            atime: (v & setattr::ATIME != 0).then(|| time(setattr::ATIME_SET, request.atime_sec, request.atime_nsec)),
            mtime: (v & setattr::MTIME != 0).then(|| time(setattr::MTIME_SET, request.mtime_sec, request.mtime_nsec)),
        };
        if set != SetAttr::default() {
            let file = match &mut f.open {
                Some(Open::File { handle, .. }) => Some(handle),
                _ => None,
            };
            self.fs.setattr(&f.share, &f.path, file, &set)?;
        }
        Ok(Rmessage::Setattr)
    }

    fn mkdir(&mut self, dfid: u32, name: &str, mode: u32) -> Result<Rmessage, Errno> {
        let path = self.child(dfid, name, name::check_name)?;
        let f = self.fid(dfid)?;
        let (share, dir) = (f.share.clone(), f.path.clone());
        self.fs.mkdir(&share, &dir, name, mode & 0o7777)?;
        let attr = self.fs.getattr(&share, &path)?;
        Ok(Rmessage::Mkdir { qid: qid_of(&attr) })
    }

    fn unlinkat(&mut self, dirfid: u32, name: &str, flags: u32) -> Result<Rmessage, Errno> {
        if flags & !AT_REMOVEDIR != 0 {
            return Err(Errno::EINVAL);
        }
        let path = self.child(dirfid, name, name::check_lookup)?;
        let share = self.fid(dirfid)?.share.clone();
        self.fs.remove(&share, &path, flags & AT_REMOVEDIR != 0)?;
        Ok(Rmessage::Unlinkat)
    }

    fn rename(&mut self, fid: u32, dirfid: u32, from: &RelPath, to: &RelPath) -> Result<(), Errno> {
        let share = self.fid(fid)?.share.clone();
        if self.fid(dirfid)?.share != share {
            return Err(Errno::EXDEV);
        }
        if from.is_root() {
            return Err(Errno::EBUSY);
        }
        self.fs.rename(&share, from, to)?;
        // Fids at or below the old path follow it.
        for f in self.fids.values_mut().filter(|f| f.share == share) {
            if let Some(path) = f.path.rebase(from, to) {
                f.path = path;
            }
        }
        Ok(())
    }
}

impl<F: FileSystem> Server<F> {
    /// The name of the share `fid` is in (for logs).
    pub fn share_name(&self, fid: u32) -> Option<&str> {
        self.fids.get(&fid).map(|f| f.share_name.as_str())
    }

    /// The path of `fid` below its share's root (for logs and tests).
    pub fn fid_path(&self, fid: u32) -> Option<&RelPath> {
        self.fids.get(&fid).map(|f| &f.path)
    }
}
