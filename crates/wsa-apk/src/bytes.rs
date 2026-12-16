// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Bounds-checked little-endian reads, as `struct Bytes` in `legacy/src/apk/AppManifest.cpp`:
//! a read past the end gives 0, and positions saturate instead of wrapping, so offsets taken
//! from the data can never index out of bounds or overflow. Callers check sizes first where a
//! zero would be taken for real data.

#[derive(Debug, Clone, Copy)]
pub(crate) struct Bytes<'a>(pub(crate) &'a [u8]);

impl<'a> Bytes<'a> {
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// `size` bytes start at `at`.
    pub(crate) fn has(&self, at: usize, size: usize) -> bool {
        at <= self.0.len() && size <= self.0.len() - at
    }

    pub(crate) fn slice(&self, at: usize, size: usize) -> Option<&'a [u8]> {
        if self.has(at, size) {
            Some(&self.0[at..at + size])
        } else {
            None
        }
    }

    fn array<const N: usize>(&self, at: usize) -> [u8; N] {
        let mut out = [0u8; N];
        if let Some(s) = self.slice(at, N) {
            out.copy_from_slice(s);
        }
        out
    }

    pub(crate) fn u8(&self, at: usize) -> u8 {
        self.0.get(at).copied().unwrap_or(0)
    }

    pub(crate) fn u16(&self, at: usize) -> u16 {
        u16::from_le_bytes(self.array(at))
    }

    pub(crate) fn u32(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.array(at))
    }

    pub(crate) fn u64(&self, at: usize) -> u64 {
        u64::from_le_bytes(self.array(at))
    }
}

/// Positions saturate here: past the end of any data this crate reads (inputs are capped far
/// below it), yet small constants can still be added to it without overflow.
const POSITION_MAX: u64 = (usize::MAX >> 2) as u64;

/// `a + b` for positions taken from the data: saturates at a position past every end.
pub(crate) fn at(a: usize, b: impl Into<u64>) -> usize {
    (a as u64).saturating_add(b.into()).min(POSITION_MAX) as usize
}
