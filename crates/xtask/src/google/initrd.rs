// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask stock-initrd`: rebuilds Microsoft's original WSA initrd (a single `/init`) from a
//! WSABuilds/MagiskOnWSA initrd, where the original init is kept as `/wsainit` next to Magisk's loaders
//! (port of `make_stock_initrd.sh`).
//!
//! The "newc" cpio archives are read and written here, uncompressed as WSA's initrd is. The archive is
//! the one GNU cpio wrote for the script, except for what that took from its temporary folder (inode
//! numbers, device, time): here the inode numbers are 1 and 2, the device 0 and the time that of the init
//! in the input, so the same input always gives the same initrd.

use crate::error::{At, Result, fail};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use wsa_manifest::Sha256Digest;

const HEADER: usize = 110;
const TYPE: u32 = 0o170_000;
const FILE: u32 = 0o100_000;
const DIRECTORY: u32 = 0o040_000;
const TRAILER: &[u8] = b"TRAILER!!!";
/// GNU cpio writes whole blocks of this size.
const BLOCK: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry<'a> {
    name: &'a [u8],
    ino: u32,
    mode: u32,
    links: u32,
    mtime: u32,
    device: (u32, u32),
    data: &'a [u8],
}

pub fn command(args: &[String]) -> Result<()> {
    let args = crate::google::positional(args, 2, 2, "stock-initrd <initrd.img in> <initrd.img out>")?;
    let (input, output) = (Path::new(args[0]), Path::new(args[1]));
    let archive = fs::read(input).at(input)?;
    let (init, stock) = rebuild(&archive).map_err(|e| fail(format!("{}: {e}", input.display())))?;
    fs::write(output, &stock).at(output)?;
    let sum = |data: &[u8]| Sha256Digest(Sha256::digest(data).into()).to_hex();
    println!("{}  init", sum(init));
    println!("{}  {}", sum(&stock), output.display());
    Ok(())
}

/// The original init in an initrd, and the initrd with only that.
fn rebuild(archive: &[u8]) -> std::result::Result<(&[u8], Vec<u8>), String> {
    let entries = read(archive)?;
    // Unpacked over each other, the last file of a name stays.
    let find = |name: &[u8]| entries.iter().rfind(|e| e.name == name && e.mode & TYPE == FILE);
    // A patched initrd renamed the original init; a stock one has only that.
    let init = find(b"wsainit")
        .or_else(|| find(b"init"))
        .ok_or("no init in it (a regular file)")?;
    // Only one of the names of a file with several carries the data.
    let shares = |e: &&Entry<'_>| e.ino == init.ino && e.device == init.device && !e.data.is_empty();
    let data = match init.data {
        [] if init.links > 1 => entries.iter().find(shares).map_or(init.data, |e| e.data),
        data => data,
    };
    if data.is_empty() {
        return Err("its init is empty".to_owned());
    }
    let mut out = Vec::with_capacity(data.len() + 2 * BLOCK);
    let entry = |name, ino, mode, links, data| Entry {
        name,
        ino,
        mode,
        links,
        mtime: init.mtime,
        device: (0, 0),
        data,
    };
    write(&mut out, &entry(b".", 1, DIRECTORY | 0o755, 2, b""))?;
    write(&mut out, &entry(b"init", 2, FILE | 0o750, 1, data))?;
    let trailer = Entry {
        mtime: 0,
        ..entry(TRAILER, 0, 0, 1, b"")
    };
    write(&mut out, &trailer)?;
    out.resize(out.len().next_multiple_of(BLOCK), 0);
    Ok((data, out))
}

/// The entries of a "newc" archive (with or without checksums), names without a leading `/` or `./`.
fn read(archive: &[u8]) -> std::result::Result<Vec<Entry<'_>>, String> {
    let cut = || "the archive is cut short".to_owned();
    let mut entries = Vec::new();
    let mut at = 0usize;
    loop {
        let header = archive.get(at..at.saturating_add(HEADER)).ok_or_else(cut)?;
        if !matches!(&header[..6], b"070701" | b"070702") {
            return Err(format!("not an uncompressed newc cpio archive (offset {at})"));
        }
        let mut fields = [0u32; 13];
        for (field, digits) in fields.iter_mut().zip(header[6..].as_chunks::<8>().0) {
            let digits = std::str::from_utf8(digits).ok().filter(|d| !d.starts_with('+'));
            *field = digits
                .and_then(|d| u32::from_str_radix(d, 16).ok())
                .ok_or_else(|| format!("a damaged header (offset {at})"))?;
        }
        let [ino, mode, _, _, links, mtime, size, major, minor, _, _, name_size, _] = fields;
        let name_at = at + HEADER;
        let name_end = name_at.checked_add(name_size as usize).ok_or_else(cut)?;
        let name = archive.get(name_at..name_end).ok_or_else(cut)?;
        let name = name
            .strip_suffix(&[0])
            .ok_or_else(|| format!("a damaged name (offset {at})"))?;
        if name == TRAILER {
            return Ok(entries);
        }
        let data_at = name_end.next_multiple_of(4);
        let data_end = data_at.checked_add(size as usize).ok_or_else(cut)?;
        entries.push(Entry {
            name: relative(name),
            ino,
            mode,
            links,
            mtime,
            device: (major, minor),
            data: archive.get(data_at..data_end).ok_or_else(cut)?,
        });
        at = data_end.next_multiple_of(4);
    }
}

