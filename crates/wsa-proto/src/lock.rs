// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSLK`: Android's start with a screen lock (#172); the credential is asked for on Windows.
//!
//! Spec: `android/device/wsa/wsa_x86_64/elevate/protocol.h:168-196` and
//! `legacy/src/host/AndroidLock.h`; implemented in `AndroidLock.cpp` (host, constants at lines
//! 23-25, request at 167-175) and `exec.cpp:596-660` (Android). From `protocol.h`:
//!
//! Android's start with a screen lock (#172). Until the user's PIN, password or pattern is entered
//! after a start, Android keeps the user locked and starts no app that is not direct-boot aware -
//! Microsoft's SystemApp among them, without which WSA shows no Android window at all. So the
//! credential is asked for on Windows: WSA-Rust's host connects to vsock port "WSLK" at every start
//! of WSA (the daemon takes the Windows host only, peer CID 2, and hands the connection to
//! wsa-elevate-exec --lock as its descriptors 0 and 1). At the end of the boot the exec tells
//! kLockUnlocked, or kLockLocked and the kind of credential (one more byte). While locked, the host
//! sends kLockVerify, a uint16 length and the credential as typed (UTF-8; a pattern as the numbers
//! of its dots, 1 to 9 row by row); the exec checks it with LockSettingsService, as Android's own
//! lock screen does (cmd lock_settings verify), and answers kLockVerified, kLockWrong,
//! kLockThrottled (too many wrong ones: Android makes the user wait) or kLockError. Once the user
//! is unlocked, however that happened, it sends kLockUnlocked, and after a locked start
//! kLockBooted once SystemApp is initialized. Until then the host keeps WsaClient from ending the
//! session for SystemApp's missing heartbeat. The connection stays open until the host or WSA ends
//! it: a closed one would be connected again at once.

use crate::wire::{room, Reader};
use crate::{port, Error};

/// vsock port `wsa-elevated` listens on (`elevate/protocol.h:183`; `AndroidLock.h:17`).
pub const PORT: u32 = port(b"WSLK");
/// `wsa-elevate-exec --lock` serves the connection (`elevate/protocol.h:184`).
pub const OPTION: &str = "--lock";
/// Longest credential, bytes (`elevate/protocol.h:196`; `AndroidLock.cpp:25`).
pub const MAX_CREDENTIAL: usize = 256;

/// Android -> host: the user is unlocked (`elevate/protocol.h:185`).
pub const UNLOCKED: u8 = b'U';
/// Android -> host: the user is locked; one [`CredentialKind`] byte follows (`protocol.h:186`).
pub const LOCKED: u8 = b'L';
/// host -> Android: a credential follows (`protocol.h:190`).
pub const VERIFY: u8 = b'V';
/// Android -> host: the credential is right (`protocol.h:191`).
pub const VERIFIED: u8 = b'O';
/// Android -> host: the credential is wrong (`protocol.h:192`).
pub const WRONG: u8 = b'X';
/// Android -> host: too many wrong ones, Android makes the user wait (`protocol.h:193`).
pub const THROTTLED: u8 = b'R';
/// Android -> host: SystemApp is initialized after a locked start (`protocol.h:194`).
pub const BOOTED: u8 = b'B';
/// Android -> host: the check failed (`protocol.h:195`; no constant on the Windows side, which
/// handles it as any other answer: `AndroidLock.cpp:232`).
pub const ERROR: u8 = b'F';

wire_enum! {
    /// The kind of credential after [`LOCKED`] (`elevate/protocol.h:187-189`).
    pub enum CredentialKind: u8 as "WSLK credential kind" {
        /// A PIN.
        Pin = b'P',
        /// A password.
        Password = b'W',
        /// A pattern, sent as the numbers of its dots, 1 to 9 row by row.
        Pattern = b'T',
    }
}

/// What Android sends the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GuestMessage {
    /// [`UNLOCKED`].
    Unlocked,
    /// [`LOCKED`] and the kind of credential.
    Locked(CredentialKind),
    /// [`VERIFIED`].
    Verified,
    /// [`WRONG`].
    Wrong,
    /// [`THROTTLED`].
    Throttled,
    /// [`BOOTED`].
    Booted,
    /// [`ERROR`].
    Error,
}

impl GuestMessage {
    /// The message's bytes and how many of them are used (1, or 2 for `Locked`).
    #[must_use]
    pub const fn encode(self) -> ([u8; 2], usize) {
        match self {
            Self::Unlocked => ([UNLOCKED, 0], 1),
            Self::Locked(kind) => ([LOCKED, kind as u8], 2),
            Self::Verified => ([VERIFIED, 0], 1),
            Self::Wrong => ([WRONG, 0], 1),
            Self::Throttled => ([THROTTLED, 0], 1),
            Self::Booted => ([BOOTED, 0], 1),
            Self::Error => ([ERROR, 0], 1),
        }
    }

