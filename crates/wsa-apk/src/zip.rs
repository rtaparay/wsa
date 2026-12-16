// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Reading ZIP archives (an APK is one; `.apks`, `.apkm` and `.xapk` files hold APKs): the
//! central directory, ZIP64 included, and entries stored or deflated. Port of
//! `legacy/src/apk/Zip.{h,cpp}`; deflate is `miniz_oxide` instead of `third_party/puff`.
//!
//! The archive is untrusted. On top of the C++ checks this reader refuses duplicate names and
//! overlapping entries, checks each local header's name against the central directory (as
//! Android's libziparchive does), caps the compression ratio, never allocates more than the
//! bytes it has actually unpacked or read, and checks CRC-32. Entries whose names could escape
//! a folder are left out of [`ZipArchive::entries`] like encrypted ones.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

use crate::bytes::Bytes;
use crate::error::{Error, Result, ZipDefect};
use crate::limits::Limits;

const END_SIGNATURE: u32 = 0x0605_4b50;
const END64_SIGNATURE: u32 = 0x0606_4b50;
const END64_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_SIGNATURE: u32 = 0x0403_4b50;
const END_SIZE: usize = 22;
const LOCATOR_SIZE: usize = 20;
const END64_SIZE: usize = 56;
const CENTRAL_SIZE: usize = 46;
const LOCAL_SIZE: usize = 30;
/// The end record's comment is at most 65535 bytes.
const MAX_COMMENT: usize = 65535;
/// Pieces in which entries are read, unpacked and copied (the C++ used 256 KiB too).
const CHUNK: usize = 1 << 18;
/// Most memory reserved up front for an entry being unpacked; it grows as bytes come.
const MAX_RESERVE: u64 = 64 << 20;

/// How an entry's bytes are kept. Other methods are left out of the archive's entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// Method 0.
    Stored,
    /// Method 8, raw deflate.
    Deflated,
}

/// One file in the archive, as the central directory describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ZipEntry {
    /// As stored: `/` separates folders. Always valid UTF-8 and [safe](is_safe_entry_name).
    pub name: String,
    pub method: Method,
    pub compressed_size: u64,
    pub size: u64,
    pub crc32: u32,
    /// Where its local header starts, from the start of the archive.
    pub local_header: u64,
    /// Where the next entry (or the central directory) starts: this entry's bytes end here.
    slot_end: u64,
}

/// A name that cannot leave the folder it is unpacked into: not empty, no NUL, not absolute
/// (`/x`, `\x`, `C:x`), and no `..` component (`/` and `\` both count as separators, since
/// archives made on Windows sometimes use `\`).
#[must_use]
pub fn is_safe_entry_name(name: &str) -> bool {
    if name.is_empty() || name.contains('\0') || name.starts_with(['/', '\\']) {
        return false;
    }
    let b = name.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return false;
    }
    !name.split(['/', '\\']).any(|part| part == "..")
}

/// A ZIP archive over a reader. The reader is only used through `seek` + `read_exact`.
#[derive(Debug)]
pub struct ZipArchive<R> {
    reader: R,
    /// Where this archive starts in the reader (non-zero for an APK stored inside a container).
    base: u64,
    len: u64,
    entries: Vec<ZipEntry>,
    index: HashMap<String, usize>,
    skipped: usize,
    limits: Limits,
}

impl<'a> ZipArchive<Cursor<&'a [u8]>> {
    /// An archive in memory.
    pub fn from_bytes(data: &'a [u8]) -> Result<Self> {
        Self::new(Cursor::new(data))
    }
}

impl<R: Read + Seek> ZipArchive<R> {
    /// The whole stream as an archive, with [`Limits::DEFAULT`].
    pub fn new(reader: R) -> Result<Self> {
        Self::with_limits(reader, Limits::DEFAULT)
    }

    /// The whole stream as an archive.
    pub fn with_limits(mut reader: R, limits: Limits) -> Result<Self> {
        let len = reader.seek(SeekFrom::End(0))?;
        Self::load(reader, 0, len, limits)
    }

    fn load(reader: R, base: u64, len: u64, limits: Limits) -> Result<Self> {
        let mut zip = Self {
            reader,
            base,
            len,
            entries: Vec::new(),
            index: HashMap::new(),
            skipped: 0,
            limits,
        };
        zip.read_directory()?;
        Ok(zip)
    }

