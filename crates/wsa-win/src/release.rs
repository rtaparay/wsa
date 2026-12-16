// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Windows side of official releases (`legacy/src/core/Release.{h,cpp}`): the catalog check
//! (`Vouches`, `VouchesFile`), the digest cache of installed files (`FileDigest`, `Remember`,
//! `ForgetDigests`, with the file identity `IdentityOf`) and the host's verdict for the GUI
//! (`HostVerdict`, `SetHostVerdict`).
//!
//! A release is official when a catalog signed by WSA-Next's publisher (`manifest.cat`, next to
//! `manifest.json`) lists the SHA-256 of its manifest. `Record`, `Installed` and `VerifyInstalled`
//! combine these with the manifest parser (`wsa-manifest`) and stay for `wsa-core`.
#![allow(unsafe_code)]

use crate::handle::{HandleTraits, RegRoot, ScopeExit, Unique};
use crate::settings::{REG_KEY, Store};
use crate::sha256::{Sha256, hex};
use crate::signature::{self, Origin};
use crate::wide::{from_wide_z, path_to_wide_z};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Cryptography::Catalog::{
    CRYPTCAT_OPEN_EXISTING, CRYPTCAT_VERSION_2, CRYPTCATMEMBER, CryptCATClose, CryptCATEnumerateMember,
    CryptCATGetMemberInfo, CryptCATOpen,
};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TEMPORARY, FILE_BASIC_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAG_SEQUENTIAL_SCAN, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_STANDARD_INFO, FileBasicInfo, FileIdInfo, FileStandardInfo, GetFileInformationByHandleEx,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_READ_FILE_USN_DATA, USN_RECORD_COMMON_HEADER, USN_RECORD_V2, USN_RECORD_V3,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};

/// `kCatalogAsset`: next to manifest.json.
pub const CATALOG_ASSET: &str = "manifest.cat";
/// `kInstalledManifest`: in the install folder.
pub const INSTALLED_MANIFEST: &str = "release.json";
/// `kInstalledCatalog`: in the install folder.
pub const INSTALLED_CATALOG: &str = "release.cat";
/// The OID of SHA-256 (`kSha256Oid`), the only digest a member may use.
pub const SHA256_OID: &str = "2.16.840.1.101.3.4.2.1";
/// The largest catalog `vouches` accepts (16 MiB).
pub const MAX_CATALOG: usize = 16 << 20;
/// The value under the settings key with the host's verdict (`kVerdictValue`).
pub const VERDICT_VALUE: &str = "ReleaseState";

// --- Catalog -----------------------------------------------------------------------------------

/// `CryptCATClose` for catalog handles.
#[derive(Debug)]
enum CatalogTraits {}

impl HandleTraits for CatalogTraits {
    type Raw = HANDLE;
    const INVALID: HANDLE = INVALID_HANDLE_VALUE;
    unsafe fn close(raw: HANDLE) {
        // SAFETY: a catalog opened by CryptCATOpen (trait contract).
        unsafe { CryptCATClose(raw) };
    }
}

/// A catalog member: its tag (upper-case hex of its digest, for hash-tagged members) and its
/// indirect data's digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogMember {
    /// The reference tag.
    pub tag: String,
    /// The digest algorithm's OID, when the member has indirect data.
    pub digest_oid: Option<String>,
    /// The digest bytes (empty without indirect data).
    pub digest: Vec<u8>,
}

/// Whether a member's indirect data holds `digest_hex` as a SHA-256 (Release.cpp: the OID must be
/// SHA-256 and the digest's lowercase hex equal the manifest's).
#[must_use]
pub fn member_vouches(member: &CatalogMember, digest_hex: &str) -> bool {
    member.digest_oid.as_deref() == Some(SHA256_OID) && hex(&member.digest) == digest_hex
}

