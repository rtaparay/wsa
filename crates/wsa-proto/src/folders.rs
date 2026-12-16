// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSFD` / `WSP9`: Windows drives and folders in Android (`wsa-folders`, 9P2000.L).
//!
//! Spec: `android/device/wsa/wsa_x86_64/folders/protocol.h` (namespace `wsa::folders`); the Windows
//! side (`legacy/src/host/Folders.h`, `Folders.cpp:29-33,313-326,396-410`) repeats the constants.
//! Receiver checks from `folders.cpp:89-105,251-266`. From `protocol.h`:
//!
//! Windows drives and folders in Android: what WSA-Rust on Windows (src/host/Folders.cpp) and
//! wsa-folders say over vsock port "WSFD". Only the Windows host may connect (peer CID 2).
//!
//! The files themselves travel over 9P2000.L: WSA-Rust runs Windows' own Plan9 file server (the one
//! WSL's drvfs uses) for WSA's VM on vsock port kPlan9Port, as the Windows user without administrator
//! rights, and the kernel's 9p client mounts each share over a connection of its own (trans=fd).
//!
//! The host keeps one connection open while it shares anything; its end unmounts everything (a newer
//! connection replaces an older one). Every message starts with a magic (uint32, little-endian):
//! - Host -> Android, kListMagic: every share wanted now. A uint32 count, then per share its name in
//!   the Plan9 server (the aname: letters, digits, '-', '_', '.') and its folder's name under
//!   /sdcard/PC (UTF-8, no '/', not starting with '.'), each a uint16 length and the bytes. Shares no
//!   longer listed are unmounted; new ones are mounted once Android's storage is ready.
//! - Android -> Host, kResultMagic: one per share it tried to mount, the folder's name (uint16
//!   length, UTF-8) and an int32: 0, or the errno of the failure.
//!
//! Names are kept as bytes: neither side checks that they are UTF-8.

use crate::wire::{Reader, Writer};
use crate::{port, wire_magic, Error};

/// vsock port `wsa-folders` listens on (`folders/protocol.h:23`; `Folders.h:25`).
pub const PORT: u32 = port(b"WSFD");
/// vsock port of Windows' Plan9 server for WSA's VM (`folders/protocol.h:24`; `Folders.h:26`).
pub const PLAN9_PORT: u32 = port(b"WSP9");
/// `'F','L','D','S'`: the list of shares (`folders/protocol.h:25`; `Folders.cpp:29`).
pub const LIST_MAGIC: u32 = wire_magic(b"FLDS");
/// `'F','R','E','S'`: the result of one mount (`folders/protocol.h:26`; `Folders.cpp:30`).
pub const RESULT_MAGIC: u32 = wire_magic(b"FRES");
/// Most shares in one list (`folders/protocol.h:27`; `Folders.cpp:31`).
pub const MAX_SHARES: u32 = 64;
/// Longest name (share or folder) in a list, bytes (`folders/protocol.h:28`; `folders.cpp:91`).
pub const MAX_NAME_BYTES: usize = 1024;
/// Longest folder name, bytes: Android refuses longer ones (`folders.cpp:103`) and the host makes
/// none longer (`Folders.cpp:32`, `kMaxFolderBytes`).
pub const MAX_FOLDER_BYTES: usize = 255;

/// One share of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Share<'a> {
    /// Its name in the Plan9 server (the aname).
    pub share: &'a [u8],
    /// Its folder's name under /sdcard/PC.
    pub folder: &'a [u8],
}

