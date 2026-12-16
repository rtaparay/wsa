// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The pure part of wsa-folders (`folders.cpp`): paths, the 9p mount options, reading the host's
//! list from a byte stream and what to unmount and mount to match it. No I/O: tested on any OS.

use std::collections::BTreeMap;

use wsa_proto::folders::{self, ShareList};
use wsa_proto::Error;

/// /sdcard/PC (`folders.cpp:52`).
pub const ROOT: &str = "/data/media/0/PC";
/// Keeps the media scanner out of whole Windows drives (`folders.cpp:53`).
pub const NO_MEDIA: &str = "/data/media/0/PC/.nomedia";
/// The folder whose SELinux context the mounts copy (`folders.cpp:54`).
pub const CONTEXT_SOURCE: &str = "/data/media/0/Documents";
/// Set by WSA's init.windows_x86_64.rc once /data/media/0 is mounted and unlocked (`folders.cpp:57`).
pub const STORAGE_READY: &str = "external_storage.emulated_0.on_mounted_done";
/// What the files show as in Android, for Windows' Plan9 server after the share's name
/// (`folders.cpp:59`): media_rw, like all of /sdcard.
pub const OWNER_OPTIONS: &str = "uid=1023;gid=1023;dmask=007;fmask=117";
/// 9p msize (`folders.cpp:60`).
pub const MESSAGE_SIZE: u32 = 262_144;

/// Folder name under [`ROOT`] -> share name in the Plan9 server (bytes: neither side requires UTF-8).
pub type Shares = BTreeMap<Vec<u8>, Vec<u8>>;

/// `/data/media/0/PC/<folder>` (`folders.cpp:107`).
#[must_use]
pub fn folder_path(folder: &[u8]) -> Vec<u8> {
    let mut path = Vec::with_capacity(ROOT.len() + 1 + folder.len());
    path.extend_from_slice(ROOT.as_bytes());
    path.push(b'/');
    path.extend_from_slice(folder);
    path
}

/// The options of the 9p mount over the connected descriptor `fd` (`folders.cpp:165-167`). The
/// context is quoted: its MLS categories hold commas.
#[must_use]
pub fn mount_options(fd: i32, share: &[u8], context: &[u8]) -> Vec<u8> {
    let mut out =
        format!("trans=fd,rfdno={fd},wfdno={fd},version=9p2000.L,msize={MESSAGE_SIZE},cache=mmap,access=client,aname=")
            .into_bytes();
    out.extend_from_slice(share);
    out.push(b';');
    out.extend_from_slice(OWNER_OPTIONS.as_bytes());
    out.extend_from_slice(b",context=\"");
    out.extend_from_slice(context);
    out.push(b'"');
    out
}

/// Whether `context` can go into [`mount_options`] unchanged: not empty, no quote, no NUL. A
/// context from the kernel always is; anything else would change the options (hardening, the C++
/// trusts the xattr).
#[must_use]
pub fn usable_context(context: &[u8]) -> bool {
    !context.is_empty() && !context.iter().any(|&c| c == b'"' || c == 0)
}

/// Where reading a list from the stream stands.
#[derive(Debug, PartialEq, Eq)]
pub enum ListRead {
    /// The list needs this many bytes in all (from its magic): read the rest and try again.
    Need(usize),
    /// The whole list, keyed by folder (a folder listed twice keeps its last share, as the C++
    /// `wanted[folder] = share`), and the bytes it took.
    Done(Shares, usize),
    /// Not a list (`folders.cpp:255-257`, "Unknown message"): the magic or the count is wrong.
    Unknown(u32),
    /// A name breaks the rules (`folders.cpp:266-268`, "Invalid share").
    Invalid,
}

