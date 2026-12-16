// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSEV`: elevation bridge (host) and Android's elevation daemon `wsa-elevated` (guest), plus the
//! daemon's local socket ([`local`]).
//!
//! Spec: `legacy/src/biometrics/ElevationProtocol.h` (namespace `WN::Bio::Elevation`), mirrored by
//! hand in `android/device/wsa/wsa_x86_64/elevate/elevated.cpp:53-76` (the Android
//! `elevate/protocol.h` describes only the local socket and the other `wsa-elevated` ports). From
//! `ElevationProtocol.h`:
//!
//! Wire protocol between the elevation bridge (host) and Android's elevation daemon
//! (wsa-elevated, guest) over a Hyper-V socket: the daemon listens on vsock port "WSEV", the bridge
//! connects while WSA runs and root for Android apps is turned on in WSA-Rust.
//!
//! An app asks for root with /system_ext/bin/0 (root is uid 0); the daemon learns who asks from the
//! kernel (the socket's peer credentials), never from the app, and asks the bridge. The bridge
//! shows Windows Hello with its own text naming the app and the command; only a verified answer
//! lets the daemon start the process as root.
//!
//! Every message is an 8-byte header followed by a payload of at most [`MAX_PAYLOAD`] bytes.
//!
//! | Direction        | Op            | Payload / status                                         |
//! |------------------|---------------|----------------------------------------------------------|
//! | daemon -> bridge | `Request`     | u32 id, u32 uid, u16 length + package(s) (UTF-8), u16 length + command (UTF-8; empty: an interactive shell) |
//! | bridge -> daemon | `Answer`      | status, u32 id                                           |
//! | daemon -> bridge | `Cancel`      | u32 id: the app gave up waiting; the dialog closes        |
//! | bridge -> daemon | `Config`      | status bit 0: "su for root apps" (the daemon links /dev/wsa/bin/su -> 0 while the bridge stays connected); bit 1: Magisk mode, read only with bit 7 set (older bridges send 0 or 1); bit 2: KernelSU-Next mode, read only with bit 6 set |
//! | daemon -> bridge | `Config`      | reply to one with bit 7 or 6: bit 7 and bit 1 = Magisk mode is on in Android now; bit 6 (only when the image has KernelSU-Next's module) and bit 2 = KernelSU-Next mode is on. Older daemons know bit 7 only. |
//! | bridge -> daemon | `MagiskApk`   | payloadLen 0, then u32 length and the APK (at most [`MAX_APK`]); the daemon keeps it in /data/adb/wsa-magisk for wsa-magisk |
//! | bridge -> daemon | `KernelSuApk` | the same with KernelSU-Next's manager: /data/adb/wsa-kernelsu |
//! | daemon -> bridge | `MagiskApk`, `KernelSuApk` | status 1 stored, 2 failed                   |
//!
//! Receivers: the bridge drops the connection on a bad magic or a payload above [`MAX_PAYLOAD`]
//! (`ElevationBridge.cpp:202`) and ignores bytes after the command (`ElevationBridge.cpp:61-80`).
//! The daemon drops it on a bad magic or a payload above [`DAEMON_MAX_HOST_PAYLOAD`]
//! (`elevated.cpp:259`) and reads the id from the first four payload bytes.

use crate::wire::{op_frame, room, Reader, Writer};
use crate::{port, wire_magic, Error};

/// vsock port the daemon listens on (`ElevationProtocol.h:33`; `elevated.cpp:55`).
pub const PORT: u32 = port(b"WSEV");
/// `'W','S','E','V'` in little-endian (`ElevationProtocol.h:34`; `elevated.cpp:56`).
pub const MAGIC: u32 = wire_magic(b"WSEV");
/// The daemon cuts the package list and the command it sends to this many bytes each
/// (`elevated.cpp:76`, `kMaxShown`; also `ElevationProtocol.h` `kMaxShown` since the fix below).
pub const DAEMON_MAX_SHOWN: usize = 1024;
/// Largest payload, bytes: the largest request the daemon sends, 4 (id) + 4 (uid) + 2 + 1024 +
/// 2 + 1024 = 2060 (`ElevationProtocol.h` `kMaxPayload`). It was 2048 in both the C++ and the
/// first port, and a request with both texts near their maximum dropped the connection (legacy
/// bug L1 in docs/plan-migracion-rust.md, fixed 2026-12-13).
pub const MAX_PAYLOAD: u16 = (4 + 4 + 2 + DAEMON_MAX_SHOWN + 2 + DAEMON_MAX_SHOWN) as u16;
/// Largest payload the daemon reads from the bridge (`elevated.cpp:259`, derived: not in a header).
pub const DAEMON_MAX_HOST_PAYLOAD: u16 = 64;

