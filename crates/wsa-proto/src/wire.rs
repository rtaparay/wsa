// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Byte readers and writers shared by the protocol modules (little-endian unless named `_be`).

use crate::Error;

/// Reads fields one after the other from a byte slice; a field past the end is
/// [`Error::Truncated`] with the bytes needed from the start of the slice.
#[derive(Debug)]
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Bytes read so far.
    pub(crate) const fn position(&self) -> usize {
        self.pos
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::TooLong {
            length: n,
            max: usize::MAX,
        })?;
        let Some(out) = self.buf.get(self.pos..end) else {
            return Err(Error::Truncated {
                needed: end,
                available: self.buf.len(),
            });
        };
        self.pos = end;
        Ok(out)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.bytes(N)?);
        Ok(out)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.array::<1>()?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub(crate) fn i32(&mut self) -> Result<i32, Error> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    pub(crate) fn u32_be(&mut self) -> Result<u32, Error> {
        Ok(u32::from_be_bytes(self.array()?))
    }
}

/// Writes fields one after the other into a byte slice; a field past the end is
/// [`Error::BufferTooSmall`] with the bytes needed.
#[derive(Debug)]
pub(crate) struct Writer<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> Writer<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Bytes written so far.
    pub(crate) const fn position(&self) -> usize {
        self.pos
    }

    pub(crate) fn bytes(&mut self, data: &[u8]) -> Result<&mut Self, Error> {
        let end = self.pos + data.len();
        let available = self.buf.len();
        let Some(out) = self.buf.get_mut(self.pos..end) else {
            return Err(Error::BufferTooSmall { needed: end, available });
        };
        out.copy_from_slice(data);
        self.pos = end;
        Ok(self)
    }

    pub(crate) fn u8(&mut self, v: u8) -> Result<&mut Self, Error> {
        self.bytes(&[v])
    }

    pub(crate) fn u16(&mut self, v: u16) -> Result<&mut Self, Error> {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn u32(&mut self, v: u32) -> Result<&mut Self, Error> {
        self.bytes(&v.to_le_bytes())
    }

    pub(crate) fn i32(&mut self, v: i32) -> Result<&mut Self, Error> {
        self.bytes(&v.to_le_bytes())
    }
}

/// Fails with [`Error::BufferTooSmall`] when `out` has fewer than `needed` bytes.
pub(crate) const fn room(out: &[u8], needed: usize) -> Result<(), Error> {
    if out.len() < needed {
        return Err(Error::BufferTooSmall {
            needed,
            available: out.len(),
        });
    }
    Ok(())
}

/// Fails with [`Error::TooLong`] when `length` is above `max`.
pub(crate) const fn at_most(length: usize, max: usize) -> Result<(), Error> {
    if length > max {
        return Err(Error::TooLong { length, max });
    }
    Ok(())
}

/// Fails with [`Error::BadMagic`] unless `found == expected`.
pub(crate) const fn magic(expected: u32, found: u32) -> Result<(), Error> {
    if found != expected {
        return Err(Error::BadMagic { expected, found });
    }
    Ok(())
}

/// The 8-byte frame header of the Windows Hello (`WSFP`) and elevation (`WSEV`) bridges:
/// u32 magic, u8 op, u8 status, u16 payload length.
pub(crate) mod op_frame {
    use super::{at_most, magic, Error, Reader};

    pub(crate) const SIZE: usize = 8;

    pub(crate) fn encode(m: u32, op: u8, status: u8, payload_len: u16) -> [u8; SIZE] {
        let mut out = [0u8; SIZE];
        out[..4].copy_from_slice(&m.to_le_bytes());
        out[4] = op;
        out[5] = status;
        out[6..].copy_from_slice(&payload_len.to_le_bytes());
        out
    }

    /// (op, status, payload length), the magic and the length bound checked.
    pub(crate) fn decode(bytes: &[u8], m: u32, max_payload: u16) -> Result<(u8, u8, u16), Error> {
        let mut r = Reader::new(bytes);
        magic(m, r.u32()?)?;
        let op = r.u8()?;
        let status = r.u8()?;
        let len = r.u16()?;
        at_most(usize::from(len), usize::from(max_payload))?;
        Ok((op, status, len))
    }
}

/// The 12-byte frame header of the Wi-Fi (`WSWF`) and proxy (`WSPX`) bridges:
/// u32 magic, u16 type, u16 version, u32 length of what follows.
pub(crate) mod typed_frame {
    use super::{at_most, magic, Error, Reader};

    pub(crate) const SIZE: usize = 12;

    pub(crate) fn encode(m: u32, kind: u16, version: u16, length: u32) -> [u8; SIZE] {
        let mut out = [0u8; SIZE];
        out[..4].copy_from_slice(&m.to_le_bytes());
        out[4..6].copy_from_slice(&kind.to_le_bytes());
        out[6..8].copy_from_slice(&version.to_le_bytes());
        out[8..].copy_from_slice(&length.to_le_bytes());
        out
    }

    /// (type, length), the magic, version and length bound checked.
    pub(crate) fn decode(bytes: &[u8], m: u32, version: u16, max: u32) -> Result<(u16, u32), Error> {
        let mut r = Reader::new(bytes);
        magic(m, r.u32()?)?;
        let kind = r.u16()?;
        let found = r.u16()?;
        if found != version {
            return Err(Error::BadVersion {
                expected: u32::from(version),
                found: u32::from(found),
            });
        }
        let length = r.u32()?;
        at_most(length as usize, max as usize)?;
        Ok((kind, length))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reader_reports_bytes_needed() {
        let mut r = Reader::new(&[1, 2, 3]);
        assert_eq!(r.u8(), Ok(1));
        assert_eq!(
            r.u32(),
            Err(Error::Truncated {
                needed: 5,
                available: 3
            })
        );
    }

    #[test]
    fn writer_reports_room_needed() {
        let mut buf = [0u8; 3];
        let mut w = Writer::new(&mut buf);
        assert!(w.u16(0x0102).is_ok());
        assert_eq!(
            w.u16(1).err(),
            Some(Error::BufferTooSmall {
                needed: 4,
                available: 3
            })
        );
        assert_eq!(buf, [2, 1, 0]);
    }
}
