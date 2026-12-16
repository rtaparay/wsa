// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the elevation bridge on Windows says (vsock `WSEV`, `wsa_proto::elevation`).

use std::io::Read;

use wsa_proto::elevation::{self as proto, FrameHeader, Op, Status};

/// The answer to one request for root. Only [`Verdict::Granted`] starts anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Windows Hello verified the user.
    Granted,
    /// Refused: the user canceled, the check failed, or the answer was not understood.
    Denied,
    /// Windows Hello is not set up.
    NoHello,
    /// Another request is being decided.
    Busy,
    /// No bridge is connected, or it went away.
    NoBridge,
}

impl Verdict {
    /// The status byte of an `Answer`; anything but the four known values is a refusal.
    #[must_use]
    pub fn from_status(status: u8) -> Self {
        match Status::try_from(status) {
            Ok(Status::Granted) => Self::Granted,
            Ok(Status::NotAvailable) => Self::NoHello,
            Ok(Status::Busy) => Self::Busy,
            Ok(Status::Denied) | Err(_) => Self::Denied,
        }
    }

    /// How the daemon's log names it.
    #[must_use]
    pub const fn shown(self) -> &'static str {
        match self {
            Self::Granted => "granted",
            Self::NoBridge => "refused (no elevation bridge)",
            Self::NoHello => "refused (no Windows Hello)",
            Self::Denied | Self::Busy => "denied",
        }
    }

    /// The byte the client gets for it.
    #[must_use]
    pub const fn reply(self) -> proto::local::Reply {
        match self {
            Self::Granted => proto::local::Reply::Granted,
            Self::Denied => proto::local::Reply::Denied,
            Self::NoHello => proto::local::Reply::NoHello,
            Self::Busy => proto::local::Reply::Busy,
            Self::NoBridge => proto::local::Reply::Unavailable,
        }
    }
}

/// Which root manager's APK the bridge hands over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manager {
    /// Magisk.
    Magisk,
    /// KernelSU-Next.
    KernelSu,
}

impl Manager {
    /// The operation that carries its APK.
    #[must_use]
    pub const fn op(self) -> Op {
        match self {
            Self::Magisk => Op::MagiskApk,
            Self::KernelSu => Op::KernelSuApk,
        }
    }
}

/// One message of the bridge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FromHost {
    /// The decision on request `id`.
    Answer {
        /// The request's id.
        id: u32,
        /// The decision.
        verdict: Verdict,
    },
    /// The modes (the `CONFIG_*` bits).
    Config(u8),
    /// An APK follows: its u32 length, then the bytes.
    Apk(Manager),
    /// An operation this daemon does not know, read and skipped.
    Ignored,
}

/// Reads one message. `None`: the bridge went away, or the stream is out of step (a bad magic, a
/// payload above [`proto::DAEMON_MAX_HOST_PAYLOAD`]); the connection must be closed.
pub fn read_message(stream: &mut impl Read) -> Option<FromHost> {
    let mut header = [0u8; FrameHeader::SIZE];
    stream.read_exact(&mut header).ok()?;
    let header = FrameHeader::decode(&header).ok()?;
    match header.op() {
        Ok(Op::MagiskApk) => return Some(FromHost::Apk(Manager::Magisk)),
        Ok(Op::KernelSuApk) => return Some(FromHost::Apk(Manager::KernelSu)),
        _ => {}
    }
    if header.payload_len > proto::DAEMON_MAX_HOST_PAYLOAD {
        return None;
    }
    let mut payload = [0u8; proto::DAEMON_MAX_HOST_PAYLOAD as usize];
    let payload = payload.get_mut(..usize::from(header.payload_len))?;
    stream.read_exact(payload).ok()?;
    Some(match header.op() {
        Ok(Op::Answer) => match proto::decode_id(payload) {
            Ok(id) => FromHost::Answer {
                id,
                verdict: Verdict::from_status(header.status),
            },
            Err(_) => FromHost::Ignored,
        },
        Ok(Op::Config) => FromHost::Config(header.status),
        _ => FromHost::Ignored,
    })
}

