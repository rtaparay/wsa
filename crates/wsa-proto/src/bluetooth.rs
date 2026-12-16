// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSBT`: Android's Bluetooth HCI HAL and the emulated controller on Windows, H4 over vsock.
//!
//! There is no protocol header for this bridge: the port is in `legacy/src/bluetooth/Bridge.h:14`
//! and `android/.../bluetooth/BluetoothHci.h:50`; the framing is standard H4, implemented in
//! `legacy/src/bluetooth/H4.{h,cpp}` (Windows) and AOSP's `h4_protocol.h` (Android). WSA-Rust adds
//! one vendor event of its own, the audio devices Windows has connected ([`Presence`]), built in
//! `Controller.cpp:302-310` and read in `BluetoothHci.cpp:56-76`.
//!
//! From `BluetoothHci.h`: the controller is not a UART but the Bluetooth bridge on the Windows host,
//! which connects to this HAL over a Hyper-V socket (vsock port "WSBT") when it starts. HCI packets
//! travel in H4 framing (one packet type byte, then the packet) in both directions.
//!
//! From `H4.h`: H4 framing over the vsock stream: one packet indicator byte, then the HCI packet.
//! The host sends commands, ACL, SCO and ISO data; the bridge answers with events and ACL data.
//! An unknown packet indicator breaks the framing and the connection is dropped.
//!
//! HCI itself (commands, events, L2CAP...) is the business of `wsa-bt-stack`, not of this crate.

use crate::wire::{room, Writer};
use crate::{port, Error};

/// vsock port the HAL listens on (`Bridge.h:14`; `BluetoothHci.h:50`).
pub const PORT: u32 = port(b"WSBT");

wire_enum! {
    /// The H4 packet indicator (`legacy/src/bluetooth/Hci.h:11`).
    pub enum PacketType: u8 as "H4 packet type" {
        /// HCI command (host -> controller).
        Command = 1,
        /// ACL data (both ways).
        Acl = 2,
        /// SCO data.
        Sco = 3,
        /// HCI event (controller -> host).
        Event = 4,
        /// ISO data.
        Iso = 5,
    }
}

impl PacketType {
    /// Bytes of the HCI header after the indicator (`H4.cpp:7-16`): command 3 (opcode, length),
    /// ACL 4 (handle+flags, u16 length), SCO 3 (handle+flags, u8 length), event 2 (code, length),
    /// ISO 4 (handle+flags, 14-bit length).
    #[must_use]
    pub const fn header_size(self) -> usize {
        match self {
            Self::Command | Self::Sco => 3,
            Self::Acl | Self::Iso => 4,
            Self::Event => 2,
        }
    }

    /// Payload bytes the header announces (`H4.cpp:18-28`); `header` holds at least
    /// [`PacketType::header_size`] bytes.
    #[must_use]
    pub fn payload_size(self, header: &[u8]) -> usize {
        match self {
            Self::Command | Self::Sco => usize::from(header[2]),
            Self::Acl => usize::from(u16::from_le_bytes([header[2], header[3]])),
            Self::Iso => usize::from(u16::from_le_bytes([header[2], header[3]]) & 0x3FFF),
            Self::Event => usize::from(header[1]),
        }
    }
}

/// Largest H4 frame: indicator, a 4-byte header and a 16-bit payload length.
pub const MAX_FRAME: usize = 1 + 4 + 0xFFFF;

/// One H4 packet found in a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct H4Packet<'a> {
    /// The indicator.
    pub packet_type: PacketType,
    /// The HCI packet: header and payload, without the indicator.
    pub packet: &'a [u8],
}

/// The first H4 packet of `stream` and the bytes it took (indicator included). An incomplete
/// packet is [`Error::Truncated`] with the bytes needed so far (the whole packet once its header is
/// in); an unknown indicator is [`Error::UnknownValue`] (broken framing, as `H4Reader::Feed`
/// returns false).
pub fn split_h4(stream: &[u8]) -> Result<(H4Packet<'_>, usize), Error> {
    let Some(&indicator) = stream.first() else {
        return Err(Error::Truncated {
            needed: 1,
            available: 0,
        });
    };
    let packet_type = PacketType::try_from(indicator)?;
    let header_end = 1 + packet_type.header_size();
    let header = stream.get(1..header_end).ok_or(Error::Truncated {
        needed: header_end,
        available: stream.len(),
    })?;
    let end = header_end + packet_type.payload_size(header);
    let packet = stream.get(1..end).ok_or(Error::Truncated {
        needed: end,
        available: stream.len(),
    })?;
    Ok((H4Packet { packet_type, packet }, end))
}

