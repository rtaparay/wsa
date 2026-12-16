// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Google's official emulator images (google_apis_playstore): downloaded, checked against Google's
//! catalog, and unpacked to plain folders.

use crate::error::{At, Result, fail};
use crate::google::files::{copy, inside, is_executable, make_dirs, remove};
use crate::google::{gzip, run, sha1};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use wsa_apk::{Limits, ZipArchive};

const IMG_URL: &str = "https://dl.google.com/android/repository/sys-img/google_apis_playstore";
const SECTOR: u64 = 512;

#[derive(Debug)]
pub struct Emulator<'a> {
    /// AOSP's host tools, `out/host/linux-x86/bin`.
    pub host: &'a Path,
    /// `x86_64` or `arm64-v8a`.
    pub abi: &'a str,
    pub log: fn(&str),
}

impl Emulator<'_> {
    /// Downloads an emulator image and unpacks the given partitions of its super partition to
    /// `dir/x/<partition>`; only the unpacked trees are kept.
    pub fn extract(&self, zip: &str, dir: &Path, partitions: &[&str]) -> Result<()> {
        let [lpunpack, fsck] = ["lpunpack", "fsck.erofs"].map(|tool| self.host.join(tool));
        for tool in [&lpunpack, &fsck] {
            if !is_executable(tool) {
                let name = tool.file_name().unwrap_or_default().display();
                return Err(fail(format!("build {name} first: m lpunpack fsck.erofs")));
            }
        }
        make_dirs(dir)?;
        let (archive, image) = (dir.join(zip), dir.join(self.abi).join("system.img"));
        if !image.is_file() {
            if !archive.is_file() {
                (self.log)(&format!("downloading {zip}"));
                // Under another name until it is whole: what an interrupted download left would be
                // taken for the image, and refused, by every later run.
                let part = part_name(&archive);
                let url = format!("{IMG_URL}/{zip}");
                run::run(Command::new("curl").args(["-f", "-o"]).arg(&part).arg(url), true)?;
                fs::rename(&part, &archive).at(&archive)?;
            }
            let want = catalog_sha1(zip)?;
            let got = sha1::hex(File::open(&archive).at(&archive)?).at(&archive)?;
            if want.as_deref() != Some(&got) {
                let want = want.as_deref().unwrap_or("nothing");
                return Err(fail(format!("{zip}: SHA-1 {got}, Google's catalog lists {want}")));
            }
            make_dirs(&dir.join(self.abi))?;
            unzip(&archive, &format!("{}/system.img", self.abi), &image)?;
        }
        // The disk holds vbmeta and super partitions; take super by its GPT entry.
        let super_image = dir.join("super.img");
        take_partition(&image, 2, &super_image)?;
        let parts = dir.join("parts");
        remove(&parts)?;
        make_dirs(&parts)?;
        let mut command = Command::new(lpunpack);
        for partition in partitions {
            command.args(["-p", partition]);
        }
        run::run(command.arg(&super_image).arg(&parts), false)?;
        let trees = dir.join("x");
        for partition in partitions {
            // Renamed when whole: the callers look at whether the files are there.
            let (tree, part) = (trees.join(partition), trees.join(format!(".{partition}")));
            remove(&tree)?;
            remove(&part)?;
            make_dirs(&part)?;
            let mut to = OsString::from("--extract=");
            to.push(&part);
            let image = parts.join(format!("{partition}.img"));
            run::run(Command::new(&fsck).arg(to).arg(image), false)?;
            fs::rename(&part, &tree).at(&tree)?;
        }
        for used in [super_image, parts, dir.join(self.abi), archive] {
            remove(&used)?;
        }
        Ok(())
    }
}

fn part_name(path: &Path) -> PathBuf {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    part.into()
}

/// The image's SHA-1 as Google's repository catalog lists it.
fn catalog_sha1(zip: &str) -> Result<Option<String>> {
    let url = format!("{IMG_URL}/sys-img2-3.xml");
    let output = run::output(Command::new("curl").args(["-sf", &url]))?;
    if !output.status.success() {
        let status = output.status;
        return Err(fail(format!("Google's catalog {url} cannot be read: curl, {status}")));
    }
    Ok(listed_sha1(&String::from_utf8_lossy(&output.stdout), zip))
}

/// `<checksum ...>(40 hex digits)</checksum> <url>(zip)</url>`.
fn listed_sha1(catalog: &str, zip: &str) -> Option<String> {
    let url = format!("<url>{zip}</url>");
    catalog.match_indices(&url).find_map(|(at, _)| {
        let before = catalog[..at].trim_end().strip_suffix("</checksum>")?;
        let (tag, sum) = before.rsplit_once('>')?;
        let named = tag.rsplit_once('<')?.1.starts_with("checksum");
        let hex = sum.len() == 40 && sum.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        (named && hex).then(|| sum.to_owned())
    })
}

