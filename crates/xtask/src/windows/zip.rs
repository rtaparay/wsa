// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Writes the portable zip: deflated entries with their local time, as `Compress-Archive` made it.

use crate::error::{At, Result, fail};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The best miniz does: the file is made once and downloaded often.
const LEVEL: u8 = 10;

/// Writes `files` (name in the zip, file) to `zip`.
pub fn write(zip: &Path, files: &[(String, PathBuf)]) -> Result<()> {
    let mut out: Vec<u8> = Vec::new();
    let mut directory: Vec<u8> = Vec::new();
    for (name, file) in files {
        let data = fs::read(file).at(file)?;
        let modified = fs::metadata(file).and_then(|m| m.modified()).at(file)?;
        let packed = miniz_oxide::deflate::compress_to_vec(&data, LEVEL);
        let (time, date) = dos_time(modified)?;
        let start = number32(out.len())?;
        // What the local header and the directory say alike: version 2.0, UTF-8 names when they need
        // it, deflated, the time, the CRC, the sizes and the length of the name.
        let mut common = Vec::new();
        for number in [20, if name.is_ascii() { 0 } else { 0x800 }, 8, time, date] {
            common.extend(number.to_le_bytes());
        }
        common.extend(crc32fast::hash(&data).to_le_bytes());
        common.extend(number32(packed.len())?.to_le_bytes());
        common.extend(number32(data.len())?.to_le_bytes());
        common.extend(number16(name.len())?.to_le_bytes());
        common.extend([0, 0]); // no extra field

        out.extend(b"PK\x03\x04");
        out.extend(&common);
        out.extend(name.as_bytes());
        out.extend(&packed);

        directory.extend(b"PK\x01\x02");
        directory.extend([20, 0]); // made by version 2.0
        directory.extend(&common);
        directory.extend([0; 10]); // no comment, the first disk, no attributes
        directory.extend(start.to_le_bytes());
        directory.extend(name.as_bytes());
    }
    let (start, entries) = (number32(out.len())?, number16(files.len())?);
    out.extend(&directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(entries.to_le_bytes());
    out.extend(entries.to_le_bytes());
    out.extend(number32(directory.len())?.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0, 0]); // no comment
    fs::write(zip, out).at(zip)
}

fn number32(n: usize) -> Result<u32> {
    u32::try_from(n).map_err(|_| fail("too large for a zip without zip64"))
}

fn number16(n: usize) -> Result<u16> {
    u16::try_from(n).map_err(|_| fail("too many files, or too long a name, for a zip"))
}

/// Time and date as MS-DOS kept them: local, in steps of two seconds, from 1980.
fn dos_time(time: SystemTime) -> Result<(u16, u16)> {
    let local = wsa_win::msi::local_file_time(super::setup::file_time(time)).map_err(|e| fail(e.to_string()))?;
    Ok(dos_fields(local / 10_000_000))
}

/// The same from seconds since 1601.
pub fn dos_fields(seconds: u64) -> (u16, u16) {
    let (days, second) = (seconds / 86_400, seconds % 86_400);
    // Days to a date in a year that starts in March, so that the leap day is its last; 1601-01-01 is
    // 306 days into the year 1600, the first of a cycle of 400.
    let day = days + 306;
    let (cycle, day) = (day / 146_097, day % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    let year = 1600 + 400 * cycle + year + next;
    if year < 1980 {
        return (0, 1 << 5 | 1);
    }
    let time = ((second / 3600) << 11) | ((second / 60 % 60) << 5) | (second % 60 / 2);
    let date = ((year - 1980).min(127) << 9) | (month << 5) | day;
    (time as u16, date as u16)
}
