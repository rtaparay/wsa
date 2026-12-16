// WSA-Next © 2026 Marek Wesołowski - wesmar
//! USB/IP command and reply headers (docs.kernel.org/usb/usbip_protocol.html).
//!
//! Every header is 48 bytes, big endian, except the setup packet at offset 40, which keeps
//! USB's little-endian layout. The checks mirror `Valid()` in `legacy/src/usb/Exporter.cpp`.

/// Size of every USB/IP command and reply header.
pub const HEADER_LEN: usize = 48;
/// The one logical device on the stream (bus 1, device 1), not the Windows bus address.
pub const DEVICE_ID: u32 = 0x0001_0001;
/// Largest transfer buffer the exporter accepts (64 KiB).
pub const MAX_TRANSFER: u32 = 65536;
/// Most device operations that may be outstanding at once.
pub const MAX_PENDING: usize = 32;

/// `USBIP_CMD_SUBMIT`.
pub const CMD_SUBMIT: u32 = 1;
/// `USBIP_CMD_UNLINK`.
pub const CMD_UNLINK: u32 = 2;
/// `USBIP_RET_SUBMIT`.
pub const RET_SUBMIT: u32 = 3;
/// `USBIP_RET_UNLINK`.
pub const RET_UNLINK: u32 = 4;

/// Linux URB status codes the exporter returns (negative errno values).
pub mod status {
    /// `-EPIPE`: endpoint stalled or request refused.
    pub const STALL: i32 = -32;
    /// `-ECONNRESET`: the unlinked URB was still pending.
    pub const UNLINKED: i32 = -104;
    /// `-ENOSPC`: too many outstanding device operations.
    pub const NO_SPACE: i32 = -28;
    /// `-EBUSY`: configuration change while transfers are pending.
    pub const BUSY: i32 = -16;
}

/// `iso_packets` value Linux sends for a non-isochronous URB.
pub const NOT_ISOCHRONOUS: u32 = u32::MAX;

pub(crate) fn be32(b: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([b[offset], b[offset + 1], b[offset + 2], b[offset + 3]])
}

pub(crate) fn put_be32(b: &mut [u8], offset: usize, value: u32) {
    b[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

pub(crate) fn le16(b: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([b[offset], b[offset + 1]])
}

/// Transfer direction as seen from the host (USB/IP `direction`: 0 out, 1 in).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Host to device.
    Out,
    /// Device to host.
    In,
}

impl Direction {
    /// `true` for [`Direction::In`].
    pub fn is_in(self) -> bool {
        self == Direction::In
    }
}

/// A USB setup packet (`WINUSB_SETUP_PACKET`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SetupPacket {
    /// `bmRequestType`.
    pub request_type: u8,
    /// `bRequest`.
    pub request: u8,
    /// `wValue`.
    pub value: u16,
    /// `wIndex`.
    pub index: u16,
    /// `wLength`.
    pub length: u16,
}

impl SetupPacket {
    /// Decodes the eight setup bytes.
    pub fn from_bytes(b: [u8; 8]) -> Self {
        Self {
            request_type: b[0],
            request: b[1],
            value: le16(&b, 2),
            index: le16(&b, 4),
            length: le16(&b, 6),
        }
    }

    /// Encodes the eight setup bytes.
    pub fn to_bytes(self) -> [u8; 8] {
        let [v0, v1] = self.value.to_le_bytes();
        let [i0, i1] = self.index.to_le_bytes();
        let [l0, l1] = self.length.to_le_bytes();
        [self.request_type, self.request, v0, v1, i0, i1, l0, l1]
    }

    /// `true` when `bmRequestType` says device to host.
    pub fn is_in(self) -> bool {
        self.request_type & 0x80 != 0
    }
}

/// A validated `USBIP_CMD_SUBMIT` header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Submit {
    /// Sequence number chosen by VHCI.
    pub seq: u32,
    /// Transfer direction.
    pub direction: Direction,
    /// Endpoint number, 0 to 15 (no direction bit).
    pub endpoint: u8,
    /// `transfer_flags`, passed through unchecked.
    pub flags: u32,
    /// `transfer_buffer_length`, at most [`MAX_TRANSFER`].
    pub length: u32,
    /// `start_frame`.
    pub start_frame: u32,
    /// `number_of_packets`: 0 or [`NOT_ISOCHRONOUS`]; isochronous URBs are refused.
    pub packets: u32,
    /// `interval`.
    pub interval: u32,
    /// Setup packet (meaningful on endpoint 0 only).
    pub setup: SetupPacket,
}

impl Submit {
    /// A submit with the given basics and everything else zero, as the C++ tests build them.
    pub fn new(seq: u32, endpoint: u8, direction: Direction, length: u32) -> Self {
        Self {
            seq,
            direction,
            endpoint,
            flags: 0,
            length,
            start_frame: 0,
            packets: 0,
            interval: 0,
            setup: SetupPacket::default(),
        }
    }

