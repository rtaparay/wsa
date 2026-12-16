// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSPX` / `WSPD`: Windows' proxy for Android (`wsa-proxy`, D#112).
//!
//! Spec: `legacy/src/proxy/Protocol.h` (namespace `WN::Proxy`) and
//! `android/device/wsa/wsa_x86_64/proxy/protocol.h` (namespace `wsa::proxy`), "kept in step" (the
//! values are identical; the Windows header packs its structs with `#pragma pack(1)`, the Android
//! one relies on natural alignment, which gives the same layout). Receiver checks from
//! `ProxyBridge.cpp:190-203` and `proxy.cpp:244-256`. From `proxy/protocol.h`:
//!
//! Control, vsock port "WSPX" (the host connects while Windows uses a proxy): frames of a Header and
//! `length` bytes. The host sends kConfig (a Config) at once and whenever the proxy comes or goes;
//! wsa-proxy asks for every connection an app makes to its local port with kOpen (a 32-bit id).
//! Data, vsock port "WSPD": for each kOpen the host connects to the proxy Windows uses and then here,
//! sends a DataHello with the same id, and from then on the connection carries the app's bytes both
//! ways. A host that cannot reach the proxy closes the data connection after the hello.

use crate::wire::{typed_frame, Reader};
use crate::{port, wire_magic, Error};

/// Control vsock port (`Protocol.h:9`; `proxy/protocol.h:16`).
pub const CONTROL_PORT: u32 = port(b"WSPX");
/// Data vsock port (`Protocol.h:10`; `proxy/protocol.h:17`).
pub const DATA_PORT: u32 = port(b"WSPD");
/// "WSPX" as bytes on the wire (`Protocol.h:11`; `proxy/protocol.h:18`).
pub const MAGIC: u32 = wire_magic(b"WSPX");
/// "WSPD" as bytes on the wire (`Protocol.h:12`; `proxy/protocol.h:19`).
pub const DATA_MAGIC: u32 = wire_magic(b"WSPD");
/// Protocol version (`Protocol.h:13`; `proxy/protocol.h:20`).
pub const VERSION: u16 = 1;
/// Largest control payload (`Protocol.h:14`; `proxy/protocol.h:21`).
pub const MAX_PAYLOAD: u32 = 64;
/// The port on 127.0.0.1 that becomes Android's global proxy, `sys.wsa.proxy`
/// (`Protocol.h:15`; `proxy/protocol.h:23`).
pub const LOCAL_PORT: u16 = 41080;

wire_enum! {
    /// The type of a control frame (`Protocol.h:17`; `proxy/protocol.h:25`).
    pub enum Type: u16 as "WSPX type" {
        /// host -> Android: a [`Config`].
        Config = 1,
        /// Android -> host: a u32 connection id.
        Open = 2,
    }
}

/// The 12-byte header of a control frame (`Protocol.h:20-25`; `proxy/protocol.h:27-33`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// [`MAGIC`].
    pub magic: u32,
    /// [`Type`], raw.
    pub kind: u16,
    /// [`VERSION`].
    pub version: u16,
    /// Bytes after the header.
    pub length: u32,
}

impl Header {
    /// Bytes on the wire.
    pub const SIZE: usize = 12;

    /// A header with [`MAGIC`] and [`VERSION`].
    #[must_use]
    pub const fn new(kind: Type, length: u32) -> Self {
        Self {
            magic: MAGIC,
            kind: kind as u16,
            version: VERSION,
            length,
        }
    }

    /// The header's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        typed_frame::encode(self.magic, self.kind, self.version, self.length)
    }

    /// Reads a header, checking magic, version and `length` at most [`MAX_PAYLOAD`].
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (kind, length) = typed_frame::decode(bytes, MAGIC, VERSION, MAX_PAYLOAD)?;
        Ok(Self {
            magic: MAGIC,
            kind,
            version: VERSION,
            length,
        })
    }

    /// The frame's type.
    pub fn kind(&self) -> Result<Type, Error> {
        Type::try_from(self.kind)
    }
}

/// The payload of a `Config` frame (`Protocol.h:26-29`; `proxy/protocol.h:35-39`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Config {
    /// 1: Windows uses a proxy the host can hand connections to.
    pub enabled: u8,
    /// Zero.
    pub reserved: [u8; 3],
}

impl Config {
    /// Bytes on the wire.
    pub const SIZE: usize = 4;

    /// The payload's bytes.
    #[must_use]
    pub const fn encode(&self) -> [u8; Self::SIZE] {
        [self.enabled, self.reserved[0], self.reserved[1], self.reserved[2]]
    }

    /// Reads the payload; Android takes it only when it is exactly [`Config::SIZE`] bytes
    /// (`proxy.cpp:252`).
    pub fn decode(payload: &[u8]) -> Result<Self, Error> {
        exact(payload, Self::SIZE)?;
        Ok(Self {
            enabled: payload[0],
            reserved: [payload[1], payload[2], payload[3]],
        })
    }
}

/// The first bytes of a data connection, host -> Android (`Protocol.h:30-33`; `proxy/protocol.h:41-45`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataHello {
    /// [`DATA_MAGIC`].
    pub magic: u32,
    /// The id from `Open`.
    pub id: u32,
}

