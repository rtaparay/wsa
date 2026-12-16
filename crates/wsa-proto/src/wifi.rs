// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSWF`: Windows' Wi-Fi for Android (`wsa-wifi`), read-only.
//!
//! Spec: `legacy/src/wifi/Protocol.h` (namespace `WN::Wifi`) and
//! `android/device/wsa/wsa_x86_64/wifi/protocol.h` (namespace `wsa::wifi`), "kept in step" (they
//! are identical). Receiver checks from `wifi.cpp:73-108,164-200,220` and `WifiBridge.cpp:295`.
//! From the headers:
//!
//! The Wi-Fi bridge between this host (wifi/WifiBridge) and wsa-wifi in Android, over vsock port
//! "WSWF". Frames: a Header, then `length` bytes. The host sends the Wi-Fi connection Windows
//! reports (kConnection: a Connection) whenever it changes, and the access points Windows knows
//! after each scan (kScan: Bss records, each followed by its information elements) or kScanFailed.
//! Android asks for a scan with kScanRequest (no payload). The Wi-Fi service talks to wsa-wifi over
//! /dev/socket/wsa_wifi with the same headers (see wifi.cpp).
//!
//! Receivers drop the connection on a bad magic, another version or a length above
//! [`MAX_PAYLOAD`], and ignore unknown types ("a newer host's frame").

use crate::wire::{typed_frame, Reader, Writer};
use crate::{port, wire_magic, Error};

/// vsock port `wsa-wifi` listens on (`Protocol.h:13`; `wifi/protocol.h:13`).
pub const PORT: u32 = port(b"WSWF");
/// "WSWF" as bytes on the wire (`Protocol.h:14`; `wifi/protocol.h:14`).
pub const MAGIC: u32 = wire_magic(b"WSWF");
/// Protocol version (`Protocol.h:15`; `wifi/protocol.h:15`).
pub const VERSION: u16 = 2;
/// Most access points in one scan (`Protocol.h:16`; `wifi/protocol.h:16`).
pub const MAX_BSS: u32 = 256;
/// Most information element bytes of one access point (`Protocol.h:17`; `wifi/protocol.h:17`).
pub const MAX_IE_LENGTH: u32 = 4096;
/// Largest payload (`Protocol.h:18`; `wifi/protocol.h:18`).
pub const MAX_PAYLOAD: u32 = 1 << 20;

wire_enum! {
    /// The type of a frame (`Protocol.h:20`; `wifi/protocol.h:20`).
    pub enum Type: u16 as "WSWF type" {
        /// host -> Android: a [`Connection`].
        Connection = 1,
        /// host -> Android: [`Bss`] records, each followed by its information elements.
        Scan = 2,
        /// Android -> host: scan now (no payload).
        ScanRequest = 3,
        /// host -> Android: the scan failed (no payload).
        ScanFailed = 4,
    }
}

/// The 12-byte header of every frame (`Protocol.h:22-28`; `wifi/protocol.h:22-28`).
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

/// The Wi-Fi connection Windows reports (`Protocol.h:30-40`; `wifi/protocol.h:30-40`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    /// dBm.
    pub rssi: i32,
    /// MHz.
    pub frequency: u32,
    /// Link speed, Mbit/s.
    pub link_mbps: u32,
    /// Android's `ScanResult.WIFI_STANDARD_*`: 1 legacy, 4 11n, 5 11ac, 6 11ax, 7 11ad, 8 11be.
    pub standard: u32,
    /// 1..=32.
    pub ssid_length: u8,
    /// The SSID's bytes, `ssid_length` of them used.
    pub ssid: [u8; 32],
    /// The access point's address.
    pub bssid: [u8; 6],
    /// Zero.
    pub reserved: u8,
}

impl Connection {
    /// Bytes on the wire.
    pub const SIZE: usize = 56;

