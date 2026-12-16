// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The 9P2000.L messages this server takes and gives (Linux `include/net/9p/9p.h`), encoded and
//! decoded with strict bounds. Every message is `size[4] type[1] tag[2]` and a body; all integers
//! are little-endian, strings are `u16` length and UTF-8.

use crate::wire::{DecodeError, Reader, Writer};

/// The tag of `Tversion`.
pub const NOTAG: u16 = 0xFFFF;
/// "No fid" (the `afid` of an attach without authentication).
pub const NOFID: u32 = 0xFFFF_FFFF;
/// At most this many names in one `Twalk` (and qids in its `Rwalk`).
pub const MAX_WELEM: usize = 16;
/// `size[4] type[1] tag[2]`.
pub const HEADER_SIZE: usize = 7;
/// What a `Rread` / `Rreaddir` adds to its data: header and `count[4]`.
pub const READ_OVERHEAD: u32 = 11;
/// What a `Twrite` adds to its data: header, `fid[4] offset[8] count[4]`.
pub const WRITE_OVERHEAD: u32 = 23;
/// The only protocol version served.
pub const VERSION_9P2000_L: &str = "9P2000.L";
/// The version answered to anything else.
pub const VERSION_UNKNOWN: &str = "unknown";

/// Message type numbers.
pub mod kind {
    #![allow(missing_docs)]
    pub const RLERROR: u8 = 7;
    pub const TSTATFS: u8 = 8;
    pub const RSTATFS: u8 = 9;
    pub const TLOPEN: u8 = 12;
    pub const RLOPEN: u8 = 13;
    pub const TLCREATE: u8 = 14;
    pub const RLCREATE: u8 = 15;
    pub const TSYMLINK: u8 = 16;
    pub const TMKNOD: u8 = 18;
    pub const TRENAME: u8 = 20;
    pub const RRENAME: u8 = 21;
    pub const TREADLINK: u8 = 22;
    pub const TGETATTR: u8 = 24;
    pub const RGETATTR: u8 = 25;
    pub const TSETATTR: u8 = 26;
    pub const RSETATTR: u8 = 27;
    pub const TXATTRWALK: u8 = 30;
    pub const TXATTRCREATE: u8 = 32;
    pub const TREADDIR: u8 = 40;
    pub const RREADDIR: u8 = 41;
    pub const TFSYNC: u8 = 50;
    pub const RFSYNC: u8 = 51;
    pub const TLOCK: u8 = 52;
    pub const RLOCK: u8 = 53;
    pub const TGETLOCK: u8 = 54;
    pub const RGETLOCK: u8 = 55;
    pub const TLINK: u8 = 70;
    pub const TMKDIR: u8 = 72;
    pub const RMKDIR: u8 = 73;
    pub const TRENAMEAT: u8 = 74;
    pub const RRENAMEAT: u8 = 75;
    pub const TUNLINKAT: u8 = 76;
    pub const RUNLINKAT: u8 = 77;
    pub const TVERSION: u8 = 100;
    pub const RVERSION: u8 = 101;
    pub const TAUTH: u8 = 102;
    pub const TATTACH: u8 = 104;
    pub const RATTACH: u8 = 105;
    pub const TFLUSH: u8 = 108;
    pub const RFLUSH: u8 = 109;
    pub const TWALK: u8 = 110;
    pub const RWALK: u8 = 111;
    pub const TOPEN: u8 = 112;
    pub const TCREATE: u8 = 114;
    pub const TREAD: u8 = 116;
    pub const RREAD: u8 = 117;
    pub const TWRITE: u8 = 118;
    pub const RWRITE: u8 = 119;
    pub const TCLUNK: u8 = 120;
    pub const RCLUNK: u8 = 121;
    pub const TREMOVE: u8 = 122;
    pub const RREMOVE: u8 = 123;
    pub const TSTAT: u8 = 124;
    pub const TWSTAT: u8 = 126;
}

/// `qid.type` bits.
pub mod qid_type {
    /// A directory.
    pub const DIR: u8 = 0x80;
    /// A symbolic link.
    pub const SYMLINK: u8 = 0x02;
    /// A plain file.
    pub const FILE: u8 = 0x00;
}

