// WSA-Next © 2026 Marek Wesołowski - wesmar
//! SHA-1, the only checksum Google's repository catalog lists for the emulator images.

use std::io::{self, Read};

/// The SHA-1 of all that `input` holds, in hexadecimal.
pub fn hex(mut input: impl Read) -> io::Result<String> {
    let mut state = [0x6745_2301u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];
    let mut buffer = Vec::with_capacity(1 << 20);
    let mut total = 0u64;
    loop {
        buffer.clear();
        let n = input.by_ref().take(1 << 20).read_to_end(&mut buffer)?;
        total += n as u64;
        let last = n < 1 << 20;
        if last {
            buffer.push(0x80);
            while buffer.len() % 64 != 56 {
                buffer.push(0);
            }
            buffer.extend((total * 8).to_be_bytes());
        }
        for block in buffer.as_chunks::<64>().0 {
            round(&mut state, block);
        }
        if last {
            return Ok(state.iter().map(|word| format!("{word:08x}")).collect());
        }
    }
}

fn round(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut w = [0u32; 80];
    for (word, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*bytes);
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (i, word) in w.into_iter().enumerate() {
        let (f, k) = match i / 20 {
            0 => ((b & c) | (!b & d), 0x5a82_7999),
            1 => (b ^ c ^ d, 0x6ed9_eba1),
            2 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
            _ => (b ^ c ^ d, 0xca62_c1d6u32),
        };
        let next = a
            .rotate_left(5)
            .wrapping_add(f)
            .wrapping_add(e)
            .wrapping_add(k)
            .wrapping_add(word);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
    }
    for (total, value) in state.iter_mut().zip([a, b, c, d, e]) {
        *total = total.wrapping_add(value);
    }
}

#[cfg(test)]
mod tests {
    use super::hex;

    #[test]
    fn the_standard_vectors() {
        let of = |text: &[u8]| hex(text).unwrap();
        assert_eq!(of(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(of(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            of(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        // Over the 1 MiB pieces it is read in.
        assert_eq!(of(&vec![b'a'; 1_000_000]), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
        assert_eq!(of(&vec![0; 1 << 20]), "3b71f43ff30f4b15b5cd85dd9e95ebc7e84eb5a3");
    }
}
