// WSA-Next © 2026 Marek Wesołowski - wesmar
//! H4 framing over the vsock stream, ported from `legacy/src/bluetooth/H4.{h,cpp}`: one packet
//! indicator byte, then the HCI packet. The host sends commands, ACL, SCO and ISO data; the
//! bridge answers with events and ACL data.
//!
//! Every packet type's length field bounds its size (at most 4 + 65535 bytes for ACL), so the
//! reader never buffers more than one packet.

use core::fmt;

use crate::hci::PacketType;

/// The stream carries a byte that is no packet indicator: framing is lost and the connection
/// should be dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrokenFraming {
    pub indicator: u8,
}

impl fmt::Display for BrokenFraming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "broken H4 framing (packet indicator 0x{:02X})", self.indicator)
    }
}

impl std::error::Error for BrokenFraming {}

/// Collects H4 packets from stream chunks of any size.
#[derive(Debug, Default)]
pub struct H4Reader {
    /// Indicator + header + payload collected so far.
    packet: Vec<u8>,
}

impl H4Reader {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds received bytes; calls `on_packet` with every complete packet (header included,
    /// indicator excluded). On error the partial packet is dropped and the connection should be
    /// closed (bytes after the bad indicator are not looked at).
    pub fn feed(&mut self, mut data: &[u8], mut on_packet: impl FnMut(PacketType, &[u8])) -> Result<(), BrokenFraming> {
        while !data.is_empty() {
            let Some(&indicator) = self.packet.first() else {
                if PacketType::from_indicator(data[0]).is_none() {
                    return Err(BrokenFraming { indicator: data[0] });
                }
                self.packet.push(data[0]);
                data = &data[1..];
                continue;
            };
            let Some(kind) = PacketType::from_indicator(indicator) else {
                self.packet.clear();
                return Err(BrokenFraming { indicator });
            };
            let header = kind.header_len();
            let mut want = 1 + header;
            if self.packet.len() >= want {
                want += kind.payload_len(&self.packet[1..]);
            }
            let take = (want - self.packet.len()).min(data.len());
            self.packet.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.packet.len() < 1 + header {
                continue;
            }
            if self.packet.len() < 1 + header + kind.payload_len(&self.packet[1..]) {
                continue; // header complete, payload follows
            }
            on_packet(kind, &self.packet[1..]);
            self.packet.clear();
        }
        Ok(())
    }

    /// [`feed`](Self::feed) collecting the packets.
    pub fn feed_collect(&mut self, data: &[u8]) -> Result<Vec<(PacketType, Vec<u8>)>, BrokenFraming> {
        let mut out = Vec::new();
        self.feed(data, |kind, packet| out.push((kind, packet.to_vec())))?;
        Ok(out)
    }

    /// Bytes of an incomplete packet held back.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.packet.len()
    }
}

/// One H4 packet ready to send: indicator + packet.
#[must_use]
pub fn frame(kind: PacketType, packet: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(packet.len() + 1);
    out.push(kind as u8);
    out.extend_from_slice(packet);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_split_and_joined_arbitrarily() {
        let mut stream = frame(PacketType::Command, &[0x03, 0x0C, 0x00]);
        stream.extend(frame(PacketType::Acl, &[0x40, 0x20, 0x03, 0x00, 1, 2, 3]));
        stream.extend(frame(PacketType::Command, &[0x01, 0x10, 0x00]));
        stream.extend(frame(PacketType::Iso, &[0x01, 0x00, 0x02, 0xC0, 9, 9]));
        stream.extend(frame(PacketType::Sco, &[0x01, 0x00, 0x01, 7]));
        stream.extend(frame(PacketType::Event, &[0x0E, 0x01, 5]));
        let expected = vec![
            (PacketType::Command, vec![0x03, 0x0C, 0x00]),
            (PacketType::Acl, vec![0x40, 0x20, 0x03, 0x00, 1, 2, 3]),
            (PacketType::Command, vec![0x01, 0x10, 0x00]),
            (PacketType::Iso, vec![0x01, 0x00, 0x02, 0xC0, 9, 9]),
            (PacketType::Sco, vec![0x01, 0x00, 0x01, 7]),
            (PacketType::Event, vec![0x0E, 0x01, 5]),
        ];
        for chunk in 1..=stream.len() {
            let mut reader = H4Reader::new();
            let mut got = Vec::new();
            for part in stream.chunks(chunk) {
                got.extend(reader.feed_collect(part).unwrap());
            }
            assert_eq!(got, expected, "chunk size {chunk}");
            assert_eq!(reader.pending(), 0);
        }
    }

    #[test]
    fn unknown_indicator_breaks_framing() {
        let mut reader = H4Reader::new();
        assert_eq!(reader.feed_collect(&[0x00]), Err(BrokenFraming { indicator: 0 }));
        assert_eq!(reader.feed_collect(&[0x06, 1, 2]), Err(BrokenFraming { indicator: 6 }));
        // A good packet before the bad byte is still delivered.
        let mut got = Vec::new();
        let result = reader.feed(&[1, 0x03, 0x0C, 0x00, 0xFF], |k, p| got.push((k, p.to_vec())));
        assert_eq!(result, Err(BrokenFraming { indicator: 0xFF }));
        assert_eq!(got, vec![(PacketType::Command, vec![0x03, 0x0C, 0x00])]);
    }

    #[test]
    fn truncated_packet_waits_and_largest_acl_completes() {
        let mut reader = H4Reader::new();
        assert!(reader.feed_collect(&[2, 0x40, 0x00, 0xFF]).unwrap().is_empty());
        assert_eq!(reader.pending(), 4);
        let mut rest = vec![0xFF];
        rest.extend(vec![0xAA; 65535]);
        let got = reader.feed_collect(&rest).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1.len(), 4 + 65535);
        assert_eq!(reader.pending(), 0);
    }
}