fn open_catalog(path: &Path) -> Option<Unique<CatalogTraits>> {
    let mut wide = path_to_wide_z(path);
    // SAFETY: a NUL-terminated path; no CSP (0), default encoding (0).
    let raw = unsafe { CryptCATOpen(wide.as_mut_ptr(), CRYPTCAT_OPEN_EXISTING, 0, CRYPTCAT_VERSION_2, 0) };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        return None;
    }
    // SAFETY: CryptCATOpen succeeded: we own the catalog handle.
    Some(unsafe { Unique::from_raw(raw) })
}

/// Copies a member out of the catalog.
///
/// # Safety
/// `member` points to a member of a catalog that is still open.
unsafe fn read_member(member: *const CRYPTCATMEMBER) -> CatalogMember {
    // SAFETY: a live member (caller).
    let member = unsafe { &*member };
    let tag = if member.pwszReferenceTag.is_null() {
        String::new()
    } else {
        // SAFETY: a NUL-terminated string owned by the catalog.
        let len = unsafe { (0..).take_while(|&i| *member.pwszReferenceTag.add(i) != 0).count() };
        // SAFETY: `len` units before the NUL.
        from_wide_z(unsafe { std::slice::from_raw_parts(member.pwszReferenceTag, len) })
    };
    let mut out = CatalogMember {
        tag,
        digest_oid: None,
        digest: Vec::new(),
    };
    if !member.pIndirectData.is_null() {
        // SAFETY: the member's indirect data, owned by the catalog.
        let data = unsafe { &*member.pIndirectData };
        let oid = data.DigestAlgorithm.pszObjId;
        if !oid.is_null() {
            // SAFETY: a NUL-terminated ANSI OID string.
            out.digest_oid = Some(
                unsafe { std::ffi::CStr::from_ptr(oid.cast()) }
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        if !data.Digest.pbData.is_null() {
            // SAFETY: `cbData` bytes at `pbData`.
            out.digest =
                unsafe { std::slice::from_raw_parts(data.Digest.pbData, data.Digest.cbData as usize) }.to_vec();
        }
    }
    out
}

/// The member of the catalog at `path` tagged `tag` (`CryptCATGetMemberInfo`), if any.
#[must_use]
pub fn catalog_member(path: &Path, tag: &str) -> Option<CatalogMember> {
    let catalog = open_catalog(path)?;
    let wide = crate::wide::to_wide_z(tag);
    // SAFETY: an open catalog and a NUL-terminated tag.
    let member = unsafe { CryptCATGetMemberInfo(catalog.get(), wide.as_ptr()) };
    // SAFETY: a member of `catalog`, which stays open until the end of this function.
    (!member.is_null()).then(|| unsafe { read_member(member) })
}

/// Every member of the catalog at `path`; `None` when it cannot be opened as a catalog.
#[must_use]
pub fn catalog_members(path: &Path) -> Option<Vec<CatalogMember>> {
    let catalog = open_catalog(path)?;
    let mut members = Vec::new();
    let mut previous: *mut CRYPTCATMEMBER = std::ptr::null_mut();
    loop {
        // SAFETY: an open catalog; `previous` is null or the member this loop got last.
        previous = unsafe { CryptCATEnumerateMember(catalog.get(), previous) };
        if previous.is_null() {
            break;
        }
        // SAFETY: a member of the open catalog.
        members.push(unsafe { read_member(previous) });
    }
    Some(members)
}

/// Whether the catalog file at `path` is signed by the publisher and lists the SHA-256 of
/// `manifest` (`VouchesFile`). The catalog stays open without write or delete sharing meanwhile,
/// so the signature check and the member lookup see the same bytes; a link is refused.
#[must_use]
pub fn vouches_file(path: &Path, manifest: &[u8]) -> bool {
    let Ok(locked) = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    else {
        return false;
    };
    match locked.metadata() {
        Ok(m) if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => {}
        _ => return false, // a link, not a catalog
    }
    if signature::check_file(path, Some(&locked)) != Origin::Official {
        return false;
    }
    vouches_member(path, manifest)
}

/// The member lookup of `vouches_file` without the signature check.
fn vouches_member(path: &Path, manifest: &[u8]) -> bool {
    let Ok(digest) = crate::sha256::digest_hex(manifest) else {
        return false;
    };
    catalog_member(path, &digest.to_ascii_uppercase()).is_some_and(|member| member_vouches(&member, &digest))
}

/// Whether `catalog` (a catalog file's bytes) is signed by the publisher and lists `manifest`
/// (`Vouches`). Windows recognizes a catalog by its extension, so the bytes go to a new file
/// `wsn-<random>.cat` in the temporary folder (created new: anything already there, a planted link
/// too, makes it fail), which is deleted afterwards.
#[must_use]
pub fn vouches(catalog: &[u8], manifest: &[u8]) -> bool {
    if catalog.is_empty() || manifest.is_empty() || catalog.len() > MAX_CATALOG {
        return false;
    }
    let mut random = [0u8; 16];
    // SAFETY: fills the 16 bytes of `random` from the system RNG (no algorithm handle needed).
    if unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            random.as_mut_ptr(),
            16,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    } < 0
    {
        return false;
    }
    let path = std::env::temp_dir().join(format!("wsn-{}.cat", hex(&random)));
    let written = {
        let Ok(mut out) = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .attributes(FILE_ATTRIBUTE_TEMPORARY)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
        else {
            return false;
        };
        out.write_all(catalog).is_ok()
    };
    let result = written && vouches_file(&path, manifest);
    let _ = std::fs::remove_file(&path);
    result
}

// --- File identity and the digest cache --------------------------------------------------------

/// What identifies a file's content without reading it (Release.cpp `Identity`). The change time
/// alone is not enough (whoever may write a file may set it back); the USN - the file's last
/// record in the NTFS change journal - moves with every change and nobody can set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileIdentity {
    /// Volume serial number.
    pub volume: u64,
    /// 128-bit file ID.
    pub id: [u8; 16],
    /// End of file.
    pub size: i64,
    /// Change time (FILETIME ticks).
    pub changed: i64,
    /// The file's USN.
    pub usn: i64,
}