    /// The record's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        let mut w = Writer::new(&mut out);
        // 56 bytes exactly: cannot fail.
        let _ = w
            .i32(self.rssi)
            .and_then(|w| w.u32(self.frequency))
            .and_then(|w| w.u32(self.link_mbps))
            .and_then(|w| w.u32(self.standard))
            .and_then(|w| w.u8(self.ssid_length))
            .and_then(|w| w.bytes(&self.ssid))
            .and_then(|w| w.bytes(&self.bssid))
            .and_then(|w| w.u8(self.reserved));
        out
    }

    /// Reads the record (the payload of a `Connection` frame must be exactly
    /// [`Connection::SIZE`] bytes, `wifi.cpp:175`) and checks it as Android does before publishing
    /// it (`wifi.cpp:73-76`): SSID 1..=32 bytes, RSSI -127..=0, frequency and link speed at most
    /// 100000, standard at most 16.
    pub fn decode(payload: &[u8]) -> Result<Self, Error> {
        if payload.len() > Self::SIZE {
            return Err(Error::TooLong {
                length: payload.len(),
                max: Self::SIZE,
            });
        }
        let mut r = Reader::new(payload);
        let c = Self {
            rssi: r.i32()?,
            frequency: r.u32()?,
            link_mbps: r.u32()?,
            standard: r.u32()?,
            ssid_length: r.u8()?,
            ssid: r.array()?,
            bssid: r.array()?,
            reserved: r.u8()?,
        };
        if c.ssid_length == 0
            || usize::from(c.ssid_length) > c.ssid.len()
            || !(-127..=0).contains(&c.rssi)
            || c.frequency > 100_000
            || c.link_mbps > 100_000
            || c.standard > 16
        {
            return Err(Error::Invalid("WSWF connection"));
        }
        Ok(c)
    }

    /// The SSID's bytes.
    #[must_use]
    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..usize::from(self.ssid_length).min(32)]
    }
}

/// One access point of a scan, followed on the wire by `ie_length` bytes of information elements
/// (`Protocol.h:42-53`; `wifi/protocol.h:42-53`).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bss {
    /// dBm.
    pub rssi: i32,
    /// MHz.
    pub frequency: u32,
    /// Since Windows last heard the access point.
    pub age_ms: u32,
    /// The 802.11 capability information field.
    pub capability: u16,
    /// Information element bytes after this record, up to [`MAX_IE_LENGTH`].
    pub ie_length: u16,
    /// The access point's address.
    pub bssid: [u8; 6],
    /// 0 (hidden) ..= 32.
    pub ssid_length: u8,
    /// Zero.
    pub reserved: u8,
    /// The SSID's bytes, `ssid_length` of them used.
    pub ssid: [u8; 32],
}

impl Bss {
    /// Bytes on the wire.
    pub const SIZE: usize = 56;

    /// The record's bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        let mut w = Writer::new(&mut out);
        // 56 bytes exactly: cannot fail.
        let _ = w
            .i32(self.rssi)
            .and_then(|w| w.u32(self.frequency))
            .and_then(|w| w.u32(self.age_ms))
            .and_then(|w| w.u16(self.capability))
            .and_then(|w| w.u16(self.ie_length))
            .and_then(|w| w.bytes(&self.bssid))
            .and_then(|w| w.u8(self.ssid_length))
            .and_then(|w| w.u8(self.reserved))
            .and_then(|w| w.bytes(&self.ssid));
        out
    }

    /// Reads one record, checked as `ValidScan` does (`wifi.cpp:102-103`): SSID at most 32 bytes,
    /// `ie_length` at most [`MAX_IE_LENGTH`], RSSI -127..=0, frequency at most 100000.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes);
        let b = Self {
            rssi: r.i32()?,
            frequency: r.u32()?,
            age_ms: r.u32()?,
            capability: r.u16()?,
            ie_length: r.u16()?,
            bssid: r.array()?,
            ssid_length: r.u8()?,
            reserved: r.u8()?,
            ssid: r.array()?,
        };
        crate::wire::at_most(usize::from(b.ie_length), MAX_IE_LENGTH as usize)?;
        if usize::from(b.ssid_length) > b.ssid.len() || !(-127..=0).contains(&b.rssi) || b.frequency > 100_000 {
            return Err(Error::Invalid("WSWF access point"));
        }
        Ok(b)
    }

    /// The SSID's bytes (empty: hidden).
    #[must_use]
    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..usize::from(self.ssid_length).min(32)]
    }
}

