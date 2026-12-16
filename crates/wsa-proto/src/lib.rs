// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Wire formats of the vsock bridges between WSA-Rust.exe and Android (no_std).
//!
//! The background host (`WSA-Rust.exe host --background`) talks to Android over Hyper-V sockets
//! (vsock in the guest). Each feature is a pair: the Windows side (`legacy/src/<feature>/`) and an
//! Android HAL or daemon (`android/device/wsa/wsa_x86_64/<feature>/`). Each bridge has its own vsock
//! port, named by a four-character tag. Until now the wire format of every bridge was written twice,
//! in `legacy/src/<feature>/Protocol.h` (namespace `WN::<Feature>`) and in
//! `android/.../<feature>/protocol.h` (namespace `wsa::<feature>`), "kept in step". This crate
//! defines each format once.
//!
//! | Module           | Tag(s)          | Port         | C++ sources                                                    |
//! |------------------|-----------------|--------------|----------------------------------------------------------------|
//! | [`bluetooth`]    | `WSBT`          | `0x57534254` | `bluetooth/Bridge.h`, `H4.*`, `Controller.cpp`; `BluetoothHci.*` |
//! | [`hello`]        | `WSFP`          | `0x57534650` | `biometrics/Protocol.h`; `fingerprint/WsaFingerprint.cpp`      |
//! | [`elevation`]    | `WSEV`          | `0x57534556` | `biometrics/ElevationProtocol.h`; `elevate/elevated.cpp`       |
//! | [`registration`] | `WSRG`          | `0x57535247` | `host/Registration.*`; `elevate/protocol.h`                    |
//! | [`identity`]     | `WSID`          | `0x57534944` | `host/Identity.*`; `elevate/protocol.h`                        |
//! | [`lock`]         | `WSLK`          | `0x57534C4B` | `host/AndroidLock.*`; `elevate/protocol.h`, `exec.cpp`         |
//! | [`apk`]          | `WSAP`          | `0x57534150` | `apk/Transfer.*`; `elevate/protocol.h`, `exec.cpp`             |
//! | [`smb`]          | `WSSM`          | `0x5753534D` | `host/Share.*`; `smb/protocol.h`                               |
//! | [`folders`]      | `WSFD`, `WSP9`  | `0x57534644`, `0x57535039` | `host/Folders.*`; `folders/protocol.h`, `folders.cpp` |
//! | [`touch`]        | `WSKM`          | `0x57534B4D` | `keymap/TouchProtocol.h`; `touch/protocol.h`                   |
//! | [`wifi`]         | `WSWF`          | `0x57535746` | `wifi/Protocol.h`; `wifi/protocol.h`                           |
//! | [`proxy`]        | `WSPX`, `WSPD`  | `0x57535058`, `0x57535044` | `proxy/Protocol.h`; `proxy/protocol.h`           |
//! | [`telephony`]    | `WSRL`, `WSMM`  | `0x5753524C`, `0x57534D4D` | `telephony/Protocol.h`, `MmsRelay.cpp`; `wsa-mms.cpp` |
//! | [`nfc`]          | `WSNF`          | `0x57534E46` | `nfc/Bridge.h`; `nfc/WsaNfc.cpp`, `NciController.h`            |
//! | [`usb`]          | `WSUB`          | `0x57535542` | `usb/UsbBridge.cpp`, `Exporter.cpp`; `usb/session.*`           |
//! | [`adb`]          | (none)          | `5555`       | `host/AdbRelay.*`                                              |
//!
//! Conventions shared by every module:
//!
//! - A *port* is the tag's four ASCII bytes read big-endian (`"WSFP"` = `0x57534650`): see [`port`].
//! - A *magic* is a `u32` sent little-endian whose bytes on the wire spell its tag (`'W','S','F','P'`
//!   = `0x50465357`): see [`wire_magic`].
//! - Numbers are little-endian unless a module says otherwise (only [`usb`] uses network order).
//! - Decoders take a byte slice that starts at the message, check magic, version and length
//!   bounds, and return [`Error::Truncated`] (with the number of bytes needed) when the slice does
//!   not hold the whole message yet, so a stream reader can wait for more bytes.
//! - Wire structs keep raw field values (`op: u8`), as the C++ receivers skip unknown operations;
//!   accessor methods turn them into enums.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(test)]
extern crate std;

