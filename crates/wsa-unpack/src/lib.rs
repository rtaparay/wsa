// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Streaming zstd, SHA-256 and checked tar unpacking of release components.
//!
//! Port of `legacy/src/install/Unpack.{h,cpp}`. Every component of a release is one zstd stream
//! (compressed with `--long=31`, so windows up to 2 GiB: see [`zstd`] for the decoder choice):
//!
//! - a disk or file component unpacks to one file ([`unpack_file`]), bounded by the manifest's
//!   `size` while it is written and checked against its `sha256` once complete;
//! - an archive component is a tar unpacked into a folder ([`unpack_archive`]), every path
//!   checked ([`SafeRelPath::from_tar_name`]), regular files and folders only, the files together
//!   bounded by the manifest's `size`.
//!
//! Files are written through a caller-supplied [`Sink`] as `<name>.new`; [`Staged::commit`]
//! renames them over the old files once every component is unpacked ([`SwitchPlan`] is the pure
//! plan of those renames, [`FsSink`] the `std::fs` implementation).
//!
//! Nothing here touches a fixed location or the network: the reader is any `std::io::Read`.
#![forbid(unsafe_code)]

mod error;
mod io;
mod path;
mod stage;
mod tar;
pub mod zstd;

pub use crate::error::UnpackError;
pub use crate::io::{BoundedWriter, HashingWriter, ProgressReader};
pub use crate::path::SafeRelPath;
pub use crate::stage::{FsSink, Sink, Staged, SwitchPlan};
pub use crate::tar::{MAX_RECORD, TarEntry, TarEntryKind, TarReader};
pub use crate::zstd::{MAX_WINDOW_LOG, MAX_WINDOW_SIZE, ZstdDecoder};

use std::collections::BTreeSet;
use std::io::{Read, Write};
use wsa_manifest::{Component, Sha256Digest};

/// What a single file must come out as.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileExpectation {
    /// Exact size; `None` = unknown (no bound while writing, as the C++ with size 0).
    pub size: Option<u64>,
    /// SHA-256 of the whole file; `None` = not checked.
    pub sha256: Option<Sha256Digest>,
}

impl FileExpectation {
    /// What the manifest says of a disk or file component (`size` 0 = unknown).
    pub fn of(component: &Component) -> Self {
        Self {
            size: (component.size != 0).then_some(component.size),
            sha256: component.sha256,
        }
    }
}

/// A file unpacked and staged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileReport {
    pub bytes: u64,
    /// SHA-256 of what was written (taken on the way, whether or not one was expected).
    pub sha256: Sha256Digest,
}

/// An archive unpacked and staged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchiveReport {
    /// Bytes of all files together.
    pub bytes: u64,
    pub files: u32,
    /// First path element of every entry, relative to the archive's folder (what a removal deletes).
    pub top_level: BTreeSet<String>,
}

/// Decompresses `zst` into `target` (staged through `sink`): the output may not grow past
/// `expect.size`, must end at exactly that size, and must have `expect.sha256`. On any failure
/// the file is abandoned. The checks run in the C++ order: size bound while writing, the zstd
/// stream complete, exact size, digest; then the file is finished (flushed and staged).
pub fn unpack_file<R: Read, S: Sink>(
    zst: R,
    sink: &mut S,
    target: &SafeRelPath,
    expect: &FileExpectation,
) -> Result<FileReport, UnpackError> {
    let file = sink.create_file(target)?;
    let mut out = BoundedWriter::new(HashingWriter::new(file), expect.size);
    let mut decoder = ZstdDecoder::new(zst);
    let copied = crate::io::copy_all(&mut decoder, &mut out);
    let (file, digest, bytes) = out.into_inner().finish();
    let verdict = match copied {
        Err(e) => Err(UnpackError::from(e)),
        Ok(_) => match expect {
            FileExpectation { size: Some(size), .. } if bytes != *size => Err(UnpackError::SizeMismatch {
                actual: bytes,
                expected: *size,
            }),
            FileExpectation { sha256: Some(sha), .. } if digest != *sha => Err(UnpackError::DigestMismatch),
            _ => Ok(()),
        },
    };
    if let Err(e) = verdict {
        sink.abandon_file(target, file);
        return Err(e);
    }
    sink.finish_file(target, file)?;
    Ok(FileReport { bytes, sha256: digest })
}

/// Decompresses `zst` and unpacks the tar inside into the folder `base` (staged through `sink`).
/// `limit` bounds the bytes of all files together (`None` = unknown).
pub fn unpack_archive<R: Read, S: Sink>(
    zst: R,
    sink: &mut S,
    base: &SafeRelPath,
    limit: Option<u64>,
) -> Result<ArchiveReport, UnpackError> {
    unpack_tar(ZstdDecoder::new(zst), sink, base, limit)
}

/// Unpacks an (uncompressed) tar stream into the folder `base`. After the end of the archive the
/// rest of the input is read and discarded, so that a damaged or cut compressed stream around it
/// still fails (the C++ decompressed the whole file).
pub fn unpack_tar<R: Read, S: Sink>(
    reader: R,
    sink: &mut S,
    base: &SafeRelPath,
    limit: Option<u64>,
) -> Result<ArchiveReport, UnpackError> {
    let mut tar = TarReader::new(reader);
    let mut report = ArchiveReport::default();
    let mut buffer = vec![0u8; 1 << 20];
    while let Some(entry) = tar.next_entry()? {
        if let Some(first) = entry.path.first() {
            report.top_level.insert(first.to_owned());
        }
        let path = base.join(&entry.path);
        if entry.kind == TarEntryKind::Directory {
            if !entry.path.is_root() {
                sink.create_dir(&path)?;
            }
            continue;
        }
        let mut file = sink.create_file(&path)?;
        let written = (|| -> Result<(), UnpackError> {
            loop {
                let n = tar.read_data(&mut buffer)?;
                if n == 0 {
                    return Ok(());
                }
                report.bytes += n as u64;
                if let Some(limit) = limit
                    && report.bytes > limit
                {
                    return Err(UnpackError::TooLarge { limit });
                }
                file.write_all(&buffer[..n])?;
            }
        })();
        if let Err(e) = written {
            sink.abandon_file(&path, file);
            return Err(e);
        }
        sink.finish_file(&path, file)?;
        report.files += 1;
    }
    let mut rest = tar.into_inner();
    crate::io::copy_all(&mut rest, &mut std::io::sink())?;
    Ok(report)
}
