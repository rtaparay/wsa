// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSAP`: installing and managing Android apps from Windows, through `wsa-elevated`.
//!
//! Spec: `android/device/wsa/wsa_x86_64/elevate/protocol.h:91-166` (the Windows side,
//! `legacy/src/apk/Transfer.h`, points there; `Transfer.cpp:35-44` repeats the constants). Receiver
//! checks from `elevate/exec.cpp:178-198,662-741`. From `protocol.h`:
//!
//! Installing Android apps from Windows (WSA-Rust.exe install-apk, a double click on an .apk, .apks
//! or .xapk file): WSA-Rust on Windows connects to vsock port "WSAP" and sends an InstallHeader,
//! the package name (for its OBB folder), then for each file an InstallFile, its name and its bytes.
//! The daemon takes connections from the Windows host only (peer CID 2) and hands the connection to
//! wsa-elevate-exec --install, which stores the files, installs the APKs with the package manager
//! (as `adb install-multiple` does) and moves the OBB files to `Android/obb/<package>`. It answers
//! kInstallReceived alone once every byte arrived, then the result: one status byte, a uint16
//! length and the package manager's message. All numbers little-endian.
//!
//! The same header, with other magics ([`RequestKind`]), carries the other requests:
//!
//! - **Query** (`WSAQ`): which version of an app is installed, asked before the dialog on Windows
//!   shows: an InstallHeader with this magic and no files, and the package name. The answer:
//!   kInstallDone with `"<versionCode>\n<versionName>"`, or kNotInstalled, or kNotReady - a query
//!   never waits for the end of the boot.
//! - **List** (`WSAL`), **Uninstall** (`WSAU`), **Clear** (`WSAC`): the user's apps, managed from
//!   Windows; the package name is empty for the list. They wait for the end of the boot as an
//!   installation does. Answers: kInstallDone with the list (`"<package> <versionCode> <label>"`
//!   lines; the label, last as it may have spaces, is left out when the list would not fit in one
//!   answer) or the package manager's message, kInstallFailed with its message.
//! - **InstalledPackages** (`WSAP`): all installed packages for user 0, including system apps. The
//!   answer keeps pm's package: lines.
//! - **RefreshGooglePlay** (`WSAG`): refreshes the compliance verdict caches for Google Play on the
//!   primary user after registration and has Play services check in with Google at once. No package
//!   name or files. kInstallDone carries Google's answer at that check-in, one "name=value\n" line
//!   each: android_id, uncertified_status ("1" while Google lets the ID in) and
//!   uncertified_status_expiration_time_ms; a value is empty when Play services keep none.
//! - **Developer** (`WSAD`): WSA's developer mode switched while Android runs: `count` 1 (on) or 0
//!   (off) and no package name. Android gets what WSA's own switch gives it: Developer options and
//!   adb on or off, adb over Wi-Fi off; adbd listens on vsock 5555 ([`crate::adb`]). Answers:
//!   kInstallDone, kNotReady (Android is still starting), kInstallFailed with the message.
//!
//! Not covered: the named pipe between `WSA-Rust.exe` and the background host that relays these
//! bytes (`Transfer.cpp:47-49`, request bytes `'I'`/`'Q'`, progress bytes `'A'`/`'C'`/`'N'`): it is
//! local to Windows, not a vsock wire format.

use crate::wire::{room, Reader, Writer};
use crate::{port, wire_magic, Error};

/// vsock port `wsa-elevated` listens on (`elevate/protocol.h:100`; `Transfer.h:24`).
pub const PORT: u32 = port(b"WSAP");
/// `wsa-elevate-exec --install` serves the connection (`elevate/protocol.h:106`).
pub const OPTION: &str = "--install";
/// Version of [`InstallHeader`] (`elevate/protocol.h:102`; `Transfer.cpp:43`).
pub const VERSION: u32 = 1;
/// Most files in one installation (`elevate/protocol.h:103`).
pub const MAX_FILES: u32 = 64;
/// Longest package or file name, bytes (`elevate/protocol.h:104`).
pub const MAX_NAME: u32 = 255;
/// Most bytes of all files of one installation (`elevate/protocol.h:105`).
pub const MAX_BYTES: u64 = 16 << 30;
/// Longest answer message: its length is a u16 (`exec.cpp:179`).
pub const MAX_MESSAGE: usize = 0xFFFF;

