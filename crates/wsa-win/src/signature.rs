// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WSA-Next's publisher signature (`legacy/src/support/Signature.{h,cpp}`).
//!
//! An official WSA-Next.exe carries a valid Authenticode signature by the publisher; a build from
//! the sources is recognizable as such - it works, but without the features only official builds
//! offer (Bluetooth and Windows Hello for Android). Official releases carry a catalog signed the
//! same way ([`crate::release`]).
//!
//! The policy (who counts as the publisher) is pure: [`origin_of_status`] and [`is_publisher`].
//! [`check_file`] gathers the facts with `WinVerifyTrust` (offline, no revocation, cached URLs
//! only) and applies it.
//!
//! With the feature `test-publisher` (off by default, `build.ps1 -TestPublisher`) the test certificate of
//! `certs/` counts as the publisher too, so that a build signed with it can be tried whole. Its root is
//! recognized by its key, pinned here: Windows does not have to trust it.
#![allow(unsafe_code)]

use crate::sha256;
use crate::system::module_path;
use crate::wide::{from_wide_z, path_to_wide_z};
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{
    CERT_E_UNTRUSTEDROOT, INVALID_HANDLE_VALUE, TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN,
    TRUST_E_SUBJECT_FORM_UNKNOWN,
};
use windows_sys::Win32::Security::Cryptography::{
    CERT_CONTEXT, CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW, CryptEncodeObjectEx, X509_ASN_ENCODING,
    X509_PUBLIC_KEY_INFO,
};
use windows_sys::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
    WTD_UI_NONE, WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
};

/// The subject (simple display name) of the publisher's code signing certificate (Certum Open
/// Source Code Signing). It stays the same when the certificate is renewed.
pub const PUBLISHER: &str = "Open Source Developer Marek Wesołowski";
/// The chain must end in Certum's trusted network root ("Certum Trusted Network CA 2", which
/// Windows may continue through its cross-signed predecessor "Certum Trusted Network CA").
pub const ROOT_PREFIX: &str = "Certum Trusted Network CA";
/// The roots themselves, by the SHA-256 of their public key (DER SubjectPublicKeyInfo): a name
/// alone would also match a look-alike root someone added to the certificate store.
pub const ROOT_KEYS: [&str; 2] = [
    "6b3b57e9ec88d1bb3d01637ff33c7698b3c9758255e9f01ea9178f3e7f3b2b52", // Certum Trusted Network CA 2
    "aa2630a7b617b04d0a294bab7a8caaa5016e6dbe604837a83a85719fab667eb5", // Certum Trusted Network CA
];

/// The test certificate (`certs/wsa-test-signing-openssl.cer`).
#[cfg(feature = "test-publisher")]
pub const TEST_PUBLISHER: &str = "WSA Rust Test Signing (OpenSSL)";
/// The key of the test root (`certs/wsa-test-root-openssl.cer`), like [`ROOT_KEYS`].
#[cfg(feature = "test-publisher")]
pub const TEST_ROOT_KEY: &str = "7d1cd97d27cef6aafda4f42cf01b0128b2dfe971231d36c2f7d9e5ffdc8f883d";

/// Whether this is a test build, which takes the test certificate for the publisher's.
pub const TEST_BUILD: bool = cfg!(feature = "test-publisher");

/// Who signed a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// Signed by the publisher, signature intact (timestamped: valid after expiry too).
    Official,
    /// No signature: a build from the sources.
    Unsigned,
    /// A valid signature of someone else.
    OtherSigner,
    /// A signature that does not match the file (modified after signing), or any other failure.
    Invalid,
}

/// What the C++ looked at in the first signer's chain of a file `WinVerifyTrust` accepted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SignerChain {
    /// Certificates in the chain (leaf first).
    pub length: usize,
    /// Simple display name of the leaf (the signing certificate).
    pub leaf_name: String,
    /// Simple display name of the last certificate (the root).
    pub root_name: String,
    /// Lowercase hex SHA-256 of the root's DER SubjectPublicKeyInfo (empty if it failed).
    pub root_key_sha256: String,
}