/// The server's identity of a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Qid {
    /// [`qid_type`] bits.
    pub kind: u8,
    /// Changes when the file does (0 when not tracked).
    pub version: u32,
    /// Unique per file in the share.
    pub path: u64,
}

/// Encoded size of a qid.
pub const QID_SIZE: usize = 13;

impl Qid {
    fn write(&self, w: &mut Writer) {
        w.u8(self.kind);
        w.u32(self.version);
        w.u64(self.path);
    }
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            kind: r.u8()?,
            version: r.u32()?,
            path: r.u64()?,
        })
    }
}

/// `Rgetattr`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Getattr {
    pub valid: u64,
    pub qid: Qid,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub nlink: u64,
    pub rdev: u64,
    pub size: u64,
    pub blksize: u64,
    pub blocks: u64,
    pub atime_sec: u64,
    pub atime_nsec: u64,
    pub mtime_sec: u64,
    pub mtime_nsec: u64,
    pub ctime_sec: u64,
    pub ctime_nsec: u64,
    pub btime_sec: u64,
    pub btime_nsec: u64,
    pub generation: u64,
    pub data_version: u64,
}

/// `Tsetattr`'s fields; `valid` holds [`setattr`] bits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Setattr {
    pub valid: u32,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub atime_sec: u64,
    pub atime_nsec: u64,
    pub mtime_sec: u64,
    pub mtime_nsec: u64,
}

/// `Tsetattr.valid` bits.
pub mod setattr {
    #![allow(missing_docs)]
    pub const MODE: u32 = 0x1;
    pub const UID: u32 = 0x2;
    pub const GID: u32 = 0x4;
    pub const SIZE: u32 = 0x8;
    pub const ATIME: u32 = 0x10;
    pub const MTIME: u32 = 0x20;
    pub const CTIME: u32 = 0x40;
    pub const ATIME_SET: u32 = 0x80;
    pub const MTIME_SET: u32 = 0x100;
}

/// `Rgetattr.valid`: the basic fields (mode .. blocks).
pub const GETATTR_BASIC: u64 = 0x7FF;
/// `Rgetattr.valid`: birth time.
pub const GETATTR_BTIME: u64 = 0x800;

/// `Rstatfs`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Statfs {
    pub kind: u32,
    pub bsize: u32,
    pub blocks: u64,
    pub bfree: u64,
    pub bavail: u64,
    pub files: u64,
    pub ffree: u64,
    pub fsid: u64,
    pub namelen: u32,
}

/// `Tlock`'s fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Lock {
    pub kind: u8,
    pub flags: u32,
    pub start: u64,
    pub length: u64,
    pub proc_id: u32,
    pub client_id: String,
}

/// `Tgetlock` and `Rgetlock`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(missing_docs)]
pub struct Getlock {
    pub kind: u8,
    pub start: u64,
    pub length: u64,
    pub proc_id: u32,
    pub client_id: String,
}

/// Lock types (`Tlock.type`, `Rgetlock.type`).
pub mod lock_type {
    #![allow(missing_docs)]
    pub const RDLCK: u8 = 0;
    pub const WRLCK: u8 = 1;
    pub const UNLCK: u8 = 2;
}

/// `Rlock.status`: granted.
pub const LOCK_SUCCESS: u8 = 0;