    /// Reads one message; the message and the bytes it took.
    pub fn decode(bytes: &[u8]) -> Result<(Self, usize), Error> {
        let mut r = Reader::new(bytes);
        let message = match r.u8()? {
            UNLOCKED => Self::Unlocked,
            LOCKED => Self::Locked(CredentialKind::try_from(r.u8()?)?),
            VERIFIED => Self::Verified,
            WRONG => Self::Wrong,
            THROTTLED => Self::Throttled,
            BOOTED => Self::Booted,
            ERROR => Self::Error,
            other => {
                return Err(Error::UnknownValue {
                    field: "WSLK message",
                    value: u32::from(other),
                });
            }
        };
        Ok((message, r.position()))
    }
}

/// host -> Android: [`VERIFY`], a u16 length and the credential (UTF-8 as typed), into `out`; the
/// bytes written. The credential must have 1..=[`MAX_CREDENTIAL`] bytes.
pub fn encode_verify(credential: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    check_credential(credential.len())?;
    let total = 3 + credential.len();
    room(out, total)?;
    out[0] = VERIFY;
    out[1..3].copy_from_slice(&(credential.len() as u16).to_le_bytes());
    out[3..total].copy_from_slice(credential);
    Ok(total)
}

/// Reads a `Verify` request as `exec.cpp:651-655` does; the credential and the bytes it took.
pub fn decode_verify(bytes: &[u8]) -> Result<(&[u8], usize), Error> {
    let mut r = Reader::new(bytes);
    let request = r.u8()?;
    if request != VERIFY {
        return Err(Error::UnknownValue {
            field: "WSLK request",
            value: u32::from(request),
        });
    }
    let len = usize::from(r.u16()?);
    check_credential(len)?;
    let credential = r.bytes(len)?;
    Ok((credential, r.position()))
}

const fn check_credential(len: usize) -> Result<(), Error> {
    if len == 0 {
        return Err(Error::Invalid("empty credential"));
    }
    crate::wire::at_most(len, MAX_CREDENTIAL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_4C4B); // android/.../elevate/protocol.h:183; legacy/src/host/AndroidLock.h:17
                                       // elevate/protocol.h:185-195; AndroidLock.cpp:23-24
        assert_eq!(
            [UNLOCKED, LOCKED, VERIFY, VERIFIED, WRONG, THROTTLED, BOOTED, ERROR],
            *b"ULVOXRBF"
        );
        assert_eq!(
            [
                CredentialKind::Pin.raw(),
                CredentialKind::Password.raw(),
                CredentialKind::Pattern.raw()
            ],
            *b"PWT"
        ); // protocol.h:187-189; AndroidLock.cpp:23
        assert_eq!(MAX_CREDENTIAL, 256); // protocol.h:196; AndroidLock.cpp:25
    }

    #[test]
    fn sizes() {
        assert_eq!(GuestMessage::Locked(CredentialKind::Pin).encode().1, 2);
        assert_eq!(GuestMessage::Booted.encode().1, 1);
        let mut buf = [0u8; 300];
        assert_eq!(encode_verify(&[b'1'; 256], &mut buf), Ok(259));
    }

    #[test]
    fn round_trip() {
        for m in [
            GuestMessage::Unlocked,
            GuestMessage::Locked(CredentialKind::Pattern),
            GuestMessage::Verified,
            GuestMessage::Wrong,
            GuestMessage::Throttled,
            GuestMessage::Booted,
            GuestMessage::Error,
        ] {
            let (bytes, n) = m.encode();
            assert_eq!(GuestMessage::decode(&bytes[..n]), Ok((m, n)));
        }
        let mut buf = [0u8; 16];
        let n = encode_verify(b"1234", &mut buf).unwrap();
        assert_eq!(&buf[..n], b"V\x04\x001234");
        assert_eq!(decode_verify(&buf[..n]), Ok((&b"1234"[..], 7)));
    }

    #[test]
    fn rejects_bad_input() {
        let mut buf = [0u8; 300];
        assert!(encode_verify(b"", &mut buf).is_err());
        assert!(matches!(encode_verify(&[0; 257], &mut buf), Err(Error::TooLong { .. })));
        assert!(matches!(
            decode_verify(b"V\x01\x01"),
            Err(Error::TooLong { length: 257, max: 256 })
        ));
        assert!(decode_verify(b"V\x00\x00").is_err());
        assert!(matches!(decode_verify(b"Q\x01\x00a"), Err(Error::UnknownValue { .. })));
        assert!(matches!(
            decode_verify(b"V\x03\x00ab"),
            Err(Error::Truncated { needed: 6, .. })
        ));
        assert!(matches!(
            GuestMessage::decode(b"L"),
            Err(Error::Truncated { needed: 2, .. })
        ));
        assert!(matches!(GuestMessage::decode(b"LZ"), Err(Error::UnknownValue { .. })));
        assert!(matches!(GuestMessage::decode(b"?"), Err(Error::UnknownValue { .. })));
    }
}