/// A `WinVerifyTrust` result and, when it succeeded, the signer's chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    /// The status `WinVerifyTrust` returned.
    pub status: i32,
    /// The first signer's chain (after success, when Windows provides it; in a test build also when
    /// only the trust in the root is missing).
    pub chain: Option<SignerChain>,
}

/// The origin a `WinVerifyTrust` status settles by itself: no signature (or a file type Windows
/// cannot sign) is [`Origin::Unsigned`], any other failure [`Origin::Invalid`]; `None` for success,
/// which needs the chain.
#[must_use]
pub fn origin_of_status(status: i32) -> Option<Origin> {
    match status {
        0 => None,
        TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN => Some(Origin::Unsigned),
        _ => Some(Origin::Invalid),
    }
}

/// Whether a trusted chain is the publisher's: more than one certificate, the leaf's name is
/// exactly [`PUBLISHER`], and the root's name starts with [`ROOT_PREFIX`] and its key is one of
/// [`ROOT_KEYS`].
#[must_use]
pub fn is_publisher(chain: &SignerChain) -> bool {
    chain.length > 1
        && chain.leaf_name == PUBLISHER
        && chain.root_name.starts_with(ROOT_PREFIX)
        && ROOT_KEYS.contains(&chain.root_key_sha256.as_str())
}

/// Whether the signature is the test certificate's, under the pinned test root.
#[cfg(feature = "test-publisher")]
fn is_test_publisher(verification: &Verification) -> bool {
    // CERT_E_UNTRUSTEDROOT: the signature is intact, only the root is not one Windows trusts.
    matches!(verification.status, 0 | CERT_E_UNTRUSTEDROOT)
        && verification
            .chain
            .as_ref()
            .is_some_and(|c| c.length > 1 && c.leaf_name == TEST_PUBLISHER && c.root_key_sha256 == TEST_ROOT_KEY)
}

/// The origin from a verification: the status, then the chain.
#[must_use]
pub fn decide(verification: &Verification) -> Origin {
    #[cfg(feature = "test-publisher")]
    if is_test_publisher(verification) {
        return Origin::Official;
    }
    origin_of_status(verification.status).unwrap_or_else(|| match &verification.chain {
        Some(chain) if is_publisher(chain) => Origin::Official,
        _ => Origin::OtherSigner,
    })
}

/// The simple display name of a certificate.
///
/// # Safety
/// `cert` is a valid certificate context for the duration of the call.
unsafe fn name_of(cert: *const CERT_CONTEXT) -> String {
    // SAFETY: a valid context (caller); a null buffer asks for the size in characters.
    let size = unsafe {
        CertGetNameStringW(
            cert,
            CERT_NAME_SIMPLE_DISPLAY_TYPE,
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
        )
    };
    let mut name = vec![0u16; size as usize];
    if size != 0 {
        // SAFETY: `name` holds `size` characters, the NUL included.
        unsafe {
            CertGetNameStringW(
                cert,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                std::ptr::null(),
                name.as_mut_ptr(),
                size,
            )
        };
    }
    from_wide_z(&name)
}

/// SHA-256 (hex) of a certificate's DER-encoded SubjectPublicKeyInfo; empty on failure.
///
/// # Safety
/// `cert` is a valid certificate context for the duration of the call.
unsafe fn key_digest(cert: *const CERT_CONTEXT) -> String {
    // SAFETY: a valid context has a valid pCertInfo.
    let info = unsafe { &raw const (*(*cert).pCertInfo).SubjectPublicKeyInfo };
    let mut size: u32 = 0;
    // SAFETY: `info` is a CERT_PUBLIC_KEY_INFO, the structure X509_PUBLIC_KEY_INFO encodes; a null
    // output asks for the size.
    if unsafe {
        CryptEncodeObjectEx(
            X509_ASN_ENCODING,
            X509_PUBLIC_KEY_INFO,
            info.cast(),
            0,
            std::ptr::null(),
            std::ptr::null_mut(),
            &raw mut size,
        )
    } == 0
    {
        return String::new();
    }
    let mut der = vec![0u8; size as usize];
    // SAFETY: as above, with an output buffer of `size` bytes.
    if unsafe {
        CryptEncodeObjectEx(
            X509_ASN_ENCODING,
            X509_PUBLIC_KEY_INFO,
            info.cast(),
            0,
            std::ptr::null(),
            der.as_mut_ptr().cast(),
            &raw mut size,
        )
    } == 0
    {
        return String::new();
    }
    der.truncate(size as usize);
    sha256::digest_hex(&der).unwrap_or_default()
}