/// A request from the client.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Tmessage {
    Version {
        msize: u32,
        version: String,
    },
    Auth {
        afid: u32,
        uname: String,
        aname: String,
        n_uname: u32,
    },
    Attach {
        fid: u32,
        afid: u32,
        uname: String,
        aname: String,
        n_uname: u32,
    },
    Flush {
        oldtag: u16,
    },
    Walk {
        fid: u32,
        newfid: u32,
        names: Vec<String>,
    },
    Lopen {
        fid: u32,
        flags: u32,
    },
    Lcreate {
        fid: u32,
        name: String,
        flags: u32,
        mode: u32,
        gid: u32,
    },
    Read {
        fid: u32,
        offset: u64,
        count: u32,
    },
    Write {
        fid: u32,
        offset: u64,
        data: Vec<u8>,
    },
    Clunk {
        fid: u32,
    },
    Remove {
        fid: u32,
    },
    Readdir {
        fid: u32,
        offset: u64,
        count: u32,
    },
    Getattr {
        fid: u32,
        request_mask: u64,
    },
    Setattr {
        fid: u32,
        attr: Setattr,
    },
    Mkdir {
        dfid: u32,
        name: String,
        mode: u32,
        gid: u32,
    },
    Unlinkat {
        dirfid: u32,
        name: String,
        flags: u32,
    },
    Renameat {
        olddirfid: u32,
        oldname: String,
        newdirfid: u32,
        newname: String,
    },
    Rename {
        fid: u32,
        dfid: u32,
        name: String,
    },
    Statfs {
        fid: u32,
    },
    Fsync {
        fid: u32,
        datasync: u32,
    },
    Lock {
        fid: u32,
        lock: Lock,
    },
    Getlock {
        fid: u32,
        lock: Getlock,
    },
    /// Any other type (`Tsymlink`, `Tmknod`, `Tlink`, `Treadlink`, `Txattrwalk`,
    /// `Txattrcreate`, the 9P2000 `Topen`/`Tcreate`/`Tstat`/`Twstat`, unknown numbers): not
    /// served, its body is not decoded.
    Unsupported {
        kind: u8,
    },
}

/// A reply from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Rmessage {
    Lerror { ecode: u32 },
    Version { msize: u32, version: String },
    Attach { qid: Qid },
    Flush,
    Walk { qids: Vec<Qid> },
    Lopen { qid: Qid, iounit: u32 },
    Lcreate { qid: Qid, iounit: u32 },
    Read { data: Vec<u8> },
    Write { count: u32 },
    Clunk,
    Remove,
    Readdir { data: Vec<u8> },
    Getattr(Getattr),
    Setattr,
    Mkdir { qid: Qid },
    Unlinkat,
    Renameat,
    Rename,
    Statfs(Statfs),
    Fsync,
    Lock { status: u8 },
    Getlock(Getlock),
}

/// One entry of `Rreaddir`'s data: `qid[13] offset[8] type[1] name[s]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// The entry's qid.
    pub qid: Qid,
    /// The offset to ask for the entries after this one.
    pub offset: u64,
    /// `d_type` (`DT_DIR` 4, `DT_REG` 8, `DT_LNK` 10, `DT_UNKNOWN` 0).
    pub kind: u8,
    /// The entry's name.
    pub name: String,
}

impl DirEntry {
    /// Its encoded size.
    #[must_use]
    pub fn size(&self) -> usize {
        QID_SIZE + 8 + 1 + 2 + self.name.len()
    }

    /// Appends it to `out`.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        let mut w = Writer::new();
        self.qid.write(&mut w);
        w.u64(self.offset);
        w.u8(self.kind);
        w.string(&self.name);
        out.extend_from_slice(&w.into_inner());
    }

    /// The entries of a `Rreaddir`'s data.
    pub fn decode_all(data: &[u8]) -> Result<Vec<Self>, DecodeError> {
        let mut r = Reader::new(data);
        let mut entries = Vec::new();
        while r.remaining() > 0 {
            entries.push(Self {
                qid: Qid::read(&mut r)?,
                offset: r.u64()?,
                kind: r.u8()?,
                name: r.string()?,
            });
        }
        Ok(entries)
    }
}

/// A frame's `size`, `type`, `tag` and body. `frame` must be exactly one message.
pub fn decode_header(frame: &[u8]) -> Result<(u8, u16, &[u8]), DecodeError> {
    let mut r = Reader::new(frame);
    let size = r.u32()?;
    let kind = r.u8()?;
    let tag = r.u16()?;
    if frame.len() < HEADER_SIZE || usize::try_from(size).ok() != Some(frame.len()) {
        return Err(DecodeError::CountMismatch);
    }
    Ok((kind, tag, &frame[HEADER_SIZE..]))
}