impl DataHello {
    /// Bytes on the wire.
    pub const SIZE: usize = 8;

    /// The hello for connection `id`.
    #[must_use]
    pub const fn new(id: u32) -> Self {
        Self { magic: DATA_MAGIC, id }
    }

    /// The hello's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        out[..4].copy_from_slice(&self.magic.to_le_bytes());
        out[4..].copy_from_slice(&self.id.to_le_bytes());
        out
    }

    /// Reads a hello, checking the magic.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        crate::wire::magic(DATA_MAGIC, r.u32()?)?;
        Ok(Self {
            magic: DATA_MAGIC,
            id: r.u32()?,
        })
    }
}

/// host -> Android: the whole `Config` frame.
#[must_use]
pub fn encode_config(enabled: bool) -> [u8; Header::SIZE + Config::SIZE] {
    let mut out = [0u8; Header::SIZE + Config::SIZE];
    out[..Header::SIZE].copy_from_slice(&Header::new(Type::Config, Config::SIZE as u32).encode());
    out[Header::SIZE..].copy_from_slice(
        &Config {
            enabled: u8::from(enabled),
            reserved: [0; 3],
        }
        .encode(),
    );
    out
}

/// Android -> host: the whole `Open` frame for connection `id`.
#[must_use]
pub fn encode_open(id: u32) -> [u8; Header::SIZE + 4] {
    let mut out = [0u8; Header::SIZE + 4];
    out[..Header::SIZE].copy_from_slice(&Header::new(Type::Open, 4).encode());
    out[Header::SIZE..].copy_from_slice(&id.to_le_bytes());
    out
}

/// The id of an `Open` payload; the host takes it only when it is exactly 4 bytes
/// (`ProxyBridge.cpp:199`).
pub fn decode_open(payload: &[u8]) -> Result<u32, Error> {
    exact(payload, 4)?;
    Reader::new(payload).u32()
}

const fn exact(payload: &[u8], size: usize) -> Result<(), Error> {
    if payload.len() < size {
        return Err(Error::Truncated {
            needed: size,
            available: payload.len(),
        });
    }
    if payload.len() > size {
        return Err(Error::TooLong {
            length: payload.len(),
            max: size,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(CONTROL_PORT, 0x5753_5058); // legacy/src/proxy/Protocol.h:9; android/.../proxy/protocol.h:16
        assert_eq!(DATA_PORT, 0x5753_5044); // Protocol.h:10; proxy/protocol.h:17
        assert_eq!(MAGIC, 0x5850_5357); // Protocol.h:11; proxy/protocol.h:18
        assert_eq!(DATA_MAGIC, 0x4450_5357); // Protocol.h:12; proxy/protocol.h:19
        assert_eq!(VERSION, 1); // Protocol.h:13; proxy/protocol.h:20
        assert_eq!(MAX_PAYLOAD, 64); // Protocol.h:14; proxy/protocol.h:21
        assert_eq!(LOCAL_PORT, 41080); // Protocol.h:15; proxy/protocol.h:23
        assert_eq!((Type::Config.raw(), Type::Open.raw()), (1, 2)); // Protocol.h:17; proxy/protocol.h:25
    }

    #[test]
    fn sizes() {
        // static_asserts: Protocol.h:35; proxy/protocol.h:33,39,45
        assert_eq!(core::mem::size_of::<Header>(), Header::SIZE);
        assert_eq!(core::mem::size_of::<Config>(), Config::SIZE);
        assert_eq!(core::mem::size_of::<DataHello>(), DataHello::SIZE);
        assert_eq!((Header::SIZE, Config::SIZE, DataHello::SIZE), (12, 4, 8));
    }

    #[test]
    fn round_trip() {
        let frame = encode_config(true);
        let h = Header::decode(&frame).unwrap();
        assert_eq!((h.kind(), h.length), (Ok(Type::Config), 4));
        assert_eq!(
            Config::decode(&frame[12..]),
            Ok(Config {
                enabled: 1,
                reserved: [0; 3]
            })
        );
        let open = encode_open(42);
        assert_eq!(Header::decode(&open).unwrap().kind(), Ok(Type::Open));
        assert_eq!(decode_open(&open[12..]), Ok(42));
        let hello = DataHello::new(42);
        assert_eq!(&hello.encode()[..4], b"WSPD");
        assert_eq!(DataHello::decode(&hello.encode()), Ok(hello));
    }

    #[test]
    fn rejects_bad_input() {
        let mut frame = encode_config(false);
        frame[0] = 0;
        assert!(matches!(Header::decode(&frame), Err(Error::BadMagic { .. })));
        let mut v = Header::new(Type::Open, 4);
        v.version = 2;
        assert!(matches!(Header::decode(&v.encode()), Err(Error::BadVersion { .. })));
        assert!(matches!(
            Header::decode(&Header::new(Type::Open, 65).encode()),
            Err(Error::TooLong { length: 65, max: 64 })
        ));
        assert!(decode_open(&[1, 2, 3]).is_err());
        assert!(decode_open(&[1, 2, 3, 4, 5]).is_err());
        assert!(Config::decode(&[1, 0, 0, 0, 0]).is_err());
        assert!(matches!(
            DataHello::decode(&encode_open(1)),
            Err(Error::BadMagic { .. })
        ));
    }
}