/// `'W','S','A','I'`: install (`elevate/protocol.h:101`; `Transfer.cpp:35`).
pub const INSTALL_MAGIC: u32 = wire_magic(b"WSAI");
/// `'W','S','A','Q'`: query the installed version (`elevate/protocol.h:139`; `Transfer.cpp:36`).
pub const QUERY_MAGIC: u32 = wire_magic(b"WSAQ");
/// `'W','S','A','L'`: list the user's apps (`elevate/protocol.h:146`; `Transfer.cpp:37`).
pub const LIST_MAGIC: u32 = wire_magic(b"WSAL");
/// `'W','S','A','U'`: uninstall (`elevate/protocol.h:147`; `Transfer.cpp:38`).
pub const UNINSTALL_MAGIC: u32 = wire_magic(b"WSAU");
/// `'W','S','A','C'`: clear the app's data (`elevate/protocol.h:148`; `Transfer.cpp:39`).
pub const CLEAR_MAGIC: u32 = wire_magic(b"WSAC");
/// `'W','S','A','P'`: every installed package (`elevate/protocol.h:150`; `Transfer.cpp:41`).
pub const INSTALLED_PACKAGES_MAGIC: u32 = wire_magic(b"WSAP");
/// `'W','S','A','G'`: refresh Google Play's verdicts (`elevate/protocol.h:158`; `Transfer.cpp:42`).
pub const REFRESH_GOOGLE_PLAY_MAGIC: u32 = wire_magic(b"WSAG");
/// `'W','S','A','D'`: developer mode on or off (`elevate/protocol.h:166`; `Transfer.cpp:40`).
pub const DEVELOPER_MAGIC: u32 = wire_magic(b"WSAD");

wire_enum! {
    /// The request an [`InstallHeader`] makes, by its magic.
    pub enum RequestKind: u32 as "WSAP magic" {
        /// Install files (`count` 1..=[`MAX_FILES`]).
        Install = INSTALL_MAGIC,
        /// The installed version of the package.
        Query = QUERY_MAGIC,
        /// The user's apps (no package name).
        List = LIST_MAGIC,
        /// Uninstall the package.
        Uninstall = UNINSTALL_MAGIC,
        /// Clear the package's data.
        Clear = CLEAR_MAGIC,
        /// Every installed package (no package name, no files).
        InstalledPackages = INSTALLED_PACKAGES_MAGIC,
        /// Refresh Google Play's verdicts (no package name, no files).
        RefreshGooglePlay = REFRESH_GOOGLE_PLAY_MAGIC,
        /// Developer mode: `count` 1 on, 0 off (no package name).
        Developer = DEVELOPER_MAGIC,
    }
}

wire_enum! {
    /// The kind of an [`InstallFile`] (`elevate/protocol.h:115-118`).
    pub enum FileKind: u32 as "WSAP file kind" {
        /// The base APK or a split.
        Apk = 0,
        /// An expansion file: `Android/obb/<package>/<name>`.
        Obb = 1,
    }
}

wire_enum! {
    /// The status byte of an answer (`elevate/protocol.h:126-133`; `Transfer.cpp:44`).
    pub enum Status: u8 as "WSAP status" {
        /// Every file arrived; the package manager installs them now (sent alone, before the result).
        Received = b'R',
        /// Done; the message is the answer.
        Done = b'O',
        /// The package manager refused (its message follows).
        Failed = b'F',
        /// The request was malformed.
        Invalid = b'I',
        /// A query: the package is not installed.
        NotInstalled = b'N',
        /// A query: Android has not finished starting.
        NotReady = b'U',
    }
}

/// The 16-byte header of every request (`elevate/protocol.h:108-113`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstallHeader {
    /// A [`RequestKind`] magic.
    pub magic: u32,
    /// [`VERSION`].
    pub version: u32,
    /// Files that follow (for [`RequestKind::Developer`]: 1 on, 0 off).
    pub count: u32,
    /// Bytes of the package name right after this header.
    pub package_length: u32,
}

impl InstallHeader {
    /// Bytes on the wire.
    pub const SIZE: usize = 16;

    /// A header of this kind and [`VERSION`].
    #[must_use]
    pub const fn new(kind: RequestKind, count: u32, package_length: u32) -> Self {
        Self {
            magic: kind as u32,
            version: VERSION,
            count,
            package_length,
        }
    }

    /// The header for developer mode on or off.
    #[must_use]
    pub const fn developer(enabled: bool) -> Self {
        Self::new(RequestKind::Developer, enabled as u32, 0)
    }