/// Bytes of the cache value (`sizeof(Remembered)`: the identity, then 64 UTF-16 hex digits).
pub const REMEMBERED_SIZE: usize = 176;

/// The cache value of an identity and a 64-digit digest, laid out as the C++ `Remembered` struct
/// (x64 and ARM64: volume u64, id 16 bytes, size, changed, usn as i64, `wchar_t digest[64]`).
#[must_use]
pub fn encode_remembered(identity: &FileIdentity, digest: &str) -> Option<[u8; REMEMBERED_SIZE]> {
    let units: Vec<u16> = digest.encode_utf16().collect();
    if units.len() != 64 {
        return None;
    }
    let mut out = [0u8; REMEMBERED_SIZE];
    out[0..8].copy_from_slice(&identity.volume.to_le_bytes());
    out[8..24].copy_from_slice(&identity.id);
    out[24..32].copy_from_slice(&identity.size.to_le_bytes());
    out[32..40].copy_from_slice(&identity.changed.to_le_bytes());
    out[40..48].copy_from_slice(&identity.usn.to_le_bytes());
    for (i, unit) in units.iter().enumerate() {
        out[48 + 2 * i..50 + 2 * i].copy_from_slice(&unit.to_le_bytes());
    }
    Some(out)
}

/// The identity and digest of a cache value; `None` unless it has exactly [`REMEMBERED_SIZE`]
/// bytes.
#[must_use]
pub fn decode_remembered(bytes: &[u8]) -> Option<(FileIdentity, String)> {
    if bytes.len() != REMEMBERED_SIZE {
        return None;
    }
    let u64_at = |i: usize| u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap_or_default());
    let identity = FileIdentity {
        volume: u64_at(0),
        id: bytes[8..24].try_into().unwrap_or_default(),
        size: u64_at(24) as i64,
        changed: u64_at(32) as i64,
        usn: u64_at(40) as i64,
    };
    let units: Vec<u16> = bytes[48..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some((identity, String::from_utf16_lossy(&units)))
}

