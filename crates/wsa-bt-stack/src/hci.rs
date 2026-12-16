// WSA-Next © 2026 Marek Wesołowski - wesmar
//! HCI constants, the opcode table and a strict packet codec (Bluetooth Core Specification,
//! Vol 4 Part E), ported from `legacy/src/bluetooth/Hci.{h,cpp}`.
//!
//! The C++ only had constants and the opcode lookups; the [`Command`], [`Event`] and [`Acl`]
//! views are new: they parse a packet (without its H4 indicator) and insist that the length field
//! matches the bytes exactly.

use core::fmt;

use crate::opcodes::OPCODES;

/// H4 packet indicators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PacketType {
    Command = 1,
    Acl = 2,
    Sco = 3,
    Event = 4,
    Iso = 5,
}

impl PacketType {
    #[must_use]
    pub fn from_indicator(byte: u8) -> Option<Self> {
        Some(match byte {
            1 => Self::Command,
            2 => Self::Acl,
            3 => Self::Sco,
            4 => Self::Event,
            5 => Self::Iso,
            _ => return None,
        })
    }

    /// Bytes of the packet header after the indicator.
    #[must_use]
    pub fn header_len(self) -> usize {
        match self {
            Self::Command | Self::Sco => 3, // opcode/handle (2), length (1)
            Self::Acl | Self::Iso => 4,     // handle+flags (2), length (2; 14 bits for ISO)
            Self::Event => 2,               // code (1), length (1)
        }
    }

    /// Payload length announced by a complete header (`header.len() >= header_len()`).
    #[must_use]
    pub fn payload_len(self, header: &[u8]) -> usize {
        match self {
            Self::Command | Self::Sco => usize::from(header[2]),
            Self::Acl => usize::from(u16::from_le_bytes([header[2], header[3]])),
            Self::Event => usize::from(header[1]),
            Self::Iso => usize::from(u16::from_le_bytes([header[2], header[3]]) & 0x3FFF),
        }
    }
}

// Events.
pub const EVT_INQUIRY_COMPLETE: u8 = 0x01;
pub const EVT_INQUIRY_RESULT: u8 = 0x02;
pub const EVT_CONNECTION_COMPLETE: u8 = 0x03;
pub const EVT_DISCONNECTION_COMPLETE: u8 = 0x05;
pub const EVT_AUTHENTICATION_COMPLETE: u8 = 0x06;
pub const EVT_REMOTE_NAME_REQUEST_COMPLETE: u8 = 0x07;
pub const EVT_ENCRYPTION_CHANGE: u8 = 0x08;
pub const EVT_READ_REMOTE_FEATURES_COMPLETE: u8 = 0x0B;
pub const EVT_READ_REMOTE_VERSION_COMPLETE: u8 = 0x0C;
pub const EVT_COMMAND_COMPLETE: u8 = 0x0E;
pub const EVT_COMMAND_STATUS: u8 = 0x0F;
pub const EVT_NUMBER_OF_COMPLETED_PACKETS: u8 = 0x13;
pub const EVT_MODE_CHANGE: u8 = 0x14;
pub const EVT_PIN_CODE_REQUEST: u8 = 0x16;
pub const EVT_LINK_KEY_REQUEST: u8 = 0x17;
pub const EVT_LINK_KEY_NOTIFICATION: u8 = 0x18;
pub const EVT_READ_CLOCK_OFFSET_COMPLETE: u8 = 0x1C;
pub const EVT_PACKET_TYPE_CHANGED: u8 = 0x1D;
pub const EVT_INQUIRY_RESULT_WITH_RSSI: u8 = 0x22;
pub const EVT_READ_REMOTE_EXTENDED_FEATURES_COMPLETE: u8 = 0x23;
pub const EVT_EXTENDED_INQUIRY_RESULT: u8 = 0x2F;
pub const EVT_IO_CAPABILITY_REQUEST: u8 = 0x31;
pub const EVT_IO_CAPABILITY_RESPONSE: u8 = 0x32;
pub const EVT_USER_CONFIRMATION_REQUEST: u8 = 0x33;
pub const EVT_SIMPLE_PAIRING_COMPLETE: u8 = 0x36;
pub const EVT_USER_PASSKEY_NOTIFICATION: u8 = 0x3B;
pub const EVT_REMOTE_HOST_FEATURES_NOTIFICATION: u8 = 0x3D;
pub const EVT_LE_META: u8 = 0x3E;
pub const EVT_VENDOR: u8 = 0xFF;

