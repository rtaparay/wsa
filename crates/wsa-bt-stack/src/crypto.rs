// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Bluetooth security functions (Core Vol 3 Part H 2.2), ported from
//! `legacy/src/bluetooth/Crypto.{h,cpp}`. AES-128 comes from RustCrypto's `aes` instead of
//! Windows CNG. Values are 128-bit and, as on the wire, least significant octet first.
//!
//! `RandomBytes` (BCryptGenRandom) became the [`Rng`] trait: the platform supplies the source.

use core::fmt;

use aes::Aes128;
use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockEncrypt, KeyInit};

/// A 128-bit value, least significant octet first.
pub type Block = [u8; 16];

/// No randomness is available: the operation fails rather than hand out predictable bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RngUnavailable;

impl fmt::Display for RngUnavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("random number generator unavailable")
    }
}

impl std::error::Error for RngUnavailable {}

/// A cryptographically secure random source (BCryptGenRandom on Windows).
pub trait Rng {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), RngUnavailable>;
}

/// e(key, plaintext): AES-128 (also HCI LE Encrypt).
#[must_use]
pub fn security_e(key: &Block, plaintext: &Block) -> Block {
    // AES works on the most significant octet first; Bluetooth sends the least significant first.
    let mut k = *key;
    k.reverse();
    let mut data = *plaintext;
    data.reverse();
    let cipher = Aes128::new(GenericArray::from_slice(&k));
    let mut block = GenericArray::clone_from_slice(&data);
    cipher.encrypt_block(&mut block);
    let mut out: Block = block.into();
    out.reverse();
    out
}

fn xor(a: &Block, b: &Block) -> Block {
    core::array::from_fn(|i| a[i] ^ b[i])
}

/// LE legacy pairing confirm value c1.
///  - `preq` / `pres`: the 7 octets of the Pairing Request / Response PDUs (opcode included)
///  - `ia` / `ra`: initiator / responder addresses, `iat` / `rat`: their types (0 public, 1 random)
#[must_use]
#[allow(clippy::too_many_arguments)] // the parameters of the specification's function
pub fn c1(k: &Block, r: &Block, preq: &[u8; 7], pres: &[u8; 7], iat: u8, ia: u64, rat: u8, ra: u64) -> Block {
    // p1 = pres || preq || rat' || iat' and p2 = padding || ia || ra, least significant octet first.
    let mut p1 = [0u8; 16];
    let mut p2 = [0u8; 16];
    p1[0] = iat;
    p1[1] = rat;
    p1[2..9].copy_from_slice(preq);
    p1[9..16].copy_from_slice(pres);
    for i in 0..6 {
        p2[i] = (ra >> (8 * i)) as u8;
        p2[6 + i] = (ia >> (8 * i)) as u8;
    }
    let x = security_e(k, &xor(r, &p1));
    security_e(k, &xor(&x, &p2))
}

/// LE legacy pairing short term key s1.
#[must_use]
pub fn s1(k: &Block, r1: &Block, r2: &Block) -> Block {
    // r' = r1' || r2': the low halves, r1's in the most significant position.
    let mut r = [0u8; 16];
    r[..8].copy_from_slice(&r2[..8]);
    r[8..].copy_from_slice(&r1[..8]);
    security_e(k, &r)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A value written most significant octet first (as in the specification) as a Block.
    pub(crate) fn msb(hex: &str) -> Block {
        let mut out = [0u8; 16];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap();
        }
        out.reverse();
        out
    }

    #[test]
    fn e_matches_fips_197_and_the_core_sample() {
        // FIPS-197 C.1, both operands byte-reversed for Bluetooth's octet order.
        assert_eq!(
            security_e(
                &msb("000102030405060708090a0b0c0d0e0f"),
                &msb("00112233445566778899aabbccddeeff")
            ),
            msb("69c4e0d86a7b0430d8cdb78070b4c55a")
        );
        // Core Vol 6 Part C 1: session key = e(LTK, SKD).
        assert_eq!(
            security_e(
                &msb("4c68384139f574d836bcf34e9dfb01bf"),
                &msb("0213243546576879acbdcedfe0f10213")
            ),
            msb("99ad1b5226a37e3e058e3b8e27c2c666")
        );
    }

    #[test]
    fn c1_and_s1_match_the_core_samples() {
        // Core Vol 3 Part H 2.2.3 and 2.2.4.
        let preq = [0x01, 0x01, 0x00, 0x00, 0x10, 0x07, 0x07];
        let pres = [0x02, 0x03, 0x00, 0x00, 0x08, 0x00, 0x05];
        let r = msb("5783d52156ad6f0e6388274ec6702ee0");
        let c = c1(&[0; 16], &r, &preq, &pres, 1, 0xA1A2_A3A4_A5A6, 0, 0xB1B2_B3B4_B5B6);
        assert_eq!(c, msb("1e1e3fef878988ead2a74dc5bef13b86"));
        let s = s1(
            &[0; 16],
            &msb("000f0e0d0c0b0a091122334455667788"),
            &msb("010203040506070899aabbccddeeff00"),
        );
        assert_eq!(s, msb("9a1fe1f0e8b0f49b5b4216ae796da062"));
    }
}