/// `Config` bit 0: "su for root apps" (`ElevationProtocol.h:46`).
pub const CONFIG_SU: u8 = 0x01;
/// `Config` bit 1: Magisk mode, read only with [`CONFIG_KNOWS_MAGISK`] (`ElevationProtocol.h:46`).
pub const CONFIG_MAGISK: u8 = 0x02;
/// `Config` bit 2: KernelSU-Next mode, read only with [`CONFIG_KNOWS_KERNEL_SU`] (`ElevationProtocol.h:46`).
pub const CONFIG_KERNEL_SU: u8 = 0x04;
/// `Config` bit 6: the KernelSU-Next bit is meaningful (`ElevationProtocol.h:47`).
pub const CONFIG_KNOWS_KERNEL_SU: u8 = 0x40;
/// `Config` bit 7: the Magisk bit is meaningful (`ElevationProtocol.h:47`).
pub const CONFIG_KNOWS_MAGISK: u8 = 0x80;
/// Status of the daemon's `MagiskApk` / `KernelSuApk` reply: stored (`ElevationProtocol.h:48`).
pub const APK_STORED: u8 = 1;
/// Status of the daemon's `MagiskApk` / `KernelSuApk` reply: failed (`elevated.cpp:67`; only in
/// the comment of `ElevationProtocol.h:27`).
pub const APK_FAILED: u8 = 2;
/// Largest APK the bridge sends, bytes (`ElevationProtocol.h:49`; `elevated.cpp:68`).
pub const MAX_APK: u32 = 64 << 20;

wire_enum! {
    /// The operation of a frame (`ElevationProtocol.h:37-44`; `elevated.cpp:57,66`).
    pub enum Op: u8 as "WSEV op" {
        /// daemon -> bridge: an app asks for root.
        Request = 1,
        /// bridge -> daemon: the decision.
        Answer = 2,
        /// daemon -> bridge: the app gave up waiting.
        Cancel = 3,
        /// Both ways: modes and their state.
        Config = 4,
        /// bridge -> daemon: the Magisk APK; daemon -> bridge: stored or not.
        MagiskApk = 5,
        /// bridge -> daemon: KernelSU-Next's manager APK; daemon -> bridge: stored or not.
        KernelSuApk = 6,
    }
}

wire_enum! {
    /// The status of an `Answer` (`ElevationProtocol.h:51-56`; `elevated.cpp:74`).
    pub enum Status: u8 as "WSEV status" {
        /// Windows Hello verified the user.
        Granted = 1,
        /// The user canceled, or verification failed.
        Denied = 2,
        /// Windows Hello is not set up.
        NotAvailable = 3,
        /// Another request is being decided.
        Busy = 4,
    }
}

/// The 8-byte header of every message (`ElevationProtocol.h:58-64`; `elevated.cpp:112-118`,
/// `HostFrame`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FrameHeader {
    /// [`MAGIC`].
    pub magic: u32,
    /// [`Op`], raw.
    pub op: u8,
    /// [`Status`], `Config` bits or an APK status, raw.
    pub status: u8,
    /// Payload bytes after the header, at most [`MAX_PAYLOAD`].
    pub payload_len: u16,
}

impl FrameHeader {
    /// Bytes on the wire.
    pub const SIZE: usize = 8;

    /// A header with [`MAGIC`].
    #[must_use]
    pub const fn new(op: Op, status: u8, payload_len: u16) -> Self {
        Self {
            magic: MAGIC,
            op: op as u8,
            status,
            payload_len,
        }
    }

