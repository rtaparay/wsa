// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Incremental SHA-256 through Windows CNG / bcrypt (`legacy/src/support/Sha256.{h,cpp}`), and
//! hashing of files and streams with progress and cancellation (the read loops of
//! `core/Release.cpp` `FileDigest` and `net/Downloader.cpp` `HashExisting`).
//!
//! `wsa-unpack` hashes with the pure-Rust `sha2` crate while it unpacks; both stay, and a test
//! checks that they agree.
#![allow(unsafe_code)]

use crate::error::{Error, Result};
use std::io::{ErrorKind, Read};
use std::path::Path;
use windows_sys::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_OBJECT_LENGTH, BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider,
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptGetProperty, BCryptHashData,
    BCryptOpenAlgorithmProvider,
};

/// A SHA-256 digest.
pub type Digest = [u8; 32];

/// Size of the blocks files are read in (1 MiB, as the C++).
pub const BLOCK: usize = 1 << 20;

/// An incremental SHA-256 (`WN::Sha256`).
#[derive(Debug)]
pub struct Sha256 {
    alg: BCRYPT_ALG_HANDLE,
    hash: BCRYPT_HASH_HANDLE,
    // The hash object's memory: BCrypt uses it until BCryptDestroyHash.
    _object: Vec<u8>,
}

// SAFETY: the CNG handles are not tied to the thread that made them; `&mut self` keeps their use
// exclusive.
unsafe impl Send for Sha256 {}

fn check(status: i32, what: &str) -> Result<()> {
    // BCRYPT_SUCCESS: NTSTATUS >= 0. The NTSTATUS is kept as the code (shown in hex).
    if status >= 0 {
        Ok(())
    } else {
        Err(Error::new(what, status as u32))
    }
}

impl Sha256 {
    /// A new hash.
    pub fn new() -> Result<Self> {
        let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
        // SAFETY: `alg` receives the provider handle; the algorithm id is a static string.
        let status = unsafe { BCryptOpenAlgorithmProvider(&raw mut alg, BCRYPT_SHA256_ALGORITHM, std::ptr::null(), 0) };
        check(status, "BCryptOpenAlgorithmProvider(SHA256)")?;
        let mut this = Self {
            alg,
            hash: std::ptr::null_mut(),
            _object: Vec::new(),
        };
        let mut object_length: u32 = 0;
        let mut got: u32 = 0;
        // SAFETY: the output is a u32 of 4 bytes; `got` receives the bytes written.
        let status = unsafe {
            BCryptGetProperty(
                this.alg,
                BCRYPT_OBJECT_LENGTH,
                (&raw mut object_length).cast(),
                4,
                &raw mut got,
                0,
            )
        };
        check(status, "BCryptGetProperty(ObjectLength)")?;
        let mut object = vec![0u8; object_length as usize];
        let mut hash: BCRYPT_HASH_HANDLE = std::ptr::null_mut();
        // SAFETY: `object` is `object_length` bytes that live as long as the hash (moved into
        // `this`, a Vec's heap buffer does not move); no HMAC secret.
        let status = unsafe {
            BCryptCreateHash(
                this.alg,
                &raw mut hash,
                object.as_mut_ptr(),
                object_length,
                std::ptr::null(),
                0,
                0,
            )
        };
        check(status, "BCryptCreateHash")?;
        this.hash = hash;
        this._object = object;
        Ok(this)
    }

    /// Adds bytes.
    pub fn update(&mut self, data: &[u8]) -> Result<()> {
        for chunk in data.chunks(u32::MAX as usize) {
            // SAFETY: `chunk` is readable for its length (BCryptHashData does not write to it
            // despite the non-const pointer); the hash handle is valid until drop.
            let status = unsafe { BCryptHashData(self.hash, chunk.as_ptr().cast_mut(), chunk.len() as u32, 0) };
            check(status, "BCryptHashData")?;
        }
        Ok(())
    }

    /// The digest (`Finish`; consumes the hash, which can finish once).
    pub fn finish(self) -> Result<Digest> {
        let mut digest = [0u8; 32];
        // SAFETY: `digest` is the 32 bytes SHA-256 produces.
        let status = unsafe { BCryptFinishHash(self.hash, digest.as_mut_ptr(), 32, 0) };
        check(status, "BCryptFinishHash")?;
        Ok(digest)
    }

    /// The digest in lowercase hex (what the C++ `Finish` returned).
    pub fn finish_hex(self) -> Result<String> {
        self.finish().map(|digest| hex(&digest))
    }

    /// Reads `reader` to its end, or `limit` bytes (fewer is an error then), in [`BLOCK`]s and adds
    /// them. `progress(done, total)` follows each block (`total` = `limit`, else 0: unknown);
    /// `canceled` is asked before each block and stops with `ERROR_CANCELLED`. Returns the bytes
    /// added.
    pub fn update_from(
        &mut self,
        reader: &mut impl Read,
        limit: Option<u64>,
        progress: &mut dyn FnMut(u64, u64),
        canceled: &dyn Fn() -> bool,
    ) -> Result<u64> {
        let mut block = vec![0u8; BLOCK];
        let mut done: u64 = 0;
        loop {
            let want = match limit {
                Some(limit) if done >= limit => break,
                Some(limit) => usize::try_from(limit - done).map_or(BLOCK, |left| left.min(BLOCK)),
                None => BLOCK,
            };
            if canceled() {
                return Err(Error::canceled("SHA-256"));
            }
            let read = match reader.read(&mut block[..want]) {
                Ok(0) if limit.is_some() => return Err(Error::new("SHA-256: the file is shorter", 38)), // ERROR_HANDLE_EOF
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_error("SHA-256", &e)),
            };
            self.update(&block[..read])?;
            done += read as u64;
            progress(done, limit.unwrap_or(0));
        }
        Ok(done)
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        if !self.hash.is_null() {
            // SAFETY: a hash handle made by BCryptCreateHash, destroyed once, before its object
            // memory (`_object`) is freed with the struct's fields.
            unsafe { BCryptDestroyHash(self.hash) };
        }
        if !self.alg.is_null() {
            // SAFETY: the provider opened in `new`, closed once after its hash.
            unsafe { BCryptCloseAlgorithmProvider(self.alg, 0) };
        }
    }
}