/// A protocol enum: `#[repr]`, `raw()`, `ALL`, `TryFrom<raw>` (unknown values are
/// [`Error::UnknownValue`]) and `From<Enum> for raw`.
macro_rules! wire_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident : $repr:ident as $field:literal {
            $($(#[$vmeta:meta])* $variant:ident = $value:expr,)+
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr($repr)]
        $vis enum $name {
            $($(#[$vmeta])* $variant = $value,)+
        }

        impl $name {
            /// Every value, in the order the C++ header lists them.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            /// The value on the wire.
            #[must_use]
            pub const fn raw(self) -> $repr {
                self as $repr
            }
        }

        impl TryFrom<$repr> for $name {
            type Error = $crate::Error;

            fn try_from(v: $repr) -> Result<Self, $crate::Error> {
                $(if v == $value {
                    return Ok(Self::$variant);
                })+
                Err($crate::Error::UnknownValue { field: $field, value: u32::from(v) })
            }
        }

        impl From<$name> for $repr {
            fn from(v: $name) -> $repr {
                v as $repr
            }
        }
    };
}

pub mod adb;
pub mod apk;
pub mod bluetooth;
pub mod elevation;
pub mod folders;
pub mod hello;
pub mod identity;
pub mod lock;
pub mod nfc;
pub mod proxy;
pub mod registration;
pub mod smb;
pub mod telephony;
pub mod touch;
pub mod usb;
pub mod vsock;
pub mod wifi;

mod wire;

use core::fmt;

/// The vsock port named by a four-character tag: its ASCII bytes read big-endian
/// (`port(b"WSFP") == 0x57534650`), as every C++ header writes the ports.
#[must_use]
pub const fn port(tag: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*tag)
}

/// The `u32` magic that, sent little-endian, puts these four bytes on the wire
/// (`wire_magic(b"WSFP") == 0x50465357`, "'W','S','F','P' in little-endian" in the C++ headers).
#[must_use]
pub const fn wire_magic(tag: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*tag)
}

/// Every vsock port of WSA-Rust, with its tag (for logs and uniqueness checks).
pub const PORTS: [(&str, u32); 19] = [
    ("WSBT", bluetooth::PORT),
    ("WSFP", hello::PORT),
    ("WSEV", elevation::PORT),
    ("WSRG", registration::PORT),
    ("WSID", identity::PORT),
    ("WSLK", lock::PORT),
    ("WSAP", apk::PORT),
    ("WSSM", smb::PORT),
    ("WSFD", folders::PORT),
    ("WSP9", folders::PLAN9_PORT),
    ("WSKM", touch::PORT),
    ("WSWF", wifi::PORT),
    ("WSPX", proxy::CONTROL_PORT),
    ("WSPD", proxy::DATA_PORT),
    ("WSRL", telephony::RIL_PORT),
    ("WSMM", telephony::MMS_PORT),
    ("WSNF", nfc::PORT),
    ("WSUB", usb::PORT),
    ("adbd", adb::ADBD_VSOCK_PORT),
];

/// Why bytes could not be encoded or decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The input ends before the message does: `needed` bytes are required from the start of the
    /// message, `available` were given. A stream reader waits for more bytes.
    Truncated {
        /// Bytes the whole message (or the part read so far) needs.
        needed: usize,
        /// Bytes that were given.
        available: usize,
    },
    /// The output buffer is too small for the message.
    BufferTooSmall {
        /// Bytes the message needs.
        needed: usize,
        /// Bytes the buffer has.
        available: usize,
    },
    /// The magic is not the one this message starts with.
    BadMagic {
        /// The magic the protocol wants.
        expected: u32,
        /// The magic found.
        found: u32,
    },
    /// The protocol version is not the one this crate speaks.
    BadVersion {
        /// The version the protocol wants.
        expected: u32,
        /// The version found.
        found: u32,
    },
    /// A length is above the protocol's limit.
    TooLong {
        /// The length found or asked for.
        length: usize,
        /// The largest length the protocol allows.
        max: usize,
    },
    /// A field holds a value the protocol does not define (an unknown operation or status, ...).
    UnknownValue {
        /// The field.
        field: &'static str,
        /// The value found.
        value: u32,
    },
    /// A field breaks a rule of the protocol (an empty name, a character not allowed, ...).
    Invalid(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Truncated { needed, available } => {
                write!(f, "message truncated: {needed} bytes needed, {available} available")
            }
            Self::BufferTooSmall { needed, available } => {
                write!(f, "buffer too small: {needed} bytes needed, {available} available")
            }
            Self::BadMagic { expected, found } => {
                write!(f, "bad magic 0x{found:08X} (expected 0x{expected:08X})")
            }
            Self::BadVersion { expected, found } => {
                write!(f, "protocol version {found} (expected {expected})")
            }
            Self::TooLong { length, max } => write!(f, "length {length} above the limit {max}"),
            Self::UnknownValue { field, value } => write!(f, "unknown {field} {value}"),
            Self::Invalid(what) => write!(f, "invalid {what}"),
        }
    }
}

impl core::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_and_magic_helpers() {
        assert_eq!(port(b"WSFP"), 0x5753_4650);
        assert_eq!(wire_magic(b"WSFP"), 0x5046_5357);
        assert_eq!(wire_magic(b"WSFP").to_le_bytes(), *b"WSFP");
    }

    #[test]
    fn ports_are_unique_and_match_their_tags() {
        for (i, (tag, p)) in PORTS.iter().enumerate() {
            for (other, q) in &PORTS[i + 1..] {
                assert_ne!(p, q, "{tag} and {other} share a port");
            }
            if tag.starts_with("WS") {
                let bytes: [u8; 4] = tag.as_bytes().try_into().unwrap();
                assert_eq!(*p, port(&bytes), "{tag}");
            }
        }
    }

    #[test]
    fn errors_display() {
        use std::string::ToString;
        let e = Error::BadMagic { expected: 1, found: 2 };
        assert_eq!(e.to_string(), "bad magic 0x00000002 (expected 0x00000001)");
        assert!(Error::Truncated {
            needed: 8,
            available: 3
        }
        .to_string()
        .contains("8 bytes"));
    }
}