    /// The header's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        for (chunk, word) in out
            .chunks_exact_mut(4)
            .zip([self.magic, self.version, self.count, self.package_length])
        {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    /// Reads a header with the checks of `exec.cpp:662-705`: a known magic, [`VERSION`], and per
    /// kind - no package name and no files for `InstalledPackages` and `RefreshGooglePlay`; no
    /// package name and `count` 0 or 1 for `Developer`; `count` 1..=[`MAX_FILES`] for `Install`;
    /// a package name of 1..=[`MAX_NAME`] bytes for every kind but `List` (which may have none).
    /// `count` is not checked for `Query`, `List`, `Uninstall` and `Clear`, as in `exec.cpp`.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        let header = Self {
            magic: r.u32()?,
            version: r.u32()?,
            count: r.u32()?,
            package_length: r.u32()?,
        };
        let kind = RequestKind::try_from(header.magic).map_err(|_| Error::BadMagic {
            expected: INSTALL_MAGIC,
            found: header.magic,
        })?;
        if header.version != VERSION {
            return Err(Error::BadVersion {
                expected: VERSION,
                found: header.version,
            });
        }
        match kind {
            RequestKind::InstalledPackages | RequestKind::RefreshGooglePlay => {
                if header.package_length != 0 || header.count != 0 {
                    return Err(Error::Invalid("WSAP request without package or files"));
                }
            }
            RequestKind::Developer => {
                if header.package_length != 0 || header.count > 1 {
                    return Err(Error::Invalid("WSAP developer mode request"));
                }
            }
            RequestKind::Install
            | RequestKind::Query
            | RequestKind::List
            | RequestKind::Uninstall
            | RequestKind::Clear => {
                if kind == RequestKind::Install {
                    if header.count == 0 {
                        return Err(Error::Invalid("WSAP installation without files"));
                    }
                    crate::wire::at_most(header.count as usize, MAX_FILES as usize)?;
                }
                if kind != RequestKind::List && header.package_length == 0 {
                    return Err(Error::Invalid("WSAP request without package"));
                }
                crate::wire::at_most(header.package_length as usize, MAX_NAME as usize)?;
            }
        }
        Ok(header)
    }

    /// The request's kind.
    pub fn kind(&self) -> Result<RequestKind, Error> {
        RequestKind::try_from(self.magic)
    }
}

/// The 16-byte record before each file of an installation (`elevate/protocol.h:120-124`); then the
/// name (`name_length` bytes), then `size` bytes.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstallFile {
    /// [`FileKind`], raw.
    pub kind: u32,
    /// Bytes of the name: [A-Za-z0-9._-], not starting with '.'.
    pub name_length: u32,
    /// Bytes of the file.
    pub size: u64,
}

impl InstallFile {
    /// Bytes on the wire.
    pub const SIZE: usize = 16;

    /// The record's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[..4].copy_from_slice(&self.kind.to_le_bytes());
        out[4..8].copy_from_slice(&self.name_length.to_le_bytes());
        out[8..].copy_from_slice(&self.size.to_le_bytes());
        out
    }

    /// Reads a record with the checks of `exec.cpp:738-739`: a known kind, a name of
    /// 1..=[`MAX_NAME`] bytes, and a size that keeps the installation's `total_so_far` at most
    /// [`MAX_BYTES`].
    pub fn decode(bytes: &[u8], total_so_far: u64) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        let file = Self {
            kind: r.u32()?,
            name_length: r.u32()?,
            size: r.u64()?,
        };
        FileKind::try_from(file.kind)?;
        if file.name_length == 0 {
            return Err(Error::Invalid("empty WSAP file name"));
        }
        crate::wire::at_most(file.name_length as usize, MAX_NAME as usize)?;
        if file.size > MAX_BYTES.saturating_sub(total_so_far) {
            return Err(Error::TooLong {
                length: usize::try_from(total_so_far.saturating_add(file.size)).unwrap_or(usize::MAX),
                max: usize::try_from(MAX_BYTES).unwrap_or(usize::MAX),
            });
        }
        Ok(file)
    }
}

/// Whether `name` is a file name the daemon takes (`exec.cpp:187-191`): 1..=[`MAX_NAME`] bytes of
/// [A-Za-z0-9._-], not starting with '.'.
#[must_use]
pub fn is_valid_file_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME as usize
        && name[0] != b'.'
        && name
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// Whether `name` is a package name the daemon takes (`exec.cpp:194-198`): 1..=[`MAX_NAME`] bytes
/// of [A-Za-z0-9._] with at least one '.'.
#[must_use]
pub fn is_valid_package(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME as usize
        && name.contains(&b'.')
        && name
            .iter()
            .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_'))
}

/// A request header and its package name into `out`; the bytes written (files follow with
/// [`encode_file`]).
pub fn encode_request(kind: RequestKind, count: u32, package: &str, out: &mut [u8]) -> Result<usize, Error> {
    crate::wire::at_most(package.len(), MAX_NAME as usize)?;
    let header = InstallHeader::new(kind, count, package.len() as u32);
    let mut w = Writer::new(out);
    w.bytes(&header.encode())?.bytes(package.as_bytes())?;
    Ok(w.position())
}