/// Unpacks one file of a ZIP archive to `to`, which only gets its name when it is whole.
pub fn unzip(archive: &Path, name: &str, to: &Path) -> Result<()> {
    let wrong = |e: wsa_apk::Error| fail(format!("{}: {name}: {e}", archive.display()));
    // Disk images: gigabytes, and mostly zeros.
    let limits = Limits {
        max_inflated: 1 << 40,
        ..Limits::DEFAULT
    };
    let mut zip = ZipArchive::with_limits(File::open(archive).at(archive)?, limits).map_err(wrong)?;
    let entry = zip.find(name).cloned();
    let entry = entry.ok_or_else(|| fail(format!("{}: no {name} in it", archive.display())))?;
    let part = part_name(to);
    let mut out = BufWriter::new(File::create(&part).at(&part)?);
    zip.copy(&entry, &mut out).map_err(wrong)?;
    out.flush().at(&part)?;
    fs::rename(&part, to).at(to)
}

fn le(bytes: &[u8]) -> u64 {
    bytes.iter().rev().fold(0, |value, byte| value << 8 | u64::from(*byte))
}

/// Where partition `number` (from 1) of a GPT disk is: its first byte and its size.
fn partition_range(disk: &mut (impl Read + Seek), number: u32) -> io::Result<Option<(u64, u64)>> {
    let size = disk.seek(SeekFrom::End(0))?;
    if size < 2 * SECTOR {
        return Ok(None);
    }
    let mut read = |at: u64, data: &mut [u8]| {
        disk.seek(SeekFrom::Start(at))?;
        disk.read_exact(data)
    };
    let mut header = [0u8; 92];
    read(SECTOR, &mut header)?;
    let (table, count, entry_size) = (le(&header[72..80]), le(&header[80..84]), le(&header[84..88]));
    let number = u64::from(number);
    if &header[..8] != b"EFI PART" || number == 0 || number > count || entry_size < 128 {
        return Ok(None);
    }
    let at = table.saturating_mul(SECTOR).saturating_add((number - 1) * entry_size);
    if at.saturating_add(128) > size {
        return Ok(None);
    }
    let mut entry = [0u8; 128];
    read(at, &mut entry)?;
    let (first, last) = (le(&entry[32..40]), le(&entry[40..48]));
    if entry[..16] == [0; 16] || first > last || last >= size / SECTOR {
        return Ok(None);
    }
    Ok(Some((first * SECTOR, (last - first + 1) * SECTOR)))
}

fn take_partition(image: &Path, number: u32, to: &Path) -> Result<()> {
    let mut disk = File::open(image).at(image)?;
    let (at, size) = partition_range(&mut disk, number)
        .at(image)?
        .ok_or_else(|| fail(format!("{}: no partition {number}", image.display())))?;
    disk.seek(SeekFrom::Start(at)).at(image)?;
    let mut out = File::create(to).at(to)?;
    let written = crate::hash::copy(&mut disk.take(size), &mut out).at(to)?;
    if written != size {
        return Err(fail(format!("{}: partition {number} is cut short", image.display())));
    }
    Ok(())
}

/// A stock app of an image: the plain APK, or the compressed one behind a stub. `false` when the image
/// has neither.
pub fn stock_apk(root: &Path, entry: &str, name: &str, to: &Path) -> Result<bool> {
    let plain = root.join(entry).join(format!("{name}.apk"));
    let packed = root.join(entry).join(format!("{name}.apk.gz"));
    if packed.is_file() {
        let packed = inside(root, &packed)?;
        let mut input = BufReader::with_capacity(1 << 18, File::open(&packed).at(&packed)?);
        let mut out = File::create(to).at(to)?;
        gzip::unpack(&mut input, &mut out).at(&packed)?;
    } else if plain.is_file() {
        copy(&inside(root, &plain)?, to)?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn finds_the_checksum_of_one_image() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let catalog = format!(
            "<archive><complete><size>1</size><checksum type=\"sha1\">{a}</checksum>\n   <url>x86_64-35_r01.zip</url>\
             </complete></archive><checksum>{b}</checksum><url>x86_64-36_r07.zip</url><url>bare.zip</url>\
             <checksum>{a}0</checksum><url>long.zip</url>"
        );
        assert_eq!(listed_sha1(&catalog, "x86_64-35_r01.zip"), Some(a));
        assert_eq!(listed_sha1(&catalog, "x86_64-36_r07.zip"), Some(b));
        for missing in ["bare.zip", "long.zip", "x86_64-36xr07.zip", "other.zip"] {
            assert_eq!(listed_sha1(&catalog, missing), None);
        }
    }

    #[test]
    fn reads_the_partition_table() {
        let mut disk = vec![0u8; 100 * 512];
        disk[512..520].copy_from_slice(b"EFI PART");
        disk[512 + 72] = 2;
        disk[512 + 80] = 4;
        disk[512 + 84] = 128;
        let second = 1024 + 128;
        disk[second] = 1;
        disk[second + 32] = 40;
        disk[second + 40] = 49;
        let range = |disk: &[u8], number| partition_range(&mut Cursor::new(disk), number).unwrap();
        assert_eq!(range(&disk, 2), Some((40 * 512, 10 * 512)));
        assert_eq!(range(&disk, 1), None);
        assert_eq!(range(&disk, 5), None);
        assert_eq!(range(&disk[..45 * 512], 2), None);
        assert_eq!(range(&disk[..100], 2), None);
        disk[512] = 0;
        assert_eq!(range(&disk, 2), None);
    }
}
