// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A streaming tar reader (ustar, pax and GNU long names): port of the `TarWriter` in
//! `legacy/src/install/Unpack.cpp`, pull-based over `Read` instead of fed with chunks.
//!
//! Rules kept from the C++:
//! - every header must pass its checksum (unsigned sum, the checksum field counted as spaces);
//! - numbers are octal (leading spaces and NULs skipped, up to the first non-octal character) or
//!   GNU base-256 (high bit of the first byte set);
//! - the name is the ustar `prefix/name` when the magic is `ustar\0` (POSIX), otherwise `name`;
//!   a GNU `L` record replaces it, a pax `x` record's `path` replaces both; a pax `size`
//!   replaces the header's size; `g` records are read and ignored; such a record may hold at most
//!   1 MiB and applies to the next entry only;
//! - regular files (`0`, NUL) and folders (`5`) only: links, devices, FIFOs, contiguous and
//!   sparse files are refused. A folder's size field is ignored (no data follows it);
//! - every path is checked ([`SafeRelPath::from_tar_name`]) before its type, and a file needs a
//!   non-empty path;
//! - the archive ends at the first all-zero header (what follows is not looked at) or cleanly at
//!   the end of the input between entries (a padding cut short included); a header or file cut
//!   short is "ends too early".
//!
//! Stricter than the C++: a base-256 number that does not fit 64 bits is refused (C++: its high
//! bits were shifted out), and pax numbers are plain digits (C++: `strtoull`, so `-1` was 2^64-1).

use crate::error::UnpackError;
use crate::path::SafeRelPath;
use std::io::{self, Read};

const BLOCK: usize = 512;
/// The largest pax or GNU long-name record (C++ `1u << 20`).
pub const MAX_RECORD: u64 = 1 << 20;

/// What a tar entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarEntryKind {
    File,
    Directory,
}

/// A checked tar entry. A file's content is read with [`TarReader::read_data`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarEntry {
    pub path: SafeRelPath,
    pub kind: TarEntryKind,
    /// The content's size (0 for a folder).
    pub size: u64,
}

/// Reads checked entries from a tar stream.
pub struct TarReader<R> {
    inner: R,
    /// Content bytes of the current file not read yet.
    data_left: u64,
    /// Padding after the current entry's content.
    pad_left: u64,
    ended: bool,
}

impl<R> std::fmt::Debug for TarReader<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TarReader")
            .field("data_left", &self.data_left)
            .field("pad_left", &self.pad_left)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

fn padding(size: u64) -> u64 {
    (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64
}

/// The bytes up to the first NUL.
fn c_string(field: &[u8]) -> &[u8] {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    &field[..end]
}

/// An octal or GNU base-256 number field.
fn parse_number(field: &[u8]) -> Result<u64, UnpackError> {
    if field[0] & 0x80 != 0 {
        let mut v = u64::from(field[0] & 0x7F);
        for &b in &field[1..] {
            if v > u64::MAX >> 8 {
                return Err(UnpackError::TarNumber);
            }
            v = (v << 8) | u64::from(b);
        }
        return Ok(v);
    }
    let start = field.iter().position(|&b| b != b' ' && b != 0).unwrap_or(field.len());
    let mut v = 0u64;
    for &b in field[start..].iter().take_while(|b| (b'0'..=b'7').contains(b)) {
        v = v
            .checked_mul(8)
            .and_then(|v| v.checked_add(u64::from(b - b'0')))
            .ok_or(UnpackError::TarNumber)?;
    }
    Ok(v)
}

fn checksum_ok(h: &[u8; BLOCK]) -> Result<bool, UnpackError> {
    let expected = parse_number(&h[148..156])?;
    let sum: u64 = h
        .iter()
        .enumerate()
        .map(|(i, &b)| {
            if (148..156).contains(&i) {
                u64::from(b' ')
            } else {
                u64::from(b)
            }
        })
        .sum();
    Ok(sum == expected)
}

/// Leading ASCII digits as a number (saturating); 0 without any.
fn leading_digits(text: &[u8]) -> u64 {
    text.iter()
        .take_while(|b| b.is_ascii_digit())
        .fold(0u64, |v, &b| v.saturating_mul(10).saturating_add(u64::from(b - b'0')))
}

/// What a pax record set says about the next entry.
#[derive(Default)]
struct Pax {
    path: Option<Vec<u8>>,
    size: Option<u64>,
}

/// `"<len> key=value\n"` records; parsing stops at the first malformed one (as the C++).
fn parse_pax(data: &[u8], pax: &mut Pax) {
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(space) = data[pos..].iter().position(|&b| b == b' ').map(|s| pos + s) else {
            break;
        };
        let digits = &data[pos..space];
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            break;
        }
        let Ok(len) = usize::try_from(leading_digits(digits)) else {
            break;
        };
        let Some(end) = pos.checked_add(len) else {
            break;
        };
        if len == 0 || end > data.len() || space + 1 > end - 1 {
            break;
        }
        // Without its last byte (the newline).
        let record = &data[space + 1..end - 1];
        if let Some(eq) = record.iter().position(|&b| b == b'=') {
            let (key, value) = (&record[..eq], &record[eq + 1..]);
            match key {
                b"path" => pax.path = Some(value.to_vec()),
                b"size" => pax.size = Some(leading_digits(value)),
                _ => {}
            }
        }
        pos = end;
    }
}