// LE meta subevents.
pub const LE_CONNECTION_COMPLETE: u8 = 0x01;
pub const LE_ADVERTISING_REPORT: u8 = 0x02;
pub const LE_CONNECTION_UPDATE_COMPLETE: u8 = 0x03;
pub const LE_READ_REMOTE_FEATURES_COMPLETE: u8 = 0x04;

// Status codes.
pub const SUCCESS: u8 = 0x00;
pub const UNKNOWN_COMMAND: u8 = 0x01;
pub const UNKNOWN_CONNECTION: u8 = 0x02;
pub const HARDWARE_FAILURE: u8 = 0x03;
pub const PAGE_TIMEOUT: u8 = 0x04;
pub const AUTHENTICATION_FAILURE: u8 = 0x05;
pub const PIN_OR_KEY_MISSING: u8 = 0x06;
pub const MEMORY_CAPACITY_EXCEEDED: u8 = 0x07;
pub const CONNECTION_TIMEOUT: u8 = 0x08;
pub const CONNECTION_EXISTS: u8 = 0x0B;
pub const COMMAND_DISALLOWED: u8 = 0x0C;
pub const INVALID_PARAMETERS: u8 = 0x12;
pub const LOCAL_HOST_TERMINATED: u8 = 0x16;
pub const CONNECTION_FAILED_TO_BE_ESTABLISHED: u8 = 0x3E;

// Legacy advertising report event types.
pub const ADV_IND: u8 = 0x00;
pub const ADV_DIRECT_IND: u8 = 0x01;
pub const ADV_SCAN_IND: u8 = 0x02;
pub const ADV_NONCONN_IND: u8 = 0x03;
pub const SCAN_RSP: u8 = 0x04;

/// One opcode of the table and its place in the Read Local Supported Commands mask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpcodeInfo {
    pub opcode: u16,
    pub octet: u8,
    pub bit: u8,
    pub name: &'static str,
}

/// Every opcode RootCanal's PDL knows (`Opcodes.inc`), sorted by opcode.
#[must_use]
pub fn all_opcodes() -> &'static [OpcodeInfo] {
    OPCODES
}

#[must_use]
pub fn find_opcode(opcode: u16) -> Option<&'static OpcodeInfo> {
    OPCODES
        .binary_search_by_key(&opcode, |info| info.opcode)
        .ok()
        .map(|i| &OPCODES[i])
}

/// The opcode's name; "VENDOR_SPECIFIC" for OGF 0x3F, "?" for anything else unknown.
#[must_use]
pub fn opcode_name(opcode: u16) -> &'static str {
    match find_opcode(opcode) {
        Some(info) => info.name,
        None if opcode >> 10 == 0x3F => "VENDOR_SPECIFIC",
        None => "?",
    }
}

/// Why a packet does not parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketError {
    /// Shorter than its header, or than its length field says.
    Truncated,
    /// Longer than its length field says.
    TrailingBytes,
    /// A payload that does not fit the packet's length field.
    TooLong,
}

impl fmt::Display for PacketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Truncated => "HCI packet truncated",
            Self::TrailingBytes => "HCI packet longer than its length field",
            Self::TooLong => "payload too long for an HCI packet",
        })
    }
}

impl std::error::Error for PacketError {}

fn exact(rest: &[u8], length: usize) -> Result<&[u8], PacketError> {
    match rest.len().cmp(&length) {
        core::cmp::Ordering::Less => Err(PacketError::Truncated),
        core::cmp::Ordering::Greater => Err(PacketError::TrailingBytes),
        core::cmp::Ordering::Equal => Ok(rest),
    }
}

/// An HCI command packet: opcode, parameter length (1), parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command<'a> {
    pub opcode: u16,
    pub params: &'a [u8],
}

impl<'a> Command<'a> {
    pub fn parse(packet: &'a [u8]) -> Result<Self, PacketError> {
        if packet.len() < 3 {
            return Err(PacketError::Truncated);
        }
        let params = exact(&packet[3..], usize::from(packet[2]))?;
        Ok(Self {
            opcode: u16::from_le_bytes([packet[0], packet[1]]),
            params,
        })
    }