/// Reads the list at the start of `buf` (at least its 8-byte header) with Android's checks
/// (`folders.cpp:251-266`): [`wsa_proto::folders::decode_list`].
#[must_use]
pub fn read_list(buf: &[u8]) -> ListRead {
    match folders::decode_list(buf) {
        Ok((list, used)) => ListRead::Done(shares(&list), used),
        // `needed` grows with every name read; a value that does not is refused rather than
        // looped on.
        Err(Error::Truncated { needed, .. }) if needed > buf.len() => ListRead::Need(needed),
        Err(Error::Truncated { .. }) => ListRead::Invalid,
        Err(Error::BadMagic { found, .. }) => ListRead::Unknown(found),
        Err(Error::TooLong { .. }) if buf.len() <= 8 => ListRead::Unknown(magic(buf)),
        Err(_) => ListRead::Invalid,
    }
}

fn magic(buf: &[u8]) -> u32 {
    buf.get(..4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_le_bytes)
}

fn shares(list: &ShareList<'_>) -> Shares {
    list.iter().map(|s| (s.folder.to_vec(), s.share.to_vec())).collect()
}

/// What makes the mounts match the list (`folders.cpp:216-247`).
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Mounted folders that are no longer wanted, or now name another share: unmounted first.
    pub unmount: Vec<Vec<u8>>,
    /// Wanted folders not mounted (after the unmounts), with their share, in folder order.
    pub mount: Vec<(Vec<u8>, Vec<u8>)>,
}

/// The plan from what is mounted to what is wanted.
#[must_use]
pub fn plan(mounted: &Shares, wanted: &Shares) -> Plan {
    let unmount: Vec<Vec<u8>> = mounted
        .iter()
        .filter(|(folder, share)| wanted.get(*folder) != Some(*share))
        .map(|(folder, _)| folder.clone())
        .collect();
    let mount = wanted
        .iter()
        .filter(|(folder, _)| !mounted.contains_key(*folder) || unmount.contains(*folder))
        .map(|(f, s)| (f.clone(), s.clone()))
        .collect();
    Plan { unmount, mount }
}

