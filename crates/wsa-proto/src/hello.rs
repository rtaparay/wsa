// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSFP`: Windows Hello bridge (host) and Android's fingerprint HAL (guest).
//!
//! Spec: `legacy/src/biometrics/Protocol.h` (namespace `WN::Bio`), mirrored by hand in
//! `android/device/wsa/wsa_x86_64/fingerprint/WsaFingerprint.cpp:41-61` (there is no Android
//! `protocol.h` for this bridge). From `Protocol.h`:
//!
//! Wire protocol between the Windows Hello bridge (host) and Android's fingerprint HAL (guest)
//! over a Hyper-V socket: the HAL listens on vsock port "WSFP", the bridge connects whenever WSA
//! runs and keeps the connection.
//!
//! Every message is an 8-byte header followed by an optional UTF-8 payload (the prompt of a
//! request).
//!
//! | Direction     | Op             | Meaning                                                          |
//! |---------------|----------------|------------------------------------------------------------------|
//! | bridge -> HAL | `Availability` | on connecting and whenever Windows Hello becomes (un)available  |
//! | HAL -> bridge | `Authenticate` | with the prompt; answered by an `Authenticate` message          |
//! | HAL -> bridge | `Cancel`       | closes the Windows Hello dialog; the answer is `Canceled`       |
//! | bridge -> HAL | `Session`      | on connecting and whenever the Windows session is locked or unlocked (status 1 or 0); Android's screen lock follows it (#172) |
//!
//! Receivers: the bridge drops the connection on a bad magic or a payload above
//! [`MAX_PAYLOAD`] (`HelloBridge.cpp:310`); the HAL drops it on a bad magic and skips any payload
//! (`WsaFingerprint.cpp:221-222`).

use crate::wire::{op_frame, room};
use crate::{port, wire_magic, Error};

/// vsock port the HAL listens on (`Protocol.h:18`).
pub const PORT: u32 = port(b"WSFP");
/// `'W','S','F','P'` in little-endian (`Protocol.h:19`).
pub const MAGIC: u32 = wire_magic(b"WSFP");
/// Largest payload (the prompt), bytes (`Protocol.h:20`). The HAL clamps its prompt to 512
/// (`WsaFingerprint.cpp:120`).
pub const MAX_PAYLOAD: u16 = 512;

wire_enum! {
    /// The operation of a frame (`Protocol.h:22-28`). 1 and 2 (ping, enroll) belonged to the
    /// first, polling version.
    pub enum Op: u8 as "WSFP op" {
        /// HAL -> bridge request (payload: the prompt), bridge -> HAL answer (status).
        Authenticate = 3,
        /// bridge -> HAL, on connecting and whenever it changes.
        Availability = 4,
        /// HAL -> bridge: close the Windows Hello dialog.
        Cancel = 5,
        /// bridge -> HAL: status 0 = Windows unlocked, 1 = locked.
        Session = 6,
    }
}

wire_enum! {
    /// The status byte (`Protocol.h:30-37`).
    pub enum Status: u8 as "WSFP status" {
        /// Availability: Windows Hello is ready.
        Ok = 0,
        /// Authenticate: user verified by Windows Hello.
        Verified = 1,
        /// The dialog was dismissed or canceled.
        Canceled = 2,
        /// Windows Hello not configured or no biometric/PIN device present.
        NotAvailable = 3,
        /// Another verification is in progress.
        Busy = 4,
        /// Verification failed or protocol error (not named on the Android side, which treats
        /// every status but `Verified` as a failure).
        Failed = 5,
    }
}

wire_enum! {
    /// The status byte of a [`Op::Session`] frame (`Protocol.h:27`, `HelloBridge.cpp:294`).
    pub enum SessionState: u8 as "WSFP session state" {
        /// The Windows session is unlocked.
        Unlocked = 0,
        /// The Windows session is locked.
        Locked = 1,
    }
}

/// The 8-byte header of every message (`Protocol.h:39-45`, `struct FrameHeader`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct FrameHeader {
    /// [`MAGIC`].
    pub magic: u32,
    /// [`Op`], raw.
    pub op: u8,
    /// [`Status`] or [`SessionState`], raw.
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

    /// The operation; unknown ones are [`Error::UnknownValue`] (receivers ignore them).
    pub fn op(&self) -> Result<Op, Error> {
        Op::try_from(self.op)
    }

    /// The status byte as a [`Status`].
    pub fn status(&self) -> Result<Status, Error> {
        Status::try_from(self.status)
    }

    /// The status byte as a [`SessionState`] (for [`Op::Session`]).
    pub fn session(&self) -> Result<SessionState, Error> {
        SessionState::try_from(self.status)
    }
}

/// A frame without payload (`Availability`, `Session`, `Cancel`, the answer to `Authenticate`).
#[must_use]
pub fn encode_simple(op: Op, status: u8) -> [u8; FrameHeader::SIZE] {
    FrameHeader::new(op, status, 0).encode()
}