/// Whether `name` is a share name Android takes (`folders.cpp:96-100`): not empty, ASCII letters,
/// digits, '-', '_', '.'.
#[must_use]
pub fn is_valid_share(name: &[u8]) -> bool {
    !name.is_empty()
        && name
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

/// Whether `name` is a folder name Android takes (`folders.cpp:102-105`): 1..=[`MAX_FOLDER_BYTES`]
/// bytes, not starting with '.', no '/' and no NUL.
#[must_use]
pub fn is_valid_folder(name: &[u8]) -> bool {
    !name.is_empty() && name.len() <= MAX_FOLDER_BYTES && name[0] != b'.' && !name.contains(&b'/') && !name.contains(&0)
}

/// host -> Android: the list of every share wanted now, into `out`; the bytes written.
pub fn encode_list(shares: &[Share<'_>], out: &mut [u8]) -> Result<usize, Error> {
    crate::wire::at_most(shares.len(), MAX_SHARES as usize)?;
    let mut w = Writer::new(out);
    w.u32(LIST_MAGIC)?.u32(shares.len() as u32)?;
    for s in shares {
        if !is_valid_share(s.share) || s.share.len() > MAX_NAME_BYTES {
            return Err(Error::Invalid("WSFD share name"));
        }
        if !is_valid_folder(s.folder) {
            return Err(Error::Invalid("WSFD folder name"));
        }
        w.u16(s.share.len() as u16)?.bytes(s.share)?;
        w.u16(s.folder.len() as u16)?.bytes(s.folder)?;
    }
    Ok(w.position())
}

/// A list of shares, checked; iterate it with [`ShareList::iter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShareList<'a> {
    count: u32,
    body: &'a [u8],
}

impl<'a> ShareList<'a> {
    /// Shares in the list.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.count as usize
    }

    /// Whether the list is empty (nothing shared: Android unmounts everything).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The shares in order.
    #[must_use]
    pub fn iter(&self) -> ShareIter<'a> {
        ShareIter {
            reader: Reader::new(self.body),
            left: self.count,
        }
    }
}

/// Iterator over a checked [`ShareList`].
#[derive(Debug)]
pub struct ShareIter<'a> {
    reader: Reader<'a>,
    left: u32,
}

impl<'a> Iterator for ShareIter<'a> {
    type Item = Share<'a>;

    fn next(&mut self) -> Option<Share<'a>> {
        if self.left == 0 {
            return None;
        }
        self.left -= 1;
        // Checked by decode_list: cannot fail.
        let share = string(&mut self.reader).ok()?;
        let folder = string(&mut self.reader).ok()?;
        Some(Share { share, folder })
    }
}

fn string<'a>(r: &mut Reader<'a>) -> Result<&'a [u8], Error> {
    let len = usize::from(r.u16()?);
    if len == 0 {
        return Err(Error::Invalid("empty WSFD name"));
    }
    crate::wire::at_most(len, MAX_NAME_BYTES)?;
    r.bytes(len)
}

/// Reads a list with Android's checks (`folders.cpp:251-266`): magic, at most [`MAX_SHARES`],
/// every name 1..=[`MAX_NAME_BYTES`] bytes, [`is_valid_share`] and [`is_valid_folder`]. The list and
/// the bytes it took.
pub fn decode_list(bytes: &[u8]) -> Result<(ShareList<'_>, usize), Error> {
    let mut r = Reader::new(bytes);
    crate::wire::magic(LIST_MAGIC, r.u32()?)?;
    let count = r.u32()?;
    crate::wire::at_most(count as usize, MAX_SHARES as usize)?;
    let start = r.position();
    for _ in 0..count {
        if !is_valid_share(string(&mut r)?) {
            return Err(Error::Invalid("WSFD share name"));
        }
        if !is_valid_folder(string(&mut r)?) {
            return Err(Error::Invalid("WSFD folder name"));
        }
    }
    let end = r.position();
    Ok((
        ShareList {
            count,
            body: &bytes[start..end],
        },
        end,
    ))
}

/// Android -> host: the result of one mount.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MountResult<'a> {
    /// The folder's name under /sdcard/PC.
    pub folder: &'a [u8],
    /// 0, or the errno of the failure.
    pub error: i32,
}