fn frame(kind: u8, tag: u16, body: Writer) -> Vec<u8> {
    let body = body.into_inner();
    let size = (HEADER_SIZE + body.len()) as u32;
    let mut out = Vec::with_capacity(HEADER_SIZE + body.len());
    out.extend_from_slice(&size.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn counted(r: &mut Reader<'_>) -> Result<Vec<u8>, DecodeError> {
    let count = r.u32()? as usize;
    if r.remaining() < count {
        return Err(DecodeError::Truncated);
    }
    let data = r.bytes(count)?.to_vec();
    r.finish()?;
    Ok(data)
}

impl Tmessage {
    /// The message type number.
    #[must_use]
    pub fn kind(&self) -> u8 {
        use kind::*;
        match self {
            Self::Version { .. } => TVERSION,
            Self::Auth { .. } => TAUTH,
            Self::Attach { .. } => TATTACH,
            Self::Flush { .. } => TFLUSH,
            Self::Walk { .. } => TWALK,
            Self::Lopen { .. } => TLOPEN,
            Self::Lcreate { .. } => TLCREATE,
            Self::Read { .. } => TREAD,
            Self::Write { .. } => TWRITE,
            Self::Clunk { .. } => TCLUNK,
            Self::Remove { .. } => TREMOVE,
            Self::Readdir { .. } => TREADDIR,
            Self::Getattr { .. } => TGETATTR,
            Self::Setattr { .. } => TSETATTR,
            Self::Mkdir { .. } => TMKDIR,
            Self::Unlinkat { .. } => TUNLINKAT,
            Self::Renameat { .. } => TRENAMEAT,
            Self::Rename { .. } => TRENAME,
            Self::Statfs { .. } => TSTATFS,
            Self::Fsync { .. } => TFSYNC,
            Self::Lock { .. } => TLOCK,
            Self::Getlock { .. } => TGETLOCK,
            Self::Unsupported { kind } => *kind,
        }
    }

    /// The whole frame, with `tag`.
    #[must_use]
    pub fn encode(&self, tag: u16) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            Self::Version { msize, version } => {
                w.u32(*msize);
                w.string(version);
            }
            Self::Auth {
                afid,
                uname,
                aname,
                n_uname,
            } => {
                w.u32(*afid);
                w.string(uname);
                w.string(aname);
                w.u32(*n_uname);
            }
            Self::Attach {
                fid,
                afid,
                uname,
                aname,
                n_uname,
            } => {
                w.u32(*fid);
                w.u32(*afid);
                w.string(uname);
                w.string(aname);
                w.u32(*n_uname);
            }
            Self::Flush { oldtag } => w.u16(*oldtag),
            Self::Walk { fid, newfid, names } => {
                w.u32(*fid);
                w.u32(*newfid);
                w.u16(names.len() as u16);
                for name in names {
                    w.string(name);
                }
            }
            Self::Lopen { fid, flags } => {
                w.u32(*fid);
                w.u32(*flags);
            }
            Self::Lcreate {
                fid,
                name,
                flags,
                mode,
                gid,
            } => {
                w.u32(*fid);
                w.string(name);
                w.u32(*flags);
                w.u32(*mode);
                w.u32(*gid);
            }
            Self::Read { fid, offset, count } | Self::Readdir { fid, offset, count } => {
                w.u32(*fid);
                w.u64(*offset);
                w.u32(*count);
            }
            Self::Write { fid, offset, data } => {
                w.u32(*fid);
                w.u64(*offset);
                w.u32(data.len() as u32);
                w.bytes(data);
            }
            Self::Clunk { fid } | Self::Remove { fid } | Self::Statfs { fid } => w.u32(*fid),
            Self::Getattr { fid, request_mask } => {
                w.u32(*fid);
                w.u64(*request_mask);
            }
            Self::Setattr { fid, attr } => {
                w.u32(*fid);
                w.u32(attr.valid);
                w.u32(attr.mode);
                w.u32(attr.uid);
                w.u32(attr.gid);
                w.u64(attr.size);
                w.u64(attr.atime_sec);
                w.u64(attr.atime_nsec);
                w.u64(attr.mtime_sec);
                w.u64(attr.mtime_nsec);
            }
            Self::Mkdir { dfid, name, mode, gid } => {
                w.u32(*dfid);
                w.string(name);
                w.u32(*mode);
                w.u32(*gid);
            }
            Self::Unlinkat { dirfid, name, flags } => {
                w.u32(*dirfid);
                w.string(name);
                w.u32(*flags);
            }
            Self::Renameat {
                olddirfid,
                oldname,
                newdirfid,
                newname,
            } => {
                w.u32(*olddirfid);
                w.string(oldname);
                w.u32(*newdirfid);
                w.string(newname);
            }
            Self::Rename { fid, dfid, name } => {
                w.u32(*fid);
                w.u32(*dfid);
                w.string(name);
            }
            Self::Fsync { fid, datasync } => {
                w.u32(*fid);
                w.u32(*datasync);
            }
            Self::Lock { fid, lock } => {
                w.u32(*fid);
                w.u8(lock.kind);
                w.u32(lock.flags);
                w.u64(lock.start);
                w.u64(lock.length);
                w.u32(lock.proc_id);
                w.string(&lock.client_id);
            }
            Self::Getlock { fid, lock } => {
                w.u32(*fid);
                write_getlock(&mut w, lock);
            }
            Self::Unsupported { .. } => {}
        }
        frame(self.kind(), tag, w)
    }

    /// A whole frame: its tag and the request. Types this server does not serve decode as
    /// [`Tmessage::Unsupported`] without looking at their body.
    pub fn decode(frame: &[u8]) -> Result<(u16, Self), DecodeError> {
        let (kind, tag, body) = decode_header(frame)?;
        Ok((tag, Self::decode_body(kind, body)?))
    }

    /// The request of type `kind` in `body`.
    pub fn decode_body(kind: u8, body: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(body);
        let r = &mut r;
        let message = match kind {
            kind::TVERSION => Self::Version {
                msize: r.u32()?,
                version: r.string()?,
            },
            kind::TAUTH => Self::Auth {
                afid: r.u32()?,
                uname: r.string()?,
                aname: r.string()?,
                n_uname: r.u32()?,
            },
            kind::TATTACH => Self::Attach {
                fid: r.u32()?,
                afid: r.u32()?,
                uname: r.string()?,
                aname: r.string()?,
                n_uname: r.u32()?,
            },
            kind::TFLUSH => Self::Flush { oldtag: r.u16()? },
            kind::TWALK => {
                let fid = r.u32()?;
                let newfid = r.u32()?;
                let count = usize::from(r.u16()?);
                if count > MAX_WELEM {
                    return Err(DecodeError::TooManyWalkElements);
                }
                let mut names = Vec::with_capacity(count);
                for _ in 0..count {
                    names.push(r.string()?);
                }
                Self::Walk { fid, newfid, names }
            }
            kind::TLOPEN => Self::Lopen {
                fid: r.u32()?,
                flags: r.u32()?,
            },
            kind::TLCREATE => Self::Lcreate {
                fid: r.u32()?,
                name: r.string()?,
                flags: r.u32()?,
                mode: r.u32()?,
                gid: r.u32()?,
            },
            kind::TREAD => Self::Read {
                fid: r.u32()?,
                offset: r.u64()?,
                count: r.u32()?,
            },
            kind::TWRITE => {
                let fid = r.u32()?;
                let offset = r.u64()?;
                let data = counted(r)?;
                return Ok(Self::Write { fid, offset, data });
            }
            kind::TCLUNK => Self::Clunk { fid: r.u32()? },
            kind::TREMOVE => Self::Remove { fid: r.u32()? },
            kind::TREADDIR => Self::Readdir {
                fid: r.u32()?,
                offset: r.u64()?,
                count: r.u32()?,
            },
            kind::TGETATTR => Self::Getattr {
                fid: r.u32()?,
                request_mask: r.u64()?,
            },
            kind::TSETATTR => Self::Setattr {
                fid: r.u32()?,
                attr: Setattr {
                    valid: r.u32()?,
                    mode: r.u32()?,
                    uid: r.u32()?,
                    gid: r.u32()?,
                    size: r.u64()?,
                    atime_sec: r.u64()?,
                    atime_nsec: r.u64()?,
                    mtime_sec: r.u64()?,
                    mtime_nsec: r.u64()?,
                },
            },
            kind::TMKDIR => Self::Mkdir {
                dfid: r.u32()?,
                name: r.string()?,
                mode: r.u32()?,
                gid: r.u32()?,
            },
            kind::TUNLINKAT => Self::Unlinkat {
                dirfid: r.u32()?,
                name: r.string()?,
                flags: r.u32()?,
            },
            kind::TRENAMEAT => Self::Renameat {
                olddirfid: r.u32()?,
                oldname: r.string()?,
                newdirfid: r.u32()?,
                newname: r.string()?,
            },
            kind::TRENAME => Self::Rename {
                fid: r.u32()?,
                dfid: r.u32()?,
                name: r.string()?,
            },
            kind::TSTATFS => Self::Statfs { fid: r.u32()? },
            kind::TFSYNC => Self::Fsync {
                fid: r.u32()?,
                datasync: r.u32()?,
            },
            kind::TLOCK => Self::Lock {
                fid: r.u32()?,
                lock: Lock {
                    kind: r.u8()?,
                    flags: r.u32()?,
                    start: r.u64()?,
                    length: r.u64()?,
                    proc_id: r.u32()?,
                    client_id: r.string()?,
                },
            },
            kind::TGETLOCK => Self::Getlock {
                fid: r.u32()?,
                lock: read_getlock(r)?,
            },
            other => return Ok(Self::Unsupported { kind: other }),
        };
        r.finish()?;
        Ok(message)
    }
}