/// A file's record and name into `out`; the bytes written (its `size` bytes follow).
pub fn encode_file(kind: FileKind, name: &str, size: u64, out: &mut [u8]) -> Result<usize, Error> {
    if !is_valid_file_name(name.as_bytes()) {
        return Err(Error::Invalid("WSAP file name"));
    }
    let record = InstallFile {
        kind: kind.raw(),
        name_length: name.len() as u32,
        size,
    };
    let mut w = Writer::new(out);
    w.bytes(&record.encode())?.bytes(name.as_bytes())?;
    Ok(w.position())
}

/// The daemon's answer: one status byte, a u16 length and the message, into `out`; the bytes
/// written. A message above [`MAX_MESSAGE`] is [`Error::TooLong`] (`exec.cpp` cuts it).
pub fn encode_answer(status: Status, message: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    crate::wire::at_most(message.len(), MAX_MESSAGE)?;
    let total = 3 + message.len();
    room(out, total)?;
    out[0] = status.raw();
    out[1..3].copy_from_slice(&(message.len() as u16).to_le_bytes());
    out[3..total].copy_from_slice(message);
    Ok(total)
}

/// An answer as the host reads it (`Transfer.cpp:149-163`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer<'a> {
    /// Whether [`Status::Received`] came first, alone.
    pub received: bool,
    /// The result's status.
    pub status: Status,
    /// The message (UTF-8 from the package manager, or the query's / list's text).
    pub message: &'a [u8],
}

