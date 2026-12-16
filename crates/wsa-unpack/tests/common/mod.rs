// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Test helpers: zstd frames, tar archives and temporary folders, all built here.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Compresses with ruzstd's encoder (one frame, with a checksum).
pub fn compress(data: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
}

/// Data that compresses somewhat, without being trivial.
pub fn sample(len: usize) -> Vec<u8> {
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    (0..len)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            if i % 7 < 4 {
                b"WSA-Rust"[i % 8]
            } else {
                (state >> 56) as u8
            }
        })
        .collect()
}

pub enum Block<'a> {
    Raw(&'a [u8]),
    Rle(u8, u32),
}

/// A hand-made zstd frame: `window` is the window descriptor byte (None: single segment, then
/// `fcs` must be given), `fcs` the content size (written in 8 bytes), no checksum unless given.
pub fn frame(window: Option<u8>, fcs: Option<u64>, blocks: &[Block<'_>], checksum: Option<u32>) -> Vec<u8> {
    let mut out = vec![0x28, 0xB5, 0x2F, 0xFD];
    let mut fhd = 0u8;
    if fcs.is_some() {
        fhd |= 3 << 6; // 8-byte content size
    }
    if window.is_none() {
        fhd |= 1 << 5; // single segment
    }
    if checksum.is_some() {
        fhd |= 1 << 2;
    }
    out.push(fhd);
    if let Some(w) = window {
        out.push(w);
    }
    if let Some(size) = fcs {
        out.extend_from_slice(&size.to_le_bytes());
    }
    for (i, block) in blocks.iter().enumerate() {
        let last = u32::from(i + 1 == blocks.len());
        let (kind, size, body): (u32, u32, Vec<u8>) = match block {
            Block::Raw(data) => (0, data.len() as u32, data.to_vec()),
            Block::Rle(byte, count) => (1, *count, vec![*byte]),
        };
        let header = last | (kind << 1) | (size << 3);
        out.extend_from_slice(&header.to_le_bytes()[..3]);
        out.extend_from_slice(&body);
    }
    if let Some(sum) = checksum {
        out.extend_from_slice(&sum.to_le_bytes());
    }
    out
}

/// A skippable frame.
pub fn skippable(payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0x50, 0x2A, 0x4D, 0x18];
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// A tar archive built header by header.
#[derive(Default)]
pub struct Tar {
    pub bytes: Vec<u8>,
}

fn octal(field: &mut [u8], value: u64) {
    let text = format!("{:0width$o}\0", value, width = field.len() - 1);
    field.copy_from_slice(text.as_bytes());
}

impl Tar {
    pub fn new() -> Self {
        Self::default()
    }

    /// A raw header; `prefix` makes it a POSIX ustar header (`ustar\0`), otherwise GNU magic.
    pub fn header(&mut self, name: &[u8], kind: u8, size: u64, prefix: Option<&[u8]>) -> &mut Self {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name);
        octal(&mut h[100..108], 0o644);
        octal(&mut h[108..116], 0);
        octal(&mut h[116..124], 0);
        octal(&mut h[124..136], size);
        octal(&mut h[136..148], 0o14_640_000_000);
        h[156] = kind;
        match prefix {
            Some(prefix) => {
                h[257..263].copy_from_slice(b"ustar\0");
                h[263..265].copy_from_slice(b"00");
                h[345..345 + prefix.len()].copy_from_slice(prefix);
            }
            None => h[257..265].copy_from_slice(b"ustar  \0"),
        }
        h[148..156].fill(b' ');
        let sum: u64 = h.iter().map(|&b| u64::from(b)).sum();
        let text = format!("{sum:06o}\0 ");
        h[148..156].copy_from_slice(text.as_bytes());
        self.bytes.extend_from_slice(&h);
        self
    }

    /// Content (padded to 512 bytes).
    pub fn data(&mut self, data: &[u8]) -> &mut Self {
        self.bytes.extend_from_slice(data);
        let pad = (512 - data.len() % 512) % 512;
        self.bytes.extend(std::iter::repeat_n(0u8, pad));
        self
    }

    pub fn file(&mut self, name: &str, data: &[u8]) -> &mut Self {
        self.header(name.as_bytes(), b'0', data.len() as u64, Some(b""))
            .data(data)
    }

    pub fn dir(&mut self, name: &str) -> &mut Self {
        self.header(name.as_bytes(), b'5', 0, Some(b""))
    }

    /// A pax extended header for the next entry.
    pub fn pax(&mut self, records: &[(&str, &[u8])]) -> &mut Self {
        let mut data = Vec::new();
        for (key, value) in records {
            let body = [key.as_bytes(), b"=", value, b"\n"].concat();
            // "<len> " + body, where len counts itself.
            let mut len = body.len() + 2;
            while format!("{len} ").len() + body.len() != len {
                len += 1;
            }
            data.extend_from_slice(format!("{len} ").as_bytes());
            data.extend_from_slice(&body);
        }
        self.header(b"./PaxHeaders/x", b'x', data.len() as u64, Some(b""))
            .data(&data)
    }

    /// A GNU long-name record for the next entry.
    pub fn long_name(&mut self, name: &[u8]) -> &mut Self {
        let mut data = name.to_vec();
        data.push(0);
        self.header(b"././@LongLink", b'L', data.len() as u64, None).data(&data)
    }

    /// The two zero blocks that end an archive.
    pub fn end(&mut self) -> &mut Self {
        self.bytes.extend(std::iter::repeat_n(0u8, 1024));
        self
    }

    pub fn build(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }
}

/// A temporary folder, deleted when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("wsa-unpack-{}-{n}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Every file under the folder, relative and `/`-separated, sorted.
    pub fn files(&self) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, root, out);
                } else {
                    let rel = path.strip_prefix(root).unwrap();
                    out.push(
                        rel.components()
                            .map(|c| c.as_os_str().to_string_lossy().into_owned())
                            .collect::<Vec<_>>()
                            .join("/"),
                    );
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.0, &self.0, &mut out);
        out.sort();
        out
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