    #[must_use]
    pub fn ogf(&self) -> u16 {
        self.opcode >> 10
    }

    #[must_use]
    pub fn ocf(&self) -> u16 {
        self.opcode & 0x03FF
    }

    pub fn encode(opcode: u16, params: &[u8]) -> Result<Vec<u8>, PacketError> {
        let length = u8::try_from(params.len()).map_err(|_| PacketError::TooLong)?;
        let mut out = Vec::with_capacity(3 + params.len());
        out.extend_from_slice(&opcode.to_le_bytes());
        out.push(length);
        out.extend_from_slice(params);
        Ok(out)
    }
}

/// An HCI event packet: code, parameter length (1), parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event<'a> {
    pub code: u8,
    pub params: &'a [u8],
}

impl<'a> Event<'a> {
    pub fn parse(packet: &'a [u8]) -> Result<Self, PacketError> {
        if packet.len() < 2 {
            return Err(PacketError::Truncated);
        }
        let params = exact(&packet[2..], usize::from(packet[1]))?;
        Ok(Self {
            code: packet[0],
            params,
        })
    }

    pub fn encode(code: u8, params: &[u8]) -> Result<Vec<u8>, PacketError> {
        let length = u8::try_from(params.len()).map_err(|_| PacketError::TooLong)?;
        let mut out = Vec::with_capacity(2 + params.len());
        out.push(code);
        out.push(length);
        out.extend_from_slice(params);
        Ok(out)
    }

    /// Command Complete: (num packets, opcode, return parameters).
    #[must_use]
    pub fn command_complete(&self) -> Option<(u16, &'a [u8])> {
        if self.code != EVT_COMMAND_COMPLETE || self.params.len() < 3 {
            return None;
        }
        Some((u16::from_le_bytes([self.params[1], self.params[2]]), &self.params[3..]))
    }

    /// Command Status: (status, opcode).
    #[must_use]
    pub fn command_status(&self) -> Option<(u8, u16)> {
        if self.code != EVT_COMMAND_STATUS || self.params.len() != 4 {
            return None;
        }
        Some((self.params[0], u16::from_le_bytes([self.params[2], self.params[3]])))
    }

    /// LE Meta: (subevent, parameters).
    #[must_use]
    pub fn le_meta(&self) -> Option<(u8, &'a [u8])> {
        if self.code != EVT_LE_META || self.params.is_empty() {
            return None;
        }
        Some((self.params[0], &self.params[1..]))
    }
}

/// Packet boundary flag of an ACL packet.
pub const PB_FIRST_NON_FLUSHABLE: u8 = 0b00;
pub const PB_CONTINUATION: u8 = 0b01;
pub const PB_FIRST_FLUSHABLE: u8 = 0b10;

/// An HCI ACL data packet: handle (12 bits), packet boundary (2), broadcast (2), length (2), data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Acl<'a> {
    pub handle: u16,
    pub pb: u8,
    pub bc: u8,
    pub data: &'a [u8],
}

impl<'a> Acl<'a> {
    pub fn parse(packet: &'a [u8]) -> Result<Self, PacketError> {
        if packet.len() < 4 {
            return Err(PacketError::Truncated);
        }
        let header = u16::from_le_bytes([packet[0], packet[1]]);
        let data = exact(&packet[4..], usize::from(u16::from_le_bytes([packet[2], packet[3]])))?;
        Ok(Self {
            handle: header & 0x0FFF,
            pb: ((header >> 12) & 0x3) as u8,
            bc: (header >> 14) as u8,
            data,
        })
    }