fn write_getlock(w: &mut Writer, lock: &Getlock) {
    w.u8(lock.kind);
    w.u64(lock.start);
    w.u64(lock.length);
    w.u32(lock.proc_id);
    w.string(&lock.client_id);
}

fn read_getlock(r: &mut Reader<'_>) -> Result<Getlock, DecodeError> {
    Ok(Getlock {
        kind: r.u8()?,
        start: r.u64()?,
        length: r.u64()?,
        proc_id: r.u32()?,
        client_id: r.string()?,
    })
}

impl Rmessage {
    /// The message type number.
    #[must_use]
    pub fn kind(&self) -> u8 {
        use kind::*;
        match self {
            Self::Lerror { .. } => RLERROR,
            Self::Version { .. } => RVERSION,
            Self::Attach { .. } => RATTACH,
            Self::Flush => RFLUSH,
            Self::Walk { .. } => RWALK,
            Self::Lopen { .. } => RLOPEN,
            Self::Lcreate { .. } => RLCREATE,
            Self::Read { .. } => RREAD,
            Self::Write { .. } => RWRITE,
            Self::Clunk => RCLUNK,
            Self::Remove => RREMOVE,
            Self::Readdir { .. } => RREADDIR,
            Self::Getattr(_) => RGETATTR,
            Self::Setattr => RSETATTR,
            Self::Mkdir { .. } => RMKDIR,
            Self::Unlinkat => RUNLINKAT,
            Self::Renameat => RRENAMEAT,
            Self::Rename => RRENAME,
            Self::Statfs(_) => RSTATFS,
            Self::Fsync => RFSYNC,
            Self::Lock { .. } => RLOCK,
            Self::Getlock(_) => RGETLOCK,
        }
    }