fn relative(mut name: &[u8]) -> &[u8] {
    while let Some(rest) = name.strip_prefix(b"./").or_else(|| name.strip_prefix(b"/")) {
        name = rest;
    }
    name
}

/// One entry of root's, as `cpio -o -H newc --owner=0:0`.
fn write(out: &mut Vec<u8>, e: &Entry<'_>) -> std::result::Result<(), String> {
    let size = u32::try_from(e.data.len()).map_err(|_| "init is too big for an initrd")?;
    let name_size = e.name.len() as u32 + 1;
    let (major, minor) = e.device;
    out.extend(b"070701");
    for field in [
        e.ino, e.mode, 0, 0, e.links, e.mtime, size, major, minor, 0, 0, name_size, 0,
    ] {
        out.extend(format!("{field:08X}").bytes());
    }
    out.extend(e.name);
    out.push(0);
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend(e.data);
    out.resize(out.len().next_multiple_of(4), 0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file<'a>(name: &'a [u8], data: &'a [u8]) -> Entry<'a> {
        Entry {
            name,
            ino: 7,
            mode: FILE | 0o755,
            links: 1,
            mtime: 0x6600_0000,
            device: (8, 1),
            data,
        }
    }

    fn archive(entries: &[Entry<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        for entry in entries {
            write(&mut out, entry).unwrap();
        }
        write(&mut out, &file(TRAILER, b"")).unwrap();
        out
    }

    #[test]
    fn takes_the_original_init_out() {
        let link = Entry {
            mode: 0o120_777,
            ..file(b"init", b"magiskinit")
        };
        let patched = archive(&[link, file(b"lspinit", b"loader"), file(b"wsainit", b"the original")]);
        let (init, stock) = rebuild(&patched).unwrap();
        assert_eq!(init, b"the original");
        assert_eq!(stock.len() % BLOCK, 0);
        let entries = read(&stock).unwrap();
        let shape: Vec<_> = entries
            .iter()
            .map(|e| (e.name, e.mode, e.links, e.mtime, e.data))
            .collect();
        let time = 0x6600_0000;
        assert_eq!(
            shape,
            [
                (&b"."[..], 0o40_755, 2, time, &b""[..]),
                (b"init", 0o100_750, 1, time, b"the original"),
            ]
        );
        // A stock one stays as it is, whatever the spelling of the name.
        assert_eq!(rebuild(&stock).unwrap().1, stock);
        assert_eq!(rebuild(&archive(&[file(b"./init", b"stock")])).unwrap().0, b"stock");
    }

    #[test]
    fn the_last_file_and_the_data_of_a_link_count() {
        let twice = archive(&[file(b"init", b"old"), file(b"init", b"new")]);
        assert_eq!(rebuild(&twice).unwrap().0, b"new");
        let named = |name, data| Entry {
            links: 2,
            ..file(name, data)
        };
        let linked = archive(&[named(b"wsainit", b""), named(b"other", b"shared")]);
        assert_eq!(rebuild(&linked).unwrap().0, b"shared");
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let good = archive(&[file(b"init", b"data")]);
        for wrong in [
            &b"\x1f\x8b\x08compressed"[..],
            &[0x1f; 200],
            b"",
            &good[..HEADER + 3],
            &good[..good.len() - 8],
            &archive(&[file(b"other", b"data")]),
            &archive(&[file(b"init", b"")]),
        ] {
            assert!(rebuild(wrong).is_err());
        }
        let mut damaged = good.clone();
        damaged[6 + 6 * 8] = b'x';
        assert!(rebuild(&damaged).is_err());
        damaged[6 + 6 * 8] = b'f';
        assert!(rebuild(&damaged).is_err());
    }
}
