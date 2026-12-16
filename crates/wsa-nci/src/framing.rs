// WSA-Next © 2026 Marek Wesołowski - wesmar
//! NCI over the WSNF stream: packet splitting (both ends), the HAL's `write()` check, and the
//! HAL's check of the host's answers to [`crate::Controller::sync_packets`].

use crate::controller::{HEADER_SIZE, MAX_PACKET, MT_CMD, MT_MASK, MT_NTF, MT_RSP, PBF};
use std::collections::VecDeque;

/// AF_HYPERV / AF_VSOCK port of the stream, `"WSNF"`: raw NCI packets.
pub const PORT: u32 = 0x5753_4e46;
/// Both ends drop the peer when this many packets wait to be sent.
pub const MAX_QUEUE: usize = 128;

/// `INfc::write` accepts exactly one well-formed packet.
pub fn valid_packet(nci: &[u8]) -> bool {
    nci.len() >= HEADER_SIZE && nci.len() <= MAX_PACKET && nci.len() == HEADER_SIZE + usize::from(nci[2])
}

/// Splits a byte stream into NCI packets by their length byte. The buffer never holds more
/// than one incomplete packet plus whatever the last read delivered.
#[derive(Clone, Debug, Default)]
pub struct PacketReader {
    input: Vec<u8>,
}

impl PacketReader {
    /// An empty reader.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends received bytes and returns every packet now complete.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.input.extend_from_slice(bytes);
        let mut packets = Vec::new();
        let mut used = 0;
        while self.input.len() - used >= HEADER_SIZE {
            let size = HEADER_SIZE + usize::from(self.input[used + 2]);
            if self.input.len() - used < size {
                break;
            }
            packets.push(self.input[used..used + size].to_vec());
            used += size;
        }
        self.input.drain(..used);
        packets
    }

    /// Bytes of an incomplete packet.
    pub fn buffered(&self) -> usize {
        self.input.len()
    }
}

/// The answers the HAL expects from the host after replaying [`crate::Controller::sync_packets`]:
/// one successful response per complete command, plus the CORE_RESET notification. Those
/// answers are swallowed; anything else ends the connection.
#[derive(Clone, Debug, Default)]
pub struct SyncReplay {
    expected: VecDeque<(u8, u8)>,
}

/// The host's answer did not match the replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayMismatch;

impl core::fmt::Display for ReplayMismatch {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("unexpected answer to the NCI state replay")
    }
}

impl std::error::Error for ReplayMismatch {}

impl SyncReplay {
    /// Expectations for these replayed commands.
    pub fn new(commands: &[Vec<u8>]) -> Self {
        let mut expected = VecDeque::new();
        for command in commands {
            if command[0] & PBF == 0 {
                expected.push_back(((command[0] & 0x0f) | MT_RSP, command[1]));
                if command[0] == MT_CMD && command[1] == 0 {
                    expected.push_back((MT_NTF, 0));
                }
            }
        }
        Self { expected }
    }

    /// Whether answers are still expected.
    pub fn pending(&self) -> bool {
        !self.expected.is_empty()
    }

    /// Checks one packet from the host. `Ok(true)`: it answered the replay and must not be
    /// delivered; `Ok(false)`: the replay is over, deliver it.
    pub fn accept(&mut self, frame: &[u8]) -> Result<bool, ReplayMismatch> {
        let Some(&(first, oid)) = self.expected.front() else {
            return Ok(false);
        };
        if frame.len() < 4 || frame[0] != first || frame[1] != oid || (frame[0] & MT_MASK == MT_RSP && frame[3] != 0) {
            return Err(ReplayMismatch);
        }
        self.expected.pop_front();
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_reader_splits_and_buffers() {
        let mut r = PacketReader::new();
        assert!(r.push(&[0x20, 0x00]).is_empty());
        assert_eq!(
            r.push(&[0x01, 0x01, 0x20, 0x01, 0x02, 0x00]),
            vec![vec![0x20, 0x00, 0x01, 0x01]]
        );
        assert_eq!(r.buffered(), 4);
        assert_eq!(
            r.push(&[0x00, 0x00, 0x00, 0x00]),
            vec![vec![0x20, 0x01, 0x02, 0x00, 0x00], vec![0, 0, 0]]
        );
        assert_eq!(r.buffered(), 0);
        let mut big = vec![0x00, 0x00, 255];
        big.extend(std::iter::repeat_n(7, 255));
        assert_eq!(r.push(&big), vec![big.clone()]);
    }

    #[test]
    fn write_validation() {
        assert!(valid_packet(&[0x20, 0, 0]));
        assert!(!valid_packet(&[0x20, 0]));
        assert!(!valid_packet(&[0x20, 0, 1]));
        assert!(!valid_packet(&[0x20, 0, 0, 0]));
        let mut max = vec![0, 0, 255];
        max.resize(MAX_PACKET, 0);
        assert!(valid_packet(&max));
        max.push(0);
        assert!(!valid_packet(&max));
    }
}
