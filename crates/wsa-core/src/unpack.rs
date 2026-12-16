// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Windows glue of unpacking (`legacy/src/install/Unpack.{h,cpp}`): the engine (zstd, size
//! and digest checks, tar) is `wsa-unpack`; here are the files and the progress.
//!
//! - [`HandleSink`]: the C++ `NewFile`. Each file is written as `<name>.new`, opened without any
//!   sharing (`GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES`) and kept open from creation until it
//!   is in place: [`Staged::commit`] renames it over the target through the same handle, so nobody
//!   can change or swap the bytes in between, not even in a folder the user may write.
//! - [`Staged`]: files not in place yet; dropped uncommitted, it deletes them.
//! - [`unpack_file`] / [`unpack_archive`]: `UnpackFile` / `UnpackArchive`: the `.zst` file read
//!   with progress by compressed bytes (`progress(done, total)`) and the stop token polled before
//!   every read; errors as the C++ messages.
use crate::text::{Message, Result, msg, path_arg};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use wsa_hyperv::StopToken;
use wsa_lang::ids::{
    IDS_CANCELED, IDS_CTX_CREATE, IDS_CTX_OPEN, IDS_CTX_REPLACE, IDS_CTX_WRITE, IDS_TAR_CHECKSUM, IDS_TAR_PAX,
    IDS_TAR_TRUNCATED, IDS_TAR_TYPE, IDS_TAR_UNSAFE, IDS_UNPACK_DIGEST, IDS_UNPACK_SIZE, IDS_UNPACK_TOO_LARGE,
    IDS_ZSTD_ERROR, IDS_ZSTD_TRUNCATED,
};
use wsa_manifest::Sha256Digest;
use wsa_unpack::{FileExpectation, ProgressReader, SafeRelPath, Sink, SwitchPlan, UnpackError};

const GENERIC_WRITE: u32 = 0x4000_0000;
const DELETE: u32 = 0x0001_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x80;
const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;

/// One staged file: `<target>.new`, open.
#[derive(Debug)]
struct NewFile {
    target: PathBuf,
    temp: PathBuf,
    file: Option<File>,
    placed: bool,
}

impl NewFile {
    fn place(&mut self) -> Result<()> {
        // A read-only target (copied from a read-only source) would block the rename.
        crate::sys::set_normal_attributes(&self.target);
        let Some(file) = &self.file else { return Ok(()) };
        crate::sys::rename_by_handle(file, &self.target)
            .map_err(|code| Message::error(msg!(IDS_CTX_REPLACE, path_arg(&self.target)), code))?;
        self.placed = true;
        Ok(())
    }
}

impl Drop for NewFile {
    fn drop(&mut self) {
        self.file = None;
        if !self.placed {
            let _ = std::fs::remove_file(&self.temp);
        }
    }
}

/// Files written as `<name>.new` and not in place yet (C++ `Install::Staged`).
#[derive(Debug, Default)]
pub struct Staged {
    files: Vec<NewFile>,
}

impl Staged {
    /// Takes over the files of `other`.
    pub fn append(&mut self, mut other: Staged) {
        self.files.append(&mut other.files);
    }

    /// Renames every file over its target, in order. Stops at the first failure (the rest stay
    /// staged and a later call goes on from there); once all are in place they are closed.
    pub fn commit(&mut self) -> Result<()> {
        for file in self.files.iter_mut().filter(|f| !f.placed) {
            file.place()?;
        }
        self.files.clear();
        Ok(())
    }

    /// Files staged and not in place.
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.iter().filter(|f| !f.placed).count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A file being written by [`HandleSink`].
#[derive(Debug)]
pub struct SinkFile {
    file: File,
    temp: PathBuf,
}

impl Write for SinkFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// The [`Sink`] of the installer: files under `root`, kept open without sharing until committed.
#[derive(Debug)]
pub struct HandleSink {
    root: PathBuf,
    plan: SwitchPlan,
    staged: Staged,
}

impl HandleSink {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            plan: SwitchPlan::new(),
            staged: Staged::default(),
        }
    }

    /// The files staged so far.
    #[must_use]
    pub fn into_staged(self) -> Staged {
        self.staged
    }
}