    /// The whole frame, with `tag`.
    #[must_use]
    pub fn encode(&self, tag: u16) -> Vec<u8> {
        let mut w = Writer::new();
        match self {
            Self::Lerror { ecode } => w.u32(*ecode),
            Self::Version { msize, version } => {
                w.u32(*msize);
                w.string(version);
            }
            Self::Attach { qid } | Self::Mkdir { qid } => qid.write(&mut w),
            Self::Walk { qids } => {
                w.u16(qids.len() as u16);
                for qid in qids {
                    qid.write(&mut w);
                }
            }
            Self::Lopen { qid, iounit } | Self::Lcreate { qid, iounit } => {
                qid.write(&mut w);
                w.u32(*iounit);
            }
            Self::Read { data } | Self::Readdir { data } => {
                w.u32(data.len() as u32);
                w.bytes(data);
            }
            Self::Write { count } => w.u32(*count),
            Self::Getattr(a) => {
                w.u64(a.valid);
                a.qid.write(&mut w);
                w.u32(a.mode);
                w.u32(a.uid);
                w.u32(a.gid);
                for v in [
                    a.nlink,
                    a.rdev,
                    a.size,
                    a.blksize,
                    a.blocks,
                    a.atime_sec,
                    a.atime_nsec,
                    a.mtime_sec,
                    a.mtime_nsec,
                    a.ctime_sec,
                    a.ctime_nsec,
                    a.btime_sec,
                    a.btime_nsec,
                    a.generation,
                    a.data_version,
                ] {
                    w.u64(v);
                }
            }
            Self::Statfs(s) => {
                w.u32(s.kind);
                w.u32(s.bsize);
                for v in [s.blocks, s.bfree, s.bavail, s.files, s.ffree, s.fsid] {
                    w.u64(v);
                }
                w.u32(s.namelen);
            }
            Self::Lock { status } => w.u8(*status),
            Self::Getlock(lock) => write_getlock(&mut w, lock),
            Self::Flush
            | Self::Clunk
            | Self::Remove
            | Self::Setattr
            | Self::Unlinkat
            | Self::Renameat
            | Self::Rename
            | Self::Fsync => {}
        }
        frame(self.kind(), tag, w)
    }