    /// The header's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        op_frame::encode(self.magic, self.op, self.status, self.payload_len)
    }

    /// Reads a header, checking the magic and that the payload is at most [`MAX_PAYLOAD`].
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (op, status, payload_len) = op_frame::decode(bytes, MAGIC, MAX_PAYLOAD)?;
        Ok(Self {
            magic: MAGIC,
            op,
            status,
            payload_len,
        })
    }

    /// The operation.
    pub fn op(&self) -> Result<Op, Error> {
        Op::try_from(self.op)
    }

    /// The status byte as an `Answer` [`Status`].
    pub fn status(&self) -> Result<Status, Error> {
        Status::try_from(self.status)
    }
}

/// The payload of a `Request` (daemon -> bridge).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request<'a> {
    /// The request's id, echoed by `Answer` and `Cancel`.
    pub id: u32,
    /// The uid of the app that asks (from the kernel, `SO_PEERCRED`).
    pub uid: u32,
    /// The app's package(s), UTF-8 as the daemon sends it (not checked here).
    pub packages: &'a [u8],
    /// The command, UTF-8; empty: an interactive shell.
    pub command: &'a [u8],
}

impl<'a> Request<'a> {
    /// Payload bytes.
    #[must_use]
    pub const fn payload_len(&self) -> usize {
        4 + 4 + 2 + self.packages.len() + 2 + self.command.len()
    }

    /// The whole frame (header and payload) into `out`; the bytes written. A payload above
    /// [`MAX_PAYLOAD`] is [`Error::TooLong`]: texts longer than [`DAEMON_MAX_SHOWN`], which the
    /// daemon never sends.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        let len = self.payload_len();
        let payload_len = u16::try_from(len)
            .ok()
            .filter(|&n| n <= MAX_PAYLOAD)
            .ok_or(Error::TooLong {
                length: len,
                max: usize::from(MAX_PAYLOAD),
            })?;
        room(out, FrameHeader::SIZE + len)?;
        let mut w = Writer::new(out);
        w.bytes(&FrameHeader::new(Op::Request, 0, payload_len).encode())?;
        w.u32(self.id)?.u32(self.uid)?;
        w.u16(self.packages.len() as u16)?.bytes(self.packages)?;
        w.u16(self.command.len() as u16)?.bytes(self.command)?;
        Ok(w.position())
    }

    /// Reads a `Request` payload as the bridge does (`ElevationBridge.cpp:61-80`): bytes after the
    /// command are ignored.
    pub fn decode_payload(payload: &'a [u8]) -> Result<Self, Error> {
        let mut r = Reader::new(payload);
        let id = r.u32()?;
        let uid = r.u32()?;
        let n = usize::from(r.u16()?);
        let packages = r.bytes(n)?;
        let n = usize::from(r.u16()?);
        let command = r.bytes(n)?;
        Ok(Self {
            id,
            uid,
            packages,
            command,
        })
    }
}

/// A frame whose payload is a request id: `Answer` (bridge -> daemon) or `Cancel` (daemon -> bridge).
#[must_use]
pub fn encode_id_frame(op: Op, status: u8, id: u32) -> [u8; FrameHeader::SIZE + 4] {
    let mut out = [0u8; FrameHeader::SIZE + 4];
    out[..FrameHeader::SIZE].copy_from_slice(&FrameHeader::new(op, status, 4).encode());
    out[FrameHeader::SIZE..].copy_from_slice(&id.to_le_bytes());
    out
}

/// bridge -> daemon `Answer`: the decision on request `id`.
#[must_use]
pub fn encode_answer(status: Status, id: u32) -> [u8; FrameHeader::SIZE + 4] {
    encode_id_frame(Op::Answer, status.raw(), id)
}

/// daemon -> bridge `Cancel` of request `id`.
#[must_use]
pub fn encode_cancel(id: u32) -> [u8; FrameHeader::SIZE + 4] {
    encode_id_frame(Op::Cancel, 0, id)
}

/// The request id at the start of an `Answer` or `Cancel` payload (at least 4 bytes, as the
/// daemon checks at `elevated.cpp:273`).
pub fn decode_id(payload: &[u8]) -> Result<u32, Error> {
    Reader::new(payload).u32()
}