/// Reads an answer, with an optional [`Status::Received`] byte before it; the answer and the bytes
/// it took.
pub fn decode_answer(bytes: &[u8]) -> Result<(Answer<'_>, usize), Error> {
    let mut r = Reader::new(bytes);
    let mut status = Status::try_from(r.u8()?)?;
    let received = status == Status::Received;
    if received {
        status = Status::try_from(r.u8()?)?;
    }
    let len = usize::from(r.u16()?);
    let message = r.bytes(len)?;
    Ok((
        Answer {
            received,
            status,
            message,
        },
        r.position(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_4150); // android/.../elevate/protocol.h:100; legacy/src/apk/Transfer.h:24
        assert_eq!(INSTALL_MAGIC, 0x4941_5357); // protocol.h:101; Transfer.cpp:35
        assert_eq!(VERSION, 1); // protocol.h:102; Transfer.cpp:43
        assert_eq!(MAX_FILES, 64); // protocol.h:103
        assert_eq!(MAX_NAME, 255); // protocol.h:104
        assert_eq!(MAX_BYTES, 16 << 30); // protocol.h:105
        assert_eq!(QUERY_MAGIC, 0x5141_5357); // protocol.h:139; Transfer.cpp:36
        assert_eq!(LIST_MAGIC, 0x4C41_5357); // protocol.h:146; Transfer.cpp:37
        assert_eq!(UNINSTALL_MAGIC, 0x5541_5357); // protocol.h:147; Transfer.cpp:38
        assert_eq!(CLEAR_MAGIC, 0x4341_5357); // protocol.h:148; Transfer.cpp:39
        assert_eq!(INSTALLED_PACKAGES_MAGIC, 0x5041_5357); // protocol.h:150; Transfer.cpp:41
        assert_eq!(REFRESH_GOOGLE_PLAY_MAGIC, 0x4741_5357); // protocol.h:158; Transfer.cpp:42
        assert_eq!(DEVELOPER_MAGIC, 0x4441_5357); // protocol.h:166; Transfer.cpp:40
        assert_eq!((FileKind::Apk.raw(), FileKind::Obb.raw()), (0, 1)); // protocol.h:116-117
                                                                        // protocol.h:127-132; Transfer.cpp:44
        assert_eq!(
            Status::ALL.iter().map(|s| s.raw()).collect::<std::vec::Vec<_>>(),
            b"ROFINU"
        );
    }

    #[test]
    fn sizes() {
        assert_eq!(core::mem::size_of::<InstallHeader>(), InstallHeader::SIZE);
        assert_eq!(core::mem::size_of::<InstallFile>(), InstallFile::SIZE);
        assert_eq!(InstallHeader::developer(true).encode().len(), 16);
    }

    #[test]
    fn round_trip() {
        let mut buf = [0u8; 128];
        let n = encode_request(RequestKind::Install, 2, "com.example.game", &mut buf).unwrap();
        assert_eq!(n, 16 + 16);
        let h = InstallHeader::decode(&buf[..n]).unwrap();
        assert_eq!((h.kind(), h.count, h.package_length), (Ok(RequestKind::Install), 2, 16));
        assert_eq!(&buf[16..n], b"com.example.game");

        let n = encode_file(FileKind::Obb, "main.1.com.example.game.obb", 1 << 33, &mut buf).unwrap();
        let f = InstallFile::decode(&buf[..n], 0).unwrap();
        assert_eq!((f.kind, f.name_length as usize, f.size), (1, n - 16, 1 << 33));

        for header in [
            InstallHeader::developer(false),
            InstallHeader::new(RequestKind::List, 0, 0),
            InstallHeader::new(RequestKind::RefreshGooglePlay, 0, 0),
            InstallHeader::new(RequestKind::Query, 0, 7),
        ] {
            assert_eq!(InstallHeader::decode(&header.encode()), Ok(header));
        }

        let mut out = [0u8; 32];
        let n = encode_answer(Status::Done, b"Success", &mut out).unwrap();
        assert_eq!(
            decode_answer(&out[..n]),
            Ok((
                Answer {
                    received: false,
                    status: Status::Done,
                    message: b"Success"
                },
                n
            ))
        );
        let with_received = [b'R', b'F', 2, 0, b'n', b'o'];
        let (a, used) = decode_answer(&with_received).unwrap();
        assert_eq!(
            (a.received, a.status, a.message, used),
            (true, Status::Failed, &b"no"[..], 6)
        );

        assert!(is_valid_package(b"org.wsanext.registration"));
        assert!(!is_valid_package(b"nodots"));
        assert!(is_valid_file_name(b"split_config.x86_64.apk"));
        assert!(!is_valid_file_name(b".hidden"));
        assert!(!is_valid_file_name(b"a/b"));
    }

    #[test]
    fn rejects_bad_input() {
        let mut bad = InstallHeader::new(RequestKind::Install, 1, 5).encode();
        bad[0] = b'X';
        assert!(matches!(InstallHeader::decode(&bad), Err(Error::BadMagic { .. })));
        let mut h = InstallHeader::new(RequestKind::Install, 1, 5);
        h.version = 2;
        assert!(matches!(
            InstallHeader::decode(&h.encode()),
            Err(Error::BadVersion { expected: 1, found: 2 })
        ));
        let too_many = InstallHeader::new(RequestKind::Install, 65, 5);
        assert!(matches!(
            InstallHeader::decode(&too_many.encode()),
            Err(Error::TooLong { length: 65, max: 64 })
        ));
        assert!(InstallHeader::decode(&InstallHeader::new(RequestKind::Install, 0, 5).encode()).is_err());
        let long = InstallHeader::new(RequestKind::Uninstall, 0, 256);
        assert!(matches!(
            InstallHeader::decode(&long.encode()),
            Err(Error::TooLong { .. })
        ));
        assert!(InstallHeader::decode(&InstallHeader::new(RequestKind::Clear, 0, 0).encode()).is_err());
        assert!(InstallHeader::decode(&InstallHeader::new(RequestKind::Developer, 2, 0).encode()).is_err());
        assert!(InstallHeader::decode(&InstallHeader::new(RequestKind::InstalledPackages, 0, 1).encode()).is_err());
        assert!(matches!(
            InstallHeader::decode(&[0; 15]),
            Err(Error::Truncated { needed: 16, .. })
        ));

        let f = InstallFile {
            kind: 2,
            name_length: 3,
            size: 1,
        };
        assert!(matches!(
            InstallFile::decode(&f.encode(), 0),
            Err(Error::UnknownValue { .. })
        ));
        let f = InstallFile {
            kind: 0,
            name_length: 256,
            size: 1,
        };
        assert!(matches!(
            InstallFile::decode(&f.encode(), 0),
            Err(Error::TooLong { .. })
        ));
        let f = InstallFile {
            kind: 0,
            name_length: 3,
            size: MAX_BYTES,
        };
        assert!(InstallFile::decode(&f.encode(), 0).is_ok());
        assert!(matches!(
            InstallFile::decode(&f.encode(), 1),
            Err(Error::TooLong { .. })
        ));

        let mut buf = [0u8; 64];
        assert!(encode_file(FileKind::Apk, "../x.apk", 1, &mut buf).is_err());
        assert!(matches!(
            decode_answer(b"O\x05\x00abc"),
            Err(Error::Truncated { needed: 8, .. })
        ));
        assert!(matches!(decode_answer(b"Z\x00\x00"), Err(Error::UnknownValue { .. })));
    }
}