impl Sink for HandleSink {
    type File = SinkFile;

    fn create_dir(&mut self, path: &SafeRelPath) -> io::Result<()> {
        std::fs::create_dir_all(path.under(&self.root))
    }

    fn create_file(&mut self, path: &SafeRelPath) -> io::Result<SinkFile> {
        self.plan.check(path)?;
        let target = path.under(&self.root);
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let temp = path.staged().under(&self.root);
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .access_mode(GENERIC_WRITE | DELETE | FILE_READ_ATTRIBUTES)
            .share_mode(0)
            .open(&temp)?;
        Ok(SinkFile { file, temp })
    }

    fn finish_file(&mut self, path: &SafeRelPath, file: SinkFile) -> io::Result<()> {
        let SinkFile { file, temp } = file;
        let staged = NewFile {
            target: path.under(&self.root),
            temp,
            file: Some(file),
            placed: false,
        };
        // FlushFileBuffers.
        if let Some(f) = &staged.file {
            f.sync_all()?;
        }
        self.plan.add(path.clone()).map_err(io::Error::from)?;
        self.staged.files.push(staged);
        Ok(())
    }

    fn abandon_file(&mut self, _path: &SafeRelPath, file: SinkFile) {
        let SinkFile { file, temp } = file;
        drop(file);
        let _ = std::fs::remove_file(temp);
    }
}

/// A file component unpacked and staged (`FileReport`).
#[derive(Debug)]
pub struct FileUnpacked {
    pub bytes: u64,
    pub staged: Staged,
}

/// An archive component unpacked and staged (`ArchiveReport`).
#[derive(Debug)]
pub struct ArchiveUnpacked {
    pub bytes: u64,
    pub files: u32,
    /// First path element of every entry (what a removal deletes).
    pub top_level: BTreeSet<String>,
    pub staged: Staged,
}

/// The message of an unpacking failure, as the C++ worded it; `name` is the file name (a file
/// component) or the folder (an archive).
pub(crate) fn unpack_error(error: UnpackError, name: &str, what: &Path) -> Message {
    match error {
        UnpackError::Canceled => Message::Id(IDS_CANCELED),
        UnpackError::Zstd(e) => msg!(IDS_ZSTD_ERROR, e),
        UnpackError::ZstdTruncated => Message::Id(IDS_ZSTD_TRUNCATED),
        UnpackError::TooLarge { limit } => msg!(IDS_UNPACK_TOO_LARGE, name, limit),
        UnpackError::SizeMismatch { actual, expected } => msg!(IDS_UNPACK_SIZE, name, actual, expected),
        UnpackError::DigestMismatch => msg!(IDS_UNPACK_DIGEST, name),
        UnpackError::TarChecksum => Message::Id(IDS_TAR_CHECKSUM),
        UnpackError::TarExtendedHeader => Message::Id(IDS_TAR_PAX),
        UnpackError::TarTruncated => Message::Id(IDS_TAR_TRUNCATED),
        UnpackError::TarEntryType(t) => msg!(IDS_TAR_TYPE, char::from(t)),
        UnpackError::TarUnsafePath(p) => msg!(IDS_TAR_UNSAFE, p),
        UnpackError::Io(e) => match e.raw_os_error() {
            Some(code) => Message::error(msg!(IDS_CTX_WRITE, path_arg(what)), code as u32),
            None => Message::Plain(e.to_string()),
        },
        other => Message::Plain(other.to_string()),
    }
}

/// Opens the `.zst` file for reading (`FILE_SHARE_READ`, sequential) and its size.
fn open_zst(zst: &Path) -> Result<(File, u64)> {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
        .open(zst)
        .map_err(|e| Message::error(msg!(IDS_CTX_OPEN, path_arg(zst)), e.raw_os_error().unwrap_or(0) as u32))?;
    let total = file.metadata().map(|m| m.len()).unwrap_or(0);
    Ok((file, total))
}

