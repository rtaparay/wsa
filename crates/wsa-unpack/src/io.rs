// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Stream adapters: SHA-256 while writing, a size bound, and progress/cancellation on the input.

use crate::error::UnpackError;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use wsa_manifest::Sha256Digest;

/// Takes the SHA-256 of every byte written through it (the digest of the bytes on their way to
/// the disk: no second read) and counts them.
pub struct HashingWriter<W> {
    inner: W,
    hasher: Sha256,
    bytes: u64,
}

impl<W> std::fmt::Debug for HashingWriter<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HashingWriter")
            .field("bytes", &self.bytes)
            .finish_non_exhaustive()
    }
}

impl<W> HashingWriter<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            bytes: 0,
        }
    }

    /// Bytes written so far.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn get_ref(&self) -> &W {
        &self.inner
    }

    /// The writer, and the digest and count of everything written.
    pub fn finish(self) -> (W, Sha256Digest, u64) {
        let digest: [u8; 32] = self.hasher.finalize().into();
        (self.inner, Sha256Digest(digest), self.bytes)
    }
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.bytes += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Fails a write that would take the total past `limit` (and writes nothing of it): the C++
/// check `bytes + n > expectedSize` made before each write. `None` = no bound (the manifest's
/// size 0: unknown).
pub struct BoundedWriter<W> {
    inner: W,
    limit: Option<u64>,
    written: u64,
}

impl<W> std::fmt::Debug for BoundedWriter<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundedWriter")
            .field("limit", &self.limit)
            .field("written", &self.written)
            .finish_non_exhaustive()
    }
}

impl<W> BoundedWriter<W> {
    pub fn new(inner: W, limit: Option<u64>) -> Self {
        Self {
            inner,
            limit,
            written: 0,
        }
    }

    pub fn written(&self) -> u64 {
        self.written
    }

    pub fn get_ref(&self) -> &W {
        &self.inner
    }

    pub fn into_inner(self) -> W {
        self.inner
    }
}

impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(limit) = self.limit
            && self.written.saturating_add(buf.len() as u64) > limit
        {
            return Err(UnpackError::TooLarge { limit }.into());
        }
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Reports the bytes read from the compressed input (the C++ progress followed the input) and
/// stops when the callback says so: `progress(total_read)` returns `false` to cancel, and the
/// read fails with [`UnpackError::Canceled`].
pub struct ProgressReader<R, F> {
    inner: R,
    progress: F,
    read: u64,
}

impl<R, F> std::fmt::Debug for ProgressReader<R, F> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProgressReader")
            .field("read", &self.read)
            .finish_non_exhaustive()
    }
}

impl<R: Read, F: FnMut(u64) -> bool> ProgressReader<R, F> {
    pub fn new(inner: R, progress: F) -> Self {
        Self {
            inner,
            progress,
            read: 0,
        }
    }
}

impl<R: Read, F: FnMut(u64) -> bool> Read for ProgressReader<R, F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !(self.progress)(self.read) {
            return Err(UnpackError::Canceled.into());
        }
        let n = self.inner.read(buf)?;
        self.read += n as u64;
        Ok(n)
    }
}

/// Copies everything from `reader` to `writer` through a 1 MiB buffer (`io::copy` uses 8 KiB).
pub(crate) fn copy_all(reader: &mut impl Read, writer: &mut impl Write) -> io::Result<u64> {
    let mut buffer = vec![0u8; 1 << 20];
    let mut total = 0u64;
    loop {
        let n = match reader.read(&mut buffer) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        writer.write_all(&buffer[..n])?;
        total += n as u64;
    }
}