/// The USN of a `FSCTL_READ_FILE_USN_DATA` answer: a version 2 record (NTFS, 64-bit file
/// references) or version 3 (ReFS, 128-bit ones, `Usn` further on); anything else, or a short
/// answer, has none.
#[must_use]
pub fn usn_of_record(record: &[u8]) -> Option<i64> {
    if record.len() < size_of::<USN_RECORD_COMMON_HEADER>() {
        return None;
    }
    let major = u16::from_le_bytes([record[4], record[5]]);
    let at = |offset: usize| i64::from_le_bytes(record[offset..offset + 8].try_into().unwrap_or_default());
    match major {
        2 if record.len() >= size_of::<USN_RECORD_V2>() => Some(at(std::mem::offset_of!(USN_RECORD_V2, Usn))),
        3 if record.len() >= size_of::<USN_RECORD_V3>() => Some(at(std::mem::offset_of!(USN_RECORD_V3, Usn))),
        _ => None,
    }
}

fn info_by_handle<T: Default>(file: &File, class: i32) -> Option<T> {
    let mut info = T::default();
    // SAFETY: `info` is the structure `class` fills, of the size given; the handle is open.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            class,
            (&raw mut info).cast(),
            size_of::<T>() as u32,
        )
    };
    (ok != 0).then_some(info)
}

/// The identity of an open file (`IdentityOf`); `None` without a change journal (or USN 0).
#[must_use]
pub fn identity_of(file: &File) -> Option<FileIdentity> {
    let id: FILE_ID_INFO = info_by_handle(file, FileIdInfo)?;
    let basic: FILE_BASIC_INFO = info_by_handle(file, FileBasicInfo)?;
    let standard: FILE_STANDARD_INFO = info_by_handle(file, FileStandardInfo)?;
    #[repr(C, align(8))]
    struct Record([u8; 1024]);
    let mut record = Record([0; 1024]);
    let mut returned: u32 = 0;
    // SAFETY: no input; the output is the 1024-byte, 8-aligned buffer; synchronous (no OVERLAPPED).
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_READ_FILE_USN_DATA,
            std::ptr::null(),
            0,
            record.0.as_mut_ptr().cast(),
            1024,
            &raw mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    let usn = usn_of_record(&record.0[..(returned as usize).min(1024)])?;
    (usn != 0).then_some(FileIdentity {
        volume: id.VolumeSerialNumber,
        id: id.FileId.Identifier,
        size: standard.EndOfFile,
        changed: basic.ChangeTime,
        usn,
    })
}

/// `path.lexically_normal()` of MSVC's `std::filesystem` for the paths used here (drive or UNC
/// root, `\` and `/` separators): separators become one `\`, `.` goes, `name\..` goes, `..` right
/// under a root goes, a trailing separator stays unless the path ends in `..`, an empty result is
/// `.`.
#[must_use]
pub fn lexically_normal(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let is_sep = |c: char| c == '\\' || c == '/';
    // Root name: "C:" or "\\server".
    let bytes = path.as_bytes();
    let root_len = if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        2
    } else if bytes.len() > 2
        && is_sep(char::from(bytes[0]))
        && is_sep(char::from(bytes[1]))
        && !is_sep(char::from(bytes[2]))
    {
        path[2..].find(is_sep).map_or(path.len(), |i| i + 2)
    } else {
        0
    };
    let root_name = path[..root_len].replace('/', "\\");
    let rest = &path[root_len..];
    let has_root_dir = rest.starts_with(is_sep);
    let mut out: Vec<&str> = Vec::new();
    let mut trailing = rest.ends_with(is_sep);
    for name in rest.split(is_sep).filter(|n| !n.is_empty()) {
        trailing = false;
        match name {
            "." => trailing = true,
            ".." if out.last().is_some_and(|last| *last != "..") => {
                out.pop();
                trailing = true;
            }
            ".." if has_root_dir => trailing = true,
            _ => out.push(name),
        }
    }
    if rest.ends_with(is_sep) {
        trailing = true;
    }
    let mut result = root_name;
    if has_root_dir {
        result.push('\\');
    }
    result.push_str(&out.join("\\"));
    if trailing && !out.is_empty() && out.last() != Some(&"..") {
        result.push('\\');
    }
    if result.is_empty() {
        result.push('.');
    }
    result
}

