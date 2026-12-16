// WSA-Next © 2026 Marek Wesołowski - wesmar
//! 9P2000.L: codec round trips, msize negotiation, walks, fids, I/O, directory operations, path
//! traversal attempts, truncated and oversized messages.

use wsa_9p::fs::{FileKind, OpenFlags};
use wsa_9p::message::{
    DirEntry, Getattr, Getlock, Lock, MAX_WELEM, NOFID, NOTAG, Qid, Setattr, Statfs, kind, qid_type, setattr,
};
use wsa_9p::server::{AT_REMOVEDIR, Config, DEFAULT_MAX_MSIZE, FrameError, MIN_MSIZE};
use wsa_9p::wire::DecodeError;
use wsa_9p::{Errno, MemFs, RelPath, Rmessage, Server, Tmessage};

const ANAME: &str = "wsa1;uid=1023;gid=1023;dmask=007;fmask=117";
const ROOT: u32 = 1;

struct Client {
    server: Server<MemFs>,
    tag: u16,
}

impl Client {
    fn new(fs: MemFs) -> Self {
        Self::with_config(fs, Config::default())
    }

    fn with_config(fs: MemFs, config: Config) -> Self {
        Self {
            server: Server::with_config(fs, config),
            tag: 0,
        }
    }

    fn call(&mut self, request: Tmessage) -> Rmessage {
        self.tag = self.tag.wrapping_add(1) % NOTAG;
        let reply = self.server.handle(&request.encode(self.tag)).expect("a reply");
        let (tag, reply) = Rmessage::decode(&reply).expect("a valid reply");
        assert_eq!(tag, self.tag);
        reply
    }

    fn ok(&mut self, request: Tmessage) -> Rmessage {
        let reply = self.call(request.clone());
        assert!(!matches!(reply, Rmessage::Lerror { .. }), "{request:?} -> {reply:?}");
        reply
    }

    fn err(&mut self, request: Tmessage) -> Errno {
        match self.call(request.clone()) {
            Rmessage::Lerror { ecode } => Errno(ecode),
            other => panic!("{request:?} -> {other:?}, expected an error"),
        }
    }

    fn version(&mut self, msize: u32) -> Rmessage {
        self.call(Tmessage::Version {
            msize,
            version: "9P2000.L".into(),
        })
    }

    fn attach(&mut self, fid: u32) -> Qid {
        let reply = self.ok(Tmessage::Attach {
            fid,
            afid: NOFID,
            uname: String::new(),
            aname: ANAME.into(),
            n_uname: 1023,
        });
        let Rmessage::Attach { qid } = reply else { panic!() };
        qid
    }

    fn walk(&mut self, fid: u32, newfid: u32, names: &[&str]) -> Rmessage {
        self.call(Tmessage::Walk {
            fid,
            newfid,
            names: names.iter().map(|n| (*n).to_owned()).collect(),
        })
    }

    fn walk_ok(&mut self, fid: u32, newfid: u32, names: &[&str]) -> Vec<Qid> {
        match self.walk(fid, newfid, names) {
            Rmessage::Walk { qids } => {
                assert_eq!(qids.len(), names.len(), "{names:?}");
                qids
            }
            other => panic!("walk {names:?} -> {other:?}"),
        }
    }

    fn walk_err(&mut self, fid: u32, newfid: u32, names: &[&str]) -> Errno {
        match self.walk(fid, newfid, names) {
            Rmessage::Lerror { ecode } => Errno(ecode),
            other => panic!("walk {names:?} -> {other:?}"),
        }
    }

    fn open(&mut self, fid: u32, flags: u32) -> Qid {
        let Rmessage::Lopen { qid, iounit } = self.ok(Tmessage::Lopen { fid, flags }) else {
            panic!()
        };
        assert_eq!(iounit, 0);
        qid
    }

    fn read(&mut self, fid: u32, offset: u64, count: u32) -> Vec<u8> {
        let Rmessage::Read { data } = self.ok(Tmessage::Read { fid, offset, count }) else {
            panic!()
        };
        data
    }

    fn readdir(&mut self, fid: u32, offset: u64, count: u32) -> Vec<DirEntry> {
        let Rmessage::Readdir { data } = self.ok(Tmessage::Readdir { fid, offset, count }) else {
            panic!()
        };
        DirEntry::decode_all(&data).unwrap()
    }

    fn names(&mut self, fid: u32) -> Vec<String> {
        self.readdir(fid, 0, 8192).into_iter().map(|e| e.name).collect()
    }

    fn getattr(&mut self, fid: u32) -> Getattr {
        let Rmessage::Getattr(a) = self.ok(Tmessage::Getattr {
            fid,
            request_mask: 0x3FFF,
        }) else {
            panic!()
        };
        a
    }

    fn clunk(&mut self, fid: u32) {
        self.ok(Tmessage::Clunk { fid });
    }

    fn fs(&self) -> &MemFs {
        self.server.fs()
    }
}

fn sample() -> MemFs {
    let mut fs = MemFs::new();
    fs.add_share("wsa1");
    fs.put_file("wsa1", "hello.txt", b"Hello, Android!");
    fs.put_file("wsa1", "docs/a/b.txt", b"deep");
    fs.mkdir_all("wsa1", "empty");
    fs.add_share("wsa2");
    fs.put_file("wsa2", "other.txt", b"second share");
    fs
}

/// A client after Tversion and Tattach of fid ROOT.
fn mounted() -> Client {
    let mut c = Client::new(sample());
    c.version(DEFAULT_MAX_MSIZE);
    c.attach(ROOT);
    c
}

