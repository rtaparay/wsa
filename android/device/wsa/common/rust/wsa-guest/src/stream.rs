// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Bytes of a stream until whole messages are in.
//!
//! The C++ daemons read the host's frames with blocking `recv` loops (`RecvAll`) from inside their
//! single `poll` loop: a host that stops in the middle of a frame stalls every other socket of the
//! daemon. The Rust daemons read what is there (`MSG_DONTWAIT`) into an [`Accumulator`] and take the
//! messages that are complete; the checks on each message stay the ones of the C++ daemons.

/// Bytes received and not yet taken as messages.
#[derive(Debug, Default)]
pub struct Accumulator {
    buf: Vec<u8>,
}

impl Accumulator {
    /// An empty accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends received bytes.
    pub fn extend(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Bytes held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// True when nothing is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// The next whole message, header included, or `None` until more bytes come.
    ///
    /// `total` gets the first `header` bytes once they are in and returns the size of the whole
    /// message (header and payload) or an error, which the daemon treats as a stream out of step.
    pub fn take<E>(
        &mut self,
        header: usize,
        total: impl FnOnce(&[u8]) -> Result<usize, E>,
    ) -> Result<Option<Vec<u8>>, E> {
        if self.buf.len() < header {
            return Ok(None);
        }
        let size = total(&self.buf[..header])?.max(header);
        if self.buf.len() < size {
            return Ok(None);
        }
        let rest = self.buf.split_off(size);
        Ok(Some(std::mem::replace(&mut self.buf, rest)))
    }
}

/// A message of a fixed size (a hello, a request header) read in pieces.
#[derive(Debug)]
pub struct Fixed<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Default for Fixed<N> {
    fn default() -> Self {
        Self { bytes: [0; N], len: 0 }
    }
}

impl<const N: usize> Fixed<N> {
    /// An empty message.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Where the next bytes go: never past the message, so nothing after it is read.
    pub fn spare(&mut self) -> &mut [u8] {
        &mut self.bytes[self.len..]
    }

    /// Counts `n` bytes written into [`Fixed::spare`].
    pub fn advance(&mut self, n: usize) {
        self.len = (self.len + n).min(N);
    }

    /// The whole message, once it is in.
    #[must_use]
    pub fn complete(&self) -> Option<&[u8; N]> {
        (self.len == N).then_some(&self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn four_byte_length(h: &[u8]) -> Result<usize, &'static str> {
        let len = usize::from(h[0]);
        if len > 8 {
            return Err("too long");
        }
        Ok(1 + len)
    }

    #[test]
    fn takes_whole_messages_only() {
        let mut a = Accumulator::new();
        assert_eq!(a.take(1, four_byte_length), Ok(None));
        a.extend(&[3, b'a']);
        assert_eq!(a.take(1, four_byte_length), Ok(None));
        a.extend(&[b'b', b'c', 0, 1]);
        assert_eq!(a.take(1, four_byte_length), Ok(Some(vec![3, b'a', b'b', b'c'])));
        assert_eq!(a.take(1, four_byte_length), Ok(Some(vec![0])));
        assert_eq!(a.take(1, four_byte_length), Ok(None));
        assert_eq!(a.len(), 1);
        a.extend(b"x");
        assert_eq!(a.take(1, four_byte_length), Ok(Some(vec![1, b'x'])));
        assert!(a.is_empty());
    }

    #[test]
    fn a_bad_header_is_an_error() {
        let mut a = Accumulator::new();
        a.extend(&[9]);
        assert_eq!(a.take(1, four_byte_length), Err("too long"));
    }

    #[test]
    fn fixed_never_reads_past_its_size() {
        let mut f = Fixed::<4>::new();
        assert_eq!(f.spare().len(), 4);
        f.spare()[..3].copy_from_slice(b"abc");
        f.advance(3);
        assert!(f.complete().is_none());
        assert_eq!(f.spare().len(), 1);
        f.spare()[0] = b'd';
        f.advance(1);
        assert_eq!(f.complete(), Some(b"abcd"));
        assert!(f.spare().is_empty());
    }
}