/// An `std::io::Error` as an [`Error`] (its OS code when it has one).
pub(crate) fn io_error(context: &str, error: &std::io::Error) -> Error {
    let code = error.raw_os_error().map_or(0x8000_4005, |c| c as u32); // E_FAIL otherwise
    Error::new(context, code)
}

/// Lowercase hex of bytes.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0xF)]));
    }
    out
}

/// SHA-256 of bytes.
pub fn digest(bytes: &[u8]) -> Result<Digest> {
    let mut sha = Sha256::new()?;
    sha.update(bytes)?;
    sha.finish()
}

/// SHA-256 of bytes in lowercase hex (Release.cpp `Digest`).
pub fn digest_hex(bytes: &[u8]) -> Result<String> {
    digest(bytes).map(|d| hex(&d))
}

/// SHA-256 of a whole file (opened for reading, others may read), with progress and cancellation
/// as [`Sha256::update_from`] (`total` is the file's size when known).
pub fn hash_file(path: &Path, progress: &mut dyn FnMut(u64, u64), canceled: &dyn Fn() -> bool) -> Result<Digest> {
    let context = path.display().to_string();
    let mut file = std::fs::File::open(path).map_err(|e| io_error(&context, &e))?;
    let total = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut sha = Sha256::new()?;
    sha.update_from(&mut file, None, &mut |done, _| progress(done, total), canceled)
        .map_err(|e| Error::new(context.clone(), e.code()))?;
    sha.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest as _;

    #[test]
    fn known_vectors() {
        assert_eq!(
            digest_hex(b"").unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            digest_hex(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut sha = Sha256::new().unwrap();
        sha.update(b"ab").unwrap();
        sha.update(b"").unwrap();
        sha.update(b"c").unwrap();
        assert_eq!(
            sha.finish_hex().unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn agrees_with_sha2() {
        let mut data = vec![0u8; 3 * BLOCK + 12_345];
        let mut x: u32 = 0x1234_5678;
        for b in &mut data {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *b = (x >> 24) as u8;
        }
        for size in [0, 1, 55, 56, 63, 64, 65, 1000, data.len()] {
            let ours = digest(&data[..size]).unwrap();
            let theirs: [u8; 32] = sha2::Sha256::digest(&data[..size]).into();
            assert_eq!(ours, theirs, "size {size}");
        }
    }

    #[test]
    fn reader_progress_limit_and_cancel() {
        let data = vec![7u8; BLOCK + 10];
        let mut sha = Sha256::new().unwrap();
        let mut seen = Vec::new();
        let n = sha
            .update_from(&mut data.as_slice(), None, &mut |d, t| seen.push((d, t)), &|| false)
            .unwrap();
        assert_eq!(n, data.len() as u64);
        assert_eq!(seen, vec![(BLOCK as u64, 0), (data.len() as u64, 0)]);
        let theirs: [u8; 32] = sha2::Sha256::digest(&data).into();
        assert_eq!(sha.finish().unwrap(), theirs);

        let mut sha = Sha256::new().unwrap();
        assert_eq!(
            sha.update_from(&mut data.as_slice(), Some(5), &mut |_, _| {}, &|| false)
                .unwrap(),
            5
        );
        assert_eq!(sha.finish().unwrap(), <[u8; 32]>::from(sha2::Sha256::digest([7u8; 5])));

        let mut sha = Sha256::new().unwrap();
        let short = sha.update_from(&mut [1u8, 2].as_slice(), Some(5), &mut |_, _| {}, &|| false);
        assert_eq!(short.unwrap_err().code(), 38);

        let mut sha = Sha256::new().unwrap();
        let err = sha
            .update_from(&mut data.as_slice(), None, &mut |_, _| {}, &|| true)
            .unwrap_err();
        assert!(err.is_canceled());
    }

    #[test]
    fn hashes_a_file() {
        let path = std::env::temp_dir().join(format!("wsa-win-sha-{}.bin", std::process::id()));
        let data: Vec<u8> = (0..(2 * BLOCK + 3)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let mut last = (0, 0);
        let result = hash_file(&path, &mut |d, t| last = (d, t), &|| false);
        std::fs::remove_file(&path).unwrap();
        let theirs: [u8; 32] = sha2::Sha256::digest(&data).into();
        assert_eq!(result.unwrap(), theirs);
        assert_eq!(last, (data.len() as u64, data.len() as u64));
        let missing = hash_file(Path::new(r"C:\no\such\file.bin"), &mut |_, _| {}, &|| false);
        assert_eq!(missing.unwrap_err().code(), 3); // ERROR_PATH_NOT_FOUND
    }
}
