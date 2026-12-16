// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Unpacking a gzip file (RFC 1952): how Google ships the stock apps behind stub APKs.

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZFlush, MZStatus};
use std::io::{self, BufRead, Read, Write};

fn bad(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("not a whole gzip file: {why}"))
}

fn skip_text(input: &mut impl BufRead) -> io::Result<()> {
    let mut text = Vec::new();
    input.take(1 << 16).read_until(0, &mut text)?;
    text.ends_with(&[0]).then_some(()).ok_or_else(|| bad("its header"))
}

/// The header of a member.
fn header(input: &mut impl BufRead) -> io::Result<()> {
    let mut fixed = [0u8; 10];
    input.read_exact(&mut fixed)?;
    if fixed[..3] != [0x1f, 0x8b, 8] {
        return Err(bad("its header"));
    }
    let flags = fixed[3];
    if flags & 4 != 0 {
        let mut size = [0u8; 2];
        input.read_exact(&mut size)?;
        let mut extra = vec![0u8; u16::from_le_bytes(size).into()];
        input.read_exact(&mut extra)?;
    }
    // The name and the comment.
    for flag in [8, 16] {
        if flags & flag != 0 {
            skip_text(input)?;
        }
    }
    if flags & 2 != 0 {
        input.read_exact(&mut [0u8; 2])?;
    }
    Ok(())
}

/// `gunzip -c`: every member of the file, with its CRC-32 and size checked.
pub fn unpack(input: &mut impl BufRead, out: &mut impl Write) -> io::Result<()> {
    let mut buffer = vec![0u8; 1 << 18];
    loop {
        header(input)?;
        let mut state = InflateState::new_boxed(DataFormat::Raw);
        let mut crc = crc32fast::Hasher::new();
        let mut size = 0u32;
        loop {
            let available = input.fill_buf()?;
            let ended = available.is_empty();
            let step = inflate(&mut state, available, &mut buffer, MZFlush::None);
            let (taken, written) = (step.bytes_consumed, &buffer[..step.bytes_written]);
            input.consume(taken);
            out.write_all(written)?;
            crc.update(written);
            size = size.wrapping_add(written.len() as u32);
            match step.status {
                Ok(MZStatus::StreamEnd) => break,
                _ if taken > 0 || !written.is_empty() => {}
                _ => return Err(bad(if ended { "cut short" } else { "its data" })),
            }
        }
        let mut end = [0u8; 8];
        input.read_exact(&mut end)?;
        if end[..4] != crc.finalize().to_le_bytes() || end[4..] != size.to_le_bytes() {
            return Err(bad("its checksum"));
        }
        if input.fill_buf()?.is_empty() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miniz_oxide::deflate::compress_to_vec;
    use std::io::BufReader;

    fn member(data: &[u8], flags: u8, fields: &[u8]) -> Vec<u8> {
        let mut gz = vec![0x1f, 0x8b, 8, flags, 0, 0, 0, 0, 0, 3];
        gz.extend(fields);
        gz.extend(compress_to_vec(data, 6));
        gz.extend(crc32fast::hash(data).to_le_bytes());
        gz.extend((data.len() as u32).to_le_bytes());
        gz
    }

    fn unpacked(gz: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        // A small buffer: members, headers and data cross its edges.
        unpack(&mut BufReader::with_capacity(7, gz), &mut out)?;
        Ok(out)
    }

    #[test]
    fn members_fields_and_damage() {
        let data: Vec<u8> = (0..700_000u32).flat_map(|i| (i / 3).to_le_bytes()).collect();
        let mut gz = member(&data, 0, b"");
        assert_eq!(unpacked(&gz).unwrap(), data);
        assert!(unpacked(&gz[..gz.len() / 2]).is_err());
        assert!(unpacked(&gz[..gz.len() - 1]).is_err());
        gz.extend(member(b"more", 4 | 8 | 16 | 2, b"\x02\x00xxname\0comment\0\x12\x34"));
        assert_eq!(unpacked(&gz).unwrap(), [&data[..], b"more"].concat());
        assert_eq!(unpacked(&member(b"", 0, b"")).unwrap(), b"");
        let at = gz.len() / 2;
        gz[at] ^= 0x55;
        assert!(unpacked(&gz).is_err());
        assert!(unpacked(b"PK\x03\x04 and more than ten bytes").is_err());
    }
}
