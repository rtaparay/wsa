// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSID`: the installation's serial number (`ro.serialno`), handed to `wsa-elevated`.
//!
//! Spec: `android/device/wsa/wsa_x86_64/elevate/protocol.h:198-208` and
//! `legacy/src/host/Identity.h`; implemented in `Identity.cpp:151-174` (host) and
//! `elevated.cpp:494-516` (daemon). From `protocol.h`:
//!
//! The device's serial number (ro.serialno), its own for every installation: WSA-Rust on Windows
//! keeps a random seed for the Windows user under DPAPI and derives the number from it
//! (src/host/Identity.h). At every start of WSA it connects to vsock port "WSID" and sends
//! kIdentityMagic, one length byte and the number: 6 to 20 of 0-9 and A-Z. The daemon takes it from
//! the Windows host only (peer CID 2), keeps it in persist.wsa.serialno, from which init sets
//! ro.serialno (init.wsa-rust.rc), and answers kIdentityStored or kIdentityRefused. The host then
//! keeps the connection open until it or WSA ends: a closed one would be connected again.
//!
//! From `Identity.h`: the serial number is HMAC-SHA256(seed, label) written as 14 characters of 0-9
//! and A-Z without I and O, the way phone serial numbers look ([`HOST_SERIAL_LEN`],
//! [`HOST_SERIAL_ALPHABET`]): a subset of what the daemon accepts.

use crate::wire::{room, Reader};
use crate::{port, wire_magic, Error};

/// vsock port the daemon listens on (`elevate/protocol.h:205`; `Identity.h:24`).
pub const PORT: u32 = port(b"WSID");
/// `'S','R','N','O'` (`elevate/protocol.h:206`; `Identity.cpp:31`).
pub const MAGIC: u32 = wire_magic(b"SRNO");
/// Shortest serial number the daemon takes (`elevate/protocol.h:201`; `elevated.cpp:495`).
pub const MIN_LEN: usize = 6;
/// Longest serial number the daemon takes (`elevate/protocol.h:201`; `elevated.cpp:495`).
pub const MAX_LEN: usize = 20;
/// Length of the serial numbers the host makes (`Identity.cpp:104-116`, derived).
pub const HOST_SERIAL_LEN: usize = 14;
/// The characters of the serial numbers the host makes: 0-9 and A-Z without I and O
/// (`Identity.cpp:30`).
pub const HOST_SERIAL_ALPHABET: &[u8; 34] = b"0123456789ABCDEFGHJKLMNPQRSTUVWXYZ";

wire_enum! {
    /// daemon -> host: one byte (`elevate/protocol.h:207-208`; `Identity.cpp:32`).
    pub enum Reply: u8 as "WSID reply" {
        /// Stored (or already the stored number).
        Stored = b'K',
        /// Refused (malformed, or the property could not be set).
        Refused = b'E',
    }
}

/// host -> daemon: the magic, one length byte and the number, into `out`; the bytes written.
pub fn encode(serial: &str, out: &mut [u8]) -> Result<usize, Error> {
    check(serial.as_bytes())?;
    let total = 5 + serial.len();
    room(out, total)?;
    out[..4].copy_from_slice(&MAGIC.to_le_bytes());
    out[4] = serial.len() as u8;
    out[5..total].copy_from_slice(serial.as_bytes());
    Ok(total)
}

/// Reads the host's message with the daemon's checks; the number and the bytes it took.
pub fn decode(bytes: &[u8]) -> Result<(&str, usize), Error> {
    let mut r = Reader::new(bytes);
    crate::wire::magic(MAGIC, r.u32()?)?;
    let len = usize::from(r.u8()?);
    crate::wire::at_most(len, MAX_LEN)?;
    let serial = r.bytes(len)?;
    check(serial)?;
    let serial = core::str::from_utf8(serial).map_err(|_| Error::Invalid("serial number"))?;
    Ok((serial, r.position()))
}

/// Whether `serial` is one the daemon takes: [`MIN_LEN`]..=[`MAX_LEN`] of 0-9 and A-Z
/// (`elevated.cpp:494-497`).
#[must_use]
pub fn is_valid(serial: &[u8]) -> bool {
    (MIN_LEN..=MAX_LEN).contains(&serial.len()) && serial.iter().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
}

fn check(serial: &[u8]) -> Result<(), Error> {
    crate::wire::at_most(serial.len(), MAX_LEN)?;
    if !is_valid(serial) {
        return Err(Error::Invalid("serial number (6 to 20 of 0-9 and A-Z)"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_4944); // android/.../elevate/protocol.h:205; legacy/src/host/Identity.h:24
        assert_eq!(MAGIC, 0x4F4E_5253); // elevate/protocol.h:206; legacy/src/host/Identity.cpp:31
        assert_eq!((Reply::Stored.raw(), Reply::Refused.raw()), (b'K', b'E')); // protocol.h:207-208
        assert_eq!((MIN_LEN, MAX_LEN), (6, 20)); // elevated.cpp:495
        assert_eq!(HOST_SERIAL_ALPHABET, b"0123456789ABCDEFGHJKLMNPQRSTUVWXYZ"); // Identity.cpp:30
        assert!(is_valid(HOST_SERIAL_ALPHABET.first_chunk::<HOST_SERIAL_LEN>().unwrap()));
    }

    #[test]
    fn sizes() {
        let mut buf = [0u8; 32];
        assert_eq!(encode("ABCDEFGH123456", &mut buf), Ok(5 + HOST_SERIAL_LEN));
    }

    #[test]
    fn round_trip() {
        let mut buf = [0u8; 32];
        let n = encode("R58N123ABCZ", &mut buf).unwrap();
        assert_eq!(&buf[..5], b"SRNO\x0B");
        assert_eq!(decode(&buf[..n]), Ok(("R58N123ABCZ", n)));
    }

    #[test]
    fn rejects_bad_input() {
        let mut buf = [0u8; 32];
        assert!(encode("ABC12", &mut buf).is_err());
        assert!(encode("abcdefg", &mut buf).is_err());
        assert!(matches!(
            encode("ABCDEFGHIJKLMNOPQRSTU", &mut buf),
            Err(Error::TooLong { .. })
        ));
        assert!(matches!(decode(b"SRNX\x06ABCDEF"), Err(Error::BadMagic { .. })));
        assert!(matches!(
            decode(b"SRNO\x15"),
            Err(Error::TooLong { length: 21, max: 20 })
        ));
        assert!(matches!(
            decode(b"SRNO\x06ABC"),
            Err(Error::Truncated { needed: 11, .. })
        ));
        assert!(decode(b"SRNO\x06ABCde1").is_err());
    }
}
