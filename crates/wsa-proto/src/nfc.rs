// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSNF`: Android's NFC HAL and the PC's PC/SC reader, raw NCI 2.0 packets over vsock.
//!
//! There is no protocol header for this bridge: the port is in `legacy/src/nfc/Bridge.h:11` and
//! `android/.../nfc/WsaNfc.cpp:33` ("raw NCI packets over a stream"); `legacy/src/host/Guest.cpp:30`
//! adds "with raw NCI packets and no extra stream framing". So the stream is a sequence of NCI
//! packets, each delimited by its own 3-byte header (the payload length is the third byte):
//! `NciController.h:14` (`kHeaderSize = 3, kMaxPacket = kHeaderSize + 255`) and `WsaNfc.cpp:97-98,
//! 292-293`. The NCI controller itself (shared C++ `NciController.cpp`) is the business of
//! `wsa-nci`, not of this crate.

use crate::{port, Error};

/// vsock port the HAL listens on (`Bridge.h:11`; `WsaNfc.cpp:33`).
pub const PORT: u32 = port(b"WSNF");
/// Bytes of an NCI packet header (`NciController.h:14`).
pub const HEADER_SIZE: usize = 3;
/// Largest NCI packet: header and 255 payload bytes (`NciController.h:14`).
pub const MAX_PACKET: usize = HEADER_SIZE + 255;
/// Message type bits of the first header byte (`WsaNfc.cpp:35`, `kTypeMask`).
pub const TYPE_MASK: u8 = 0xE0;
/// Packet boundary flag of the first header byte: more segments follow (`WsaNfc.cpp:35`, `kPbf`).
pub const PBF: u8 = 0x10;

wire_enum! {
    /// NCI message type, bits 7-5 of the first header byte (`WsaNfc.cpp:35`: `kCmd = 0x20`,
    /// `kRsp = 0x40`, `kNtf = 0x60`; data is 0).
    pub enum MessageType: u8 as "NCI message type" {
        /// Data packet (the low nibble is the connection id).
        Data = 0,
        /// Control: command.
        Command = 1,
        /// Control: response.
        Response = 2,
        /// Control: notification.
        Notification = 3,
    }
}

/// An NCI packet header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// MT (bits 7-5), PBF (bit 4), GID or connection id (bits 3-0).
    pub first: u8,
    /// OID (bits 5-0) for control packets; RFU for data.
    pub second: u8,
    /// Payload bytes.
    pub payload_len: u8,
}

impl Header {
    /// The header of `packet`.
    pub fn decode(packet: &[u8]) -> Result<Self, Error> {
        match packet {
            [first, second, payload_len, ..] => Ok(Self {
                first: *first,
                second: *second,
                payload_len: *payload_len,
            }),
            _ => Err(Error::Truncated {
                needed: HEADER_SIZE,
                available: packet.len(),
            }),
        }
    }

    /// The header's bytes.
    #[must_use]
    pub const fn encode(&self) -> [u8; HEADER_SIZE] {
        [self.first, self.second, self.payload_len]
    }

    /// The message type; 4-7 are reserved by NCI and are [`Error::UnknownValue`].
    pub fn message_type(&self) -> Result<MessageType, Error> {
        MessageType::try_from((self.first & TYPE_MASK) >> 5)
    }

    /// Whether more segments of this message follow.
    #[must_use]
    pub const fn more_segments(&self) -> bool {
        self.first & PBF != 0
    }
}

/// The first NCI packet of `stream` (header and payload) and the bytes it took. An incomplete one
/// is [`Error::Truncated`] with the bytes needed.
pub fn split_packet(stream: &[u8]) -> Result<(&[u8], usize), Error> {
    let header = Header::decode(stream)?;
    let end = HEADER_SIZE + usize::from(header.payload_len);
    let packet = stream.get(..end).ok_or(Error::Truncated {
        needed: end,
        available: stream.len(),
    })?;
    Ok((packet, end))
}

/// Checks a whole packet as the HAL does before writing it (`WsaNfc.cpp:97-98`): at least a header,
/// at most [`MAX_PACKET`], and exactly the length its header announces.
pub fn check_packet(packet: &[u8]) -> Result<(), Error> {
    crate::wire::at_most(packet.len(), MAX_PACKET)?;
    let header = Header::decode(packet)?;
    if packet.len() != HEADER_SIZE + usize::from(header.payload_len) {
        return Err(Error::Invalid("NCI packet length"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_cpp() {
        assert_eq!(PORT, 0x5753_4E46); // legacy/src/nfc/Bridge.h:11; android/.../nfc/WsaNfc.cpp:33
        assert_eq!((HEADER_SIZE, MAX_PACKET), (3, 258)); // android/.../nfc/NciController.h:14
        assert_eq!((TYPE_MASK, PBF), (0xE0, 0x10)); // WsaNfc.cpp:35
                                                    // WsaNfc.cpp:35: kCmd = 0x20, kRsp = 0x40, kNtf = 0x60
        assert_eq!(
            [MessageType::Command, MessageType::Response, MessageType::Notification].map(|t| t.raw() << 5),
            [0x20, 0x40, 0x60]
        );
    }

    #[test]
    fn sizes() {
        assert_eq!(
            Header {
                first: 0x20,
                second: 0,
                payload_len: 1
            }
            .encode()
            .len(),
            HEADER_SIZE
        );
    }

    #[test]
    fn round_trip() {
        // CORE_RESET_CMD (20 00 01 01) followed by the start of a response.
        let stream = [0x20, 0x00, 0x01, 0x01, 0x40, 0x00];
        let (packet, n) = split_packet(&stream).unwrap();
        assert_eq!((packet, n), (&stream[..4], 4));
        let h = Header::decode(packet).unwrap();
        assert_eq!((h.message_type(), h.more_segments()), (Ok(MessageType::Command), false));
        assert_eq!(Header::decode(&h.encode()), Ok(h));
        assert!(check_packet(packet).is_ok());
        assert_eq!(
            split_packet(&stream[4..]),
            Err(Error::Truncated {
                needed: 3,
                available: 2
            })
        );
    }

    #[test]
    fn rejects_bad_input() {
        assert!(check_packet(&[0x20, 0x00, 0x02, 0x01]).is_err());
        assert!(matches!(check_packet(&[0; 259]), Err(Error::TooLong { .. })));
        assert!(matches!(
            split_packet(&[0x60, 0x06, 0x05, 1]),
            Err(Error::Truncated { needed: 8, .. })
        ));
        assert!(Header {
            first: 0x80,
            second: 0,
            payload_len: 0
        }
        .message_type()
        .is_err());
    }
}