    /// A control submit on endpoint 0 whose `wLength` matches the buffer length.
    pub fn control(seq: u32, direction: Direction, length: u32, request_type: u8, request: u8, value: u16) -> Self {
        let mut s = Self::new(seq, 0, direction, length);
        s.setup = SetupPacket {
            request_type,
            request,
            value,
            index: 0,
            length: length as u16,
        };
        s
    }

    /// `true` when an OUT payload of [`Submit::length`] bytes follows the header.
    pub fn has_payload(&self) -> bool {
        self.direction == Direction::Out && self.length != 0
    }

    /// Encodes the header (devid is always [`DEVICE_ID`]).
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut h = [0u8; HEADER_LEN];
        put_be32(&mut h, 0, CMD_SUBMIT);
        put_be32(&mut h, 4, self.seq);
        put_be32(&mut h, 8, DEVICE_ID);
        put_be32(&mut h, 12, u32::from(self.direction.is_in()));
        put_be32(&mut h, 16, u32::from(self.endpoint));
        put_be32(&mut h, 20, self.flags);
        put_be32(&mut h, 24, self.length);
        put_be32(&mut h, 28, self.start_frame);
        put_be32(&mut h, 32, self.packets);
        put_be32(&mut h, 36, self.interval);
        h[40..48].copy_from_slice(&self.setup.to_bytes());
        h
    }
}

/// Encodes a `USBIP_CMD_UNLINK` for `target`.
pub fn encode_unlink(seq: u32, target: u32) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    put_be32(&mut h, 0, CMD_UNLINK);
    put_be32(&mut h, 4, seq);
    put_be32(&mut h, 8, DEVICE_ID);
    put_be32(&mut h, 20, target);
    h
}

/// A validated command header from the guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// `USBIP_CMD_SUBMIT`.
    Submit(Submit),
    /// `USBIP_CMD_UNLINK` of the URB `target`.
    Unlink {
        /// Sequence number of this unlink.
        seq: u32,
        /// Sequence number of the URB to cancel.
        target: u32,
    },
}

impl Command {
    /// Sequence number of the command itself.
    pub fn seq(&self) -> u32 {
        match self {
            Command::Submit(s) => s.seq,
            Command::Unlink { seq, .. } => *seq,
        }
    }
}

/// Why a header was refused. Any of these ends the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderError {
    /// `devid` is not [`DEVICE_ID`].
    WrongDevice(u32),
    /// `direction` is neither 0 nor 1.
    BadDirection(u32),
    /// Endpoint above 15.
    BadEndpoint(u32),
    /// An unlink that names an endpoint other than 0.
    UnlinkEndpoint(u32),
    /// A command other than SUBMIT or UNLINK.
    UnknownCommand(u32),
    /// `transfer_buffer_length` above [`MAX_TRANSFER`].
    TooLong(u32),
    /// An isochronous URB (`number_of_packets` neither 0 nor `0xffffffff`).
    Isochronous(u32),
}

impl core::fmt::Display for HeaderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            HeaderError::WrongDevice(v) => write!(f, "unknown device id {v:#x}"),
            HeaderError::BadDirection(v) => write!(f, "invalid direction {v}"),
            HeaderError::BadEndpoint(v) => write!(f, "invalid endpoint {v}"),
            HeaderError::UnlinkEndpoint(v) => write!(f, "unlink names endpoint {v}"),
            HeaderError::UnknownCommand(v) => write!(f, "unknown command {v}"),
            HeaderError::TooLong(v) => write!(f, "transfer of {v} bytes exceeds 64 KiB"),
            HeaderError::Isochronous(v) => write!(f, "isochronous URB with {v} packets"),
        }
    }
}

impl std::error::Error for HeaderError {}

/// Validates and decodes one command header, in the order of the C++ `Valid()`.
pub fn parse_header(h: &[u8; HEADER_LEN]) -> Result<Command, HeaderError> {
    let devid = be32(h, 8);
    let direction = be32(h, 12);
    let endpoint = be32(h, 16);
    if devid != DEVICE_ID {
        return Err(HeaderError::WrongDevice(devid));
    }
    if direction > 1 {
        return Err(HeaderError::BadDirection(direction));
    }
    if endpoint > 15 {
        return Err(HeaderError::BadEndpoint(endpoint));
    }
    let seq = be32(h, 4);
    match be32(h, 0) {
        CMD_UNLINK => {
            if endpoint != 0 {
                return Err(HeaderError::UnlinkEndpoint(endpoint));
            }
            Ok(Command::Unlink {
                seq,
                target: be32(h, 20),
            })
        }
        CMD_SUBMIT => {
            let length = be32(h, 24);
            let packets = be32(h, 32);
            if length > MAX_TRANSFER {
                return Err(HeaderError::TooLong(length));
            }
            if packets != 0 && packets != NOT_ISOCHRONOUS {
                return Err(HeaderError::Isochronous(packets));
            }
            let mut setup = [0u8; 8];
            setup.copy_from_slice(&h[40..48]);
            Ok(Command::Submit(Submit {
                seq,
                direction: if direction == 1 { Direction::In } else { Direction::Out },
                endpoint: endpoint as u8,
                flags: be32(h, 20),
                length,
                start_frame: be32(h, 28),
                packets,
                interval: be32(h, 36),
                setup: SetupPacket::from_bytes(setup),
            }))
        }
        other => Err(HeaderError::UnknownCommand(other)),
    }
}