    /// A whole frame: its tag and the reply.
    pub fn decode(frame: &[u8]) -> Result<(u16, Self), DecodeError> {
        let (kind, tag, body) = decode_header(frame)?;
        let mut r = Reader::new(body);
        let r = &mut r;
        let message = match kind {
            kind::RLERROR => Self::Lerror { ecode: r.u32()? },
            kind::RVERSION => Self::Version {
                msize: r.u32()?,
                version: r.string()?,
            },
            kind::RATTACH => Self::Attach { qid: Qid::read(r)? },
            kind::RFLUSH => Self::Flush,
            kind::RWALK => {
                let count = usize::from(r.u16()?);
                if count > MAX_WELEM {
                    return Err(DecodeError::TooManyWalkElements);
                }
                let mut qids = Vec::with_capacity(count);
                for _ in 0..count {
                    qids.push(Qid::read(r)?);
                }
                Self::Walk { qids }
            }
            kind::RLOPEN => Self::Lopen {
                qid: Qid::read(r)?,
                iounit: r.u32()?,
            },
            kind::RLCREATE => Self::Lcreate {
                qid: Qid::read(r)?,
                iounit: r.u32()?,
            },
            kind::RREAD => return Ok((tag, Self::Read { data: counted(r)? })),
            kind::RREADDIR => return Ok((tag, Self::Readdir { data: counted(r)? })),
            kind::RWRITE => Self::Write { count: r.u32()? },
            kind::RCLUNK => Self::Clunk,
            kind::RREMOVE => Self::Remove,
            kind::RGETATTR => Self::Getattr(Getattr {
                valid: r.u64()?,
                qid: Qid::read(r)?,
                mode: r.u32()?,
                uid: r.u32()?,
                gid: r.u32()?,
                nlink: r.u64()?,
                rdev: r.u64()?,
                size: r.u64()?,
                blksize: r.u64()?,
                blocks: r.u64()?,
                atime_sec: r.u64()?,
                atime_nsec: r.u64()?,
                mtime_sec: r.u64()?,
                mtime_nsec: r.u64()?,
                ctime_sec: r.u64()?,
                ctime_nsec: r.u64()?,
                btime_sec: r.u64()?,
                btime_nsec: r.u64()?,
                generation: r.u64()?,
                data_version: r.u64()?,
            }),
            kind::RSETATTR => Self::Setattr,
            kind::RMKDIR => Self::Mkdir { qid: Qid::read(r)? },
            kind::RUNLINKAT => Self::Unlinkat,
            kind::RRENAMEAT => Self::Renameat,
            kind::RRENAME => Self::Rename,
            kind::RSTATFS => Self::Statfs(Statfs {
                kind: r.u32()?,
                bsize: r.u32()?,
                blocks: r.u64()?,
                bfree: r.u64()?,
                bavail: r.u64()?,
                files: r.u64()?,
                ffree: r.u64()?,
                fsid: r.u64()?,
                namelen: r.u32()?,
            }),
            kind::RFSYNC => Self::Fsync,
            kind::RLOCK => Self::Lock { status: r.u8()? },
            kind::RGETLOCK => Self::Getlock(read_getlock(r)?),
            other => return Err(DecodeError::UnknownType(other)),
        };
        r.finish()?;
        Ok((tag, message))
    }
}