/// `Config` (both ways): the bits are [`CONFIG_SU`] and the others; no payload.
#[must_use]
pub fn encode_config(bits: u8) -> [u8; FrameHeader::SIZE] {
    FrameHeader::new(Op::Config, bits, 0).encode()
}

/// bridge -> daemon `MagiskApk` / `KernelSuApk`: the header (payload length 0) and the u32 length
/// of the APK bytes that follow. Lengths 0 and above [`MAX_APK`] are refused, as the daemon does
/// (`elevated.cpp:302`).
pub fn encode_apk_preamble(op: Op, length: u32) -> Result<[u8; FrameHeader::SIZE + 4], Error> {
    if !matches!(op, Op::MagiskApk | Op::KernelSuApk) {
        return Err(Error::Invalid("APK operation"));
    }
    check_apk_length(length)?;
    let mut out = [0u8; FrameHeader::SIZE + 4];
    out[..FrameHeader::SIZE].copy_from_slice(&FrameHeader::new(op, 0, 0).encode());
    out[FrameHeader::SIZE..].copy_from_slice(&length.to_le_bytes());
    Ok(out)
}

/// The u32 APK length that follows a `MagiskApk` / `KernelSuApk` header from the bridge, checked
/// against 1..=[`MAX_APK`].
pub fn decode_apk_length(bytes: &[u8]) -> Result<u32, Error> {
    let length = Reader::new(bytes).u32()?;
    check_apk_length(length)?;
    Ok(length)
}

const fn check_apk_length(length: u32) -> Result<(), Error> {
    if length == 0 {
        return Err(Error::Invalid("empty APK"));
    }
    if length > MAX_APK {
        return Err(Error::TooLong {
            length: length as usize,
            max: MAX_APK as usize,
        });
    }
    Ok(())
}

/// The daemon's local socket `/dev/socket/wsa_elevate`, between `/system_ext/bin/0` (and the
/// registration app) and `wsa-elevated`. Not a vsock bridge: inside Android only, ported for a
/// future Rust daemon.
///
/// Spec: `android/device/wsa/wsa_x86_64/elevate/protocol.h:17-89` (namespace `wsa::elevate`):
///
/// ```text
///   0 (in the app's process)  --unix socket /dev/socket/wsa_elevate-->  wsa-elevated (daemon)
///   wsa-elevated  --vsock "WSEV"-->  WSA-Rust.exe host (Windows Hello with the app and the command)
///   granted: wsa-elevated starts wsa-elevate-exec, whose executable enters the elevated domain;
///   it takes the client's terminal or stdio from the client process itself (pidfd_getfd) and
///   runs the command. The client relays the terminal, the exit status and, without a terminal,
///   signals - no descriptor of the app ever passes through the daemon.
/// ```
///
/// The daemon learns who asks from the kernel (`SO_PEERCRED`), never from the request.
///
/// The Google Services Framework ID for WSA-Rust's "Register this PC with Google Play"
/// notification: client -> daemon the four bytes "GFID"; daemon -> client [`Reply::Granted`](local::Reply::Granted), one
/// length byte and the decimal ID, or [`Reply::Denied`](local::Reply::Denied) / [`Reply::Failed`](local::Reply::Failed). The same app asks for
/// the notice on Windows with "RGWN": the daemon hands the ID to the host over `WSRG`
/// ([`crate::registration`]) and answers with that byte, or [`Reply::Unavailable`](local::Reply::Unavailable) (no WSA-Rust
/// host), [`Reply::Denied`](local::Reply::Denied), [`Reply::Failed`](local::Reply::Failed) (no ID yet).
pub mod local {
    use crate::wire::Reader;
    use crate::{wire_magic, Error};