    /// The entries an APK can use, in central-directory order: stored or deflated, not
    /// encrypted, with a safe UTF-8 name.
    #[must_use]
    pub fn entries(&self) -> &[ZipEntry] {
        &self.entries
    }

    /// Central-directory records left out of [`entries`](Self::entries).
    #[must_use]
    pub fn skipped_entries(&self) -> usize {
        self.skipped
    }

    /// The entry with exactly this name.
    #[must_use]
    pub fn find(&self, name: &str) -> Option<&ZipEntry> {
        self.index.get(name).map(|&i| &self.entries[i])
    }

    /// The archive's length in bytes.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the archive has no bytes (never true for an archive that opened).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn into_inner(self) -> R {
        self.reader
    }

    fn read_at(&mut self, offset: u64, data: &mut [u8]) -> Result<()> {
        let size = data.len() as u64;
        if offset > self.len || size > self.len - offset {
            return Err(ZipDefect::Truncated.into());
        }
        self.reader.seek(SeekFrom::Start(self.base + offset))?;
        self.reader.read_exact(data)?;
        Ok(())
    }

    fn read_vec(&mut self, offset: u64, size: u64) -> Result<Vec<u8>> {
        if offset > self.len || size > self.len - offset {
            return Err(ZipDefect::Truncated.into());
        }
        let mut data = vec![0u8; usize::try_from(size).map_err(|_| ZipDefect::Truncated)?];
        self.read_at(offset, &mut data)?;
        Ok(data)
    }

    fn read_directory(&mut self) -> Result<()> {
        // The end record is within the last 64 KiB (its comment) and 22 bytes.
        let tail = self.len.min((MAX_COMMENT + END_SIZE) as u64) as usize;
        if tail < END_SIZE {
            return Err(ZipDefect::TooSmall.into());
        }
        let buffer = self.read_vec(self.len - tail as u64, tail as u64)?;
        let b = Bytes(&buffer);
        // The record whose comment reaches exactly the end: the signature may also appear
        // inside a comment.
        let end = (0..=tail - END_SIZE)
            .rev()
            .find(|&at| b.u32(at) == END_SIGNATURE && usize::from(b.u16(at + 20)) == tail - at - END_SIZE)
            .ok_or(ZipDefect::NoEndRecord)?;
        let end_offset = self.len - tail as u64 + end as u64;
        let mut count = u64::from(b.u16(end + 10));
        let mut directory_size = u64::from(b.u32(end + 12));
        let mut directory = u64::from(b.u32(end + 16));
        if count == 0xFFFF || directory_size == 0xFFFF_FFFF || directory == 0xFFFF_FFFF {
            if end_offset < LOCATOR_SIZE as u64 {
                return Err(ZipDefect::BadZip64.into());
            }
            let mut locator = [0u8; LOCATOR_SIZE];
            self.read_at(end_offset - LOCATOR_SIZE as u64, &mut locator)
                .map_err(zip64)?;
            let l = Bytes(&locator);
            if l.u32(0) != END64_LOCATOR_SIGNATURE {
                return Err(ZipDefect::BadZip64.into());
            }
            let mut end64 = [0u8; END64_SIZE];
            self.read_at(l.u64(8), &mut end64).map_err(zip64)?;
            let e = Bytes(&end64);
            if e.u32(0) != END64_SIGNATURE {
                return Err(ZipDefect::BadZip64.into());
            }
            count = e.u64(32);
            directory_size = e.u64(40);
            directory = e.u64(48);
        }
        if count > self.limits.max_entries {
            return Err(ZipDefect::TooManyEntries.into());
        }
        if directory_size > self.limits.max_central_directory {
            return Err(ZipDefect::DirectoryTooLarge.into());
        }
        // Stricter than the C++: the directory ends before the end record, and holds at least
        // the fixed part of each header it claims.
        if directory.checked_add(directory_size).is_none_or(|e| e > end_offset) {
            return Err(ZipDefect::DirectoryOutOfBounds.into());
        }
        if count.saturating_mul(CENTRAL_SIZE as u64) > directory_size {
            return Err(ZipDefect::BadCentralHeader.into());
        }
        let central = self.read_vec(directory, directory_size)?;
        let c = Bytes(&central);

        struct Raw {
            name: (usize, usize),
            local_header: u64,
            min_end: u64,
            keep: Option<(Method, u64, u64, u32)>,
        }
        let mut raws: Vec<Raw> = Vec::with_capacity(count as usize);
        let mut p = 0usize;
        for _ in 0..count {
            if !c.has(p, CENTRAL_SIZE) || c.u32(p) != CENTRAL_SIGNATURE {
                return Err(ZipDefect::BadCentralHeader.into());
            }
            let name_length = usize::from(c.u16(p + 28));
            let extra_length = usize::from(c.u16(p + 30));
            let comment_length = usize::from(c.u16(p + 32));
            if !c.has(p + CENTRAL_SIZE, name_length + extra_length + comment_length) {
                return Err(ZipDefect::BadCentralHeader.into());
            }
            let flags = c.u16(p + 8);
            let method = c.u16(p + 10);
            let crc32 = c.u32(p + 16);
            let mut compressed_size = u64::from(c.u32(p + 20));
            let mut size = u64::from(c.u32(p + 24));
            let mut local_header = u64::from(c.u32(p + 42));
            // ZIP64: the sizes and offset that do not fit 32 bits are in extra field 0x0001, in
            // this order.
            let extra = Bytes(&central[p + CENTRAL_SIZE + name_length..p + CENTRAL_SIZE + name_length + extra_length]);
            let mut x = 0usize;
            while x + 4 <= extra.len() {
                let id = extra.u16(x);
                let length = usize::from(extra.u16(x + 2));
                if x + 4 + length > extra.len() {
                    break;
                }
                if id == 0x0001 {
                    let field = Bytes(&extra.0[x + 4..x + 4 + length]);
                    let mut at = 0usize;
                    for value in [&mut size, &mut compressed_size, &mut local_header] {
                        if *value == 0xFFFF_FFFF && at + 8 <= length {
                            *value = field.u64(at);
                            at += 8;
                        }
                    }
                }
                x += 4 + length;
            }
            let name = (p + CENTRAL_SIZE, name_length);
            // The least this entry occupies: its local header, its name (the local header repeats
            // it) and its data. Overflow means the entry cannot fit anywhere.
            let min_end = local_header
                .checked_add((LOCAL_SIZE + name_length) as u64)
                .and_then(|v| v.checked_add(compressed_size))
                .ok_or(ZipDefect::EntryOutOfBounds)?;
            let encrypted = flags & 1 != 0;
            let method = match method {
                0 => Some(Method::Stored),
                8 => Some(Method::Deflated),
                _ => None,
            };
            let keep = method.filter(|_| !encrypted).map(|m| (m, compressed_size, size, crc32));
            raws.push(Raw {
                name,
                local_header,
                min_end,
                keep,
            });
            p += CENTRAL_SIZE + name_length + extra_length + comment_length;
        }

        // Duplicate names: Android refuses such an APK, and which copy a reader picks is how
        // "master key"-style attacks hide a second manifest.
        let mut names = HashSet::with_capacity(raws.len());
        for r in &raws {
            if !names.insert(&central[r.name.0..r.name.0 + r.name.1]) {
                return Err(ZipDefect::DuplicateName.into());
            }
        }
        // No two entries share bytes, and all lie before the central directory.
        let mut order: Vec<usize> = (0..raws.len()).collect();
        order.sort_unstable_by_key(|&i| raws[i].local_header);
        let mut slot_end = vec![directory; raws.len()];
        for (k, &i) in order.iter().enumerate() {
            let next = order.get(k + 1).map_or(directory, |&j| raws[j].local_header);
            if raws[i].min_end > next {
                return Err(ZipDefect::OverlappingEntries.into());
            }
            slot_end[i] = next;
        }

        self.entries.reserve(raws.len());
        for (i, r) in raws.iter().enumerate() {
            let Some((method, compressed_size, size, crc32)) = r.keep else {
                self.skipped += 1;
                continue;
            };
            let name = match std::str::from_utf8(&central[r.name.0..r.name.0 + r.name.1]) {
                Ok(n) if is_safe_entry_name(n) => n.to_owned(),
                _ => {
                    self.skipped += 1;
                    continue;
                }
            };
            self.index.insert(name.clone(), self.entries.len());
            self.entries.push(ZipEntry {
                name,
                method,
                compressed_size,
                size,
                crc32,
                local_header: r.local_header,
                slot_end: slot_end[i],
            });
        }
        Ok(())
    }

    /// Where the entry's data starts, from its local header.
    pub fn data_offset(&mut self, entry: &ZipEntry) -> Result<u64> {
        let mut local = [0u8; LOCAL_SIZE];
        self.read_at(entry.local_header, &mut local).map_err(|e| match e {
            Error::Zip(ZipDefect::Truncated) => Error::Zip(ZipDefect::BadLocalHeader),
            e => e,
        })?;
        let l = Bytes(&local);
        if l.u32(0) != LOCAL_SIGNATURE {
            return Err(ZipDefect::BadLocalHeader.into());
        }
        let name_length = u64::from(l.u16(26));
        let extra_length = u64::from(l.u16(28));
        if name_length != entry.name.len() as u64 {
            return Err(ZipDefect::BadLocalHeader.into());
        }
        let local_name = self
            .read_vec(entry.local_header + LOCAL_SIZE as u64, name_length)
            .map_err(|_| ZipDefect::BadLocalHeader)?;
        if local_name != entry.name.as_bytes() {
            return Err(ZipDefect::BadLocalHeader.into());
        }
        let data = entry.local_header + LOCAL_SIZE as u64 + name_length + extra_length;
        if data > self.len || entry.compressed_size > self.len - data {
            return Err(ZipDefect::EntryOutOfBounds.into());
        }
        // The local extra field may be longer than the central one: the data must still end
        // before the next entry starts.
        if data + entry.compressed_size > entry.slot_end {
            return Err(ZipDefect::OverlappingEntries.into());
        }
        Ok(data)
    }

    /// Refuses a deflated entry whose declared size no deflate stream of its compressed size
    /// can reach, or which is over `max_inflated`.
    fn check_deflated(&self, entry: &ZipEntry) -> Result<()> {
        if entry.compressed_size > self.limits.max_inflated || entry.size > self.limits.max_inflated {
            return Err(Error::TooBig {
                entry: entry.name.clone(),
            });
        }
        let most = entry
            .compressed_size
            .saturating_mul(self.limits.max_ratio)
            .saturating_add(self.limits.ratio_slack);
        if entry.size > most {
            return Err(ZipDefect::CompressionRatio.into());
        }
        Ok(())
    }

    /// The whole entry in memory, at most `limit` bytes unpacked.
    pub fn read(&mut self, entry: &ZipEntry, limit: u64) -> Result<Vec<u8>> {
        if entry.size > limit {
            return Err(Error::TooBig {
                entry: entry.name.clone(),
            });
        }
        let offset = self.data_offset(entry)?;
        let data = match entry.method {
            Method::Stored => {
                if entry.compressed_size != entry.size {
                    return Err(ZipDefect::StoredSizeMismatch.into());
                }
                // At most the bytes the archive holds (data_offset checked the size).
                self.read_vec(offset, entry.size)?
            }
            Method::Deflated => {
                self.check_deflated(entry)?;
                let mut out = Vec::with_capacity(entry.size.min(MAX_RESERVE) as usize);
                self.inflate(entry, offset, |piece| {
                    out.extend_from_slice(piece);
                    Ok(())
                })?;
                out
            }
        };
        self.check_crc(entry, crc32fast::hash(&data))?;
        Ok(data)
    }

    /// The entry's bytes, in order, to `out` (a stored entry straight from the reader, a deflated
    /// one unpacked as it goes). Returns the bytes written. On a CRC mismatch the bytes have
    /// already been written: the caller drops them.
    pub fn copy<W: Write + ?Sized>(&mut self, entry: &ZipEntry, out: &mut W) -> Result<u64> {
        let offset = self.data_offset(entry)?;
        let crc = match entry.method {
            Method::Stored => {
                if entry.compressed_size != entry.size {
                    return Err(ZipDefect::StoredSizeMismatch.into());
                }
                self.copy_range(offset, entry.size, out)?
            }
            Method::Deflated => {
                self.check_deflated(entry)?;
                self.inflate(entry, offset, |piece| out.write_all(piece).map_err(Error::Io))?
            }
        };
        self.check_crc(entry, crc)?;
        Ok(entry.size)
    }

    /// `size` bytes from `offset` of the archive to `out`; returns their CRC-32.
    pub(crate) fn copy_range<W: Write + ?Sized>(&mut self, offset: u64, size: u64, out: &mut W) -> Result<u32> {
        if offset > self.len || size > self.len - offset {
            return Err(ZipDefect::Truncated.into());
        }
        let mut buffer = vec![0u8; usize::try_from(size).map_or(CHUNK, |s| s.min(CHUNK))];
        let mut crc = crc32fast::Hasher::new();
        let mut done = 0u64;
        while done < size {
            let n = (size - done).min(CHUNK as u64) as usize;
            self.read_at(offset + done, &mut buffer[..n])?;
            crc.update(&buffer[..n]);
            out.write_all(&buffer[..n]).map_err(Error::Io)?;
            done += n as u64;
        }
        Ok(crc.finalize())
    }

    fn check_crc(&self, entry: &ZipEntry, crc: u32) -> Result<()> {
        if self.limits.verify_crc && crc != entry.crc32 {
            return Err(ZipDefect::CrcMismatch.into());
        }
        Ok(())
    }

    /// Unpacks a deflated entry piece by piece into `sink`; exactly `entry.size` bytes or an
    /// error. Returns their CRC-32.
    fn inflate(&mut self, entry: &ZipEntry, offset: u64, mut sink: impl FnMut(&[u8]) -> Result<()>) -> Result<u32> {
        let mut state = InflateState::new_boxed(DataFormat::Raw);
        let input_size = usize::try_from(entry.compressed_size)
            .map_or(CHUNK, |s| s.min(CHUNK))
            .max(1);
        let mut input = vec![0u8; input_size];
        let mut output = vec![0u8; CHUNK];
        let (mut read, mut start, mut end) = (0u64, 0usize, 0usize);
        let mut written = 0u64;
        let mut stalls = 0u32;
        let mut crc = crc32fast::Hasher::new();
        loop {
            if start == end && read < entry.compressed_size {
                let n = (entry.compressed_size - read).min(input.len() as u64) as usize;
                self.read_at(offset + read, &mut input[..n])?;
                read += n as u64;
                start = 0;
                end = n;
            }
            let r = inflate(&mut state, &input[start..end], &mut output, MZFlush::None);
            start += r.bytes_consumed;
            if r.bytes_written > 0 {
                written += r.bytes_written as u64;
                // Never more than declared: the declared size is what the limits were checked
                // against.
                if written > entry.size {
                    return Err(ZipDefect::BadDeflate.into());
                }
                crc.update(&output[..r.bytes_written]);
                sink(&output[..r.bytes_written])?;
            }
            match r.status {
                Ok(MZStatus::StreamEnd) => break,
                // `Buf`: no progress for want of input, fine while there is more to read.
                Ok(_) | Err(MZError::Buf) => {
                    if r.bytes_consumed > 0 || r.bytes_written > 0 {
                        stalls = 0;
                    } else if start == end && read == entry.compressed_size {
                        return Err(ZipDefect::BadDeflate.into()); // the stream is cut short
                    } else if start < end {
                        // Input there but nothing taken: never loop on it.
                        stalls += 1;
                        if stalls > 2 {
                            return Err(ZipDefect::BadDeflate.into());
                        }
                    }
                }
                Err(_) => return Err(ZipDefect::BadDeflate.into()),
            }
        }
        if written != entry.size {
            return Err(ZipDefect::BadDeflate.into());
        }
        Ok(crc.finalize())
    }

    /// A stored entry as an archive of its own, read in place (an APK stored in an `.apks` or
    /// `.xapk`). A deflated one is [`read`](Self::read) into memory and opened with
    /// [`ZipArchive::with_limits`] over a `Cursor`, as the C++ `OpenInside` does.
    pub fn open_stored(&mut self, entry: &ZipEntry) -> Result<ZipArchive<&mut R>> {
        if entry.method != Method::Stored || entry.compressed_size != entry.size {
            return Err(ZipDefect::StoredSizeMismatch.into());
        }
        let offset = self.data_offset(entry)?;
        let limits = self.limits;
        ZipArchive::load(&mut self.reader, self.base + offset, entry.size, limits)
    }
}

/// A short read while looking for the ZIP64 records means they are not there.
fn zip64(e: Error) -> Error {
    match e {
        Error::Zip(ZipDefect::Truncated) => Error::Zip(ZipDefect::BadZip64),
        e => e,
    }
}

#[cfg(test)]
mod tests {
    use super::is_safe_entry_name;

    #[test]
    fn entry_names() {
        for ok in [
            "AndroidManifest.xml",
            "lib/x86_64/libfoo.so",
            "a/./b",
            "a..b/c",
            "...",
            "Android\\obb\\x.obb",
        ] {
            assert!(is_safe_entry_name(ok), "{ok}");
        }
        for bad in [
            "",
            "/etc/passwd",
            "\\x",
            "C:x",
            "c:/x",
            "../x",
            "a/../b",
            "a/..",
            "a\\..\\b",
            "a\0b",
            "..",
        ] {
            assert!(!is_safe_entry_name(bad), "{bad:?}");
        }
    }
}