/// The cache's value name of a file (`CacheName`): the normal path in lower case. Only ASCII
/// letters are lowered (`towlower` of the C locale).
#[must_use]
pub fn cache_name(path: &Path) -> String {
    lexically_normal(&path.to_string_lossy()).to_ascii_lowercase()
}

/// The digest cache: `<root>\<base>\Digests`, one REG_BINARY value per file. Machine-wide (HKLM,
/// only administrators may write it): with a user-writable install folder, a cache in HKCU would
/// let any process of the user vouch for a changed disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestCache {
    digests: Store,
    base: Store,
    parent: Option<Store>,
}

impl DigestCache {
    /// `HKLM\Software\KVC\WSA\Digests` (Release.cpp `kDigestsRoot` / `kDigestsKey`, which use
    /// `Software\KVC\WSA-Next`; the Rust app has its own key, see `settings::REG_KEY`).
    #[must_use]
    pub fn machine() -> Self {
        Self::new(RegRoot::LocalMachine, REG_KEY)
    }

    /// The cache under `root\base\Digests` (tests use a throwaway key). `forget` also removes
    /// `base` and its parent when they are empty.
    #[must_use]
    pub fn new(root: RegRoot, base: &str) -> Self {
        Self {
            digests: Store::new(root, &format!(r"{base}\Digests")),
            base: Store::new(root, base),
            parent: base.rsplit_once('\\').map(|(parent, _)| Store::new(root, parent)),
        }
    }

    /// The remembered digest of a file with this identity, if it is the same file as then.
    fn lookup(&self, name: &str, identity: &FileIdentity) -> Option<String> {
        let (remembered, digest) = decode_remembered(&self.digests.read_binary(name)?)?;
        (remembered == *identity).then_some(digest)
    }

    fn store(&self, name: &str, identity: &FileIdentity, digest: &str) {
        if let Some(value) = encode_remembered(identity, digest) {
            let _ = self.digests.write_binary(name, &value);
        }
    }

    /// The file's SHA-256 (lowercase hex): remembered when the file is the same, otherwise read
    /// (at background I/O priority, no write sharing meanwhile) and remembered (`FileDigest`).
    /// `None` when unreadable or canceled; `canceled` is polled before each 1 MiB block.
    #[must_use]
    pub fn file_digest(&self, path: &Path, canceled: &dyn Fn() -> bool) -> Option<String> {
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
            .open(path)
            .ok()?;
        let identity = identity_of(&file);
        let name = cache_name(path);
        if let Some(identity) = &identity
            && let Some(digest) = self.lookup(&name, identity)
        {
            return Some(digest);
        }
        let mut sha = Sha256::new().ok()?;
        {
            // SAFETY: the pseudo handle of the current thread; background mode ends with the guard.
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
            let _background = ScopeExit::new(|| {
                // SAFETY: ends the background mode begun above, on the same thread.
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_END) };
            });
            sha.update_from(&mut file, None, &mut |_, _| {}, canceled).ok()?;
        }
        let digest = sha.finish_hex().ok()?;
        if let Some(identity) = &identity {
            self.store(&name, identity, &digest);
        }
        Some(digest)
    }

    /// Remembers `digest` for the file at `path` as it is now (`Remember`), so that the host does
    /// not read it again. Only for a folder only administrators may change.
    pub fn remember(&self, path: &Path, digest: &str) {
        if digest.len() != 64 {
            return;
        }
        let Ok(file) = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(path)
        else {
            return;
        };
        if let Some(identity) = identity_of(&file) {
            self.store(&cache_name(path), &identity, digest);
        }
    }

    /// Removes the cache on a total removal (`ForgetDigests`), then the base key and its parent
    /// when empty (the parent is shared with other KVC tools). True when the cache was removed.
    pub fn forget(&self) -> bool {
        let removed = self.digests.remove_key();
        for key in std::iter::once(&self.base).chain(self.parent.as_ref()) {
            let wide = crate::wide::to_wide_z(key.path());
            // SAFETY: a NUL-terminated path; RegDeleteKeyW only deletes a key without subkeys.
            unsafe { windows_sys::Win32::System::Registry::RegDeleteKeyW(key.root().hkey(), wide.as_ptr()) };
        }
        removed
    }
}