    /// `/dev/socket/wsa_elevate`, created by init (`protocol.h:33`).
    pub const SOCKET_NAME: &str = "wsa_elevate";
    /// The socket's path (`protocol.h:34`).
    pub const SOCKET_PATH: &str = "/dev/socket/wsa_elevate";
    /// The program the daemon starts (`protocol.h:35`).
    pub const LAUNCHER: &str = "/system_ext/bin/wsa-elevate-exec";
    /// `'W','S','E','L'` (`protocol.h:37`).
    pub const REQUEST_MAGIC: u32 = wire_magic(b"WSEL");
    /// Version of [`Request`] (`protocol.h:38`).
    pub const VERSION: u32 = 1;
    /// Largest `length` of the strings after a [`Request`] (`protocol.h:39`).
    pub const MAX_STRINGS: u32 = 256 * 1024;
    /// Largest `argc` and `envc` (`protocol.h:40`).
    pub const MAX_COUNT: u32 = 4096;
    /// client -> daemon after [`Reply::Granted`] without a terminal of its own: this byte, then the
    /// int32 signal (`protocol.h:66`).
    pub const SIGNAL: u8 = b'S';
    /// `'G','F','I','D'`: the GSF ID request (`protocol.h:73`).
    pub const GSF_ID_MAGIC: u32 = wire_magic(b"GFID");
    /// The one package that may ask for the GSF ID (`protocol.h:74`).
    pub const REGISTRATION_PACKAGE: &str = "org.wsanext.registration";
    /// `'R','G','W','N'`: show the registration notice on Windows (`protocol.h:84`).
    pub const REGISTER_ON_WINDOWS_MAGIC: u32 = wire_magic(b"RGWN");
    /// `wsa-elevate-exec --gsf-id` prints the ID (`protocol.h:89`).
    pub const GSF_ID_OPTION: &str = "--gsf-id";

    wire_enum! {
        /// daemon -> client: one byte; `Exited` is followed by the int32 wait status
        /// (`protocol.h:54-63`).
        pub enum Reply: u8 as "wsa_elevate reply" {
            /// Granted.
            Granted = b'G',
            /// Denied.
            Denied = b'D',
            /// Root for Android apps is off in WSA-Rust, or its host is not running.
            Unavailable = b'U',
            /// Another request is being decided.
            Busy = b'B',
            /// Windows Hello is not set up on Windows.
            NoHello = b'H',
            /// The request was malformed.
            Invalid = b'I',
            /// Failed.
            Failed = b'F',
            /// The command ended: the int32 wait status follows.
            Exited = b'X',
        }
    }

    /// client -> daemon, followed by `length` bytes: cwd\0, argc arguments\0, envc variables\0
    /// (`protocol.h:42-51`).
    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Request {
        /// [`REQUEST_MAGIC`].
        pub magic: u32,
        /// [`VERSION`].
        pub version: u32,
        /// The client's descriptors that become 0, 1 and 2 of the command.
        pub fds: [i32; 3],
        /// 1: `fds[0]` is a terminal of its own (a pty) to make controlling.
        pub terminal: i32,
        /// Arguments; 0: an interactive shell.
        pub argc: u32,
        /// Environment variables.
        pub envc: u32,
        /// Bytes of the strings that follow.
        pub length: u32,
    }

    impl Default for Request {
        fn default() -> Self {
            Self {
                magic: REQUEST_MAGIC,
                version: VERSION,
                fds: [0, 1, 2],
                terminal: 0,
                argc: 0,
                envc: 0,
                length: 0,
            }
        }
    }

    impl Request {
        /// Bytes on the wire.
        pub const SIZE: usize = 36;

        /// The request's bytes (native order of the Android client and daemon: little-endian).
        #[must_use]
        pub fn encode(&self) -> [u8; Self::SIZE] {
            let mut out = [0u8; Self::SIZE];
            let words = [
                self.magic,
                self.version,
                self.fds[0] as u32,
                self.fds[1] as u32,
                self.fds[2] as u32,
                self.terminal as u32,
                self.argc,
                self.envc,
                self.length,
            ];
            for (chunk, word) in out.chunks_exact_mut(4).zip(words) {
                chunk.copy_from_slice(&word.to_le_bytes());
            }
            out
        }