    pub fn encode(handle: u16, pb: u8, bc: u8, data: &[u8]) -> Result<Vec<u8>, PacketError> {
        let length = u16::try_from(data.len()).map_err(|_| PacketError::TooLong)?;
        let header = (handle & 0x0FFF) | (u16::from(pb & 0x3) << 12) | (u16::from(bc & 0x3) << 14);
        let mut out = Vec::with_capacity(4 + data.len());
        out.extend_from_slice(&header.to_le_bytes());
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(data);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcode_table_is_sorted_and_complete() {
        assert_eq!(all_opcodes().len(), 332);
        assert!(all_opcodes().windows(2).all(|w| w[0].opcode < w[1].opcode));
        assert!(all_opcodes().iter().all(|o| o.octet < 64 && o.bit < 8));
        let reset = find_opcode(0x0C03).unwrap();
        assert_eq!((reset.name, reset.octet, reset.bit), ("RESET", 5, 7));
        assert_eq!(opcode_name(0x0401), "INQUIRY");
        assert_eq!(opcode_name(0xFC00), "VENDOR_SPECIFIC");
        assert_eq!(opcode_name(0x0000), "?");
    }

    #[test]
    fn command_round_trip_and_bounds() {
        let packet = Command::encode(0x0C03, &[]).unwrap();
        assert_eq!(packet, [0x03, 0x0C, 0x00]);
        let c = Command::parse(&packet).unwrap();
        assert_eq!((c.opcode, c.ogf(), c.ocf(), c.params), (0x0C03, 0x03, 0x003, &[][..]));
        let packet = Command::encode(0x2017, &[7; 32]).unwrap();
        assert_eq!(Command::parse(&packet).unwrap().params, &[7; 32]);
        assert_eq!(Command::parse(&[0x03, 0x0C]), Err(PacketError::Truncated));
        assert_eq!(Command::parse(&[0x03, 0x0C, 2, 1]), Err(PacketError::Truncated));
        assert_eq!(Command::parse(&[0x03, 0x0C, 0, 1]), Err(PacketError::TrailingBytes));
        assert_eq!(Command::encode(0x0C13, &[0; 256]), Err(PacketError::TooLong));
    }

    #[test]
    fn event_round_trip_and_accessors() {
        let packet = Event::encode(EVT_COMMAND_COMPLETE, &[1, 0x03, 0x0C, 0]).unwrap();
        let e = Event::parse(&packet).unwrap();
        assert_eq!(e.command_complete(), Some((0x0C03, &[0u8][..])));
        assert_eq!(e.command_status(), None);
        let e = Event::parse(&[EVT_COMMAND_STATUS, 4, 0, 1, 0x01, 0x04]).unwrap();
        assert_eq!(e.command_status(), Some((0, 0x0401)));
        let e = Event::parse(&[EVT_LE_META, 2, 0x02, 9]).unwrap();
        assert_eq!(e.le_meta(), Some((0x02, &[9u8][..])));
        assert_eq!(Event::parse(&[0x0E]), Err(PacketError::Truncated));
        assert_eq!(Event::parse(&[0x0E, 1]), Err(PacketError::Truncated));
        assert_eq!(Event::parse(&[0x0E, 0, 0]), Err(PacketError::TrailingBytes));
        assert_eq!(Event::encode(0xFF, &[0; 256]), Err(PacketError::TooLong));
    }

    #[test]
    fn acl_round_trip_and_bounds() {
        let packet = Acl::encode(0x0ABC, PB_FIRST_FLUSHABLE, 0, &[1, 2, 3]).unwrap();
        assert_eq!(packet, [0xBC, 0x2A, 3, 0, 1, 2, 3]);
        let a = Acl::parse(&packet).unwrap();
        assert_eq!(
            (a.handle, a.pb, a.bc, a.data),
            (0x0ABC, PB_FIRST_FLUSHABLE, 0, &[1u8, 2, 3][..])
        );
        assert_eq!(Acl::parse(&packet[..6]), Err(PacketError::Truncated));
        assert_eq!(Acl::parse(&[0, 0, 0]), Err(PacketError::Truncated));
        assert_eq!(Acl::parse(&[0, 0, 0, 0, 1]), Err(PacketError::TrailingBytes));
        assert_eq!(Acl::encode(1, 0, 0, &vec![0; 65536]), Err(PacketError::TooLong));
    }

    #[test]
    fn packet_type_headers() {
        assert_eq!(PacketType::from_indicator(0), None);
        assert_eq!(PacketType::from_indicator(6), None);
        assert_eq!(PacketType::Iso.payload_len(&[0, 0, 0xFF, 0xFF]), 0x3FFF);
        assert_eq!(PacketType::Acl.payload_len(&[0, 0, 0x34, 0x12]), 0x1234);
    }
}
