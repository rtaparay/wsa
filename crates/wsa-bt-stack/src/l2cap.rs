// WSA-Next © 2026 Marek Wesołowski - wesmar
//! L2CAP over HCI ACL, ported from `legacy/src/bluetooth/L2cap.{h,cpp}`: reassembly of what the
//! host sends, fragmentation of what the bridge answers (Bluetooth Core Vol 3 Part A; basic
//! frame format only).

use crate::hci::{PB_CONTINUATION, PB_FIRST_FLUSHABLE, PB_FIRST_NON_FLUSHABLE};

/// Fixed BR/EDR signaling channel.
pub const CID_SIGNALING: u16 = 0x0001;
/// Fixed LE channels.
pub const CID_ATT: u16 = 0x0004;
pub const CID_LE_SIGNALING: u16 = 0x0005;
pub const CID_SMP: u16 = 0x0006;

/// One complete L2CAP basic frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct L2capFrame {
    pub handle: u16,
    pub cid: u16,
    pub payload: Vec<u8>,
}

/// Collects the ACL fragments of one connection into L2CAP frames.
#[derive(Debug, Default, Clone)]
pub struct AclReassembler {
    /// L2CAP header + payload collected so far.
    pending: Vec<u8>,
    /// L2CAP header + payload length of the frame in progress (0: not known yet).
    expected: usize,
    handle: u16,
}

impl AclReassembler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// One HCI ACL packet (header included). Returns a frame when it completes one. A packet
    /// shorter than its length field contributes what it has; a continuation without a start is
    /// dropped; a new start drops the partial frame. Data beyond the L2CAP length is discarded.
    pub fn feed(&mut self, acl: &[u8]) -> Option<L2capFrame> {
        if acl.len() < 4 {
            return None;
        }
        let header = u16::from_le_bytes([acl[0], acl[1]]);
        let pb = ((header >> 12) & 0x3) as u8;
        let length = usize::from(u16::from_le_bytes([acl[2], acl[3]]));
        let data = &acl[4..4 + length.min(acl.len() - 4)];

        if pb == PB_FIRST_NON_FLUSHABLE || pb == PB_FIRST_FLUSHABLE {
            self.pending.clear();
            self.pending.extend_from_slice(data);
            self.handle = header & 0x0FFF;
            self.expected = 0;
        } else if pb == PB_CONTINUATION && !self.pending.is_empty() {
            self.pending.extend_from_slice(data);
        } else {
            return None;
        }
        if self.expected == 0 {
            if self.pending.len() < 4 {
                return None;
            }
            self.expected = 4 + usize::from(u16::from_le_bytes([self.pending[0], self.pending[1]]));
        }
        if self.pending.len() < self.expected {
            return None;
        }
        let frame = L2capFrame {
            handle: self.handle,
            cid: u16::from_le_bytes([self.pending[2], self.pending[3]]),
            payload: self.pending[4..self.expected].to_vec(),
        };
        self.pending.clear();
        self.expected = 0;
        Some(frame)
    }

    /// Bytes of a partial frame held back.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }
}

/// HCI ACL packets (header included) carrying one L2CAP frame, each with at most `max_data`
/// bytes of data (at least 1). The payload must fit an L2CAP length (65535 bytes); longer
/// payloads are cut there.
#[must_use]
pub fn acl_packets(handle: u16, cid: u16, payload: &[u8], max_data: usize) -> Vec<Vec<u8>> {
    let max_data = max_data.clamp(1, usize::from(u16::MAX));
    let payload = &payload[..payload.len().min(usize::from(u16::MAX))];
    let mut frame = Vec::with_capacity(payload.len() + 4);
    frame.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    frame.extend_from_slice(&cid.to_le_bytes());
    frame.extend_from_slice(payload);

    frame
        .chunks(max_data)
        .enumerate()
        .map(|(i, chunk)| {
            let pb = if i == 0 { PB_FIRST_FLUSHABLE } else { PB_CONTINUATION };
            let header = (handle & 0x0FFF) | (u16::from(pb) << 12);
            let mut packet = Vec::with_capacity(4 + chunk.len());
            packet.extend_from_slice(&header.to_le_bytes());
            packet.extend_from_slice(&(chunk.len() as u16).to_le_bytes());
            packet.extend_from_slice(chunk);
            packet
        })
        .collect()
}

/// Connection handle of an ACL packet (`None` when shorter than the ACL header).
#[must_use]
pub fn acl_handle(acl: &[u8]) -> Option<u16> {
    (acl.len() >= 4).then(|| u16::from_le_bytes([acl[0], acl[1]]) & 0x0FFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmentation_and_reassembly_round_trip() {
        let payload: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        for max in [1usize, 5, 27, 251, 1021, 2000] {
            let packets = acl_packets(0x0042, CID_ATT, &payload, max);
            assert_eq!(packets.len(), (payload.len() + 4).div_ceil(max));
            let mut r = AclReassembler::new();
            let mut frames = Vec::new();
            for (i, p) in packets.iter().enumerate() {
                assert_eq!(acl_handle(p), Some(0x0042));
                assert_eq!(
                    (p[1] >> 4) & 3,
                    if i == 0 { PB_FIRST_FLUSHABLE } else { PB_CONTINUATION }
                );
                assert!(p.len() - 4 <= max);
                frames.extend(r.feed(p));
            }
            assert_eq!(
                frames,
                vec![L2capFrame {
                    handle: 0x42,
                    cid: CID_ATT,
                    payload: payload.clone()
                }]
            );
            assert_eq!(r.pending(), 0);
        }
    }

    #[test]
    fn empty_payload_is_one_packet() {
        let packets = acl_packets(1, 5, &[], 251);
        assert_eq!(packets, vec![vec![0x01, 0x20, 4, 0, 0, 0, 5, 0]]);
        assert_eq!(
            AclReassembler::new().feed(&packets[0]).unwrap().payload,
            Vec::<u8>::new()
        );
    }

    #[test]
    fn malformed_fragments() {
        let mut r = AclReassembler::new();
        assert_eq!(r.feed(&[0x40, 0x00, 0x01]), None); // shorter than the ACL header
        assert_eq!(r.feed(&[0x40, 0x10, 0x01, 0x00, 0xAA]), None); // continuation without a start
        assert_eq!(r.pending(), 0);
        // A start announcing 10 bytes, then a new start: the first frame is dropped.
        assert_eq!(r.feed(&[0x40, 0x20, 0x06, 0x00, 10, 0, 4, 0, 1, 2]), None);
        assert_eq!(r.pending(), 6);
        let f = r.feed(&[0x40, 0x20, 0x06, 0x00, 2, 0, 4, 0, 7, 8]).unwrap();
        assert_eq!((f.cid, f.payload), (4, vec![7, 8]));
        // The length field larger than the packet: what is there counts.
        assert_eq!(r.feed(&[0x40, 0x20, 0xFF, 0x00, 1, 0, 4]), None);
        let f = r.feed(&[0x40, 0x10, 0x02, 0x00, 0, 9]).unwrap();
        assert_eq!(f.payload, vec![9]);
        // Bytes beyond the L2CAP length are dropped.
        let f = r.feed(&[0x40, 0x20, 0x07, 0x00, 1, 0, 4, 0, 5, 6, 7]).unwrap();
        assert_eq!(f.payload, vec![5]);
        assert_eq!(acl_handle(&[1, 2, 3]), None);
    }
}