        /// Reads a request with the daemon's checks (`elevated.cpp:620`): magic, version,
        /// `length` at most [`MAX_STRINGS`], `argc` and `envc` at most [`MAX_COUNT`].
        pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
            let mut r = Reader::new(bytes);
            let magic = r.u32()?;
            crate::wire::magic(REQUEST_MAGIC, magic)?;
            let version = r.u32()?;
            if version != VERSION {
                return Err(Error::BadVersion {
                    expected: VERSION,
                    found: version,
                });
            }
            let fds = [r.i32()?, r.i32()?, r.i32()?];
            let terminal = r.i32()?;
            let argc = r.u32()?;
            let envc = r.u32()?;
            let length = r.u32()?;
            crate::wire::at_most(length as usize, MAX_STRINGS as usize)?;
            crate::wire::at_most(argc as usize, MAX_COUNT as usize)?;
            crate::wire::at_most(envc as usize, MAX_COUNT as usize)?;
            Ok(Self {
                magic,
                version,
                fds,
                terminal,
                argc,
                envc,
                length,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_4556); // legacy/src/biometrics/ElevationProtocol.h:33, elevated.cpp:55
        assert_eq!(MAGIC, 0x5645_5357); // ElevationProtocol.h:34, elevated.cpp:56
        assert_eq!(MAX_PAYLOAD, 2060); // ElevationProtocol.h kMaxPayload (2048 before the L1 fix)
                                       // ElevationProtocol.h:38-43; elevated.cpp:57,66
        assert_eq!(
            Op::ALL.iter().map(|o| o.raw()).collect::<std::vec::Vec<_>>(),
            [1, 2, 3, 4, 5, 6]
        );
        // ElevationProtocol.h:46-47; elevated.cpp:62-63
        assert_eq!(
            [
                CONFIG_SU,
                CONFIG_MAGISK,
                CONFIG_KERNEL_SU,
                CONFIG_KNOWS_KERNEL_SU,
                CONFIG_KNOWS_MAGISK
            ],
            [0x01, 0x02, 0x04, 0x40, 0x80]
        );
        assert_eq!((APK_STORED, APK_FAILED), (1, 2)); // ElevationProtocol.h:48; elevated.cpp:67
        assert_eq!(MAX_APK, 64 << 20); // ElevationProtocol.h:49; elevated.cpp:68
                                       // ElevationProtocol.h:52-55; elevated.cpp:74
        assert_eq!(
            Status::ALL.iter().map(|s| s.raw()).collect::<std::vec::Vec<_>>(),
            [1, 2, 3, 4]
        );
        assert_eq!(DAEMON_MAX_SHOWN, 1024); // elevated.cpp:76
        assert_eq!(DAEMON_MAX_HOST_PAYLOAD, 64); // elevated.cpp:259
    }

    #[test]
    fn local_constants_match_cpp() {
        use local::*;
        assert_eq!(REQUEST_MAGIC, 0x4C45_5357); // android/.../elevate/protocol.h:37
        assert_eq!(VERSION, 1); // protocol.h:38
        assert_eq!(MAX_STRINGS, 256 * 1024); // protocol.h:39
        assert_eq!(MAX_COUNT, 4096); // protocol.h:40
                                     // protocol.h:55-62
        assert_eq!(
            Reply::ALL.iter().map(|r| r.raw()).collect::<std::vec::Vec<_>>(),
            b"GDUBHIFX"
        );
        assert_eq!(SIGNAL, b'S'); // protocol.h:66
        assert_eq!(GSF_ID_MAGIC, 0x4449_4647); // protocol.h:73
        assert_eq!(REGISTER_ON_WINDOWS_MAGIC, 0x4E57_4752); // protocol.h:84
        assert_eq!(SOCKET_PATH, "/dev/socket/wsa_elevate"); // protocol.h:34
    }

    #[test]
    fn sizes() {
        assert_eq!(core::mem::size_of::<FrameHeader>(), FrameHeader::SIZE); // ElevationProtocol.h:64
        assert_eq!(core::mem::size_of::<local::Request>(), local::Request::SIZE); // protocol.h:43-51
        assert_eq!(local::Request::default().encode().len(), 36);
        assert_eq!(encode_answer(Status::Granted, 1).len(), 12);
    }

