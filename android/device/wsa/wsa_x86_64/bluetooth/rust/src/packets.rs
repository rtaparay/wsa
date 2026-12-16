// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the bridge sends: H4 packets (AOSP's `H4Protocol`), and one event of its own.

use std::fmt::Write;

use wsa_proto::bluetooth::{split_h4, PacketType};
use wsa_proto::Error;

/// The longest value of a system property (`PROP_VALUE_MAX` is 92 with the NUL).
const MAX_PROPERTY: usize = 91;

/// Bytes of the stream until whole H4 packets are in.
#[derive(Debug, Default)]
pub struct Reader {
    pending: Vec<u8>,
}

impl Reader {
    /// Takes received bytes and gives every packet that is complete now, without its indicator.
    /// False when the stream is out of step: an indicator that is none.
    pub fn feed(&mut self, bytes: &[u8], mut packet: impl FnMut(PacketType, &[u8])) -> bool {
        self.pending.extend_from_slice(bytes);
        let mut used = 0;
        let in_step = loop {
            match split_h4(&self.pending[used..]) {
                Ok((found, size)) => {
                    packet(found.packet_type, found.packet);
                    used += size;
                }
                Err(Error::Truncated { .. }) => break true,
                // Between packets AOSP's H4Protocol passes over zeros.
                Err(_) if self.pending[used] == 0 => used += 1,
                Err(_) => break false,
            }
        };
        self.pending.drain(..used);
        in_step
    }
}

/// The bridge's own vendor event, not for the stack: 0xFF, length, "WSAC", version 1, count, then
/// count addresses (6 bytes each, least significant first, as in HCI). It lists the audio devices
/// Windows has connected; the answer is for `sys.wsa.bluetooth.connected`: "AA:BB:CC:DD:EE:FF,...".
#[must_use]
pub fn connected_devices(event: &[u8]) -> Option<String> {
    if event.len() < 8 || event[0] != 0xFF || &event[2..6] != b"WSAC" {
        return None;
    }
    let mut list = String::new();
    for address in event[8..].chunks_exact(6).take(usize::from(event[7])) {
        if list.len() + 1 + 17 > MAX_PROPERTY {
            break; // five fit in a property
        }
        if !list.is_empty() {
            list.push(',');
        }
        for (i, byte) in address.iter().rev().enumerate() {
            let _ = write!(list, "{}{byte:02X}", if i == 0 { "" } else { ":" });
        }
    }
    Some(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(reader: &mut Reader, bytes: &[u8]) -> (bool, Vec<(PacketType, Vec<u8>)>) {
        let mut packets = Vec::new();
        let in_step = reader.feed(bytes, |kind, packet| packets.push((kind, packet.to_vec())));
        (in_step, packets)
    }

    #[test]
    fn packets_in_any_pieces() {
        let stream = [
            4, 0x0e, 4, 1, 3, 0x0c, 0, // an event
            2, 1, 0x20, 3, 0, 7, 8, 9, // ACL data
            4, 0x13, 0, // an event without parameters
            3, 1, 0, 1, 5, // SCO data
            5, 1, 0, 2, 0, 6, 6, // ISO data
        ];
        let expected = vec![
            (PacketType::Event, vec![0x0e, 4, 1, 3, 0x0c, 0]),
            (PacketType::Acl, vec![1, 0x20, 3, 0, 7, 8, 9]),
            (PacketType::Event, vec![0x13, 0]),
            (PacketType::Sco, vec![1, 0, 1, 5]),
            (PacketType::Iso, vec![1, 0, 2, 0, 6, 6]),
        ];
        for size in 1..=stream.len() {
            let mut reader = Reader::default();
            let mut packets = Vec::new();
            for piece in stream.chunks(size) {
                let (in_step, mut more) = feed(&mut reader, piece);
                assert!(in_step);
                packets.append(&mut more);
            }
            assert_eq!(packets, expected, "{size}");
            assert!(reader.pending.is_empty());
        }
    }

    #[test]
    fn zeros_between_packets_and_a_broken_stream() {
        let mut reader = Reader::default();
        let (in_step, packets) = feed(&mut reader, &[0, 0, 4, 0x13, 0, 0]);
        assert!(in_step);
        assert_eq!(packets.len(), 1);
        let (in_step, packets) = feed(&mut reader, &[4, 0x13, 0, 9, 4, 0x13, 0]);
        assert!(!in_step);
        assert_eq!(packets.len(), 1);
    }

    #[test]
    fn reads_the_bridges_event() {
        assert_eq!(connected_devices(&[0x0e, 4, 1, 3, 0x0c, 0, 0, 0]), None);
        assert_eq!(connected_devices(b"\xff\x05WSAC\x01"), None);
        assert_eq!(connected_devices(b"\xff\x06WSAC\x01\x00"), Some(String::new()));
        let mut event = b"\xff\x00WSAC\x01\x02".to_vec();
        event.extend([0xff, 0xee, 0xdd, 0xcc, 0xbb, 0x0a, 1, 2, 3, 4, 5, 6]);
        let two = "0A:BB:CC:DD:EE:FF,06:05:04:03:02:01";
        assert_eq!(connected_devices(&event).as_deref(), Some(two));
        event[7] = 9; // more than there are
        assert_eq!(connected_devices(&event).as_deref(), Some(two));
        event.extend([0; 60]);
        let list = connected_devices(&event).unwrap();
        assert_eq!(list.split(',').count(), 5);
        assert!(list.len() <= MAX_PROPERTY);
    }
}
