// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSUB`: a USB device of the PC in Android, USB/IP over vsock after a 16-byte preface.
//!
//! There is no protocol header for this bridge: the port is in `legacy/src/usb/UsbBridge.cpp:18`
//! and `android/.../usb/session.h:6`. The preface is implicit in `Exporter.cpp:437-440` (host) and
//! `session.cpp:25-41,66-75` (Android), which agree:
//!
//! - host -> Android, 16 bytes, all network byte order (`session.cpp:25`: "WSU1, device ID, Linux
//!   USB speed and a reserved zero"): the magic "WSU1", the device id `0x00010001` ("one logical
//!   device, not the Windows bus address"), the Linux USB speed (2 full, 3 high, 5 super) and 0.
//!   Android reads the whole preface within 3 seconds or drops the connection.
//! - Android -> host, one byte: 0 ready (the stream is attached to VHCI and carries USB/IP from now
//!   on), 1 refused (no free port, or the attach file did not open). The host waits 5 seconds for it.
//!
//! The USB/IP messages that follow are the business of `wsa-usbip`, not of this crate.

use crate::wire::Reader;
use crate::{port, Error};

/// vsock port `wsa-usb` listens on (`UsbBridge.cpp:18`; `session.h:6`).
pub const PORT: u32 = port(b"WSUB");
/// The preface's first four bytes (`session.cpp:39`; `Exporter.cpp:437`).
pub const PREFACE_MAGIC: [u8; 4] = *b"WSU1";
/// The one device id (`session.cpp:17`; `Exporter.cpp:30`).
pub const DEVICE_ID: u32 = 0x0001_0001;
/// Android's answer: the stream carries USB/IP now (`session.cpp:72`).
pub const READY: u8 = 0;
/// Android's answer: refused (`session.cpp:72`).
pub const REFUSED: u8 = 1;

wire_enum! {
    /// Linux USB speed (`USB_SPEED_*`) of the device; the only ones the bridge passes
    /// (`session.cpp:41`; `WinUsbDevice.cpp:110-111`).
    pub enum Speed: u32 as "USB speed" {
        /// `USB_SPEED_FULL`.
        Full = 2,
        /// `USB_SPEED_HIGH`.
        High = 3,
        /// `USB_SPEED_SUPER`.
        Super = 5,
    }
}

/// host -> Android at the start of a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preface {
    /// The device's speed.
    pub speed: Speed,
}

impl Preface {
    /// Bytes on the wire.
    pub const SIZE: usize = 16;

    /// The preface's bytes (network byte order).
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[..4].copy_from_slice(&PREFACE_MAGIC);
        out[4..8].copy_from_slice(&DEVICE_ID.to_be_bytes());
        out[8..12].copy_from_slice(&self.speed.raw().to_be_bytes());
        out
    }

    /// Reads a preface with Android's checks (`session.cpp:39-41`): magic, [`DEVICE_ID`], reserved
    /// zero and a known speed.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        let magic: [u8; 4] = r.array()?;
        if magic != PREFACE_MAGIC {
            return Err(Error::BadMagic {
                expected: u32::from_be_bytes(PREFACE_MAGIC),
                found: u32::from_be_bytes(magic),
            });
        }
        let device = r.u32_be()?;
        let speed = r.u32_be()?;
        let reserved = r.u32_be()?;
        if device != DEVICE_ID {
            return Err(Error::UnknownValue {
                field: "WSUB device id",
                value: device,
            });
        }
        if reserved != 0 {
            return Err(Error::Invalid("WSUB reserved word"));
        }
        Ok(Self {
            speed: Speed::try_from(speed)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_5542); // legacy/src/usb/UsbBridge.cpp:18; android/.../usb/session.h:6; HostTest.cpp:11
        assert_eq!(&PREFACE_MAGIC, b"WSU1"); // session.cpp:39
        assert_eq!(DEVICE_ID, 0x0001_0001); // session.cpp:17; Exporter.cpp:30
        assert_eq!([Speed::Full.raw(), Speed::High.raw(), Speed::Super.raw()], [2, 3, 5]); // session.cpp:41
        assert_eq!((READY, REFUSED), (0, 1)); // session.cpp:72
    }

    #[test]
    fn sizes() {
        assert_eq!(Preface::SIZE, 16); // session.cpp:28: uint32_t words[4]
        assert_eq!(Preface { speed: Speed::High }.encode().len(), 16);
    }

    #[test]
    fn round_trip() {
        // Exporter.cpp:437: {'W','S','U','1', 0,1,0,1, 0,0,0,speed, 0,0,0,0}
        let p = Preface { speed: Speed::Full };
        assert_eq!(p.encode(), [b'W', b'S', b'U', b'1', 0, 1, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0]);
        for speed in Speed::ALL {
            let p = Preface { speed: *speed };
            assert_eq!(Preface::decode(&p.encode()), Ok(p));
        }
    }

    #[test]
    fn rejects_bad_input() {
        let good = Preface { speed: Speed::Super }.encode();
        let mut bad = good;
        bad[3] = b'2'; // "WSU2", session_test.cpp:69
        assert!(matches!(Preface::decode(&bad), Err(Error::BadMagic { .. })));
        let mut bad = good;
        bad[7] = 2;
        assert!(matches!(Preface::decode(&bad), Err(Error::UnknownValue { .. })));
        let mut bad = good;
        bad[11] = 4;
        assert!(matches!(Preface::decode(&bad), Err(Error::UnknownValue { .. })));
        let mut bad = good;
        bad[15] = 1;
        assert!(Preface::decode(&bad).is_err());
        assert!(matches!(
            Preface::decode(&good[..15]),
            Err(Error::Truncated { needed: 16, .. })
        ));
    }
}