/// Decompresses `zst` into `<folder>\<target>.new` (`UnpackFile`): `expected_size` (0 = unknown)
/// bounds the output while it is written, `expected_sha256` is checked once it is complete.
pub fn unpack_file(
    zst: &Path,
    folder: &Path,
    target: &str,
    expected_size: u64,
    expected_sha256: Option<Sha256Digest>,
    progress: &mut dyn FnMut(u64, u64),
    stop: &StopToken,
) -> Result<FileUnpacked> {
    let full = folder.join(target);
    let name = full
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = SafeRelPath::from_target(target)
        .filter(|t| !t.is_root())
        .ok_or_else(|| msg!(IDS_CTX_CREATE, path_arg(&full)))?;
    let (file, total) = open_zst(zst)?;
    let reader = BufReader::with_capacity(
        1 << 20,
        ProgressReader::new(file, |done| {
            progress(done, total);
            !stop.is_stopped()
        }),
    );
    let mut sink = HandleSink::new(folder);
    let expect = FileExpectation {
        size: (expected_size != 0).then_some(expected_size),
        sha256: expected_sha256,
    };
    let report = wsa_unpack::unpack_file(reader, &mut sink, &target, &expect).map_err(|e| {
        if stop.is_stopped() {
            Message::Id(IDS_CANCELED)
        } else {
            unpack_error(e, &name, &full)
        }
    })?;
    Ok(FileUnpacked {
        bytes: report.bytes,
        staged: sink.into_staged(),
    })
}

