// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The tar of the Windows part, byte for byte the one of `package-release.sh`:
//!
//! ```text
//! tar --format=pax --sort=name --owner=0 --group=0 --numeric-owner --mtime='2024-07-01 00:00Z'
//!     --pax-option=exthdr.name=%d/PaxHeaders/%f,delete=atime,delete=ctime -C <stage> -cf <tar> .
//! ```
//!
//! The same files give the same archive, so a release whose Windows part did not change keeps its
//! SHA-256 and nobody downloads it again. GNU tar also stored each file's mode, which depended on
//! the file system the package had been unpacked on; here it is always 0644 (0755 for folders), what
//! the script stores on a Linux file system. Windows does not read it.

use crate::error::{At, Result, fail};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// 2024-07-01 00:00:00 UTC.
const MTIME: u64 = 1_719_792_000;
const BLOCK: usize = 512;
/// GNU tar's default record: the archive is padded to a multiple of it.
const RECORD: u64 = 20 * BLOCK as u64;

/// Where a file's bytes come from.
#[derive(Debug, Clone)]
pub enum Source {
    File(PathBuf),
    Bytes(Vec<u8>),
}

/// The files of the archive by their path elements. This order is GNU tar's `--sort=name`: each
/// folder's names by their bytes, a folder followed by what it holds.
pub type Files = BTreeMap<Vec<String>, Source>;

/// Writes the archive of `files`, with their folders.
pub fn write(files: &Files, out: &mut impl Write) -> Result<()> {
    let mut out = Counted { out, bytes: 0 };
    let sink = Path::new("windows.tar");
    let mut folder: Vec<String> = Vec::new();
    header(&mut out, "./", b'5', 0).at(sink)?;
    for (path, source) in files {
        let parents = &path[..path.len() - 1];
        let shared = folder.iter().zip(parents).take_while(|(a, b)| a == b).count();
        for depth in shared..parents.len() {
            header(&mut out, &format!("./{}/", parents[..=depth].join("/")), b'5', 0).at(sink)?;
        }
        folder = parents.to_vec();
        let name = format!("./{}", path.join("/"));
        match source {
            Source::Bytes(bytes) => {
                header(&mut out, &name, b'0', bytes.len() as u64).at(sink)?;
                out.write_all(bytes).at(sink)?;
            }
            Source::File(file) => {
                let mut input = File::open(file).at(file)?;
                let size = input.metadata().at(file)?.len();
                header(&mut out, &name, b'0', size).at(sink)?;
                let copied = crate::hash::copy(&mut io::Read::take(&mut input, size), &mut out).at(file)?;
                if copied != size {
                    return Err(fail(format!("{}: changed while it was packed", file.display())));
                }
            }
        }
        pad(&mut out, BLOCK as u64).at(sink)?;
    }
    out.write_all(&[0; 2 * BLOCK]).at(sink)?;
    pad(&mut out, RECORD).at(sink)?;
    out.flush().at(sink)
}

struct Counted<W> {
    out: W,
    bytes: u64,
}

impl<W: Write> Write for Counted<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.out.write(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn pad<W: Write>(out: &mut Counted<W>, to: u64) -> io::Result<()> {
    let rest = (to - out.bytes % to) % to;
    io::copy(&mut io::Read::take(io::repeat(0), rest), out).map(drop)
}

/// An entry's header, after a pax header with its path when the 100 bytes of the name field or
/// ASCII do not hold it.
fn header<W: Write>(out: &mut Counted<W>, name: &str, kind: u8, size: u64) -> io::Result<()> {
    if name.len() > 100 || !name.is_ascii() {
        let record = pax_record("path", name);
        let trimmed = name.trim_end_matches('/');
        let (folder, file) = trimmed.rsplit_once('/').unwrap_or((".", trimmed));
        raw_header(out, &format!("{folder}/PaxHeaders/{file}"), b'x', record.len() as u64)?;
        out.write_all(record.as_bytes())?;
        pad(out, BLOCK as u64)?;
    }
    raw_header(out, name, kind, size)
}

/// `<length> <key>=<value>\n`, where the length counts itself.
fn pax_record(key: &str, value: &str) -> String {
    let rest = key.len() + value.len() + 3;
    let mut length = rest + 1;
    while length != rest + length.to_string().len() {
        length = rest + length.to_string().len();
    }
    format!("{length} {key}={value}\n")
}

fn raw_header<W: Write>(out: &mut Counted<W>, name: &str, kind: u8, size: u64) -> io::Result<()> {
    if size >= 1 << 33 {
        return Err(io::Error::other(format!("{name} does not fit a tar header (8 GiB)")));
    }
    let mut block = [0u8; BLOCK];
    let mut put = |at: usize, bytes: &[u8]| block[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, &name.as_bytes()[..name.len().min(100)]);
    put(100, if kind == b'5' { b"0000755\0" } else { b"0000644\0" });
    put(108, b"0000000\0");
    put(116, b"0000000\0");
    put(124, format!("{size:011o}\0").as_bytes());
    put(136, format!("{MTIME:011o}\0").as_bytes());
    put(148, b"        ");
    put(156, &[kind]);
    put(257, b"ustar\x0000");
    let sum: u32 = block.iter().map(|&b| u32::from(b)).sum();
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    out.write_all(&block)
}