/// Checks a `Scan` payload as Android does (`wifi.cpp:94-108`: at most [`MAX_BSS`] records, each
/// with its information elements inside the payload) and returns an iterator over it.
pub fn decode_scan(payload: &[u8]) -> Result<ScanIter<'_>, Error> {
    crate::wire::at_most(payload.len(), MAX_PAYLOAD as usize)?;
    let mut iter = ScanIter { rest: payload };
    let mut count = 0u32;
    while !iter.rest.is_empty() {
        count += 1;
        crate::wire::at_most(count as usize, MAX_BSS as usize)?;
        iter.next_checked()?;
    }
    Ok(ScanIter { rest: payload })
}

/// Iterator over the access points of a checked scan: each record and its information elements.
#[derive(Clone, Copy, Debug)]
pub struct ScanIter<'a> {
    rest: &'a [u8],
}

impl<'a> ScanIter<'a> {
    fn next_checked(&mut self) -> Result<(Bss, &'a [u8]), Error> {
        let bss = Bss::decode(self.rest)?;
        let end = Bss::SIZE + usize::from(bss.ie_length);
        let ies = self.rest.get(Bss::SIZE..end).ok_or(Error::Truncated {
            needed: end,
            available: self.rest.len(),
        })?;
        self.rest = &self.rest[end..];
        Ok((bss, ies))
    }
}

impl<'a> Iterator for ScanIter<'a> {
    type Item = (Bss, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        self.next_checked().ok()
    }
}