/// `Release::Remember` with the machine cache.
pub fn remember(path: &Path, digest: &str) {
    DigestCache::machine().remember(path, digest);
}

/// `Release::ForgetDigests` with the machine cache.
pub fn forget_digests() -> bool {
    DigestCache::machine().forget()
}

// --- Verdict -----------------------------------------------------------------------------------

/// What the installed release is (`Release::State`, stored as a DWORD).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum ReleaseState {
    /// Not known yet.
    Unknown = 0,
    /// The publisher's release, unchanged.
    Official = 1,
    /// The host is reading the images (first start after installing).
    Checking = 2,
    /// Not an official release (or installed by something else).
    Unsigned = 3,
    /// An official release whose files were changed afterwards.
    Modified = 4,
    /// No WSA installed.
    Missing = 5,
}

impl ReleaseState {
    /// The state of a stored value. The C++ cast any DWORD to the enum; a value it does not name
    /// reads as `Unknown` here.
    #[must_use]
    pub fn from_u32(value: u32) -> Self {
        match value {
            1 => Self::Official,
            2 => Self::Checking,
            3 => Self::Unsigned,
            4 => Self::Modified,
            5 => Self::Missing,
            _ => Self::Unknown,
        }
    }
}

/// The host's latest verdict for the GUI (HKCU, written by the host) in `store`.
#[must_use]
pub fn host_verdict_in(store: &Store) -> ReleaseState {
    ReleaseState::from_u32(store.read_dword(VERDICT_VALUE, 0))
}

/// Writes the host's verdict into `store`.
pub fn set_host_verdict_in(store: &Store, state: ReleaseState) -> crate::Result<()> {
    store.write_dword(VERDICT_VALUE, state as u32)
}

/// `Release::HostVerdict` (the real settings key).
#[must_use]
pub fn host_verdict() -> ReleaseState {
    host_verdict_in(&Store::user())
}