/// `WinVerifyTrust` of a file (generic Authenticode policy, no UI, no revocation checks, no
/// network: `WTD_CACHE_ONLY_URL_RETRIEVAL`) and the first signer's chain when it succeeds.
/// `file`: the file as the caller holds it open, so that exactly those bytes are checked.
#[must_use]
pub fn verify_file(path: &Path, file: Option<&File>) -> Verification {
    let wide = path_to_wide_z(path);
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide.as_ptr(),
        hFile: file.map_or(std::ptr::null_mut(), |f| f.as_raw_handle()),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE, // offline: no network access at every start
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &raw mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..WINTRUST_DATA::default()
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` describes a file by a NUL-terminated path (and optionally an open handle the
    // caller keeps open); both outlive the calls. INVALID_HANDLE_VALUE as the window: no UI.
    let status = unsafe { WinVerifyTrust(INVALID_HANDLE_VALUE.cast(), &raw mut action, (&raw mut data).cast()) };
    let mut chain = None;
    if status == 0 || (TEST_BUILD && status == CERT_E_UNTRUSTEDROOT) {
        // SAFETY: after VERIFY the state data stays valid until the CLOSE below.
        let provider = unsafe { WTHelperProvDataFromStateData(data.hWVTStateData) };
        let signer = if provider.is_null() {
            std::ptr::null_mut()
        } else {
            // SAFETY: `provider` is the live provider data of this verification.
            unsafe { WTHelperGetProvSignerFromChain(provider, 0, 0, 0) }
        };
        if !signer.is_null() {
            // SAFETY: a signer of the live provider data; its chain array has csCertChain entries.
            let signer = unsafe { &*signer };
            let length = signer.csCertChain as usize;
            if length > 0 && !signer.pasCertChain.is_null() {
                // SAFETY: `pasCertChain` points to `length` CRYPT_PROVIDER_CERTs.
                let certs = unsafe { std::slice::from_raw_parts(signer.pasCertChain, length) };
                let (leaf, root) = (certs[0].pCert, certs[length - 1].pCert);
                if !leaf.is_null() && !root.is_null() {
                    // SAFETY: certificate contexts owned by the provider data, alive until CLOSE.
                    chain = Some(unsafe {
                        SignerChain {
                            length,
                            leaf_name: name_of(leaf),
                            root_name: name_of(root),
                            root_key_sha256: key_digest(root),
                        }
                    });
                }
            }
        }
    }
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: releases the state data of the VERIFY call above (same structure).
    unsafe { WinVerifyTrust(INVALID_HANDLE_VALUE.cast(), &raw mut action, (&raw mut data).cast()) };
    Verification { status, chain }
}

/// Who signed a file (an executable, a catalog): `Signature::CheckFile`. Like the C++, only a
/// signature in the file itself counts: a system file signed through a catalog reads as unsigned.
#[must_use]
pub fn check_file(path: &Path, file: Option<&File>) -> Origin {
    decide(&verify_file(path, file))
}

/// This executable, checked once per process (`Signature::Check`).
#[must_use]
pub fn check() -> Origin {
    static ORIGIN: OnceLock<Origin> = OnceLock::new();
    *ORIGIN.get_or_init(|| {
        let path = module_path();
        if path.as_os_str().is_empty() {
            Origin::Invalid
        } else {
            check_file(&path, None)
        }
    })
}

/// Whether this executable is an official build (`Signature::Official`).
#[must_use]
pub fn official() -> bool {
    check() == Origin::Official
}

/// The features reserved for official builds (Bluetooth and Windows Hello for Android). Debug
/// builds (development only; the C++ `_DEBUG`) have them unsigned.
#[must_use]
pub fn official_features() -> bool {
    cfg!(debug_assertions) || official()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    fn chain(length: usize, leaf: &str, root: &str, key: &str) -> SignerChain {
        SignerChain {
            length,
            leaf_name: leaf.into(),
            root_name: root.into(),
            root_key_sha256: key.into(),
        }
    }

    #[test]
    fn publisher_policy() {
        let good = chain(3, PUBLISHER, "Certum Trusted Network CA 2", ROOT_KEYS[0]);
        assert!(is_publisher(&good));
        assert!(is_publisher(&chain(
            3,
            PUBLISHER,
            "Certum Trusted Network CA",
            ROOT_KEYS[1]
        )));
        // Either root key under either name (the C++ checks name prefix and key separately).
        assert!(is_publisher(&chain(
            2,
            PUBLISHER,
            "Certum Trusted Network CA",
            ROOT_KEYS[0]
        )));
        assert!(!is_publisher(&chain(
            1,
            PUBLISHER,
            "Certum Trusted Network CA 2",
            ROOT_KEYS[0]
        )));
        assert!(!is_publisher(&chain(
            3,
            "Open Source Developer Marek Wesolowski",
            "Certum Trusted Network CA 2",
            ROOT_KEYS[0]
        )));
        assert!(!is_publisher(&chain(
            3,
            PUBLISHER,
            "Certum Trusted Network CA 2",
            &"0".repeat(64)
        )));
        assert!(!is_publisher(&chain(
            3,
            PUBLISHER,
            "Look-alike Certum Trusted Network CA",
            ROOT_KEYS[0]
        )));
        assert!(!is_publisher(&chain(3, PUBLISHER, "Certum Trusted Network CA 2", "")));
    }

    #[test]
    fn status_policy() {
        assert_eq!(origin_of_status(0), None);
        assert_eq!(origin_of_status(TRUST_E_NOSIGNATURE), Some(Origin::Unsigned));
        assert_eq!(origin_of_status(TRUST_E_SUBJECT_FORM_UNKNOWN), Some(Origin::Unsigned));
        assert_eq!(origin_of_status(TRUST_E_PROVIDER_UNKNOWN), Some(Origin::Unsigned));
        assert_eq!(origin_of_status(0x8009_6010_u32 as i32), Some(Origin::Invalid)); // TRUST_E_BAD_DIGEST
        let ok = |chain| Verification { status: 0, chain };
        assert_eq!(decide(&ok(None)), Origin::OtherSigner);
        assert_eq!(
            decide(&ok(Some(chain(3, "Microsoft Windows", "Microsoft Root", "x")))),
            Origin::OtherSigner
        );
        assert_eq!(
            decide(&ok(Some(chain(
                3,
                PUBLISHER,
                "Certum Trusted Network CA 2",
                ROOT_KEYS[0]
            )))),
            Origin::Official
        );
    }

    /// The test certificate's chain, as Windows reports it without trusting the root.
    #[test]
    fn test_certificate_counts_only_in_test_builds() {
        let key = "7d1cd97d27cef6aafda4f42cf01b0128b2dfe971231d36c2f7d9e5ffdc8f883d";
        let root = "WSA Rust Test Root CA (OpenSSL)";
        let leaf = "WSA Rust Test Signing (OpenSSL)";
        let official = |status, length, leaf, key| {
            decide(&Verification {
                status,
                chain: Some(chain(length, leaf, root, key)),
            }) == Origin::Official
        };
        assert_eq!(official(CERT_E_UNTRUSTEDROOT, 2, leaf, key), TEST_BUILD);
        assert_eq!(official(0, 2, leaf, key), TEST_BUILD);
        // Never: another root or leaf, a lone certificate, a modified file, the publisher's chain
        // under a root Windows does not trust.
        assert!(!official(CERT_E_UNTRUSTEDROOT, 2, leaf, ROOT_KEYS[0]));
        assert!(!official(CERT_E_UNTRUSTEDROOT, 2, "Other", key));
        assert!(!official(CERT_E_UNTRUSTEDROOT, 1, leaf, key));
        assert!(!official(0x8009_6010_u32 as i32, 2, leaf, key)); // TRUST_E_BAD_DIGEST
        assert!(!official(CERT_E_UNTRUSTEDROOT, 3, PUBLISHER, ROOT_KEYS[0]));
    }

    /// A Microsoft-signed catalog of this Windows (embedded PKCS#7 signature): the smallest one
    /// whose signature verifies with a Microsoft leaf. Not simply the smallest file: modified
    /// Windows builds (e.g. ReviOS) add their own catalogs to CatRoot, signed by an untrusted root.
    pub(crate) fn system_catalog() -> PathBuf {
        let folder = Path::new(r"C:\Windows\System32\CatRoot\{F750E6C3-38EE-11D1-85E5-00C04FC295EE}");
        let mut catalogs: Vec<(u64, PathBuf)> = std::fs::read_dir(folder)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("cat")))
            .map(|p| (std::fs::metadata(&p).map(|m| m.len()).unwrap_or(u64::MAX), p))
            .collect();
        catalogs.sort();
        catalogs
            .into_iter()
            .map(|(_, p)| p)
            .find(|p| {
                let v = verify_file(p, None);
                v.status == 0 && v.chain.as_ref().is_some_and(|c| c.leaf_name.contains("Microsoft"))
            })
            .expect("no Microsoft-signed catalog in CatRoot")
    }

    /// Whether a PE file carries an embedded Authenticode signature (a non-empty certificate
    /// table, data directory 4).
    fn has_embedded_signature(path: &Path) -> bool {
        let b = std::fs::read(path).unwrap();
        let pe = u32::from_le_bytes(b[0x3C..0x40].try_into().unwrap()) as usize;
        let magic = u16::from_le_bytes(b[pe + 24..pe + 26].try_into().unwrap());
        let dirs = pe + 24 + if magic == 0x20B { 112 } else { 96 };
        let size_at = dirs + 4 * 8 + 4;
        u32::from_le_bytes(b[size_at..size_at + 4].try_into().unwrap()) != 0
    }

    #[test]
    fn microsoft_catalog_is_another_signer() {
        let path = system_catalog();
        let verification = verify_file(&path, None);
        assert_eq!(verification.status, 0, "{}", path.display());
        let chain = verification.chain.clone().unwrap();
        assert!(chain.leaf_name.contains("Microsoft"), "{chain:?}");
        assert!(chain.root_name.contains("Microsoft"), "{chain:?}");
        assert_eq!(chain.root_key_sha256.len(), 64);
        assert_eq!(decide(&verification), Origin::OtherSigner);
        // The same through an open handle.
        let file = File::open(&path).unwrap();
        assert_eq!(check_file(&path, Some(&file)), Origin::OtherSigner);
    }

    #[test]
    fn catalog_signed_system_file_reads_as_unsigned() {
        // A system file signed through a catalog only: CheckFile does not search catalogs, so it
        // reads as unsigned. Which files carry an embedded signature changes between Windows
        // builds (kernel32.dll has one on current Windows 11), so take the first candidate
        // without one.
        let Some(file) = [r"C:\Windows\System32\cmd.exe", r"C:\Windows\System32\notepad.exe"]
            .into_iter()
            .map(Path::new)
            .find(|p| p.exists() && !has_embedded_signature(p))
        else {
            eprintln!("skipped: no catalog-only system file found");
            return;
        };
        assert_eq!(check_file(file, None), Origin::Unsigned, "{}", file.display());
    }

    #[test]
    fn fresh_file_is_unsigned() {
        let path = std::env::temp_dir().join(format!("wsa-win-unsigned-{}.exe", std::process::id()));
        std::fs::write(&path, b"MZ not really a program").unwrap();
        let origin = check_file(&path, None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(origin, Origin::Unsigned);
        let text = std::env::temp_dir().join(format!("wsa-win-unsigned-{}.txt", std::process::id()));
        std::fs::write(&text, b"hello").unwrap();
        let origin = check_file(&text, None);
        std::fs::remove_file(&text).unwrap();
        assert_eq!(origin, Origin::Unsigned);
    }

    #[test]
    fn this_test_binary_is_not_official() {
        assert_ne!(check(), Origin::Official);
        assert!(!official());
        assert!(official_features()); // a debug build
    }
}
