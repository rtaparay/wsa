// WSA-Next © 2026 Marek Wesołowski - wesmar
//! SHA-256 of files, and sizes as the script prints them.

use crate::error::{At, Result};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use wsa_manifest::Sha256Digest;
use wsa_unpack::HashingWriter;

pub const BUFFER: usize = 1 << 20;

/// Size and SHA-256 of a file, from one read.
pub fn file(path: &Path) -> Result<(u64, Sha256Digest)> {
    let mut input = File::open(path).at(path)?;
    let mut out = HashingWriter::new(io::sink());
    copy(&mut input, &mut out).at(path)?;
    let (_, digest, size) = out.finish();
    Ok((size, digest))
}

/// `io::copy` with a buffer fit for images of gigabytes.
pub fn copy(input: &mut impl Read, out: &mut impl io::Write) -> io::Result<u64> {
    let mut buffer = vec![0u8; BUFFER];
    let mut total = 0;
    loop {
        let n = match input.read(&mut buffer) {
            Ok(0) => return Ok(total),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        out.write_all(&buffer[..n])?;
        total += n as u64;
    }
}

/// `numfmt --to=iec`: rounded up, one decimal below ten.
pub fn iec(bytes: u64) -> String {
    let mut unit = 1u128;
    let bytes = u128::from(bytes);
    for suffix in ["", "K", "M", "G", "T", "P", "E"] {
        let tenths = (bytes * 10).div_ceil(unit);
        if suffix.is_empty() && bytes < 1024 {
            return bytes.to_string();
        }
        if !suffix.is_empty() && tenths < 100 {
            return format!("{}.{}{suffix}", tenths / 10, tenths % 10);
        }
        let whole = bytes.div_ceil(unit);
        if !suffix.is_empty() && whole < 1024 {
            return format!("{whole}{suffix}");
        }
        unit *= 1024;
    }
    bytes.to_string()
}