/// `Release::SetHostVerdict` (the real settings key).
pub fn set_host_verdict(state: ReleaseState) -> crate::Result<()> {
    set_host_verdict_in(&Store::user(), state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::tests::TestKey;
    use crate::signature::tests::system_catalog;

    #[test]
    fn normal_paths() {
        assert_eq!(
            lexically_normal(r"C:\Program Files\WSA\system.vhdx"),
            r"C:\Program Files\WSA\system.vhdx"
        );
        assert_eq!(lexically_normal("C:/a//b/./c"), r"C:\a\b\c");
        assert_eq!(lexically_normal(r"C:\a\b\..\c"), r"C:\a\c");
        assert_eq!(lexically_normal(r"C:\a\b\"), r"C:\a\b\");
        assert_eq!(lexically_normal(r"C:\a\."), r"C:\a\");
        assert_eq!(lexically_normal(r"C:\a\b\.."), r"C:\a\");
        assert_eq!(lexically_normal(r"C:\.."), r"C:\");
        assert_eq!(lexically_normal(r"a\.."), ".");
        assert_eq!(lexically_normal(r"..\a"), r"..\a");
        assert_eq!(lexically_normal(r"a\..\..\b"), r"..\b");
        assert_eq!(lexically_normal(r"a\..\.."), "..");
        assert_eq!(lexically_normal(r"\\server\share\x\..\y"), r"\\server\share\y");
        assert_eq!(lexically_normal(""), "");
        assert_eq!(
            cache_name(Path::new(r"C:\Program Files\WSA\.\System.VHDX")),
            r"c:\program files\wsa\system.vhdx"
        );
    }

    #[test]
    fn remembered_layout() {
        let identity = FileIdentity {
            volume: 0x0102_0304_0506_0708,
            id: [9; 16],
            size: 1 << 40,
            changed: -2,
            usn: 77,
        };
        let digest = "ab".repeat(32);
        let bytes = encode_remembered(&identity, &digest).unwrap();
        assert_eq!(&bytes[..8], &[8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(&bytes[48..52], &[b'a', 0, b'b', 0]);
        assert_eq!(decode_remembered(&bytes), Some((identity, digest)));
        assert_eq!(decode_remembered(&bytes[1..]), None);
        assert_eq!(encode_remembered(&identity, "abc"), None);
    }

    #[test]
    fn usn_records() {
        assert_eq!(size_of::<USN_RECORD_V2>(), 64);
        assert_eq!(size_of::<USN_RECORD_V3>(), 80);
        let mut v2 = [0u8; 64];
        v2[4] = 2;
        v2[24..32].copy_from_slice(&1234i64.to_le_bytes());
        assert_eq!(usn_of_record(&v2), Some(1234));
        assert_eq!(usn_of_record(&v2[..60]), None);
        let mut v3 = [0u8; 80];
        v3[4] = 3;
        v3[40..48].copy_from_slice(&99i64.to_le_bytes());
        assert_eq!(usn_of_record(&v3), Some(99));
        let mut v4 = [0u8; 80];
        v4[4] = 4;
        assert_eq!(usn_of_record(&v4), None);
        assert_eq!(usn_of_record(&[0; 4]), None);
    }

    #[test]
    fn member_policy() {
        let digest = crate::sha256::digest_hex(b"{}").unwrap();
        let member = |oid: Option<&str>, bytes: Vec<u8>| CatalogMember {
            tag: digest.to_ascii_uppercase(),
            digest_oid: oid.map(str::to_owned),
            digest: bytes,
        };
        let right = crate::sha256::digest(b"{}").unwrap().to_vec();
        assert!(member_vouches(&member(Some(SHA256_OID), right.clone()), &digest));
        assert!(!member_vouches(&member(Some("1.3.14.3.2.26"), right.clone()), &digest)); // SHA-1
        assert!(!member_vouches(&member(None, right), &digest));
        assert!(!member_vouches(&member(Some(SHA256_OID), vec![0; 32]), &digest));
    }

    #[test]
    fn bad_catalogs_do_not_vouch() {
        assert!(!vouches(b"", b"{}"));
        assert!(!vouches(b"x", b""));
        assert!(!vouches(&vec![0u8; MAX_CATALOG + 1], b"{}"));
        assert!(!vouches(b"not a catalog at all", b"{}"));
        // A real catalog, but Microsoft's: not the publisher.
        let microsoft = std::fs::read(system_catalog()).unwrap();
        assert!(!vouches(&microsoft, b"{}"));
        assert!(!vouches_file(Path::new(r"C:\no\such\manifest.cat"), b"{}"));
    }

    #[test]
    fn catalog_members_are_found_by_tag() {
        let path = system_catalog();
        let members = catalog_members(&path).unwrap();
        let first = members
            .iter()
            .find(|m| !m.tag.is_empty() && !m.digest.is_empty())
            .unwrap();
        let found = catalog_member(&path, &first.tag).unwrap();
        assert_eq!(&found, first);
        assert!(catalog_member(&path, &"0".repeat(64)).is_none());
        // A member's own tag and digest pass the member check when they are SHA-256.
        if first.digest_oid.as_deref() == Some(SHA256_OID) && first.tag.eq_ignore_ascii_case(&hex(&first.digest)) {
            assert!(member_vouches(&found, &hex(&first.digest)));
        }
    }

    #[test]
    fn tampered_catalog_is_never_official() {
        // Change one byte of a member digest inside a signed catalog: the signature no longer
        // matches. WinVerifyTrust reports this as TRUST_E_NOSIGNATURE (0x800B0100), not as a bad
        // digest, so the C++ policy (ported as is) reads it as Unsigned. What matters is that the
        // catalog is refused: it is never Official, and a catalog that is not Official vouches
        // for nothing.
        let path = system_catalog();
        let digest = catalog_members(&path)
            .unwrap()
            .into_iter()
            .find(|m| m.digest.len() >= 20)
            .unwrap()
            .digest;
        let mut bytes = std::fs::read(&path).unwrap();
        let at = bytes
            .windows(digest.len())
            .position(|w| w == digest.as_slice())
            .unwrap();
        bytes[at] ^= 0xFF;
        let copy = std::env::temp_dir().join(format!("wsa-win-tampered-{}.cat", std::process::id()));
        std::fs::write(&copy, &bytes).unwrap();
        let verification = signature::verify_file(&copy, None);
        let origin = signature::check_file(&copy, None);
        std::fs::remove_file(&copy).unwrap();
        assert_ne!(verification.status, 0, "a tampered catalog must not verify");
        assert_ne!(origin, Origin::Official);
        assert!(matches!(origin, Origin::Unsigned | Origin::Invalid), "{origin:?}");
    }

    #[test]
    fn digest_cache_remembers_and_notices_changes() {
        let key = TestKey::new("digests");
        let cache = DigestCache::new(RegRoot::CurrentUser, &format!(r"{}\M", key.0.path()));
        let path = std::env::temp_dir().join(format!("wsa-win-digest-{}.bin", std::process::id()));
        std::fs::write(&path, b"first").unwrap();
        let _cleanup = ScopeExit::new(|| {
            let _ = std::fs::remove_file(&path);
        });
        let real = crate::sha256::digest_hex(b"first").unwrap();
        assert_eq!(cache.file_digest(&path, &|| false).as_deref(), Some(real.as_str()));
        assert_eq!(
            cache.file_digest(&path, &|| true),
            if identity_of(&File::open(&path).unwrap()).is_some() {
                Some(real.clone()) // remembered: not read again, so not canceled
            } else {
                None
            }
        );
        if identity_of(&File::open(&path).unwrap()).is_some() {
            // A remembered digest is believed while the file stays the same.
            let fake = "0".repeat(64);
            cache.remember(&path, &fake);
            assert_eq!(cache.file_digest(&path, &|| false), Some(fake));
            // Any change moves the USN: the file is read again.
            std::fs::write(&path, b"second").unwrap();
            let second = crate::sha256::digest_hex(b"second").unwrap();
            assert_eq!(cache.file_digest(&path, &|| false), Some(second));
        } else {
            println!("no change journal on the temporary folder's volume: cache not exercised");
        }
        cache.remember(&path, "short"); // ignored
        assert!(cache.forget());
        assert!(!cache.forget());
    }

    #[test]
    fn verdict_round_trip() {
        let key = TestKey::new("verdict");
        assert_eq!(host_verdict_in(&key.0), ReleaseState::Unknown);
        set_host_verdict_in(&key.0, ReleaseState::Modified).unwrap();
        assert_eq!(host_verdict_in(&key.0), ReleaseState::Modified);
        assert_eq!(key.0.read_dword(VERDICT_VALUE, 0), 4);
        assert_eq!(ReleaseState::from_u32(99), ReleaseState::Unknown);
    }

    #[test]
    #[ignore = "needs an official WSA-Next release (manifest.json + manifest.cat signed by the publisher)"]
    fn official_release_vouches() {
        let folder = std::env::var("WSA_NEXT_RELEASE_DIR").expect("set WSA_NEXT_RELEASE_DIR");
        let folder = Path::new(&folder);
        let manifest = std::fs::read(folder.join("manifest.json")).unwrap();
        let catalog = std::fs::read(folder.join(CATALOG_ASSET)).unwrap();
        assert!(vouches(&catalog, &manifest));
        assert!(!vouches(&catalog, b"{}"));
    }
}