/// A folder name for the log (lossy UTF-8).
#[must_use]
pub fn shown(name: &[u8]) -> String {
    String::from_utf8_lossy(name).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_proto::folders::{encode_list, Share, LIST_MAGIC, MAX_SHARES};

    fn map(pairs: &[(&str, &str)]) -> Shares {
        pairs
            .iter()
            .map(|(f, s)| (f.as_bytes().to_vec(), s.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn paths_and_options_match_cpp() {
        assert_eq!(folder_path(b"C"), b"/data/media/0/PC/C");
        let options = mount_options(7, b"wsa1", b"u:object_r:media_rw_data_file:s0:c512,c768");
        assert_eq!(
            String::from_utf8(options).unwrap(),
            "trans=fd,rfdno=7,wfdno=7,version=9p2000.L,msize=262144,cache=mmap,access=client,\
             aname=wsa1;uid=1023;gid=1023;dmask=007;fmask=117,\
             context=\"u:object_r:media_rw_data_file:s0:c512,c768\""
        );
        assert!(usable_context(b"u:object_r:x:s0:c1,c2"));
        assert!(!usable_context(b""));
        assert!(!usable_context(b"u:r:x\",trans=tcp"));
        assert!(!usable_context(b"a\0b"));
    }

    #[test]
    fn reads_a_list_from_a_stream() {
        let shares = [
            Share {
                share: b"wsa1",
                folder: b"C",
            },
            Share {
                share: b"wsa2",
                folder: "Fotos de época".as_bytes(),
            },
        ];
        let mut buf = [0u8; 256];
        let n = encode_list(&shares, &mut buf).unwrap();
        // Byte by byte, as a slow stream gives it: always "need more" until the end.
        let mut have = 8;
        loop {
            match read_list(&buf[..have]) {
                ListRead::Need(needed) => {
                    assert!(needed > have && needed <= n);
                    have = needed;
                }
                ListRead::Done(wanted, used) => {
                    assert_eq!(used, n);
                    assert_eq!(wanted, map(&[("C", "wsa1"), ("Fotos de época", "wsa2")]));
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_folder_listed_twice_keeps_its_last_share() {
        let shares = [
            Share {
                share: b"wsa1",
                folder: b"C",
            },
            Share {
                share: b"wsa2",
                folder: b"C",
            },
        ];
        let mut buf = [0u8; 64];
        let n = encode_list(&shares, &mut buf).unwrap();
        assert_eq!(read_list(&buf[..n]), ListRead::Done(map(&[("C", "wsa2")]), n));
    }

    #[test]
    fn refuses_bad_lists() {
        // Another magic.
        let mut header = [0u8; 8];
        header[..4].copy_from_slice(&0x1234_5678u32.to_le_bytes());
        assert_eq!(read_list(&header), ListRead::Unknown(0x1234_5678));
        // Too many shares.
        header[..4].copy_from_slice(&LIST_MAGIC.to_le_bytes());
        header[4..].copy_from_slice(&(MAX_SHARES + 1).to_le_bytes());
        assert_eq!(read_list(&header), ListRead::Unknown(LIST_MAGIC));
        header[4..].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(read_list(&header), ListRead::Unknown(LIST_MAGIC));
        // An empty list is a list (everything is unmounted).
        header[4..].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(read_list(&header), ListRead::Done(Shares::new(), 8));

        let entry = |share: &[u8], folder: &[u8]| {
            let mut v = LIST_MAGIC.to_le_bytes().to_vec();
            v.extend_from_slice(&1u32.to_le_bytes());
            v.extend_from_slice(&(share.len() as u16).to_le_bytes());
            v.extend_from_slice(share);
            v.extend_from_slice(&(folder.len() as u16).to_le_bytes());
            v.extend_from_slice(folder);
            v
        };
        for (share, folder) in [
            (&b"a b"[..], &b"x"[..]),  // a space in the share
            (b"a,trans=tcp", b"x"),    // a comma would add mount options
            (b"a;uid=0", b"x"),        // so would a ';' for the Plan9 server
            (b"", b"x"),               // an empty share
            (b"a", b""),               // an empty folder
            (b"a", b".hidden"),        // a dot first
            (b"a", b".."),             // the parent
            (b"a", b"x/../../system"), // a path
            (b"a", b"x\0y"),           // a NUL
            (b"a", &[b'x'; 256]),      // longer than a file name
        ] {
            assert_eq!(
                read_list(&entry(share, folder)),
                ListRead::Invalid,
                "{share:?} {folder:?}"
            );
        }
        // A name longer than the protocol allows is refused before its bytes are read.
        let mut long = LIST_MAGIC.to_le_bytes().to_vec();
        long.extend_from_slice(&1u32.to_le_bytes());
        long.extend_from_slice(&1025u16.to_le_bytes());
        assert_eq!(read_list(&long), ListRead::Invalid);
        // 255 bytes of UTF-8 is still a folder.
        let ok = entry(b"wsa1", &[b'x'; 255]);
        assert!(matches!(read_list(&ok), ListRead::Done(..)));
    }

    #[test]
    fn plans_like_apply() {
        let mounted = map(&[("A", "wsa1"), ("B", "wsa2"), ("C", "wsa3")]);
        let wanted = map(&[("B", "wsa2"), ("C", "wsa9"), ("D", "wsa4")]);
        let p = plan(&mounted, &wanted);
        assert_eq!(p.unmount, vec![b"A".to_vec(), b"C".to_vec()]);
        assert_eq!(
            p.mount,
            vec![(b"C".to_vec(), b"wsa9".to_vec()), (b"D".to_vec(), b"wsa4".to_vec())]
        );
        assert_eq!(plan(&mounted, &mounted), Plan::default());
        let all = plan(&mounted, &Shares::new());
        assert_eq!(all.unmount.len(), 3);
        assert!(all.mount.is_empty());
    }
}