    #[test]
    fn round_trip() {
        let req = Request {
            id: 7,
            uid: 10123,
            packages: b"com.example",
            command: b"id",
        };
        let mut buf = [0u8; 64];
        let n = req.encode(&mut buf).unwrap();
        assert_eq!(n, FrameHeader::SIZE + req.payload_len());
        let h = FrameHeader::decode(&buf).unwrap();
        assert_eq!(
            (h.op(), usize::from(h.payload_len)),
            (Ok(Op::Request), req.payload_len())
        );
        assert_eq!(Request::decode_payload(&buf[8..n]).unwrap(), req);

        let a = encode_answer(Status::Busy, 0xDEAD_BEEF);
        let h = FrameHeader::decode(&a).unwrap();
        assert_eq!(
            (h.op(), h.status(), decode_id(&a[8..])),
            (Ok(Op::Answer), Ok(Status::Busy), Ok(0xDEAD_BEEF))
        );
        assert_eq!(FrameHeader::decode(&encode_cancel(3)).unwrap().op(), Ok(Op::Cancel));
        assert_eq!(encode_config(CONFIG_SU | CONFIG_KNOWS_MAGISK)[5], 0x81);

        let p = encode_apk_preamble(Op::MagiskApk, 1000).unwrap();
        assert_eq!(FrameHeader::decode(&p).unwrap().payload_len, 0);
        assert_eq!(decode_apk_length(&p[8..]), Ok(1000));

        let l = local::Request {
            argc: 2,
            length: 10,
            terminal: 1,
            ..Default::default()
        };
        assert_eq!(local::Request::decode(&l.encode()), Ok(l));
    }

    #[test]
    fn rejects_bad_input() {
        let mut h = encode_config(0);
        h[3] = 0;
        assert!(matches!(FrameHeader::decode(&h), Err(Error::BadMagic { .. })));
        let long = FrameHeader::new(Op::Request, 0, 2061).encode();
        assert_eq!(
            FrameHeader::decode(&long),
            Err(Error::TooLong {
                length: 2061,
                max: 2060
            })
        );
        // The largest request the daemon sends (both texts cut to 1024 bytes) now fits: L1.
        let big = [b'x'; 1024];
        let req = Request {
            id: 1,
            uid: 0,
            packages: &big,
            command: &big,
        };
        let mut buf = [0u8; 4096];
        let n = req.encode(&mut buf).unwrap();
        assert_eq!(n, FrameHeader::SIZE + 2060);
        let header = FrameHeader::decode(&buf[..FrameHeader::SIZE]).unwrap();
        assert_eq!(usize::from(header.payload_len), 2060);
        let back = Request::decode_payload(&buf[FrameHeader::SIZE..n]).unwrap();
        assert_eq!((back.packages.len(), back.command.len()), (1024, 1024));
        // One byte more than the daemon ever sends is still refused.
        let bigger = [b'x'; 1025];
        let too_long = Request {
            id: 1,
            uid: 0,
            packages: &bigger,
            command: &big,
        };
        assert_eq!(
            too_long.encode(&mut buf),
            Err(Error::TooLong {
                length: 2061,
                max: 2060
            })
        );
        assert!(matches!(
            Request::decode_payload(&[1, 0, 0, 0, 0, 0, 0, 0, 5, 0, b'a']),
            Err(Error::Truncated { .. })
        ));
        assert!(encode_apk_preamble(Op::MagiskApk, 0).is_err());
        assert!(encode_apk_preamble(Op::KernelSuApk, MAX_APK + 1).is_err());
        assert!(encode_apk_preamble(Op::Config, 1).is_err());
        assert!(matches!(
            decode_apk_length(&(MAX_APK + 1).to_le_bytes()),
            Err(Error::TooLong { .. })
        ));

        let mut l = local::Request {
            version: 2,
            ..Default::default()
        };
        assert!(matches!(
            local::Request::decode(&l.encode()),
            Err(Error::BadVersion { .. })
        ));
        l.version = 1;
        l.length = local::MAX_STRINGS + 1;
        assert!(matches!(
            local::Request::decode(&l.encode()),
            Err(Error::TooLong { .. })
        ));
        l.length = 0;
        l.envc = local::MAX_COUNT + 1;
        assert!(matches!(
            local::Request::decode(&l.encode()),
            Err(Error::TooLong { .. })
        ));
        l.envc = 0;
        l.magic = 0;
        assert!(matches!(
            local::Request::decode(&l.encode()),
            Err(Error::BadMagic { .. })
        ));
    }
}
