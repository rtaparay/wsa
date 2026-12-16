// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The GUIDs of the Setup.

use crate::error::{Result, fail};

/// `{XXXXXXXX-...}` as the sixteen bytes Windows keeps: the first three numbers little endian.
pub fn bytes(guid: &str) -> Result<[u8; 16]> {
    let digits: Vec<u8> = guid.bytes().filter(u8::is_ascii_hexdigit).collect();
    let number = std::str::from_utf8(&digits)
        .ok()
        .and_then(|d| u128::from_str_radix(d, 16).ok());
    match number {
        Some(number) if digits.len() == 32 => Ok(swapped(number.to_be_bytes())),
        _ => Err(fail(format!("{guid}: not a GUID"))),
    }
}

/// The text of a GUID's bytes, in capitals as Windows Installer wants it.
pub fn text(bytes: [u8; 16]) -> String {
    let hex: String = swapped(bytes).iter().map(|b| format!("{b:02X}")).collect();
    format!(
        "{{{}-{}-{}-{}-{}}}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

fn swapped(mut b: [u8; 16]) -> [u8; 16] {
    b[..4].reverse();
    b[4..6].reverse();
    b[6..8].reverse();
    b
}

/// A stable GUID from a name (SHA-1, version 5 layout): the same file keeps the same component ID in
/// every version, as Windows Installer's component rules want. The version goes into byte 6 as Windows
/// keeps it, not as RFC 4122 writes it: the IDs already installed were made so, and must stay.
pub fn of_name(product: &str, name: &str) -> Result<String> {
    let hash = sha1(&[&bytes(product)?, name.as_bytes()].concat());
    let mut guid = [0; 16];
    guid.copy_from_slice(&hash[..16]);
    guid[6] = (guid[6] & 0x0F) | 0x50;
    guid[8] = (guid[8] & 0x3F) | 0x80;
    Ok(text(guid))
}

/// SHA-1 (RFC 3174), for names only: nothing here is trusted because of it.
pub fn sha1(message: &[u8]) -> [u8; 20] {
    let mut data = message.to_vec();
    data.push(0x80);
    data.resize(data.len().next_multiple_of(64), 0);
    if data.len() - message.len() < 9 {
        data.resize(data.len() + 64, 0);
    }
    let end = data.len();
    data[end - 8..].copy_from_slice(&(message.len() as u64 * 8).to_be_bytes());

    let mut h = [0x6745_2301u32, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    for block in data.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (word, b) in w.iter_mut().zip(block.as_chunks::<4>().0) {
            *word = u32::from_be_bytes(*b);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..20 => ((b & c) | (!b & d), 0x5A82_7999),
                20..40 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            (a, b, c, d, e) = (next, a, b.rotate_left(30), c, d);
        }
        for (sum, value) in h.iter_mut().zip([a, b, c, d, e]) {
            *sum = sum.wrapping_add(value);
        }
    }
    let mut out = [0; 20];
    for (bytes, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *bytes = word.to_be_bytes();
    }
    out
}