/// The `Request` frame: who asks and for what, each text cut to [`proto::DAEMON_MAX_SHOWN`] bytes
/// (the bridge marks a text of that length as cut).
#[must_use]
pub fn request_frame(id: u32, uid: u32, packages: &[u8], command: &[u8]) -> Vec<u8> {
    let cut = |text: &[u8]| text.len().min(proto::DAEMON_MAX_SHOWN);
    let request = proto::Request {
        id,
        uid,
        packages: &packages[..cut(packages)],
        command: &command[..cut(command)],
    };
    let mut frame = vec![0u8; FrameHeader::SIZE + request.payload_len()];
    // Both texts are at most DAEMON_MAX_SHOWN bytes, so it fits; an empty frame would be a failed
    // request, never a granted one.
    let written = request.encode(&mut frame).unwrap_or(0);
    frame.truncate(written);
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_granted_grants() {
        for status in 0..=u8::MAX {
            assert_eq!(Verdict::from_status(status) == Verdict::Granted, status == 1);
            let reply = Verdict::from_status(status).reply();
            assert_eq!(reply == proto::local::Reply::Granted, status == 1);
        }
        assert_eq!(Verdict::from_status(3), Verdict::NoHello);
        assert_eq!(Verdict::from_status(4), Verdict::Busy);
        assert_eq!(Verdict::NoBridge.reply().raw(), b'U');
    }

    #[test]
    fn reads_what_the_bridge_sends() {
        let mut stream: Vec<u8> = Vec::new();
        stream.extend(proto::encode_config(proto::CONFIG_SU));
        stream.extend(proto::encode_answer(Status::Granted, 7));
        stream.extend(proto::encode_answer(Status::Denied, 8));
        stream.extend(proto::encode_apk_preamble(Op::MagiskApk, 3).unwrap());
        let mut r = stream.as_slice();
        assert_eq!(read_message(&mut r), Some(FromHost::Config(proto::CONFIG_SU)));
        let granted = FromHost::Answer {
            id: 7,
            verdict: Verdict::Granted,
        };
        assert_eq!(read_message(&mut r), Some(granted));
        let denied = FromHost::Answer {
            id: 8,
            verdict: Verdict::Denied,
        };
        assert_eq!(read_message(&mut r), Some(denied));
        assert_eq!(read_message(&mut r), Some(FromHost::Apk(Manager::Magisk)));
        assert_eq!(r, 3u32.to_le_bytes()); // its length is read with the APK
    }

    #[test]
    fn short_and_bad_frames_are_never_answers() {
        let good = proto::encode_answer(Status::Granted, 7);
        for n in 0..good.len() {
            assert_eq!(read_message(&mut &good[..n]), None, "{n} bytes");
        }
        let mut magic = good;
        magic[0] ^= 1;
        assert_eq!(read_message(&mut magic.as_slice()), None);
        // An answer without a whole id names no request.
        let mut short = FrameHeader::new(Op::Answer, 1, 3).encode().to_vec();
        short.extend([7, 0, 0]);
        assert_eq!(read_message(&mut short.as_slice()), Some(FromHost::Ignored));
        // A payload above the daemon's limit.
        let mut long = FrameHeader::new(Op::Answer, 1, 65).encode().to_vec();
        long.extend([0; 65]);
        assert_eq!(read_message(&mut long.as_slice()), None);
        // Bytes after the id are read, so the next message starts in place.
        let mut more = FrameHeader::new(Op::Answer, 2, 6).encode().to_vec();
        more.extend([1, 0, 0, 0, 9, 9]);
        more.extend(proto::encode_config(0));
        let mut r = more.as_slice();
        assert_eq!(
            read_message(&mut r),
            Some(FromHost::Answer {
                id: 1,
                verdict: Verdict::Denied
            })
        );
        assert_eq!(read_message(&mut r), Some(FromHost::Config(0)));
        // An operation of a later bridge.
        let mut unknown = FrameHeader::new(Op::Answer, 1, 4).encode();
        unknown[4] = 99;
        let mut unknown = unknown.to_vec();
        unknown.extend([7, 0, 0, 0]);
        assert_eq!(read_message(&mut unknown.as_slice()), Some(FromHost::Ignored));
    }

    #[test]
    fn requests_are_cut_as_the_bridge_expects() {
        let frame = request_frame(5, 10_123, b"com.termux", &[b'x'; 3000]);
        let header = FrameHeader::decode(&frame).unwrap();
        assert_eq!(header.op(), Ok(Op::Request));
        let payload = &frame[FrameHeader::SIZE..];
        assert_eq!(payload.len(), usize::from(header.payload_len));
        let request = proto::Request::decode_payload(payload).unwrap();
        assert_eq!((request.id, request.uid), (5, 10_123));
        assert_eq!(request.packages, b"com.termux");
        assert_eq!(request.command.len(), proto::DAEMON_MAX_SHOWN);
        let widest = request_frame(1, 2, &[b'p'; 2000], &[b'c'; 2000]);
        assert_eq!(widest.len(), FrameHeader::SIZE + usize::from(proto::MAX_PAYLOAD));
    }

    #[test]
    fn random_bytes_never_panic() {
        let mut random = crate::request::tests::Random::new(1);
        for _ in 0..20_000 {
            let mut bytes = random.bytes(100);
            if bytes.len() >= 8 && random.next() % 2 == 0 {
                bytes[..4].copy_from_slice(&proto::MAGIC.to_le_bytes());
                bytes[4] %= 8;
                bytes[7] = 0;
            }
            let mut r = bytes.as_slice();
            while read_message(&mut r).is_some() {}
        }
    }
}