impl<'a> MountResult<'a> {
    /// The message's bytes into `out` (`folders.cpp:204-213`); the bytes written.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        let len = u16::try_from(self.folder.len()).map_err(|_| Error::TooLong {
            length: self.folder.len(),
            max: usize::from(u16::MAX),
        })?;
        let mut w = Writer::new(out);
        w.u32(RESULT_MAGIC)?.u16(len)?.bytes(self.folder)?.i32(self.error)?;
        Ok(w.position())
    }

    /// Reads the message as the host does (`Folders.cpp:313-326`: magic checked, any length); the
    /// result and the bytes it took.
    pub fn decode(bytes: &'a [u8]) -> Result<(Self, usize), Error> {
        let mut r = Reader::new(bytes);
        crate::wire::magic(RESULT_MAGIC, r.u32()?)?;
        let len = usize::from(r.u16()?);
        let folder = r.bytes(len)?;
        let error = r.i32()?;
        Ok((Self { folder, error }, r.position()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_4644); // android/.../folders/protocol.h:23; legacy/src/host/Folders.h:25
        assert_eq!(PLAN9_PORT, 0x5753_5039); // folders/protocol.h:24; Folders.h:26
        assert_eq!(LIST_MAGIC, 0x5344_4C46); // folders/protocol.h:25; Folders.cpp:29
        assert_eq!(RESULT_MAGIC, 0x5345_5246); // folders/protocol.h:26; Folders.cpp:30
        assert_eq!(MAX_SHARES, 64); // folders/protocol.h:27; Folders.cpp:31
        assert_eq!(MAX_NAME_BYTES, 1024); // folders/protocol.h:28
        assert_eq!(MAX_FOLDER_BYTES, 255); // Folders.cpp:32; folders.cpp:103
    }

    #[test]
    fn sizes() {
        let mut buf = [0u8; 64];
        assert_eq!(encode_list(&[], &mut buf), Ok(8)); // magic + count
        let r = MountResult { folder: b"C", error: 0 };
        assert_eq!(r.encode(&mut buf), Ok(4 + 2 + 1 + 4));
    }

    #[test]
    fn round_trip() {
        let shares = [
            Share {
                share: b"drive-C",
                folder: b"C",
            },
            Share {
                share: b"folder_1",
                folder: "Fotos de época".as_bytes(),
            },
        ];
        let mut buf = [0u8; 128];
        let n = encode_list(&shares, &mut buf).unwrap();
        let (list, used) = decode_list(&buf[..n]).unwrap();
        assert_eq!((list.len(), used), (2, n));
        assert!(list.iter().eq(shares.iter().copied()));

        let r = MountResult {
            folder: b"D",
            error: -13,
        };
        let n = r.encode(&mut buf).unwrap();
        assert_eq!(MountResult::decode(&buf[..n]), Ok((r, n)));
    }

    #[test]
    fn rejects_bad_input() {
        let mut buf = [0u8; 2048];
        assert!(encode_list(
            &[Share {
                share: b"a b",
                folder: b"x"
            }],
            &mut buf
        )
        .is_err());
        assert!(encode_list(
            &[Share {
                share: b"a",
                folder: b".x"
            }],
            &mut buf
        )
        .is_err());
        assert!(encode_list(
            &[Share {
                share: b"a",
                folder: b"x/y"
            }],
            &mut buf
        )
        .is_err());
        assert!(encode_list(
            &[Share {
                share: b"a",
                folder: &[b'x'; 256]
            }],
            &mut buf
        )
        .is_err());
        let many = [Share {
            share: b"a",
            folder: b"b",
        }; 65];
        assert!(matches!(
            encode_list(&many, &mut buf),
            Err(Error::TooLong { length: 65, max: 64 })
        ));

        let n = encode_list(
            &[Share {
                share: b"s",
                folder: b"f",
            }],
            &mut buf,
        )
        .unwrap();
        let mut bad = buf;
        bad[0] = 0;
        assert!(matches!(decode_list(&bad[..n]), Err(Error::BadMagic { .. })));
        assert!(matches!(decode_list(&buf[..n - 1]), Err(Error::Truncated { .. })));
        let mut too_many = buf;
        too_many[4] = 65;
        assert!(matches!(decode_list(&too_many[..n]), Err(Error::TooLong { .. })));
        // A name longer than MAX_NAME_BYTES.
        let mut long = [0u8; 16];
        long[..4].copy_from_slice(&LIST_MAGIC.to_le_bytes());
        long[4] = 1;
        long[8..10].copy_from_slice(&1025u16.to_le_bytes());
        assert!(matches!(
            decode_list(&long),
            Err(Error::TooLong {
                length: 1025,
                max: 1024
            })
        ));
        assert!(matches!(
            MountResult::decode(&LIST_MAGIC.to_le_bytes()),
            Err(Error::BadMagic { .. })
        ));
    }
}