fn s(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

// ---- Codec ----

#[test]
fn t_messages_round_trip() {
    let lock = Lock {
        kind: 1,
        flags: 1,
        start: 10,
        length: 20,
        proc_id: 77,
        client_id: "android".into(),
    };
    let getlock = Getlock {
        kind: 0,
        start: 5,
        length: 0,
        proc_id: 9,
        client_id: "x".into(),
    };
    let attr = Setattr {
        valid: 0x1FF,
        mode: 0o644,
        uid: 1,
        gid: 2,
        size: 3,
        atime_sec: 4,
        atime_nsec: 5,
        mtime_sec: 6,
        mtime_nsec: 7,
    };
    let all = vec![
        Tmessage::Version {
            msize: 262_144,
            version: "9P2000.L".into(),
        },
        Tmessage::Auth {
            afid: 5,
            uname: "u".into(),
            aname: "a".into(),
            n_uname: 1,
        },
        Tmessage::Attach {
            fid: 1,
            afid: NOFID,
            uname: "u".into(),
            aname: ANAME.into(),
            n_uname: 1023,
        },
        Tmessage::Flush { oldtag: 7 },
        Tmessage::Walk {
            fid: 1,
            newfid: 2,
            names: s(&["a", "ñandú", ".."]),
        },
        Tmessage::Walk {
            fid: 1,
            newfid: 2,
            names: vec!["x".into(); MAX_WELEM],
        },
        Tmessage::Lopen { fid: 2, flags: 0o2 },
        Tmessage::Lcreate {
            fid: 2,
            name: "n".into(),
            flags: 0o101,
            mode: 0o644,
            gid: 1023,
        },
        Tmessage::Read {
            fid: 2,
            offset: u64::MAX,
            count: 4096,
        },
        Tmessage::Write {
            fid: 2,
            offset: 9,
            data: b"payload".to_vec(),
        },
        Tmessage::Write {
            fid: 2,
            offset: 0,
            data: Vec::new(),
        },
        Tmessage::Clunk { fid: 2 },
        Tmessage::Remove { fid: 2 },
        Tmessage::Readdir {
            fid: 2,
            offset: 3,
            count: 100,
        },
        Tmessage::Getattr {
            fid: 2,
            request_mask: 0x7FF,
        },
        Tmessage::Setattr { fid: 2, attr },
        Tmessage::Mkdir {
            dfid: 1,
            name: "d".into(),
            mode: 0o755,
            gid: 0,
        },
        Tmessage::Unlinkat {
            dirfid: 1,
            name: "d".into(),
            flags: AT_REMOVEDIR,
        },
        Tmessage::Renameat {
            olddirfid: 1,
            oldname: "a".into(),
            newdirfid: 3,
            newname: "b".into(),
        },
        Tmessage::Rename {
            fid: 2,
            dfid: 1,
            name: "c".into(),
        },
        Tmessage::Statfs { fid: 1 },
        Tmessage::Fsync { fid: 2, datasync: 1 },
        Tmessage::Lock { fid: 2, lock },
        Tmessage::Getlock { fid: 2, lock: getlock },
        Tmessage::Unsupported { kind: kind::TSYMLINK },
    ];
    for message in all {
        let frame = message.encode(0x1234);
        assert_eq!(u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize, frame.len());
        assert_eq!(frame[4], message.kind());
        assert_eq!(Tmessage::decode(&frame), Ok((0x1234, message.clone())), "{message:?}");
    }
}

#[test]
fn r_messages_round_trip() {
    let qid = Qid {
        kind: qid_type::DIR,
        version: 3,
        path: 0xDEAD_BEEF_0000_0001,
    };
    let getattr = Getattr {
        valid: 0xFFF,
        qid,
        mode: 0o40770,
        uid: 1023,
        gid: 1023,
        nlink: 2,
        size: 4096,
        generation: 9,
        ..Getattr::default()
    };
    let statfs = Statfs {
        kind: 0x0102_1997,
        bsize: 4096,
        blocks: 1,
        bfree: 2,
        bavail: 3,
        files: 4,
        ffree: 5,
        fsid: 6,
        namelen: 255,
    };
    let entry = DirEntry {
        qid,
        offset: 1,
        kind: 4,
        name: "dir".into(),
    };
    let mut entries = Vec::new();
    entry.encode_into(&mut entries);
    let all = vec![
        Rmessage::Lerror { ecode: 2 },
        Rmessage::Version {
            msize: 8192,
            version: "9P2000.L".into(),
        },
        Rmessage::Attach { qid },
        Rmessage::Flush,
        Rmessage::Walk {
            qids: vec![qid; MAX_WELEM],
        },
        Rmessage::Walk { qids: Vec::new() },
        Rmessage::Lopen { qid, iounit: 0 },
        Rmessage::Lcreate { qid, iounit: 4096 },
        Rmessage::Read { data: b"abc".to_vec() },
        Rmessage::Write { count: 3 },
        Rmessage::Clunk,
        Rmessage::Remove,
        Rmessage::Readdir { data: entries.clone() },
        Rmessage::Getattr(getattr),
        Rmessage::Setattr,
        Rmessage::Mkdir { qid },
        Rmessage::Unlinkat,
        Rmessage::Renameat,
        Rmessage::Rename,
        Rmessage::Statfs(statfs),
        Rmessage::Fsync,
        Rmessage::Lock { status: 0 },
        Rmessage::Getlock(Getlock {
            kind: 2,
            start: 1,
            length: 2,
            proc_id: 3,
            client_id: "c".into(),
        }),
    ];
    for message in all {
        let frame = message.encode(9);
        assert_eq!(Rmessage::decode(&frame), Ok((9, message.clone())), "{message:?}");
    }
    assert_eq!(DirEntry::decode_all(&entries), Ok(vec![entry]));
    assert_eq!(Rmessage::Getattr(Getattr::default()).encode(0).len(), 7 + 153);
}

fn with_size(mut frame: Vec<u8>) -> Vec<u8> {
    let size = frame.len() as u32;
    frame[..4].copy_from_slice(&size.to_le_bytes());
    frame
}

#[test]
fn decode_errors() {
    let attach = Tmessage::Attach {
        fid: 1,
        afid: NOFID,
        uname: "u".into(),
        aname: "a".into(),
        n_uname: 0,
    }
    .encode(1);
    // Cut short (with the size fixed up) and with bytes after the last field.
    assert_eq!(
        Tmessage::decode(&with_size(attach[..attach.len() - 2].to_vec())),
        Err(DecodeError::Truncated)
    );
    let mut long = attach.clone();
    long.push(0);
    assert_eq!(Tmessage::decode(&with_size(long)), Err(DecodeError::TrailingBytes));
    // A size that is not the frame's length.
    assert_eq!(
        Tmessage::decode(&attach[..attach.len() - 1]),
        Err(DecodeError::CountMismatch)
    );
    assert_eq!(Tmessage::decode(&[7, 0, 0]), Err(DecodeError::Truncated));
    // A string that is not UTF-8.
    let mut bad = Tmessage::Mkdir {
        dfid: 1,
        name: "ab".into(),
        mode: 0,
        gid: 0,
    }
    .encode(1);
    bad[13] = 0xFF;
    assert_eq!(Tmessage::decode(&bad), Err(DecodeError::InvalidUtf8));
    // 17 walk names, and a count that promises more names than there are.
    let walk = Tmessage::Walk {
        fid: 1,
        newfid: 2,
        names: vec!["x".into(); MAX_WELEM + 1],
    }
    .encode(1);
    assert_eq!(Tmessage::decode(&walk), Err(DecodeError::TooManyWalkElements));
    let mut short = Tmessage::Walk {
        fid: 1,
        newfid: 2,
        names: s(&["a"]),
    }
    .encode(1);
    short[15] = 2;
    assert_eq!(Tmessage::decode(&short), Err(DecodeError::Truncated));
    // Twrite whose count disagrees with its data.
    let mut write = Tmessage::Write {
        fid: 1,
        offset: 0,
        data: b"abcd".to_vec(),
    }
    .encode(1);
    write[19] = 5;
    assert_eq!(Tmessage::decode(&write), Err(DecodeError::Truncated));
    write[19] = 3;
    assert_eq!(Tmessage::decode(&write), Err(DecodeError::TrailingBytes));
    // Unknown types: requests are "unsupported", replies an error.
    assert_eq!(
        Tmessage::decode(&with_size(vec![0, 0, 0, 0, 250, 1, 0, 9, 9])),
        Ok((1, Tmessage::Unsupported { kind: 250 }))
    );
    assert_eq!(
        Rmessage::decode(&with_size(vec![0, 0, 0, 0, 250, 1, 0])),
        Err(DecodeError::UnknownType(250))
    );
    let mut rwalk = Rmessage::Walk { qids: Vec::new() }.encode(1);
    rwalk[7] = 17;
    assert_eq!(Rmessage::decode(&rwalk), Err(DecodeError::TooManyWalkElements));
}

// ---- Version, framing ----

#[test]
fn msize_negotiation() {
    let mut c = Client::new(sample());
    assert_eq!(
        c.version(8192),
        Rmessage::Version {
            msize: 8192,
            version: "9P2000.L".into()
        }
    );
    assert_eq!(c.server.msize(), 8192);
    assert_eq!(
        c.version(1 << 24),
        Rmessage::Version {
            msize: DEFAULT_MAX_MSIZE,
            version: "9P2000.L".into()
        }
    );
    assert_eq!(
        c.version(MIN_MSIZE),
        Rmessage::Version {
            msize: MIN_MSIZE,
            version: "9P2000.L".into()
        }
    );
    // Too small, or another protocol: "unknown", and nothing else is served.
    assert_eq!(
        c.version(1000),
        Rmessage::Version {
            msize: MIN_MSIZE,
            version: "unknown".into()
        }
    );
    assert_eq!(c.err(Tmessage::Statfs { fid: 1 }), Errno::EPROTO);
    let reply = c.call(Tmessage::Version {
        msize: 8192,
        version: "9P2000.u".into(),
    });
    assert_eq!(
        reply,
        Rmessage::Version {
            msize: 8192,
            version: "unknown".into()
        }
    );
    let reply = c.call(Tmessage::Version {
        msize: 8192,
        version: "9P2000".into(),
    });
    assert_eq!(
        reply,
        Rmessage::Version {
            msize: 8192,
            version: "unknown".into()
        }
    );
    assert_eq!(
        c.err(Tmessage::Attach {
            fid: 1,
            afid: NOFID,
            uname: String::new(),
            aname: ANAME.into(),
            n_uname: 0
        }),
        Errno::EPROTO
    );
    // A configured maximum below the minimum is raised to it.
    let small = Server::with_config(
        MemFs::new(),
        Config {
            max_msize: 10,
            max_fids: 1,
        },
    );
    assert_eq!(small.msize(), MIN_MSIZE);
}

#[test]
fn requests_before_version_are_refused() {
    let mut c = Client::new(sample());
    assert_eq!(
        c.err(Tmessage::Attach {
            fid: 1,
            afid: NOFID,
            uname: String::new(),
            aname: ANAME.into(),
            n_uname: 0
        }),
        Errno::EPROTO
    );
    assert_eq!(c.err(Tmessage::Clunk { fid: 1 }), Errno::EPROTO);
}

#[test]
fn a_new_version_clunks_every_fid() {
    let mut c = mounted();
    c.walk_ok(ROOT, 2, &["hello.txt"]);
    c.open(2, OpenFlags::RDONLY);
    assert_eq!(c.fs().open_files(), 1);
    assert_eq!(c.server.fid_count(), 2);
    c.version(DEFAULT_MAX_MSIZE);
    assert_eq!(c.server.fid_count(), 0);
    assert_eq!(c.fs().open_files(), 0);
    assert_eq!(c.err(Tmessage::Clunk { fid: ROOT }), Errno::EBADF);
}

#[test]
fn framing() {
    let mut server = Server::new(sample());
    assert_eq!(server.frame_len(&[]), Ok(None));
    assert_eq!(server.frame_len(&[20, 0, 0]), Ok(None));
    assert_eq!(server.frame_len(&[20, 0, 0, 0, 1]), Ok(None));
    assert_eq!(server.frame_len(&[6, 0, 0, 0]), Err(FrameError::TooShort(6)));
    assert_eq!(server.frame_len(&[0, 0, 0, 0]), Err(FrameError::TooShort(0)));
    let too_big = (DEFAULT_MAX_MSIZE + 1).to_le_bytes();
    assert_eq!(
        server.frame_len(&too_big),
        Err(FrameError::TooLarge {
            size: DEFAULT_MAX_MSIZE + 1,
            max: DEFAULT_MAX_MSIZE
        })
    );
    assert_eq!(
        server.frame_len(&u32::MAX.to_le_bytes()),
        Err(FrameError::TooLarge {
            size: u32::MAX,
            max: DEFAULT_MAX_MSIZE
        })
    );

    // Several messages and the start of another in one buffer.
    let mut input = Tmessage::Version {
        msize: 8192,
        version: "9P2000.L".into(),
    }
    .encode(NOTAG);
    input.extend(
        Tmessage::Attach {
            fid: 1,
            afid: NOFID,
            uname: String::new(),
            aname: ANAME.into(),
            n_uname: 0,
        }
        .encode(1),
    );
    let clunk = Tmessage::Clunk { fid: 1 }.encode(2);
    input.extend_from_slice(&clunk[..5]);
    let replies = server.receive(&mut input).unwrap();
    assert_eq!(replies.len(), 2);
    assert_eq!(
        Rmessage::decode(&replies[0]).unwrap(),
        (
            NOTAG,
            Rmessage::Version {
                msize: 8192,
                version: "9P2000.L".into()
            }
        )
    );
    assert!(matches!(
        Rmessage::decode(&replies[1]).unwrap(),
        (1, Rmessage::Attach { .. })
    ));
    assert_eq!(input, clunk[..5]);
    input.extend_from_slice(&clunk[5..]);
    let replies = server.receive(&mut input).unwrap();
    assert_eq!(Rmessage::decode(&replies[0]).unwrap(), (2, Rmessage::Clunk));
    assert!(input.is_empty());

    // After negotiation the limit is the agreed msize.
    let write = Tmessage::Write {
        fid: 1,
        offset: 0,
        data: vec![0; 8192],
    }
    .encode(3);
    let mut big = write.clone();
    assert_eq!(
        server.receive(&mut big),
        Err(FrameError::TooLarge {
            size: write.len() as u32,
            max: 8192
        })
    );
    assert_eq!(
        server.handle(&write),
        Err(FrameError::TooLarge {
            size: write.len() as u32,
            max: 8192
        })
    );
    // A frame whose size is not its length.
    let mut wrong = Tmessage::Clunk { fid: 1 }.encode(4);
    wrong.push(0);
    assert_eq!(server.handle(&wrong), Err(FrameError::Malformed));
    assert_eq!(server.handle(&wrong[..6]), Err(FrameError::Malformed));
}

#[test]
fn malformed_bodies_get_errors_with_their_tag() {
    let mut c = mounted();
    let attach = Tmessage::Getattr {
        fid: ROOT,
        request_mask: 0,
    }
    .encode(77);
    let reply = c
        .server
        .handle(&with_size(attach[..attach.len() - 3].to_vec()))
        .unwrap();
    assert_eq!(
        Rmessage::decode(&reply).unwrap(),
        (77, Rmessage::Lerror { ecode: Errno::EPROTO.0 })
    );
    let walk = Tmessage::Walk {
        fid: ROOT,
        newfid: 2,
        names: vec!["x".into(); MAX_WELEM + 1],
    }
    .encode(78);
    let reply = c.server.handle(&walk).unwrap();
    assert_eq!(
        Rmessage::decode(&reply).unwrap(),
        (78, Rmessage::Lerror { ecode: Errno::EINVAL.0 })
    );
    let mut bad = Tmessage::Mkdir {
        dfid: ROOT,
        name: "ab".into(),
        mode: 0,
        gid: 0,
    }
    .encode(79);
    bad[13] = 0xC0;
    let reply = c.server.handle(&bad).unwrap();
    assert_eq!(
        Rmessage::decode(&reply).unwrap(),
        (79, Rmessage::Lerror { ecode: Errno::EINVAL.0 })
    );
    assert_eq!(c.server.fid_count(), 1);
}

// ---- Attach ----

#[test]
fn attach_and_share_options() {
    let mut c = mounted();
    let a = c.getattr(ROOT);
    assert_eq!(a.qid.kind, qid_type::DIR);
    assert_eq!((a.uid, a.gid), (1023, 1023));
    assert_eq!(a.mode, 0o40770, "0777 less dmask 007");
    c.walk_ok(ROOT, 2, &["hello.txt"]);
    let a = c.getattr(2);
    assert_eq!(a.mode, 0o100660, "0666 less fmask 117");
    assert_eq!(a.size, 15);
    assert_eq!(a.qid.kind, qid_type::FILE);

    // Another share on another fid; the same fid again is refused.
    let attach = |fid, aname: &str| Tmessage::Attach {
        fid,
        afid: NOFID,
        uname: String::new(),
        aname: aname.into(),
        n_uname: 0,
    };
    let Rmessage::Attach { qid } = c.ok(attach(3, "wsa2")) else {
        panic!()
    };
    assert_eq!(qid.kind, qid_type::DIR);
    assert_eq!(c.getattr(3).mode & 0o777, 0o777, "no options: the file system's mode");
    assert_eq!(c.getattr(3).uid, 0);
    assert_eq!(c.err(attach(3, "wsa2")), Errno::EBADF);
    assert_eq!(c.err(attach(NOFID, "wsa2")), Errno::EBADF);
    assert_eq!(c.err(attach(4, "missing")), Errno::ENOENT);
    for bad in [
        "",
        "../wsa1",
        "wsa1/..",
        "C:\\",
        "wsa1;foo=1",
        "wsa1;uid=abc",
        "wsa1;uid=",
        "wsa1;uid",
        "wsa1;dmask=9",
        "wsa1;uid=-1",
        "wsa 1",
    ] {
        assert_eq!(c.err(attach(4, bad)), Errno::EINVAL, "{bad:?}");
    }
    let auth = Tmessage::Attach {
        fid: 4,
        afid: 9,
        uname: String::new(),
        aname: "wsa1".into(),
        n_uname: 0,
    };
    assert_eq!(c.err(auth), Errno::EBADF);
    assert_eq!(
        c.err(Tmessage::Auth {
            afid: 9,
            uname: String::new(),
            aname: "wsa1".into(),
            n_uname: 0
        }),
        Errno::EOPNOTSUPP
    );
    assert_eq!(c.server.share_name(3), Some("wsa2"));
}

#[test]
fn aname_parsing() {
    use wsa_9p::server::{Aname, ShareOptions};
    let a = Aname::parse("wsa7;uid=1023;gid=1023;dmask=007;fmask=117;umask=022").unwrap();
    assert_eq!(a.share, "wsa7");
    assert_eq!(
        a.options,
        ShareOptions {
            uid: 1023,
            gid: 1023,
            umask: 0o22,
            dmask: 0o7,
            fmask: 0o117
        }
    );
    assert_eq!(a.options.mode(FileKind::Directory, 0o777), 0o40750);
    assert_eq!(a.options.mode(FileKind::File, 0o666), 0o100640);
    assert_eq!(Aname::parse("a-b_c.d").unwrap().options, ShareOptions::default());
    assert_eq!(Aname::parse("wsa1;uid=99999999999"), Err(Errno::EINVAL));
}

// ---- Walk ----

#[test]
fn walks() {
    let mut c = mounted();
    // Clone, then a walk of several names.
    assert!(c.walk_ok(ROOT, 2, &[]).is_empty());
    assert_eq!(c.server.fid_path(2), Some(&RelPath::root()));
    let qids = c.walk_ok(ROOT, 3, &["docs", "a", "b.txt"]);
    assert_eq!(
        qids.iter().map(|q| q.kind).collect::<Vec<_>>(),
        [qid_type::DIR, qid_type::DIR, qid_type::FILE]
    );
    assert_eq!(c.server.fid_path(3).unwrap().to_string(), "docs/a/b.txt");
    // A partial walk: the qids so far, newfid not made.
    let Rmessage::Walk { qids } = c.walk(ROOT, 4, &["docs", "missing", "x"]) else {
        panic!()
    };
    assert_eq!(qids.len(), 1);
    assert_eq!(c.server.fid_path(4), None);
    let Rmessage::Walk { qids } = c.walk(ROOT, 4, &["hello.txt", "below"]) else {
        panic!()
    };
    assert_eq!(qids.len(), 1, "a file has nothing below it");
    // The first name fails: an error.
    assert_eq!(c.walk_err(ROOT, 4, &["missing"]), Errno::ENOENT);
    assert_eq!(c.walk_err(3, 4, &["x"]), Errno::ENOTDIR);
    // fid == newfid moves the fid.
    c.walk_ok(2, 2, &["docs"]);
    assert_eq!(c.server.fid_path(2).unwrap().to_string(), "docs");
    // "." stays, ".." goes up.
    c.walk_ok(2, 5, &[".", "a", "..", "..", "hello.txt"]);
    assert_eq!(c.server.fid_path(5).unwrap().to_string(), "hello.txt");
    // Unknown fid, newfid in use, NOFID.
    assert_eq!(c.walk_err(99, 6, &[]), Errno::EBADF);
    assert_eq!(c.walk_err(ROOT, 3, &["docs"]), Errno::EBADF);
    assert_eq!(c.walk_err(ROOT, NOFID, &[]), Errno::EBADF);
    // An open fid is not walked.
    c.walk_ok(ROOT, 6, &["docs"]);
    c.open(6, OpenFlags::RDONLY);
    assert_eq!(c.walk_err(6, 7, &["a"]), Errno::EBADF);
}

#[test]
fn walk_limits() {
    let mut fs = MemFs::new();
    fs.add_share("wsa1");
    let deep: Vec<String> = (0..MAX_WELEM + 1).map(|i| format!("d{i}")).collect();
    fs.mkdir_all("wsa1", &deep.join("/"));
    let mut c = Client::new(fs);
    c.version(DEFAULT_MAX_MSIZE);
    c.attach(ROOT);
    let names: Vec<&str> = deep.iter().map(String::as_str).collect();
    assert_eq!(c.walk_ok(ROOT, 2, &names[..MAX_WELEM]).len(), MAX_WELEM);
    // 17 names cannot be sent in one Twalk.
    let frame = Tmessage::Walk {
        fid: ROOT,
        newfid: 3,
        names: deep.clone(),
    }
    .encode(1);
    let reply = c.server.handle(&frame).unwrap();
    assert_eq!(
        Rmessage::decode(&reply).unwrap().1,
        Rmessage::Lerror { ecode: Errno::EINVAL.0 }
    );
    assert_eq!(c.server.fid_path(3), None);
    // But the next walk goes on from there.
    c.walk_ok(2, 3, &[names[MAX_WELEM]]);
}

#[test]
fn path_traversal_attempts() {
    let mut c = mounted();
    // ".." never leaves the share's root.
    let qids = c.walk_ok(ROOT, 2, &["..", "..", "..", ".."]);
    let root = c.getattr(ROOT).qid;
    assert!(qids.iter().all(|q| *q == root));
    assert_eq!(c.server.fid_path(2), Some(&RelPath::root()));
    c.walk_ok(ROOT, 3, &["docs", "a", "..", "..", "..", "hello.txt"]);
    assert_eq!(c.server.fid_path(3).unwrap().to_string(), "hello.txt");
    // Names with separators, drive letters, streams, devices, NUL, trailing dots: no such file,
    // and the file system never sees them.
    let before = c.fs().seen.len();
    for name in [
        "../hello.txt",
        "..\\..\\Windows",
        "docs/a",
        "docs\\a",
        "C:",
        "C:\\Windows",
        "hello.txt:stream",
        "hello.txt::$DATA",
        "CON",
        "nul",
        "COM1.txt",
        "LPT9",
        "a\0b",
        "hello.txt.",
        "hello.txt ",
        "...",
        "\u{1}",
        "a*",
        "a?",
        "a|b",
        "a<b",
        "a>b",
        "a\"b",
        "",
    ] {
        assert_eq!(c.walk_err(ROOT, 4, &[name]), Errno::ENOENT, "{name:?}");
        // Below a directory: a partial walk (one qid), newfid not made.
        let Rmessage::Walk { qids } = c.walk(ROOT, 4, &["docs", name]) else {
            panic!("{name:?}")
        };
        assert_eq!(qids.len(), 1, "{name:?}");
        assert_eq!(c.server.fid_path(4), None);
    }
    assert!(
        c.fs().seen[before..].iter().all(|n| n == "docs"),
        "{:?}",
        &c.fs().seen[before..]
    );
    let long = "a".repeat(256);
    assert_eq!(c.walk_err(ROOT, 4, &[&long]), Errno::ENAMETOOLONG);
    // Creating such names is invalid.
    c.walk_ok(ROOT, 5, &[]);
    for name in ["..", ".", "a/b", "a\\b", "CON", "aux.txt", "x:y", "x.", "x ", "\0", ""] {
        let create = Tmessage::Lcreate {
            fid: 5,
            name: name.into(),
            flags: OpenFlags::RDWR | OpenFlags::CREAT,
            mode: 0o644,
            gid: 0,
        };
        assert_eq!(c.err(create), Errno::EINVAL, "lcreate {name:?}");
        assert_eq!(
            c.err(Tmessage::Mkdir {
                dfid: ROOT,
                name: name.into(),
                mode: 0o755,
                gid: 0
            }),
            Errno::EINVAL,
            "mkdir {name:?}"
        );
        let rename = Tmessage::Renameat {
            olddirfid: ROOT,
            oldname: "hello.txt".into(),
            newdirfid: ROOT,
            newname: name.into(),
        };
        assert_eq!(c.err(rename), Errno::EINVAL, "renameat {name:?}");
        assert_eq!(
            c.err(Tmessage::Rename {
                fid: 3,
                dfid: ROOT,
                name: name.into()
            }),
            Errno::EINVAL,
            "rename {name:?}"
        );
    }
    let unlink = Tmessage::Unlinkat {
        dirfid: ROOT,
        name: "../hello.txt".into(),
        flags: 0,
    };
    assert_eq!(c.err(unlink), Errno::ENOENT);
    assert_eq!(
        c.fs().file("wsa1", "hello.txt").as_deref(),
        Some(&b"Hello, Android!"[..])
    );
}

// ---- Fids ----

#[test]
fn fid_limits_and_clunk_errors() {
    let mut c = Client::with_config(
        sample(),
        Config {
            max_msize: DEFAULT_MAX_MSIZE,
            max_fids: 3,
        },
    );
    c.version(DEFAULT_MAX_MSIZE);
    c.attach(ROOT);
    c.walk_ok(ROOT, 2, &[]);
    c.walk_ok(ROOT, 3, &["docs"]);
    assert_eq!(c.walk_err(ROOT, 4, &[]), Errno::EMFILE);
    let attach = Tmessage::Attach {
        fid: 4,
        afid: NOFID,
        uname: String::new(),
        aname: "wsa2".into(),
        n_uname: 0,
    };
    assert_eq!(c.err(attach.clone()), Errno::EMFILE);
    // Walking a fid onto itself needs no new slot.
    c.walk_ok(3, 3, &["a"]);
    c.clunk(2);
    c.ok(attach);
    // Clunk: unknown, twice.
    assert_eq!(c.err(Tmessage::Clunk { fid: 99 }), Errno::EBADF);
    c.clunk(4);
    assert_eq!(c.err(Tmessage::Clunk { fid: 4 }), Errno::EBADF);
    // A clunked fid is gone for everything, and its number can be used again.
    assert_eq!(
        c.err(Tmessage::Getattr {
            fid: 4,
            request_mask: 0
        }),
        Errno::EBADF
    );
    assert_eq!(c.err(Tmessage::Lopen { fid: 4, flags: 0 }), Errno::EBADF);
    c.walk_ok(ROOT, 4, &["hello.txt"]);
    c.open(4, OpenFlags::RDONLY);
    assert_eq!(c.fs().open_files(), 1);
    c.clunk(4);
    assert_eq!(c.fs().open_files(), 0, "clunk closes the file");
}

// ---- I/O ----

#[test]
fn open_read_write() {
    let mut c = mounted();
    c.walk_ok(ROOT, 2, &["hello.txt"]);
    let qid = c.open(2, OpenFlags::RDONLY);
    assert_eq!(qid.kind, qid_type::FILE);
    assert_eq!(c.read(2, 0, 4096), b"Hello, Android!");
    assert_eq!(c.read(2, 7, 4), b"Andr");
    assert_eq!(c.read(2, 100, 10), b"");
    assert_eq!(c.read(2, u64::MAX, 10), b"");
    assert_eq!(
        c.err(Tmessage::Write {
            fid: 2,
            offset: 0,
            data: b"x".to_vec()
        }),
        Errno::EBADF,
        "read-only"
    );
    assert_eq!(
        c.err(Tmessage::Lopen { fid: 2, flags: 0 }),
        Errno::EBADF,
        "already open"
    );

    c.walk_ok(ROOT, 3, &["hello.txt"]);
    c.open(3, OpenFlags::WRONLY);
    assert_eq!(
        c.err(Tmessage::Read {
            fid: 3,
            offset: 0,
            count: 10
        }),
        Errno::EBADF,
        "write-only"
    );
    assert_eq!(
        c.ok(Tmessage::Write {
            fid: 3,
            offset: 7,
            data: b"World!!!".to_vec()
        }),
        Rmessage::Write { count: 8 }
    );
    assert_eq!(c.read(2, 0, 4096), b"Hello, World!!!");
    assert_eq!(
        c.ok(Tmessage::Write {
            fid: 3,
            offset: 20,
            data: b"end".to_vec()
        }),
        Rmessage::Write { count: 3 }
    );
    assert_eq!(
        c.fs().file("wsa1", "hello.txt").unwrap(),
        b"Hello, World!!!\0\0\0\0\0end"
    );

    // Not open; a directory.
    c.walk_ok(ROOT, 4, &["hello.txt"]);
    assert_eq!(
        c.err(Tmessage::Read {
            fid: 4,
            offset: 0,
            count: 1
        }),
        Errno::EBADF
    );
    c.walk_ok(ROOT, 5, &["docs"]);
    assert_eq!(
        c.err(Tmessage::Lopen {
            fid: 5,
            flags: OpenFlags::WRONLY
        }),
        Errno::EISDIR
    );
    assert_eq!(
        c.err(Tmessage::Lopen {
            fid: 5,
            flags: OpenFlags::RDWR
        }),
        Errno::EISDIR
    );
    c.open(5, OpenFlags::RDONLY | OpenFlags::DIRECTORY);
    assert_eq!(
        c.err(Tmessage::Read {
            fid: 5,
            offset: 0,
            count: 1
        }),
        Errno::EISDIR
    );
    assert_eq!(
        c.err(Tmessage::Write {
            fid: 5,
            offset: 0,
            data: vec![1]
        }),
        Errno::EISDIR
    );

    // O_TRUNC and O_APPEND.
    c.walk_ok(ROOT, 6, &["docs", "a", "b.txt"]);
    c.open(6, OpenFlags::RDWR | OpenFlags::APPEND);
    c.ok(Tmessage::Write {
        fid: 6,
        offset: 0,
        data: b"+tail".to_vec(),
    });
    assert_eq!(c.read(6, 0, 100), b"deep+tail");
    c.walk_ok(ROOT, 7, &["docs", "a", "b.txt"]);
    c.open(7, OpenFlags::WRONLY | OpenFlags::TRUNC);
    assert_eq!(c.fs().file("wsa1", "docs/a/b.txt").unwrap(), b"");
}

#[test]
fn reads_are_cut_to_msize() {
    let mut fs = sample();
    fs.put_file("wsa1", "big.bin", &vec![7u8; 20_000]);
    let mut c = Client::new(fs);
    c.version(8192);
    c.attach(ROOT);
    c.walk_ok(ROOT, 2, &["big.bin"]);
    c.open(2, OpenFlags::RDONLY);
    let data = c.read(2, 0, u32::MAX);
    assert_eq!(data.len(), 8192 - 11);
    assert_eq!(c.read(2, 19_990, 8192).len(), 10);
    // The largest write that fits.
    c.walk_ok(ROOT, 3, &["big.bin"]);
    c.open(3, OpenFlags::RDWR);
    let reply = c.ok(Tmessage::Write {
        fid: 3,
        offset: 0,
        data: vec![1; 8192 - 23],
    });
    assert_eq!(reply, Rmessage::Write { count: 8192 - 23 });
}

#[test]
fn create() {
    let mut c = mounted();
    c.walk_ok(ROOT, 2, &["docs"]);
    let create = |name: &str, flags| Tmessage::Lcreate {
        fid: 2,
        name: name.into(),
        flags,
        mode: 0o100644,
        gid: 1023,
    };
    let Rmessage::Lcreate { qid, iounit } = c.ok(create("new.txt", OpenFlags::RDWR | OpenFlags::CREAT)) else {
        panic!()
    };
    assert_eq!((qid.kind, iounit), (qid_type::FILE, 0));
    // The fid is now the new file, open.
    assert_eq!(c.server.fid_path(2).unwrap().to_string(), "docs/new.txt");
    c.ok(Tmessage::Write {
        fid: 2,
        offset: 0,
        data: b"made in Android".to_vec(),
    });
    assert_eq!(c.read(2, 5, 2), b"in");
    assert_eq!(c.fs().file("wsa1", "docs/new.txt").unwrap(), b"made in Android");
    assert_eq!(c.fs().mode("wsa1", "docs/new.txt"), Some(0o644));
    assert_eq!(
        c.err(create("again", OpenFlags::RDWR | OpenFlags::CREAT)),
        Errno::EBADF,
        "an open fid"
    );
    // O_EXCL on an existing file; a file fid; an unopened directory fid works.
    c.walk_ok(ROOT, 3, &["docs"]);
    let excl = Tmessage::Lcreate {
        fid: 3,
        name: "new.txt".into(),
        flags: OpenFlags::RDWR | OpenFlags::CREAT | OpenFlags::EXCL,
        mode: 0o644,
        gid: 0,
    };
    assert_eq!(c.err(excl), Errno::EEXIST);
    let dir = Tmessage::Lcreate {
        fid: 3,
        name: "a".into(),
        flags: OpenFlags::RDWR | OpenFlags::CREAT,
        mode: 0o644,
        gid: 0,
    };
    assert_eq!(c.err(dir), Errno::EISDIR);
    c.walk_ok(ROOT, 4, &["hello.txt"]);
    let on_file = Tmessage::Lcreate {
        fid: 4,
        name: "x".into(),
        flags: OpenFlags::RDWR,
        mode: 0o644,
        gid: 0,
    };
    assert_eq!(c.err(on_file), Errno::ENOTDIR);
    assert_eq!(
        c.server.fid_path(3).unwrap().to_string(),
        "docs",
        "a failed create leaves the fid"
    );
}

// ---- Directories ----

#[test]
fn readdir() {
    let mut fs = sample();
    // Names Windows could hold (or a broken file system could give) that Android must not see.
    for bad in ["CON", "a:b", "bad.", "x\\y", "..", "."] {
        fs.insert_raw("wsa1", "", bad, FileKind::File, b"");
    }
    let mut c = Client::new(fs);
    c.version(DEFAULT_MAX_MSIZE);
    c.attach(ROOT);
    c.walk_ok(ROOT, 2, &[]);
    assert_eq!(
        c.err(Tmessage::Readdir {
            fid: 2,
            offset: 0,
            count: 100
        }),
        Errno::EBADF,
        "not open"
    );
    c.open(2, OpenFlags::RDONLY | OpenFlags::DIRECTORY);
    let entries = c.readdir(2, 0, 8192);
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, [".", "..", "docs", "empty", "hello.txt"]);
    assert_eq!(entries.iter().map(|e| e.offset).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
    assert_eq!(entries[2].kind, 4);
    assert_eq!(entries[4].kind, 8);
    assert_eq!(entries[0].qid, c.getattr(ROOT).qid);
    assert_eq!(entries[1].qid, c.getattr(ROOT).qid, "the root's parent is the root");
    // Paging: from an entry's offset; a count that holds one entry at a time.
    assert_eq!(
        c.readdir(2, 2, 8192).iter().map(|e| e.name.clone()).collect::<Vec<_>>(),
        s(&["docs", "empty", "hello.txt"])
    );
    assert!(c.readdir(2, 5, 8192).is_empty());
    assert!(c.readdir(2, u64::MAX, 8192).is_empty());
    let mut offset = 0;
    let mut paged = Vec::new();
    loop {
        let page = c.readdir(2, offset, 40);
        if page.is_empty() {
            break;
        }
        assert_eq!(page.len(), 1);
        offset = page[0].offset;
        paged.push(page[0].name.clone());
    }
    assert_eq!(paged, names);
    assert!(c.readdir(2, 0, 10).is_empty(), "no room for one entry");
    // A file fid.
    c.walk_ok(ROOT, 3, &["hello.txt"]);
    c.open(3, OpenFlags::RDONLY);
    assert_eq!(
        c.err(Tmessage::Readdir {
            fid: 3,
            offset: 0,
            count: 100
        }),
        Errno::ENOTDIR
    );
    // Names refused in listings are refused in walks too.
    assert_eq!(c.walk_err(ROOT, 4, &["CON"]), Errno::ENOENT);
    assert_eq!(c.walk_err(ROOT, 4, &["bad."]), Errno::ENOENT);
}

#[test]
fn readdir_sees_changes_from_offset_zero() {
    let mut c = mounted();
    c.walk_ok(ROOT, 2, &["empty"]);
    c.open(2, OpenFlags::RDONLY);
    assert_eq!(c.names(2), s(&[".", ".."]));
    c.ok(Tmessage::Mkdir {
        dfid: ROOT,
        name: "x".into(),
        mode: 0o755,
        gid: 0,
    });
    c.walk_ok(ROOT, 3, &["empty"]);
    c.ok(Tmessage::Mkdir {
        dfid: 3,
        name: "inner".into(),
        mode: 0o755,
        gid: 0,
    });
    assert_eq!(c.names(2), s(&[".", "..", "inner"]));
    assert_eq!(
        c.readdir(2, 1, 8192)[0].qid,
        c.getattr(ROOT).qid,
        "\"..\" of empty is the root"
    );
}

#[test]
fn mkdir_unlink_remove() {
    let mut c = mounted();
    let Rmessage::Mkdir { qid } = c.ok(Tmessage::Mkdir {
        dfid: ROOT,
        name: "New Folder".into(),
        mode: 0o40755,
        gid: 1023,
    }) else {
        panic!()
    };
    assert_eq!(qid.kind, qid_type::DIR);
    assert_eq!(c.fs().mode("wsa1", "New Folder"), Some(0o755));
    assert_eq!(
        c.err(Tmessage::Mkdir {
            dfid: ROOT,
            name: "New Folder".into(),
            mode: 0o755,
            gid: 0
        }),
        Errno::EEXIST
    );
    c.walk_ok(ROOT, 2, &["hello.txt"]);
    assert_eq!(
        c.err(Tmessage::Mkdir {
            dfid: 2,
            name: "x".into(),
            mode: 0o755,
            gid: 0
        }),
        Errno::ENOTDIR
    );

    let unlink = |dirfid, name: &str, flags| Tmessage::Unlinkat {
        dirfid,
        name: name.into(),
        flags,
    };
    assert_eq!(c.err(unlink(ROOT, "docs", AT_REMOVEDIR)), Errno::ENOTEMPTY);
    assert_eq!(c.err(unlink(ROOT, "docs", 0)), Errno::EISDIR);
    assert_eq!(c.err(unlink(ROOT, "hello.txt", AT_REMOVEDIR)), Errno::ENOTDIR);
    assert_eq!(c.err(unlink(ROOT, "missing", 0)), Errno::ENOENT);
    assert_eq!(c.err(unlink(ROOT, "hello.txt", 0x100)), Errno::EINVAL, "unknown flags");
    assert_eq!(c.err(unlink(2, "x", 0)), Errno::ENOTDIR);
    c.ok(unlink(ROOT, "New Folder", AT_REMOVEDIR));
    assert_eq!(c.fs().kind("wsa1", "New Folder"), None);

    // An open file that is removed stays readable through its fid.
    c.open(2, OpenFlags::RDONLY);
    c.ok(unlink(ROOT, "hello.txt", 0));
    assert_eq!(c.read(2, 0, 5), b"Hello");

    // Tremove: the fid goes whether or not the file does.
    c.walk_ok(ROOT, 3, &["docs"]);
    assert_eq!(c.err(Tmessage::Remove { fid: 3 }), Errno::ENOTEMPTY);
    assert_eq!(c.err(Tmessage::Clunk { fid: 3 }), Errno::EBADF);
    c.walk_ok(ROOT, 4, &["docs", "a", "b.txt"]);
    c.ok(Tmessage::Remove { fid: 4 });
    assert_eq!(c.fs().kind("wsa1", "docs/a/b.txt"), None);
    c.walk_ok(ROOT, 5, &["docs", "a"]);
    c.ok(Tmessage::Remove { fid: 5 });
    c.walk_ok(ROOT, 6, &[]);
    assert_eq!(c.err(Tmessage::Remove { fid: 6 }), Errno::EBUSY, "not the share's root");
    assert_eq!(c.err(Tmessage::Remove { fid: 6 }), Errno::EBADF);
    assert_eq!(c.fs().kind("wsa1", ""), Some(FileKind::Directory));
}

#[test]
fn renames_move_fids() {
    let mut c = mounted();
    c.walk_ok(ROOT, 2, &["docs", "a", "b.txt"]);
    c.open(2, OpenFlags::RDONLY);
    c.walk_ok(ROOT, 3, &["docs"]);
    c.ok(Tmessage::Renameat {
        olddirfid: ROOT,
        oldname: "docs".into(),
        newdirfid: ROOT,
        newname: "papers".into(),
    });
    assert_eq!(c.fs().kind("wsa1", "papers/a/b.txt"), Some(FileKind::File));
    assert_eq!(c.server.fid_path(2).unwrap().to_string(), "papers/a/b.txt");
    assert_eq!(c.server.fid_path(3).unwrap().to_string(), "papers");
    assert_eq!(c.getattr(2).size, 4);
    assert_eq!(c.read(2, 0, 10), b"deep");
    // Trename: the fid's file into a directory under a new name.
    c.walk_ok(ROOT, 4, &["hello.txt"]);
    c.ok(Tmessage::Rename {
        fid: 4,
        dfid: 3,
        name: "hi.txt".into(),
    });
    assert_eq!(c.server.fid_path(4).unwrap().to_string(), "papers/hi.txt");
    assert_eq!(c.fs().file("wsa1", "papers/hi.txt").unwrap(), b"Hello, Android!");
    // Errors: missing, into itself, onto a non-empty directory, the root, another share.
    let renameat = |old: &str, newdir, new: &str| Tmessage::Renameat {
        olddirfid: ROOT,
        oldname: old.into(),
        newdirfid: newdir,
        newname: new.into(),
    };
    assert_eq!(c.err(renameat("missing", ROOT, "x")), Errno::ENOENT);
    assert_eq!(c.err(renameat("papers", 3, "inside")), Errno::EINVAL);
    c.ok(Tmessage::Mkdir {
        dfid: ROOT,
        name: "full".into(),
        mode: 0o755,
        gid: 0,
    });
    c.walk_ok(ROOT, 5, &["full"]);
    c.ok(Tmessage::Mkdir {
        dfid: 5,
        name: "x".into(),
        mode: 0o755,
        gid: 0,
    });
    assert_eq!(c.err(renameat("papers", ROOT, "full")), Errno::ENOTEMPTY);
    assert_eq!(c.err(renameat("empty", ROOT, "papers")), Errno::ENOTEMPTY);
    c.walk_ok(ROOT, 6, &[]);
    assert_eq!(
        c.err(Tmessage::Rename {
            fid: 6,
            dfid: ROOT,
            name: "x".into()
        }),
        Errno::EBUSY
    );
    let attach = Tmessage::Attach {
        fid: 7,
        afid: NOFID,
        uname: String::new(),
        aname: "wsa2".into(),
        n_uname: 0,
    };
    c.ok(attach);
    assert_eq!(c.err(renameat("full", 7, "moved")), Errno::EXDEV);
    assert_eq!(
        c.err(Tmessage::Rename {
            fid: 4,
            dfid: 7,
            name: "moved".into()
        }),
        Errno::EXDEV
    );
    assert_eq!(
        c.err(Tmessage::Rename {
            fid: 4,
            dfid: 2,
            name: "x".into()
        }),
        Errno::ENOTDIR
    );
    // Renaming over a file replaces it.
    c.ok(renameat("empty", 5, "x"));
    assert_eq!(c.fs().kind("wsa1", "empty"), None);
}

// ---- Attributes and the rest ----

#[test]
fn setattr() {
    let mut c = mounted();
    c.walk_ok(ROOT, 2, &["hello.txt"]);
    let set = |valid, f: fn(&mut Setattr)| {
        let mut attr = Setattr {
            valid,
            ..Setattr::default()
        };
        f(&mut attr);
        Tmessage::Setattr { fid: 2, attr }
    };
    c.ok(set(setattr::SIZE, |a| a.size = 5));
    assert_eq!(c.getattr(2).size, 5);
    assert_eq!(c.fs().file("wsa1", "hello.txt").unwrap(), b"Hello");
    c.ok(set(setattr::MODE, |a| a.mode = 0o100600));
    assert_eq!(c.fs().mode("wsa1", "hello.txt"), Some(0o600));
    assert_eq!(c.getattr(2).mode, 0o100600);
    c.ok(set(
        setattr::MTIME | setattr::MTIME_SET | setattr::ATIME | setattr::ATIME_SET,
        |a| {
            a.mtime_sec = 1_000;
            a.mtime_nsec = 5;
            a.atime_sec = 2_000;
        },
    ));
    let a = c.getattr(2);
    assert_eq!((a.mtime_sec, a.mtime_nsec, a.atime_sec), (1_000, 5, 2_000));
    c.ok(set(setattr::MTIME, |_| {}));
    assert!(c.getattr(2).mtime_sec > 1_000_000, "MTIME without MTIME_SET is now");
    // The share's owner: the same is accepted, another refused.
    c.ok(set(setattr::UID | setattr::GID, |a| {
        a.uid = 1023;
        a.gid = 1023;
    }));
    assert_eq!(c.err(set(setattr::UID, |a| a.uid = 0)), Errno::EPERM);
    assert_eq!(c.err(set(setattr::GID, |a| a.gid = 0)), Errno::EPERM);
    // Through an open file; on a directory.
    c.open(2, OpenFlags::RDWR);
    c.ok(set(setattr::SIZE, |a| a.size = 2));
    assert_eq!(c.read(2, 0, 10), b"He");
    c.walk_ok(ROOT, 3, &["docs"]);
    let truncate_dir = Tmessage::Setattr {
        fid: 3,
        attr: Setattr {
            valid: setattr::SIZE,
            ..Setattr::default()
        },
    };
    assert_eq!(c.err(truncate_dir), Errno::EISDIR);
    assert_eq!(
        c.err(Tmessage::Setattr {
            fid: 99,
            attr: Setattr::default()
        }),
        Errno::EBADF
    );
}

#[test]
fn statfs_fsync_locks_flush_and_unsupported() {
    let mut c = mounted();
    let Rmessage::Statfs(st) = c.ok(Tmessage::Statfs { fid: ROOT }) else {
        panic!()
    };
    assert_eq!(
        (st.kind, st.bsize, st.namelen, st.fsid),
        (0x0102_1997, 4096, 255, 0x5753_5039)
    );
    assert_eq!(c.err(Tmessage::Statfs { fid: 9 }), Errno::EBADF);

    c.walk_ok(ROOT, 2, &["hello.txt"]);
    assert_eq!(c.err(Tmessage::Fsync { fid: 2, datasync: 0 }), Errno::EBADF, "not open");
    c.open(2, OpenFlags::RDWR);
    assert_eq!(c.ok(Tmessage::Fsync { fid: 2, datasync: 1 }), Rmessage::Fsync);

    let lock = Lock {
        kind: 1,
        flags: 0,
        start: 0,
        length: 0,
        proc_id: 42,
        client_id: "android".into(),
    };
    assert_eq!(
        c.ok(Tmessage::Lock {
            fid: 2,
            lock: lock.clone()
        }),
        Rmessage::Lock { status: 0 }
    );
    assert_eq!(c.err(Tmessage::Lock { fid: 9, lock }), Errno::EBADF);
    let query = Getlock {
        kind: 1,
        start: 3,
        length: 4,
        proc_id: 42,
        client_id: "android".into(),
    };
    let Rmessage::Getlock(answer) = c.ok(Tmessage::Getlock {
        fid: 2,
        lock: query.clone(),
    }) else {
        panic!()
    };
    assert_eq!(answer, Getlock { kind: 2, ..query });

    assert_eq!(c.ok(Tmessage::Flush { oldtag: 3 }), Rmessage::Flush);
    for kind in [
        kind::TSYMLINK,
        kind::TMKNOD,
        kind::TLINK,
        kind::TREADLINK,
        kind::TXATTRWALK,
        kind::TXATTRCREATE,
        kind::TOPEN,
        kind::TCREATE,
        kind::TSTAT,
        kind::TWSTAT,
        0,
        200,
        255,
    ] {
        let frame = with_size(vec![0, 0, 0, 0, kind, 5, 0, 1, 2, 3, 4]);
        let reply = c.server.handle(&frame).unwrap();
        assert_eq!(
            Rmessage::decode(&reply).unwrap(),
            (
                5,
                Rmessage::Lerror {
                    ecode: Errno::EOPNOTSUPP.0
                }
            ),
            "type {kind}"
        );
    }
}

#[test]
fn getattr_of_every_kind() {
    let mut c = mounted();
    let a = c.getattr(ROOT);
    assert_eq!(a.valid, 0xFFF);
    assert_eq!(a.nlink, 2);
    c.walk_ok(ROOT, 2, &["docs", "a", "b.txt"]);
    let b = c.getattr(2);
    assert_eq!((b.size, b.blocks, b.blksize, b.nlink), (4, 1, 4096, 1));
    assert_ne!(a.qid.path, b.qid.path);
    assert_eq!(
        c.err(Tmessage::Getattr {
            fid: 77,
            request_mask: 0
        }),
        Errno::EBADF
    );
}

#[test]
fn clunk_all_closes_files() {
    let mut c = mounted();
    for fid in 2..6 {
        c.walk_ok(ROOT, fid, &["hello.txt"]);
        c.open(fid, OpenFlags::RDONLY);
    }
    assert_eq!(c.fs().open_files(), 4);
    c.server.clunk_all();
    assert_eq!(c.fs().open_files(), 0);
    assert_eq!(c.server.fid_count(), 0);
}