/// Appends one access point and its information elements to a scan payload being built in `out`
/// at `offset`; the new offset. Fails when the payload would exceed [`MAX_PAYLOAD`] or the
/// elements [`MAX_IE_LENGTH`] (`WifiBridge.cpp:137`).
pub fn push_bss(bss: &Bss, ies: &[u8], out: &mut [u8], offset: usize) -> Result<usize, Error> {
    crate::wire::at_most(ies.len(), MAX_IE_LENGTH as usize)?;
    let end = offset + Bss::SIZE + ies.len();
    crate::wire::at_most(end, MAX_PAYLOAD as usize)?;
    crate::wire::room(out, end)?;
    let mut record = *bss;
    record.ie_length = ies.len() as u16;
    out[offset..offset + Bss::SIZE].copy_from_slice(&record.encode());
    out[offset + Bss::SIZE..end].copy_from_slice(ies);
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_5746); // legacy/src/wifi/Protocol.h:13; android/.../wifi/protocol.h:13
        assert_eq!(MAGIC, 0x4657_5357); // Protocol.h:14; wifi/protocol.h:14
        assert_eq!(VERSION, 2); // Protocol.h:15; wifi/protocol.h:15
        assert_eq!(MAX_BSS, 256); // Protocol.h:16
        assert_eq!(MAX_IE_LENGTH, 4096); // Protocol.h:17
        assert_eq!(MAX_PAYLOAD, 1 << 20); // Protocol.h:18
                                          // Protocol.h:20; wifi/protocol.h:20
        assert_eq!(
            Type::ALL.iter().map(|t| t.raw()).collect::<std::vec::Vec<_>>(),
            [1, 2, 3, 4]
        );
    }

    #[test]
    fn sizes() {
        // static_asserts: Protocol.h:28,40,53; wifi/protocol.h:28,40,53
        assert_eq!(core::mem::size_of::<Header>(), Header::SIZE);
        assert_eq!(core::mem::size_of::<Connection>(), Connection::SIZE);
        assert_eq!(core::mem::size_of::<Bss>(), Bss::SIZE);
        assert_eq!((Header::SIZE, Connection::SIZE, Bss::SIZE), (12, 56, 56));
    }

    fn sample_bss(ssid: &[u8]) -> Bss {
        let mut b = Bss {
            rssi: -60,
            frequency: 5180,
            age_ms: 1200,
            capability: 0x0411,
            ie_length: 0,
            bssid: [1, 2, 3, 4, 5, 6],
            ssid_length: ssid.len() as u8,
            reserved: 0,
            ssid: [0; 32],
        };
        b.ssid[..ssid.len()].copy_from_slice(ssid);
        b
    }

    #[test]
    fn round_trip() {
        let h = Header::new(Type::Scan, 1000);
        assert_eq!(Header::decode(&h.encode()), Ok(h));
        assert_eq!(&h.encode()[..4], b"WSWF");

        let mut c = Connection {
            rssi: -55,
            frequency: 2412,
            link_mbps: 144,
            standard: 4,
            ssid_length: 4,
            ssid: [0; 32],
            bssid: [0xAA; 6],
            reserved: 0,
        };
        c.ssid[..4].copy_from_slice(b"home");
        assert_eq!(Connection::decode(&c.encode()), Ok(c));
        assert_eq!(c.ssid(), b"home");

        let mut buf = [0u8; 512];
        let mut at = push_bss(&sample_bss(b"cafe"), &[0, 4, b'c', b'a', b'f', b'e'], &mut buf, 0).unwrap();
        at = push_bss(&sample_bss(b""), &[], &mut buf, at).unwrap();
        assert_eq!(at, 56 + 6 + 56);
        let scan: std::vec::Vec<_> = decode_scan(&buf[..at]).unwrap().collect();
        assert_eq!(scan.len(), 2);
        assert_eq!((scan[0].0.ssid(), scan[0].1.len()), (&b"cafe"[..], 6));
        assert_eq!(scan[1].0.ssid(), b"");
    }

    #[test]
    fn rejects_bad_input() {
        let mut h = Header::new(Type::Connection, 56).encode();
        h[0] = b'X';
        assert!(matches!(Header::decode(&h), Err(Error::BadMagic { .. })));
        let mut v = Header::new(Type::Connection, 56);
        v.version = 1;
        assert!(matches!(
            Header::decode(&v.encode()),
            Err(Error::BadVersion { expected: 2, found: 1 })
        ));
        let long = Header::new(Type::Scan, MAX_PAYLOAD + 1).encode();
        assert!(matches!(Header::decode(&long), Err(Error::TooLong { .. })));

        let c = Connection {
            rssi: 5,
            frequency: 1,
            link_mbps: 1,
            standard: 1,
            ssid_length: 1,
            ssid: [0; 32],
            bssid: [0; 6],
            reserved: 0,
        };
        assert!(Connection::decode(&c.encode()).is_err());
        let c = Connection {
            rssi: -5,
            ssid_length: 0,
            ..c
        };
        assert!(Connection::decode(&c.encode()).is_err());
        let c = Connection { ssid_length: 1, ..c };
        assert!(Connection::decode(&c.encode()).is_ok());
        assert!(matches!(Connection::decode(&[0; 57]), Err(Error::TooLong { .. })));
        assert!(matches!(Connection::decode(&[0; 55]), Err(Error::Truncated { .. })));

        let mut buf = [0u8; 256];
        let at = push_bss(&sample_bss(b"x"), &[1, 2, 3], &mut buf, 0).unwrap();
        assert!(matches!(decode_scan(&buf[..at - 1]), Err(Error::Truncated { .. })));
        let mut bad = sample_bss(b"x");
        bad.ssid_length = 33;
        assert!(decode_scan(&bad.encode()).is_err());
        bad.ssid_length = 1;
        bad.ie_length = 4097;
        assert!(matches!(decode_scan(&bad.encode()), Err(Error::TooLong { .. })));
        assert!(push_bss(&sample_bss(b"x"), &[0; 4097], &mut [0u8; 8192], 0).is_err());
        // More than MAX_BSS records.
        let mut many = std::vec![0u8; 257 * Bss::SIZE];
        for i in 0..257 {
            push_bss(&sample_bss(b"x"), &[], &mut many, i * Bss::SIZE).unwrap();
        }
        assert!(matches!(
            decode_scan(&many),
            Err(Error::TooLong { length: 257, max: 256 })
        ));
    }
}