impl<R: Read> TarReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            data_left: 0,
            pad_left: 0,
            ended: false,
        }
    }

    /// Whether the all-zero end block was seen.
    pub fn ended(&self) -> bool {
        self.ended
    }

    pub fn into_inner(self) -> R {
        self.inner
    }

    /// Fills `buf` completely, or returns how much it got before the input ended.
    fn read_full(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut got = 0;
        while got < buf.len() {
            match self.inner.read(&mut buf[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(got)
    }

    /// Skips `n` bytes; `false` when the input ended first.
    fn skip(&mut self, n: u64) -> io::Result<bool> {
        let skipped = io::copy(&mut (&mut self.inner).take(n), &mut io::sink())?;
        Ok(skipped == n)
    }

    /// The next checked entry, `None` at the end of the archive. Content of the previous file
    /// that was not read is skipped.
    pub fn next_entry(&mut self) -> Result<Option<TarEntry>, UnpackError> {
        if self.ended {
            return Ok(None);
        }
        if self.data_left > 0 {
            if !self.skip(self.data_left)? {
                return Err(UnpackError::TarTruncated);
            }
            self.data_left = 0;
        }
        let mut long_name: Option<Vec<u8>> = None;
        let mut pax = Pax::default();
        loop {
            // Padding cut short at the end of the input: the C++ ended there without complaint.
            let pad = std::mem::take(&mut self.pad_left);
            if pad > 0 && !self.skip(pad)? {
                return Ok(None);
            }
            let mut h = [0u8; BLOCK];
            match self.read_full(&mut h)? {
                0 => return Ok(None),
                BLOCK => {}
                _ => return Err(UnpackError::TarTruncated),
            }
            if h.iter().all(|&b| b == 0) {
                self.ended = true;
                return Ok(None);
            }
            if !checksum_ok(&h)? {
                return Err(UnpackError::TarChecksum);
            }
            let size = parse_number(&h[124..136])?;
            let kind = h[156];
            let mut name = c_string(&h[..100]).to_vec();
            if &h[257..263] == b"ustar\0" {
                let prefix = c_string(&h[345..500]);
                if !prefix.is_empty() {
                    name = [prefix, b"/", &name].concat();
                }
            }

            if matches!(kind, b'L' | b'x' | b'g') {
                // Metadata records for the next entry.
                if size > MAX_RECORD {
                    return Err(UnpackError::TarExtendedHeader);
                }
                let mut data = vec![0u8; usize::try_from(size).map_err(|_| UnpackError::TarExtendedHeader)?];
                if self.read_full(&mut data)? != data.len() {
                    return Err(UnpackError::TarTruncated);
                }
                self.pad_left = padding(size);
                match kind {
                    b'L' => long_name = Some(c_string(&data).to_vec()),
                    b'x' => parse_pax(&data, &mut pax),
                    _ => {}
                }
                continue;
            }

            if let Some(long) = long_name.take() {
                name = long;
            }
            if let Some(path) = pax.path.take() {
                name = path;
            }
            let entry_size = pax.size.take().unwrap_or(size);
            let path = SafeRelPath::from_tar_name(&name)?;
            return match kind {
                b'5' => Ok(Some(TarEntry {
                    path,
                    kind: TarEntryKind::Directory,
                    size: 0,
                })),
                b'0' | 0 => {
                    if path.is_root() {
                        return Err(UnpackError::TarUnsafePath(String::from_utf8_lossy(&name).into_owned()));
                    }
                    self.data_left = entry_size;
                    self.pad_left = padding(entry_size);
                    Ok(Some(TarEntry {
                        path,
                        kind: TarEntryKind::File,
                        size: entry_size,
                    }))
                }
                other => Err(UnpackError::TarEntryType(other)),
            };
        }
    }

    /// Reads the current file's content: 0 once it is all read. The input ending inside it is
    /// "ends too early".
    pub fn read_data(&mut self, buf: &mut [u8]) -> Result<usize, UnpackError> {
        if self.data_left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min(usize::try_from(self.data_left).unwrap_or(usize::MAX));
        let n = loop {
            match self.inner.read(&mut buf[..want]) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        };
        if n == 0 {
            return Err(UnpackError::TarTruncated);
        }
        self.data_left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(parse_number(b"0000644\0").unwrap(), 0o644);
        assert_eq!(parse_number(b"  777 \0\0").unwrap(), 0o777);
        assert_eq!(parse_number(b"\0\0\0\0").unwrap(), 0);
        assert_eq!(parse_number(b"12389").unwrap(), 0o123);
        assert_eq!(parse_number(&[0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0]).unwrap(), 256);
        assert_eq!(
            parse_number(&[0x80, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]).unwrap(),
            u64::MAX
        );
        assert!(matches!(
            parse_number(&[0x80, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]),
            Err(UnpackError::TarNumber)
        ));
        assert!(matches!(parse_number(&[0xFF; 12]), Err(UnpackError::TarNumber)));
    }

    #[test]
    fn pax_records() {
        let mut pax = Pax::default();
        parse_pax(b"28 path=very/long/name/here\n11 size=42\n", &mut pax);
        assert_eq!(pax.path.as_deref(), Some(&b"very/long/name/here"[..]));
        assert_eq!(pax.size, Some(42));
        // Malformed: stops, keeps what came before.
        let mut pax = Pax::default();
        parse_pax(b"11 size=42\n999 path=x\n", &mut pax);
        assert_eq!((pax.size, pax.path), (Some(42), None));
        for bad in [
            &b"x path=a\n"[..],
            b"0 path=a\n",
            b"-1 path=a\n",
            b"path=a\n",
            b"2 \n",
            b"99999999999999999999999 path=a\n",
        ] {
            let mut pax = Pax::default();
            parse_pax(bad, &mut pax);
            assert!(
                pax.path.is_none() && pax.size.is_none(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        // Other keys are ignored.
        let mut pax = Pax::default();
        parse_pax(b"20 mtime=1719792000\n", &mut pax);
        assert!(pax.path.is_none() && pax.size.is_none());
    }
}