/// One H4 frame (indicator, then `packet`) into `out`; the bytes written (`H4Frame`, `H4.cpp:57-63`).
/// The packet must hold a whole HCI header whose length matches its payload.
pub fn encode_h4(packet_type: PacketType, packet: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    let header = packet
        .get(..packet_type.header_size())
        .ok_or(Error::Invalid("HCI packet shorter than its header"))?;
    if packet_type.header_size() + packet_type.payload_size(header) != packet.len() {
        return Err(Error::Invalid("HCI packet length"));
    }
    let mut w = Writer::new(out);
    w.u8(packet_type.raw())?.bytes(packet)?;
    Ok(w.position())
}

/// HCI event code of vendor-specific events, used by WSA-Rust's presence event (`Controller.cpp:303`).
pub const VENDOR_EVENT: u8 = 0xFF;
/// The tag that marks the presence event (`Controller.cpp:307`; `BluetoothHci.cpp:59-60`).
pub const PRESENCE_TAG: [u8; 4] = *b"WSAC";
/// Version of the presence event (`Controller.cpp:307`; the HAL does not check it).
pub const PRESENCE_VERSION: u8 = 1;
/// Most addresses in one presence event: an event holds at most 255 parameter bytes
/// (`Controller.cpp:304`).
pub const PRESENCE_MAX_ADDRESSES: usize = 40;
/// Bytes of a Bluetooth device address.
pub const ADDRESS_SIZE: usize = 6;

/// The audio devices Windows has connected, handed to Android's HAL in a vendor event of
/// WSA-Rust's own (not passed to the stack). From `BluetoothHci.cpp:56-57`: 0xFF, length, "WSAC",
/// version 1, count, then count addresses (6 bytes each, least significant first, as in HCI). The
/// bridge sends it after HCI Reset and whenever the set changes; the HAL publishes it in
/// `sys.wsa.bluetooth.connected`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presence<'a> {
    addresses: &'a [u8],
}

impl<'a> Presence<'a> {
    /// The event packet (code, parameter length, parameters; no H4 indicator) for these addresses
    /// (48-bit values) into `out`; the bytes written. Addresses past [`PRESENCE_MAX_ADDRESSES`] are
    /// left out, as the bridge does.
    pub fn encode(addresses: &[u64], out: &mut [u8]) -> Result<usize, Error> {
        let count = addresses.len().min(PRESENCE_MAX_ADDRESSES);
        let params = 4 + 1 + 1 + count * ADDRESS_SIZE;
        room(out, 2 + params)?;
        let mut w = Writer::new(out);
        w.u8(VENDOR_EVENT)?
            .u8(params as u8)?
            .bytes(&PRESENCE_TAG)?
            .u8(PRESENCE_VERSION)?
            .u8(count as u8)?;
        for a in &addresses[..count] {
            w.bytes(&a.to_le_bytes()[..ADDRESS_SIZE])?;
        }
        Ok(w.position())
    }

    /// Reads a presence event packet (code, parameter length, parameters). Not one (another event,
    /// or another vendor event) is [`Error::BadMagic`] / [`Error::UnknownValue`]: pass it to the
    /// stack. Stricter than the HAL, which ignores the version and reads only the addresses that
    /// fit: here the version must be [`PRESENCE_VERSION`], `count` at most
    /// [`PRESENCE_MAX_ADDRESSES`] and every address inside the parameters.
    pub fn decode(event: &'a [u8]) -> Result<Self, Error> {
        if event.len() < 8 {
            return Err(Error::Truncated {
                needed: 8,
                available: event.len(),
            });
        }
        if event[0] != VENDOR_EVENT {
            return Err(Error::UnknownValue {
                field: "HCI event code",
                value: u32::from(event[0]),
            });
        }
        if event[2..6] != PRESENCE_TAG {
            return Err(Error::BadMagic {
                expected: u32::from_le_bytes(PRESENCE_TAG),
                found: u32::from_le_bytes([event[2], event[3], event[4], event[5]]),
            });
        }
        if event[6] != PRESENCE_VERSION {
            return Err(Error::BadVersion {
                expected: u32::from(PRESENCE_VERSION),
                found: u32::from(event[6]),
            });
        }
        let params_end = 2 + usize::from(event[1]);
        let count = usize::from(event[7]);
        crate::wire::at_most(count, PRESENCE_MAX_ADDRESSES)?;
        let end = 8 + count * ADDRESS_SIZE;
        if end > params_end {
            return Err(Error::Invalid("presence event length"));
        }
        let addresses = event.get(8..end).ok_or(Error::Truncated {
            needed: end,
            available: event.len(),
        })?;
        Ok(Self { addresses })
    }

