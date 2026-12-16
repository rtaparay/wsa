// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSRG`: Google Play registration notice; `wsa-elevated` hands the device's GSF ID to the host.
//!
//! Spec: `android/device/wsa/wsa_x86_64/elevate/protocol.h:76-88` and
//! `legacy/src/host/Registration.h`; the byte layout is implicit in `Registration.cpp:53-91`
//! (host) and `elevated.cpp:351-364` (daemon). From `Registration.h`:
//!
//! Google Play registration of a new installation (Google Play variant). Google knows a new
//! installation as an uncertified device until its Google Services Framework ID is entered on
//! Google's page. Android's notifications reach Windows, but a click on one does not come back to
//! Android for an app without a launcher activity, so the notice is Windows' own:
//!
//! ```text
//!   WsaNextRegistration (Play services checked in)  --/dev/socket/wsa_elevate "RGWN"-->
//!   wsa-elevated (reads the ID)  --vsock "WSRG": "RGID", length, digits-->  this host
//! ```
//!
//! Note the direction: the daemon listens on `WSRG`, the host connects whenever it runs, and the
//! *daemon* sends the offer on that connection. From `protocol.h`: daemon -> host "RGID", one length
//! byte, the decimal ID; host -> daemon one byte. The daemon also offers the ID on its own each time
//! the host connects, so a host started while Android runs has it too. One connection carries any
//! number of offers, one reply byte each (`Registration.cpp:53-54`).
//!
//! Reply to Android: 'S' shown, 'O' done before, 'N' no icon to show it (Android then shows its own
//! notification with the ID).

use crate::wire::{room, Reader};
use crate::{port, Error};

/// vsock port the daemon listens on (`elevate/protocol.h:85`; `Registration.h:22`).
pub const PORT: u32 = port(b"WSRG");
/// The four bytes that start an offer (`Registration.cpp:59`; `elevated.cpp:354`).
pub const OFFER_MAGIC: [u8; 4] = *b"RGID";
/// Longest ID, digits: the host refuses more (`Registration.cpp:60`), the daemon never reads more
/// (`elevated.cpp:668`).
pub const MAX_ID_LEN: usize = 20;

wire_enum! {
    /// host -> daemon: one byte per offer (`elevate/protocol.h:86-88`; `Registration.cpp:76-89`).
    pub enum Reply: u8 as "WSRG reply" {
        /// The Windows notification is shown (or was already).
        Shown = b'S',
        /// Registered from Windows before (not 'D': that is `wsa_elevate`'s Denied).
        Done = b'O',
        /// No notification-area icon to show it: Android shows its own notification.
        NotShown = b'N',
    }
}

/// daemon -> host: "RGID", one length byte and the decimal ID, into `out`; the bytes written.
pub fn encode_offer(id: &str, out: &mut [u8]) -> Result<usize, Error> {
    check_id(id.as_bytes())?;
    let total = 5 + id.len();
    room(out, total)?;
    out[..4].copy_from_slice(&OFFER_MAGIC);
    out[4] = id.len() as u8;
    out[5..total].copy_from_slice(id.as_bytes());
    Ok(total)
}

/// Reads an offer as the host does: magic, a length of 1..=[`MAX_ID_LEN`], decimal digits only.
/// The ID and the bytes the offer took.
pub fn decode_offer(bytes: &[u8]) -> Result<(&str, usize), Error> {
    let mut r = Reader::new(bytes);
    let magic: [u8; 4] = r.array()?;
    if magic != OFFER_MAGIC {
        return Err(Error::BadMagic {
            expected: u32::from_le_bytes(OFFER_MAGIC),
            found: u32::from_le_bytes(magic),
        });
    }
    let len = usize::from(r.u8()?);
    if len == 0 {
        return Err(Error::Invalid("empty GSF ID"));
    }
    crate::wire::at_most(len, MAX_ID_LEN)?;
    let digits = r.bytes(len)?;
    check_id(digits)?;
    // Decimal digits only: always UTF-8.
    let id = core::str::from_utf8(digits).map_err(|_| Error::Invalid("GSF ID"))?;
    Ok((id, r.position()))
}

fn check_id(id: &[u8]) -> Result<(), Error> {
    if id.is_empty() {
        return Err(Error::Invalid("empty GSF ID"));
    }
    crate::wire::at_most(id.len(), MAX_ID_LEN)?;
    if !id.iter().all(u8::is_ascii_digit) {
        return Err(Error::Invalid("GSF ID (decimal digits only)"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_5247); // android/.../elevate/protocol.h:85; legacy/src/host/Registration.h:22
        assert_eq!(&OFFER_MAGIC, b"RGID"); // legacy/src/host/Registration.cpp:59; elevated.cpp:354
        assert_eq!(MAX_ID_LEN, 20); // Registration.cpp:60
                                    // elevate/protocol.h:86-88
        assert_eq!(
            [Reply::Shown.raw(), Reply::Done.raw(), Reply::NotShown.raw()],
            [b'S', b'O', b'N']
        );
    }

    #[test]
    fn sizes() {
        let mut buf = [0u8; 32];
        assert_eq!(encode_offer("1234", &mut buf), Ok(9)); // 4 magic + 1 length + digits
        assert_eq!(encode_offer("12345678901234567890", &mut buf), Ok(25));
    }

    #[test]
    fn round_trip() {
        let mut buf = [0u8; 32];
        let n = encode_offer("3987654321012345678", &mut buf).unwrap();
        assert_eq!(&buf[..5], b"RGID\x13");
        assert_eq!(decode_offer(&buf[..n]), Ok(("3987654321012345678", n)));
        assert_eq!(Reply::try_from(b'O'), Ok(Reply::Done));
    }

    #[test]
    fn rejects_bad_input() {
        let mut buf = [0u8; 32];
        assert!(encode_offer("", &mut buf).is_err());
        assert!(encode_offer("12a", &mut buf).is_err());
        assert!(matches!(
            encode_offer("123456789012345678901", &mut buf),
            Err(Error::TooLong { .. })
        ));
        assert!(matches!(decode_offer(b"RGIX\x01\x31"), Err(Error::BadMagic { .. })));
        assert!(matches!(
            decode_offer(b"RGID\x15"),
            Err(Error::TooLong { length: 21, max: 20 })
        ));
        assert!(decode_offer(b"RGID\x00").is_err());
        assert!(decode_offer(b"RGID\x02a1").is_err());
        assert_eq!(
            decode_offer(b"RGID\x03\x31"),
            Err(Error::Truncated {
                needed: 8,
                available: 6
            })
        );
        assert!(Reply::try_from(b'D').is_err());
    }
}