/// Encodes a reply header as the C++ exporter does: command, seq, status at 20 and the
/// actual length at 24; devid, direction and endpoint stay zero.
pub fn encode_reply(command: u32, seq: u32, status: i32, actual_length: u32) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    put_be32(&mut h, 0, command);
    put_be32(&mut h, 4, seq);
    put_be32(&mut h, 20, status as u32);
    put_be32(&mut h, 24, actual_length);
    h
}

/// A decoded reply header (for guests and tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    /// [`RET_SUBMIT`] or [`RET_UNLINK`].
    pub command: u32,
    /// Sequence number being answered.
    pub seq: u32,
    /// URB status (0 or a negative errno).
    pub status: i32,
    /// `actual_length`. For RET_SUBMIT of an IN URB this many data bytes follow.
    pub actual_length: u32,
}

/// Decodes a reply header; `None` if fewer than 48 bytes are given.
pub fn parse_reply(b: &[u8]) -> Option<Reply> {
    if b.len() < HEADER_LEN {
        return None;
    }
    Some(Reply {
        command: be32(b, 0),
        seq: be32(b, 4),
        status: be32(b, 20) as i32,
        actual_length: be32(b, 24),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submit_round_trip() {
        let mut s = Submit::control(7, Direction::In, 18, 0x80, 6, 0x100);
        s.packets = NOT_ISOCHRONOUS;
        s.flags = 0x200;
        assert_eq!(parse_header(&s.encode()), Ok(Command::Submit(s)));
        assert!(!s.has_payload());
        assert!(Submit::new(1, 1, Direction::Out, 64).has_payload());
        assert!(!Submit::new(1, 1, Direction::Out, 0).has_payload());
    }

    #[test]
    fn unlink_round_trip() {
        assert_eq!(
            parse_header(&encode_unlink(9, 8)),
            Ok(Command::Unlink { seq: 9, target: 8 })
        );
    }

    #[test]
    fn setup_packet_is_little_endian() {
        let s = SetupPacket {
            request_type: 0x80,
            request: 6,
            value: 0x0200,
            index: 0x0409,
            length: 255,
        };
        assert_eq!(s.to_bytes(), [0x80, 6, 0, 2, 9, 4, 255, 0]);
        assert_eq!(SetupPacket::from_bytes(s.to_bytes()), s);
        assert!(s.is_in());
    }

    #[test]
    fn reply_layout() {
        let r = encode_reply(RET_SUBMIT, 5, status::STALL, 3);
        assert_eq!(&r[0..4], &[0, 0, 0, 3]);
        assert_eq!(&r[20..24], &[0xff, 0xff, 0xff, 0xe0]);
        assert!(r[8..20].iter().all(|&b| b == 0));
        assert_eq!(
            parse_reply(&r),
            Some(Reply {
                command: RET_SUBMIT,
                seq: 5,
                status: status::STALL,
                actual_length: 3
            })
        );
        assert_eq!(parse_reply(&r[..47]), None);
    }

    #[test]
    fn errors_in_c_order() {
        let mut h = Submit::new(1, 16, Direction::In, MAX_TRANSFER + 1).encode();
        put_be32(&mut h, 8, 0);
        put_be32(&mut h, 12, 2);
        assert_eq!(parse_header(&h), Err(HeaderError::WrongDevice(0)));
        put_be32(&mut h, 8, DEVICE_ID);
        assert_eq!(parse_header(&h), Err(HeaderError::BadDirection(2)));
        put_be32(&mut h, 12, 1);
        assert_eq!(parse_header(&h), Err(HeaderError::BadEndpoint(16)));
        put_be32(&mut h, 16, 1);
        assert_eq!(parse_header(&h), Err(HeaderError::TooLong(MAX_TRANSFER + 1)));
        put_be32(&mut h, 24, MAX_TRANSFER);
        put_be32(&mut h, 32, 2);
        assert_eq!(parse_header(&h), Err(HeaderError::Isochronous(2)));
        put_be32(&mut h, 32, 0);
        assert!(parse_header(&h).is_ok());
        put_be32(&mut h, 0, 0);
        assert_eq!(parse_header(&h), Err(HeaderError::UnknownCommand(0)));
        put_be32(&mut h, 0, RET_SUBMIT);
        assert_eq!(parse_header(&h), Err(HeaderError::UnknownCommand(RET_SUBMIT)));
        let mut u = encode_unlink(1, 2);
        put_be32(&mut u, 16, 1);
        assert_eq!(parse_header(&u), Err(HeaderError::UnlinkEndpoint(1)));
        assert!(HeaderError::TooLong(1).to_string().contains("64 KiB"));
    }
}