    /// Addresses in the event.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.addresses.len() / ADDRESS_SIZE
    }

    /// Whether Windows has no audio device connected.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.addresses.is_empty()
    }

    /// The addresses as 48-bit values.
    pub fn addresses(&self) -> impl Iterator<Item = u64> + 'a {
        self.addresses.chunks_exact(ADDRESS_SIZE).map(|a| {
            let mut bytes = [0u8; 8];
            bytes[..ADDRESS_SIZE].copy_from_slice(a);
            u64::from_le_bytes(bytes)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_4254); // legacy/src/bluetooth/Bridge.h:14; android/.../BluetoothHci.h:50
                                       // legacy/src/bluetooth/Hci.h:11
        assert_eq!(
            PacketType::ALL.iter().map(|t| t.raw()).collect::<std::vec::Vec<_>>(),
            [1, 2, 3, 4, 5]
        );
        assert_eq!(VENDOR_EVENT, 0xFF); // Controller.cpp:303
        assert_eq!(PRESENCE_MAX_ADDRESSES, 40); // Controller.cpp:304
        assert_eq!((&PRESENCE_TAG, PRESENCE_VERSION), (b"WSAC", 1)); // Controller.cpp:307
                                                                     // H4.cpp:9-13
        assert_eq!(
            PacketType::ALL
                .iter()
                .map(|t| t.header_size())
                .collect::<std::vec::Vec<_>>(),
            [3, 4, 3, 2, 4]
        );
    }

    #[test]
    fn sizes() {
        let mut buf = [0u8; 300];
        assert_eq!(Presence::encode(&[], &mut buf), Ok(8));
        assert_eq!(Presence::encode(&[0; 50], &mut buf), Ok(8 + 40 * 6)); // 246 parameter bytes <= 255
        assert_eq!(buf[1], 246);
        assert_eq!(MAX_FRAME, 65540);
    }

    #[test]
    fn round_trip() {
        // HCI Reset command, then an ACL packet with 2 payload bytes, then half an event.
        let stream = [1, 0x03, 0x0C, 0, 2, 0x01, 0x20, 2, 0, 0xAA, 0xBB, 4, 0x0E];
        let (p, n) = split_h4(&stream).unwrap();
        assert_eq!((p.packet_type, p.packet, n), (PacketType::Command, &stream[1..4], 4));
        let (p, m) = split_h4(&stream[n..]).unwrap();
        assert_eq!((p.packet_type, p.packet.len(), m), (PacketType::Acl, 6, 7));
        assert_eq!(
            split_h4(&stream[n + m..]),
            Err(Error::Truncated {
                needed: 3,
                available: 2
            })
        );
        // ISO length is 14 bits.
        let iso = [5, 0, 0, 0x02, 0xC0, 9, 9];
        assert_eq!(split_h4(&iso).unwrap().1, 7);

        let mut out = [0u8; 16];
        assert_eq!(encode_h4(PacketType::Event, &[0x0E, 1, 0], &mut out), Ok(4));
        assert_eq!(&out[..4], &[4, 0x0E, 1, 0]);

        let addresses = [0x0011_2233_4455u64, 0xA1B2_C3D4_E5F6];
        let mut buf = [0u8; 64];
        let len = Presence::encode(&addresses, &mut buf).unwrap();
        assert_eq!(&buf[..8], &[0xFF, 18, b'W', b'S', b'A', b'C', 1, 2]);
        assert_eq!(&buf[8..14], &[0x55, 0x44, 0x33, 0x22, 0x11, 0x00]);
        let p = Presence::decode(&buf[..len]).unwrap();
        assert_eq!(p.len(), 2);
        assert!(p.addresses().eq(addresses.iter().copied()));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(matches!(split_h4(&[0, 1, 2]), Err(Error::UnknownValue { .. })));
        assert!(matches!(split_h4(&[6]), Err(Error::UnknownValue { .. })));
        assert_eq!(
            split_h4(&[]),
            Err(Error::Truncated {
                needed: 1,
                available: 0
            })
        );
        assert_eq!(
            split_h4(&[2, 1, 0, 3, 0]),
            Err(Error::Truncated {
                needed: 8,
                available: 5
            })
        );
        let mut out = [0u8; 8];
        assert!(encode_h4(PacketType::Command, &[0x03, 0x0C, 1], &mut out).is_err());
        assert!(encode_h4(PacketType::Acl, &[1], &mut out).is_err());

        let mut buf = [0u8; 64];
        let len = Presence::encode(&[1], &mut buf).unwrap();
        let mut bad = buf;
        bad[2] = b'X';
        assert!(matches!(Presence::decode(&bad[..len]), Err(Error::BadMagic { .. })));
        let mut bad = buf;
        bad[6] = 2;
        assert!(matches!(Presence::decode(&bad[..len]), Err(Error::BadVersion { .. })));
        let mut bad = buf;
        bad[7] = 41;
        assert!(matches!(Presence::decode(&bad[..len]), Err(Error::TooLong { .. })));
        let mut bad = buf;
        bad[7] = 2;
        assert!(Presence::decode(&bad[..len]).is_err());
        assert!(matches!(
            Presence::decode(&[0x0E, 4, 1, 3, 0x0C, 0, 0, 0]),
            Err(Error::UnknownValue { .. })
        ));
        assert!(matches!(Presence::decode(&buf[..7]), Err(Error::Truncated { .. })));
    }
}
