// WSA-Next © 2026 Marek Wesołowski - wesmar
//! One component of a release: its zstd stream in the output folder, and what the manifest says of
//! it (`component` in `package-release.sh`).

use crate::error::{At, Result, fail};
use crate::hash::{self, iec};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use wsa_manifest::{ComponentKind, Sha256Digest};
use wsa_unpack::HashingWriter;

/// `zstd -19 --long=31 -T4`: the window the installer's decoder allows. Every worker holds its own
/// job buffers, so four of them keep the memory within a 16 GB machine.
const LEVEL: i32 = 19;
const WORKERS: u32 = 4;

/// A packed component, as listed in the manifest.
#[derive(Debug, Clone)]
pub struct Packed {
    pub id: String,
    pub kind: ComponentKind,
    pub target: String,
    /// The file in the output folder.
    pub file: String,
    pub packed_size: u64,
    pub packed_sha256: Sha256Digest,
    pub size: u64,
    /// Of a disk or a file as installed; not listed for an archive.
    pub sha256: Sha256Digest,
    pub optional: bool,
}

/// The output folder and its record of what each stream was made from (`.sources`, one line
/// `<id> <size> <sha256>` each; the script reads and writes the same file).
pub struct Packer<'a> {
    pub out: &'a Path,
    /// `system_ext.vhdx.pair`: the SHA-256 of the kernel and the system_ext built together.
    pub pair: Option<String>,
    /// Progress, for the console.
    pub log: &'a dyn Fn(&str),
}

impl Packer<'_> {
    fn sources(&self) -> PathBuf {
        self.out.join(".sources")
    }

    /// Packs `source`, unless its stream is there already and was made from the same bytes.
    pub fn pack(&self, id: &str, kind: ComponentKind, target: &str, source: &Path, optional: bool) -> Result<Packed> {
        let name = target.rsplit('/').next().unwrap_or(target);
        let file = match kind {
            ComponentKind::Archive => format!("{id}.tar.zst"),
            _ => format!("{name}.zst"),
        };
        let path = self.out.join(&file);
        let (size, sha256) = hash::file(source)?;
        if let Some(pair) = &self.pair
            && matches!(id, "kernel" | "system_ext")
            && !pair.lines().any(|line| line == format!("{sha256}  {name}"))
        {
            return Err(fail(format!("{target} does not match the system_ext kernel pair")));
        }
        let stamp = format!("{id} {size} {sha256}");
        let sources = read_or_empty(&self.sources())?;
        if sources.lines().any(|line| line == stamp) && path.is_file() {
            (self.log)(&format!("{id}: unchanged"));
        } else {
            (self.log)(&format!("{id}: compressing {}", iec(size)));
            let new = self.out.join(format!("{file}.new"));
            if let Err(e) = compress(source, &new, size, &sha256) {
                let _ = fs::remove_file(&new);
                return Err(e);
            }
            fs::rename(&new, &path).at(&path)?;
            let mut lines: String = sources
                .lines()
                .filter(|line| !line.starts_with(&format!("{id} ")))
                .map(|line| format!("{line}\n"))
                .collect();
            lines.push_str(&format!("{stamp}\n"));
            replace(&self.sources(), lines.as_bytes())?;
        }
        let (packed_size, packed_sha256) = hash::file(&path)?;
        (self.log)(&format!("{id}: {} -> {}", iec(size), iec(packed_size)));
        Ok(Packed {
            id: id.to_owned(),
            kind,
            target: target.to_owned(),
            file,
            packed_size,
            packed_sha256,
            size,
            sha256,
            optional,
        })
    }
}

/// The text of a file, empty when there is none.
fn read_or_empty(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        other => other.at(path),
    }
}

/// Writes `<path>.new` and moves it over `path`.
pub fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let new = PathBuf::from(new);
    fs::write(&new, bytes).at(&new)?;
    fs::rename(&new, path).at(path)
}

/// Compresses `source` into `to`, and checks that its bytes are still the ones that were hashed.
fn compress(source: &Path, to: &Path, size: u64, sha256: &Sha256Digest) -> Result<()> {
    let mut input = File::open(source).at(source)?;
    let out = File::create(to).at(to)?;
    let encoder = (|| {
        let mut encoder = zstd::Encoder::new(out, LEVEL)?;
        encoder.window_log(wsa_unpack::zstd::MAX_WINDOW_LOG)?;
        encoder.long_distance_matching(true)?;
        encoder.multithread(WORKERS)?;
        encoder.include_checksum(true)?;
        encoder.set_pledged_src_size(Some(size))?;
        Ok(encoder)
    })()
    .at(to)?;
    let mut writer = HashingWriter::new(encoder);
    hash::copy(&mut input, &mut writer).at(to)?;
    let (encoder, digest, bytes) = writer.finish();
    if bytes != size || digest != *sha256 {
        return Err(fail(format!("{}: changed while it was packed", source.display())));
    }
    encoder.finish().at(to)?.sync_all().at(to)
}
