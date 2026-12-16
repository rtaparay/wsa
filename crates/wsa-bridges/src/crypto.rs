// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Windows CNG and DPAPI for the installation's identity and the Android drive's password: random
//! bytes (`BCryptGenRandom`), HMAC-SHA256 (`Hmac` of `legacy/src/host/Identity.cpp`), MD4 (`NtHash`
//! of `legacy/src/host/Share.cpp`), `CryptProtectData` / `CryptUnprotectData` (`Protect`,
//! `Unprotect`) and a wipe that the optimizer keeps (`SecureZeroMemory`).
#![allow(unsafe_code)]

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_ALG_HANDLE_HMAC_FLAG, BCRYPT_HASH_HANDLE, BCRYPT_MD4_ALGORITHM, BCRYPT_SHA256_ALGORITHM,
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash,
    BCryptFinishHash, BCryptGenRandom, BCryptHash, BCryptHashData, BCryptOpenAlgorithmProvider, CRYPT_INTEGER_BLOB,
    CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use wsa_win::wide::to_wide_z;

/// Overwrites `bytes` with zeros in a way the optimizer does not remove (`SecureZeroMemory`).
pub(crate) fn wipe(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// [`wipe`] for UTF-16 text.
pub(crate) fn wipe_wide(units: &mut [u16]) {
    for u in units.iter_mut() {
        // SAFETY: `u` is a valid, aligned, exclusive reference.
        unsafe { std::ptr::write_volatile(u, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// [`wipe`] for a string (NUL bytes are still UTF-8).
pub(crate) fn wipe_string(text: &mut str) {
    // SAFETY: zero bytes are valid UTF-8, so the string stays valid.
    wipe(unsafe { text.as_bytes_mut() });
}

/// Bytes from the system's preferred random generator.
pub(crate) fn random<const N: usize>() -> Option<[u8; N]> {
    let mut out = [0u8; N];
    // SAFETY: `out` is writable for N bytes; no algorithm handle with the system-preferred flag.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            out.as_mut_ptr(),
            N as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    (status >= 0).then_some(out)
}

struct Algorithm(BCRYPT_ALG_HANDLE);

impl Algorithm {
    fn open(id: windows_sys::core::PCWSTR, flags: u32) -> Option<Self> {
        let mut handle: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
        // SAFETY: a static algorithm name; `handle` receives the provider.
        let status = unsafe { BCryptOpenAlgorithmProvider(&mut handle, id, std::ptr::null(), flags) };
        (status >= 0).then_some(Self(handle))
    }
}

impl Drop for Algorithm {
    fn drop(&mut self) {
        // SAFETY: a provider opened here, closed once.
        unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
    }
}

/// HMAC-SHA256(`key`, `message`).
pub(crate) fn hmac_sha256(key: &[u8], message: &[u8]) -> Option<[u8; 32]> {
    let algorithm = Algorithm::open(BCRYPT_SHA256_ALGORITHM, BCRYPT_ALG_HANDLE_HMAC_FLAG)?;
    let mut hash: BCRYPT_HASH_HANDLE = std::ptr::null_mut();
    // SAFETY: an HMAC provider; the hash object is allocated by CNG; `key` is readable.
    if unsafe {
        BCryptCreateHash(
            algorithm.0,
            &mut hash,
            std::ptr::null_mut(),
            0,
            key.as_ptr(),
            key.len() as u32,
            0,
        )
    } < 0
    {
        return None;
    }
    let mut mac = [0u8; 32];
    // SAFETY: a live hash; `message` readable, `mac` writable for 32 bytes (SHA-256).
    let ok = unsafe {
        BCryptHashData(hash, message.as_ptr(), message.len() as u32, 0) >= 0
            && BCryptFinishHash(hash, mac.as_mut_ptr(), 32, 0) >= 0
    };
    // SAFETY: the hash made above, destroyed once.
    unsafe { BCryptDestroyHash(hash) };
    ok.then_some(mac)
}

/// MD4 of `data` (the NT hash of a UTF-16LE password).
pub(crate) fn md4(data: &[u8]) -> Option<[u8; 16]> {
    let algorithm = Algorithm::open(BCRYPT_MD4_ALGORITHM, 0)?;
    let mut out = [0u8; 16];
    // SAFETY: an MD4 provider; no secret; `data` readable and `out` writable for 16 bytes.
    let status = unsafe {
        BCryptHash(
            algorithm.0,
            std::ptr::null(),
            0,
            data.as_ptr(),
            data.len() as u32,
            out.as_mut_ptr(),
            16,
        )
    };
    (status >= 0).then_some(out)
}

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    }
}

/// Takes the output blob of DPAPI: its bytes (wiped and freed in the system's memory).
fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if out.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: DPAPI allocated `cbData` bytes at `pbData` with LocalAlloc for the caller.
    unsafe {
        let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let copy = bytes.to_vec();
        wipe(bytes);
        LocalFree(out.pbData.cast());
        copy
    }
}

/// `CryptProtectData` for this Windows user, with `entropy`, no UI.
pub(crate) fn protect(data: &[u8], description: &str, entropy: &[u8]) -> Option<Vec<u8>> {
    let input = blob(data);
    let extra = blob(entropy);
    let description = to_wide_z(description);
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: the blobs point at live slices DPAPI only reads; `out` receives a LocalAlloc'ed blob.
    let ok = unsafe {
        CryptProtectData(
            &input,
            description.as_ptr(),
            &extra,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    (ok != 0).then(|| take(out))
}

/// `CryptUnprotectData` with `entropy`, no UI: `None` for a blob of another user or PC.
pub(crate) fn unprotect(data: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
    let input = blob(data);
    let extra = blob(entropy);
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: the blobs point at live slices DPAPI only reads; `out` receives a LocalAlloc'ed blob.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            &extra,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    (ok != 0).then(|| take(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn hmac_matches_rfc_4231() {
        // Test case 2.
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?").unwrap();
        assert_eq!(
            hex(&mac),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn md4_matches_rfc_1320_and_the_nt_hash() {
        assert_eq!(hex(&md4(b"abc").unwrap()), "a448017aaf21d8525fc10ae87aa6729d");
        // NT hash of "password" (UTF-16LE).
        let wide: Vec<u8> = "password".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(hex(&md4(&wide).unwrap()), "8846f7eaee8fb117ad06bdd830b7586c");
    }

    #[test]
    fn random_differs() {
        let a = random::<32>().unwrap();
        let b = random::<32>().unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn dpapi_round_trip_needs_the_same_entropy() {
        let blob = protect(b"secret seed", "WSA-Rust test", b"entropy").unwrap();
        assert_ne!(blob, b"secret seed");
        assert_eq!(unprotect(&blob, b"entropy").unwrap(), b"secret seed");
        assert!(unprotect(&blob, b"other").is_none());
        assert!(unprotect(b"not a blob", b"entropy").is_none());
    }

    #[test]
    fn wipes() {
        let mut a = [1u8, 2, 3];
        wipe(&mut a);
        assert_eq!(a, [0; 3]);
        let mut s = String::from("pässword");
        wipe_string(&mut s);
        assert!(s.bytes().all(|b| b == 0));
        let mut w = [7u16; 4];
        wipe_wide(&mut w);
        assert_eq!(w, [0; 4]);
    }
}