/// Decompresses `zst` and extracts the tar inside into `<folder>\<target>` (`UnpackArchive`);
/// `expected_size` (0 = unknown) bounds the bytes of all files together.
pub fn unpack_archive(
    zst: &Path,
    folder: &Path,
    target: &str,
    expected_size: u64,
    progress: &mut dyn FnMut(u64, u64),
    stop: &StopToken,
) -> Result<ArchiveUnpacked> {
    let full = folder.join(target);
    let base = SafeRelPath::from_target(target).ok_or_else(|| msg!(IDS_CTX_CREATE, path_arg(&full)))?;
    let (file, total) = open_zst(zst)?;
    let reader = BufReader::with_capacity(
        1 << 20,
        ProgressReader::new(file, |done| {
            progress(done, total);
            !stop.is_stopped()
        }),
    );
    let mut sink = HandleSink::new(folder);
    let limit = (expected_size != 0).then_some(expected_size);
    let report = wsa_unpack::unpack_archive(reader, &mut sink, &base, limit).map_err(|e| {
        if stop.is_stopped() {
            Message::Id(IDS_CANCELED)
        } else {
            unpack_error(e, &full.display().to_string(), &full)
        }
    })?;
    Ok(ArchiveUnpacked {
        bytes: report.bytes,
        files: report.files,
        top_level: report.top_level,
        staged: sink.into_staged(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fresh folder under the temporary folder.
    pub(crate) fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wsa-core-{tag}-{}-{}",
            std::process::id(),
            crate::sys::tick_count()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// One zstd frame with raw blocks (no compression), valid for any decoder.
    pub(crate) fn zstd_raw(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x28, 0xB5, 0x2F, 0xFD];
        // Frame header: single segment, 8-byte content size, no checksum, no dictionary.
        out.push(0b1110_0000);
        out.extend_from_slice(&(data.len() as u64).to_le_bytes());
        if data.is_empty() {
            // One empty raw last block.
            out.extend_from_slice(&[1, 0, 0]);
            return out;
        }
        let chunks: Vec<&[u8]> = data.chunks(100_000).collect();
        for (i, chunk) in chunks.iter().enumerate() {
            let last = u32::from(i + 1 == chunks.len());
            let header = last | ((chunk.len() as u32) << 3);
            out.extend_from_slice(&header.to_le_bytes()[..3]);
            out.extend_from_slice(chunk);
        }
        out
    }

    /// A ustar archive of regular files.
    pub(crate) fn tar(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, data) in files {
            let mut h = [0u8; 512];
            h[..name.len()].copy_from_slice(name.as_bytes());
            h[100..107].copy_from_slice(b"0000644");
            h[108..115].copy_from_slice(b"0000000");
            h[116..123].copy_from_slice(b"0000000");
            let size = format!("{:011o}", data.len());
            h[124..135].copy_from_slice(size.as_bytes());
            h[136..147].copy_from_slice(b"00000000000");
            h[156] = b'0';
            h[257..263].copy_from_slice(b"ustar\0");
            h[263..265].copy_from_slice(b"00");
            h[148..156].copy_from_slice(b"        ");
            let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
            let text = format!("{sum:06o}\0 ");
            h[148..156].copy_from_slice(text.as_bytes());
            out.extend_from_slice(&h);
            out.extend_from_slice(data);
            out.resize(out.len().div_ceil(512) * 512, 0);
        }
        out.extend_from_slice(&[0u8; 1024]);
        out
    }

    fn sha(data: &[u8]) -> Sha256Digest {
        Sha256Digest::from(wsa_win::sha256::digest(data).unwrap())
    }

    #[test]
    fn file_is_staged_then_committed() {
        let dir = scratch("unpack-file");
        let data = b"hello disk".repeat(1000);
        std::fs::write(dir.join("disk.zst"), zstd_raw(&data)).unwrap();
        std::fs::write(dir.join("disk.vhdx"), b"old").unwrap();
        let mut seen = 0;
        let mut unpacked = unpack_file(
            &dir.join("disk.zst"),
            &dir,
            "disk.vhdx",
            data.len() as u64,
            Some(sha(&data)),
            &mut |done, total| {
                assert!(done <= total);
                seen += 1;
            },
            &StopToken::never(),
        )
        .unwrap();
        assert!(seen > 0);
        assert_eq!(unpacked.bytes, data.len() as u64);
        assert_eq!(std::fs::read(dir.join("disk.vhdx")).unwrap(), b"old");
        assert!(dir.join("disk.vhdx.new").exists());
        // Nobody may open the staged file meanwhile.
        assert!(std::fs::File::open(dir.join("disk.vhdx.new")).is_err());
        unpacked.staged.commit().unwrap();
        assert_eq!(std::fs::read(dir.join("disk.vhdx")).unwrap(), data);
        assert!(!dir.join("disk.vhdx.new").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wrong_digest_or_size_leaves_nothing() {
        let dir = scratch("unpack-bad");
        let data = b"payload".to_vec();
        std::fs::write(dir.join("k.zst"), zstd_raw(&data)).unwrap();
        let e = unpack_file(
            &dir.join("k.zst"),
            &dir,
            "Tools/kernel",
            0,
            Some(sha(b"other")),
            &mut |_, _| {},
            &StopToken::never(),
        )
        .unwrap_err();
        assert_eq!(e, msg!(IDS_UNPACK_DIGEST, "kernel"));
        let e = unpack_file(
            &dir.join("k.zst"),
            &dir,
            "Tools/kernel",
            3,
            None,
            &mut |_, _| {},
            &StopToken::never(),
        )
        .unwrap_err();
        assert_eq!(e, msg!(IDS_UNPACK_TOO_LARGE, "kernel", 3u64));
        assert!(!dir.join("Tools").join("kernel.new").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stop_cancels() {
        let dir = scratch("unpack-stop");
        std::fs::write(dir.join("k.zst"), zstd_raw(b"abc")).unwrap();
        let source = wsa_hyperv::StopSource::new();
        source.request_stop();
        let e = unpack_file(&dir.join("k.zst"), &dir, "k", 0, None, &mut |_, _| {}, &source.token()).unwrap_err();
        assert!(e.is_canceled());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_unpacks_into_its_folder_and_drop_discards() {
        let dir = scratch("unpack-tar");
        let archive = tar(&[("AppxManifest.xml", b"<Package/>"), ("WsaClient/WsaClient.exe", b"MZ")]);
        std::fs::write(dir.join("w.zst"), zstd_raw(&archive)).unwrap();
        let unpacked = unpack_archive(&dir.join("w.zst"), &dir, ".", 0, &mut |_, _| {}, &StopToken::never()).unwrap();
        assert_eq!(unpacked.files, 2);
        assert_eq!(unpacked.bytes, 12);
        assert_eq!(
            unpacked.top_level.iter().cloned().collect::<Vec<_>>(),
            ["AppxManifest.xml", "WsaClient"]
        );
        assert!(dir.join("AppxManifest.xml.new").exists());
        drop(unpacked);
        assert!(!dir.join("AppxManifest.xml.new").exists());
        assert!(!dir.join("WsaClient").join("WsaClient.exe.new").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
