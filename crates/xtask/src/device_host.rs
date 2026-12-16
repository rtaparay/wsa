// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Keeps WSA's device host alive when a virtiofs request cannot be read: the patch of
//! `scripts/android/patch-wsldevicehost.py` (which explains it), so that packaging needs no Python.
//! The table must stay the same in both.

use crate::error::{Result, fail};
use sha2::{Digest, Sha256};
use wsa_manifest::Sha256Digest;

/// A file of Microsoft's that is known, and what to change in it.
#[derive(Debug, Clone)]
pub struct Known {
    pub before: Sha256Digest,
    pub after: Sha256Digest,
    /// (RVA, original bytes, new bytes)
    pub patches: Vec<(u32, Vec<u8>, Vec<u8>)>,
}

/// wsldevicehost.dll of MicrosoftCorporationII.WindowsSubsystemForAndroid 2407.40000.4.0.
pub fn known() -> Vec<Known> {
    let digest = |hex: &str| Sha256Digest::from_hex(hex).expect("a constant of 64 hex digits");
    const FRAME_ARM64: [u8; 4] = [0xfd, 0x7b, 0xbf, 0xa9];
    const RET_ARM64: [u8; 4] = [0xc0, 0x03, 0x5f, 0xd6];
    vec![
        Known {
            // x64
            before: digest("baff0e2654817db224e00268e1b2e637871901678fcedadfb79b164ce0462544"),
            after: digest("eeba714630c48cf14939f19efdab405be90da6f82b3a5f0442f142038f0676bb"),
            patches: vec![(0x2bb40, vec![0x55], vec![0xc3])],
        },
        Known {
            // ARM64
            before: digest("72447f6cdbde34e9f9767ed45aa78c2d3d6f5d0b4089e4389c73c5cf68d86cc4"),
            after: digest("8141435f590b85130c0a461bc8040e4e69b115764f045808ea09c7630c15c895"),
            patches: vec![
                (0x2d2e0, FRAME_ARM64.to_vec(), RET_ARM64.to_vec()),
                (0x30620, FRAME_ARM64.to_vec(), RET_ARM64.to_vec()),
            ],
        },
    ]
}

/// Patches `data` in place and says what was done. A file already patched is left as it is; an
/// unknown one (another WSA version) is an error, so that it is looked at before it ships.
pub fn patch(data: &mut [u8], known: &[Known]) -> Result<&'static str> {
    let digest = digest_of(data);
    if known.iter().any(|k| k.after == digest) {
        return Ok("wsldevicehost.dll is already patched");
    }
    let Some(known) = known.iter().find(|k| k.before == digest) else {
        return Err(fail(format!(
            "wsldevicehost.dll ({digest}) is not a known WSA 2407 file; look at it before it ships"
        )));
    };
    for (rva, before, after) in &known.patches {
        let range = file_offset(data, *rva).map(|at| at..at + before.len());
        let bytes = range.and_then(|r| data.get_mut(r)).filter(|b| *b == before.as_slice());
        let Some(bytes) = bytes else {
            return Err(fail(format!("wsldevicehost.dll: unexpected bytes at RVA {rva:#x}")));
        };
        bytes.copy_from_slice(after);
    }
    let result = digest_of(data);
    if result != known.after {
        return Err(fail(format!(
            "wsldevicehost.dll: the patched file is {result}, not the expected one"
        )));
    }
    Ok("wsldevicehost.dll patched (virtiofs corruption no longer ends the device host)")
}

fn digest_of(data: &[u8]) -> Sha256Digest {
    Sha256Digest(Sha256::digest(data).into())
}

/// Where the byte at an RVA is in the PE file.
fn file_offset(data: &[u8], rva: u32) -> Option<usize> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let pe = u32_at(0x3c)? as usize;
    let table = pe + 24 + usize::from(u16_at(pe + 20)?);
    (0..usize::from(u16_at(pe + 6)?)).find_map(|i| {
        let section = table + 40 * i;
        let (size, start) = (u32_at(section + 8)?, u32_at(section + 12)?);
        let (raw_size, raw) = (u32_at(section + 16)?, u32_at(section + 20)?);
        let offset = rva.checked_sub(start).filter(|o| *o < size.min(raw_size))?;
        Some(raw as usize + offset as usize)
    })
}