/// HAL -> bridge `Authenticate` with its prompt (UTF-8) into `out`; the bytes written. A prompt
/// above [`MAX_PAYLOAD`] is [`Error::TooLong`] (the HAL cuts it to 512 bytes before sending).
pub fn encode_authenticate(prompt: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    let len = u16::try_from(prompt.len())
        .ok()
        .filter(|&n| n <= MAX_PAYLOAD)
        .ok_or(Error::TooLong {
            length: prompt.len(),
            max: usize::from(MAX_PAYLOAD),
        })?;
    let total = FrameHeader::SIZE + prompt.len();
    room(out, total)?;
    out[..FrameHeader::SIZE].copy_from_slice(&FrameHeader::new(Op::Authenticate, 0, len).encode());
    out[FrameHeader::SIZE..total].copy_from_slice(prompt);
    Ok(total)
}

/// A whole frame: its header and payload, and the bytes it took.
pub fn decode_frame(bytes: &[u8]) -> Result<(FrameHeader, &[u8], usize), Error> {
    let header = FrameHeader::decode(bytes)?;
    let total = FrameHeader::SIZE + usize::from(header.payload_len);
    let payload = bytes.get(FrameHeader::SIZE..total).ok_or(Error::Truncated {
        needed: total,
        available: bytes.len(),
    })?;
    Ok((header, payload, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_4650); // legacy/src/biometrics/Protocol.h:18
        assert_eq!(MAGIC, 0x5046_5357); // legacy/src/biometrics/Protocol.h:19
        assert_eq!(MAX_PAYLOAD, 512); // legacy/src/biometrics/Protocol.h:20
                                      // Protocol.h:24-27; WsaFingerprint.cpp:45-48
        assert_eq!(
            [
                Op::Authenticate.raw(),
                Op::Availability.raw(),
                Op::Cancel.raw(),
                Op::Session.raw()
            ],
            [3, 4, 5, 6]
        );
        // Protocol.h:31-36; WsaFingerprint.cpp:49-53 (no Failed there)
        assert_eq!(
            Status::ALL.iter().map(|s| s.raw()).collect::<std::vec::Vec<_>>(),
            [0, 1, 2, 3, 4, 5]
        );
        assert_eq!(SessionState::Locked.raw(), 1); // Protocol.h:27
                                                   // WsaFingerprint.cpp:43-44
        assert_eq!(PORT, 0x5753_4650);
        assert_eq!(MAGIC.to_le_bytes(), *b"WSFP");
    }

    #[test]
    fn header_size() {
        assert_eq!(core::mem::size_of::<FrameHeader>(), FrameHeader::SIZE); // static_assert, Protocol.h:45
        assert_eq!(FrameHeader::new(Op::Cancel, 0, 0).encode().len(), 8);
    }

    #[test]
    fn round_trip() {
        let h = FrameHeader::new(Op::Session, SessionState::Locked.raw(), 0);
        let bytes = h.encode();
        assert_eq!(bytes, [b'W', b'S', b'F', b'P', 6, 1, 0, 0]);
        let back = FrameHeader::decode(&bytes).unwrap();
        assert_eq!(back, h);
        assert_eq!(back.op(), Ok(Op::Session));
        assert_eq!(back.session(), Ok(SessionState::Locked));

        let mut buf = [0u8; 64];
        let n = encode_authenticate(b"Unlock", &mut buf).unwrap();
        assert_eq!(n, 14);
        let (h, payload, used) = decode_frame(&buf[..n]).unwrap();
        assert_eq!((h.op(), payload, used), (Ok(Op::Authenticate), &b"Unlock"[..], 14));
        assert_eq!(encode_simple(Op::Availability, Status::Ok.raw())[4..6], [4, 0]);
    }

    #[test]
    fn rejects_bad_input() {
        let mut bytes = FrameHeader::new(Op::Cancel, 0, 0).encode();
        bytes[0] = b'X';
        assert!(matches!(FrameHeader::decode(&bytes), Err(Error::BadMagic { .. })));
        let long = FrameHeader::new(Op::Authenticate, 0, MAX_PAYLOAD + 1).encode();
        assert_eq!(
            FrameHeader::decode(&long),
            Err(Error::TooLong { length: 513, max: 512 })
        );
        assert!(matches!(
            FrameHeader::decode(&long[..5]),
            Err(Error::Truncated { needed: 6, .. })
        ));
        let mut buf = [0u8; 600];
        assert!(matches!(
            encode_authenticate(&[b'a'; 513], &mut buf),
            Err(Error::TooLong { .. })
        ));
        let n = encode_authenticate(b"abc", &mut buf).unwrap();
        assert_eq!(
            decode_frame(&buf[..n - 1]).err(),
            Some(Error::Truncated {
                needed: 11,
                available: 10
            })
        );
        assert!(matches!(Op::try_from(1), Err(Error::UnknownValue { .. })));
    }
}
