// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Little-endian byte building and bounds-checked reading for HCI packets, ported from
//! `legacy/src/bluetooth/Bytes.h`. Where the C++ `Reader` throws `std::out_of_range`, this one
//! returns [`Truncated`].

use core::fmt;

/// A packet ended before the field being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Truncated;

impl fmt::Display for Truncated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HCI packet too short")
    }
}

impl std::error::Error for Truncated {}

/// Builds a packet: little-endian integers, raw bytes, zero padding.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Writer {
    data: Vec<u8>,
}

impl Writer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
        }
    }

    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.data.push(v);
        self
    }

    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.data.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// The low `count` bytes of `v` (addresses are 6 bytes, feature masks 8).
    pub fn le(&mut self, v: u64, count: usize) -> &mut Self {
        for i in 0..count.min(8) {
            self.data.push((v >> (8 * i)) as u8);
        }
        self
    }

    pub fn raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.data.extend_from_slice(bytes);
        self
    }

    pub fn zeros(&mut self, count: usize) -> &mut Self {
        self.data.resize(self.data.len() + count, 0);
        self
    }

    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.data.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// The bytes built so far; the writer is left empty.
    pub fn take(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.data)
    }

    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        self.data
    }
}

/// Bounds-checked little-endian reader over a received packet's parameters.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    #[must_use]
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn need(&self, count: usize) -> Result<(), Truncated> {
        if self.data.len() - self.pos < count {
            Err(Truncated)
        } else {
            Ok(())
        }
    }

    pub fn u8(&mut self) -> Result<u8, Truncated> {
        self.need(1)?;
        let v = self.data[self.pos];
        self.pos += 1;
        Ok(v)
    }

    pub fn u16(&mut self) -> Result<u16, Truncated> {
        self.need(2)?;
        let v = u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    /// `count` (at most 8) little-endian bytes as an integer.
    pub fn le(&mut self, count: usize) -> Result<u64, Truncated> {
        let count = count.min(8);
        self.need(count)?;
        let v = self.data[self.pos..self.pos + count]
            .iter()
            .enumerate()
            .fold(0u64, |acc, (i, &b)| acc | (u64::from(b) << (8 * i)));
        self.pos += count;
        Ok(v)
    }

    pub fn bytes(&mut self, count: usize) -> Result<&'a [u8], Truncated> {
        self.need(count)?;
        let s = &self.data[self.pos..self.pos + count];
        self.pos += count;
        Ok(s)
    }

    /// Everything not read yet.
    pub fn rest(&mut self) -> &'a [u8] {
        let s = &self.data[self.pos..];
        self.pos = self.data.len();
        s
    }

    #[must_use]
    pub fn left(&self) -> usize {
        self.data.len() - self.pos
    }
}

/// Builds a byte vector with a [`Writer`] in one expression.
pub(crate) fn build(f: impl FnOnce(&mut Writer)) -> Vec<u8> {
    let mut w = Writer::new();
    f(&mut w);
    w.into_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_and_reader_round_trip() {
        let bytes = build(|w| {
            w.u8(0x12).u16(0x3456).le(0x0102_0304_0506, 6).raw(&[9, 8]).zeros(2);
        });
        assert_eq!(bytes, [0x12, 0x56, 0x34, 6, 5, 4, 3, 2, 1, 9, 8, 0, 0]);
        let mut r = Reader::new(&bytes);
        assert_eq!(r.u8(), Ok(0x12));
        assert_eq!(r.u16(), Ok(0x3456));
        assert_eq!(r.le(6), Ok(0x0102_0304_0506));
        assert_eq!(r.bytes(2), Ok(&[9u8, 8][..]));
        assert_eq!(r.left(), 2);
        assert_eq!(r.bytes(3), Err(Truncated));
        assert_eq!(r.u16(), Ok(0));
        assert_eq!(r.u8(), Err(Truncated));
        assert_eq!(r.le(1), Err(Truncated));
    }
}
