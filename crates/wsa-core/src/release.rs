// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Official releases: the parts of `legacy/src/core/Release.{h,cpp}` that combine the manifest
//! (`wsa-manifest`) with the catalog check and digest cache of `wsa_win::release`: [`record`],
//! [`installed`], [`verify_installed`]; and `LoadManifest` of `legacy/src/core/Manifest.cpp`
//! ([`load_manifest`]).
//!
//! A release is official when a catalog signed by the publisher (`manifest.cat`, next to
//! `manifest.json`) lists the SHA-256 of its manifest. The manifest lists the SHA-256 of every
//! Android disk and boot file as installed, so the signature also vouches for the images.
use crate::text::{Message, Result, msg, path_arg};
use std::path::Path;
use wsa_hyperv::StopToken;
use wsa_lang::ids::IDS_CANNOT_CREATE_FILE;
use wsa_manifest::{CATALOG_ASSET, FileDigest, INSTALLED_CATALOG, INSTALLED_MANIFEST, MAX_MANIFEST_BYTES, Manifest};
pub use wsa_win::release::{
    DigestCache, ReleaseState, forget_digests, host_verdict, remember, set_host_verdict, vouches, vouches_file,
};

/// Writes `bytes` to `<path>.new` and moves it over `path` (Release.cpp `WriteAll`).
fn write_all(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".new");
    let temp = std::path::PathBuf::from(temp);
    std::fs::write(&temp, bytes).map_err(|_| msg!(IDS_CANNOT_CREATE_FILE, path_arg(&temp)))?;
    crate::sys::move_file(&temp, Some(path), crate::sys::MOVEFILE_REPLACE_EXISTING)
        .map_err(|code| Message::error(msg!(IDS_CANNOT_CREATE_FILE, path_arg(path)), code))
}

/// Keeps the installed release's manifest and catalog in the install folder (`release.json`,
/// `release.cat`); removes them when the release is not official (`Release::Record`).
pub fn record(folder: &Path, manifest: &Manifest) -> Result<()> {
    if !manifest.official {
        let _ = std::fs::remove_file(folder.join(INSTALLED_MANIFEST));
        let _ = std::fs::remove_file(folder.join(INSTALLED_CATALOG));
        return Ok(());
    }
    write_all(&folder.join(INSTALLED_MANIFEST), &manifest.raw)?;
    write_all(
        &folder.join(INSTALLED_CATALOG),
        manifest.catalog.as_deref().unwrap_or_default(),
    )
}

/// The manifest in `folder` when its catalog vouches for it (`vouched`: the catalog check), parsed
/// with its source set to the file's path.
fn vouched_manifest(folder: &Path, vouched: &dyn Fn(&Path, &[u8]) -> bool) -> Option<Option<Manifest>> {
    let path = folder.join(INSTALLED_MANIFEST);
    let raw = std::fs::read(&path).unwrap_or_default();
    if raw.is_empty() || !vouched(&folder.join(INSTALLED_CATALOG), &raw) {
        return None;
    }
    let options = wsa_manifest::ParseOptions {
        source_url: path.display().to_string(),
        ..Default::default()
    };
    Some(wsa_manifest::parse_with(&raw, &options).ok().map(|mut m| {
        // As ParseManifest left it: `official` stays false, the bytes are kept.
        m.raw = raw;
        m
    }))
}

/// The installed release's manifest when its catalog vouches for it (`Release::Installed`).
#[must_use]
pub fn installed(folder: &Path) -> Option<Manifest> {
    if folder.as_os_str().is_empty() {
        return None;
    }
    vouched_manifest(folder, &|cat, raw| vouches_file(cat, raw)).flatten()
}

/// Whether `folder` holds an official release, unchanged (`Release::VerifyInstalled`), with the
/// machine digest cache. `canceled` is polled between blocks.
#[must_use]
pub fn verify_installed(folder: &Path, canceled: &dyn Fn() -> bool) -> ReleaseState {
    verify_installed_with(
        folder,
        canceled,
        &|cat, raw| vouches_file(cat, raw),
        &DigestCache::machine(),
    )
}

/// [`verify_installed`] with the catalog check and the digest cache given (tests).
pub fn verify_installed_with(
    folder: &Path,
    canceled: &dyn Fn() -> bool,
    vouched: &dyn Fn(&Path, &[u8]) -> bool,
    cache: &DigestCache,
) -> ReleaseState {
    if folder.as_os_str().is_empty() || !folder.is_dir() {
        return ReleaseState::Missing;
    }
    let Some(Some(manifest)) = vouched_manifest(folder, vouched) else {
        return ReleaseState::Unsigned;
    };
    let state = wsa_manifest::verify_components(
        &manifest,
        |target| folder.join(target).exists(),
        |target| match cache.file_digest(&folder.join(target), canceled) {
            _ if canceled() => FileDigest::Canceled,
            Some(digest) => FileDigest::Digest(digest),
            None if canceled() => FileDigest::Canceled,
            None => FileDigest::Unreadable,
        },
    );
    match state {
        wsa_manifest::ReleaseState::Unknown => ReleaseState::Unknown,
        wsa_manifest::ReleaseState::Official => ReleaseState::Official,
        wsa_manifest::ReleaseState::Checking => ReleaseState::Checking,
        wsa_manifest::ReleaseState::Unsigned => ReleaseState::Unsigned,
        wsa_manifest::ReleaseState::Modified => ReleaseState::Modified,
        wsa_manifest::ReleaseState::Missing => ReleaseState::Missing,
    }
}

/// Loads and parses a release manifest from `url`, then its catalog next to it (`LoadManifest`):
/// absent or unreachable, the release is unofficial, not a failure. `connect_ms` / `io_ms`: how
/// long a server may take (the background check waits less).
pub fn load_manifest(url: &str, stop: &StopToken, connect_ms: u32, io_ms: u32) -> Result<Manifest> {
    let body = wsa_net::fetch_text(url, MAX_MANIFEST_BYTES, stop, connect_ms, io_ms)?;
    let options = wsa_manifest::ParseOptions {
        source_url: url.to_owned(),
        ..Default::default()
    };
    let mut manifest = wsa_manifest::parse_with(&body, &options).map_err(|e| Message::Plain(e.to_string()))?;
    manifest.raw = body;
    let catalog_url = wsa_manifest::resolve_url(url, CATALOG_ASSET);
    if let Ok(catalog) = wsa_net::fetch_text(&catalog_url, MAX_MANIFEST_BYTES, stop, connect_ms, io_ms) {
        manifest.official = vouches(&catalog, &manifest.raw);
        manifest.catalog = Some(catalog);
    }
    Ok(manifest)
}

/// [`load_manifest`] with the usual time-outs (10 s to connect, 20 s per read).
pub fn load_manifest_default(url: &str, stop: &StopToken) -> Result<Manifest> {
    load_manifest(url, stop, wsa_net::FETCH_CONNECT_MS, wsa_net::FETCH_IO_MS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unpack::tests::scratch;
    use wsa_win::handle::RegRoot;

    fn sha_hex(data: &[u8]) -> String {
        wsa_win::sha256::digest_hex(data).unwrap()
    }

    fn manifest_text(disk_sha: &str) -> String {
        format!(
            r#"{{"format": 1, "version": "15.0.1", "arch": "{arch}", "components": [
              {{"id": "system", "kind": "disk", "target": "system.vhdx", "url": "system.vhdx.zst",
                "packedSize": 1, "packedSha256": "{z}", "size": 4, "sha256": "{disk_sha}"}},
              {{"id": "windows", "kind": "archive", "target": ".", "url": "w.zst",
                "packedSize": 1, "packedSha256": "{z}"}}]}}"#,
            arch = wsa_manifest::HOST_ARCH,
            z = "0".repeat(64)
        )
    }

    fn cache(tag: &str) -> (DigestCache, String) {
        let base = format!(r"Software\KVC\WSA-Core-Test-{tag}-{}", std::process::id());
        (DigestCache::new(RegRoot::CurrentUser, &base), base)
    }

    #[test]
    fn verify_states() {
        let dir = scratch("verify");
        let (cache, base) = cache("verify");
        let yes = |_: &Path, _: &[u8]| true;
        let no = |_: &Path, _: &[u8]| false;
        assert_eq!(
            verify_installed_with(&dir.join("missing"), &|| false, &yes, &cache),
            ReleaseState::Missing
        );
        assert_eq!(
            verify_installed_with(&dir, &|| false, &yes, &cache),
            ReleaseState::Unsigned
        );
        std::fs::write(dir.join(INSTALLED_MANIFEST), manifest_text(&sha_hex(b"disk"))).unwrap();
        assert_eq!(
            verify_installed_with(&dir, &|| false, &no, &cache),
            ReleaseState::Unsigned
        );
        assert_eq!(
            verify_installed_with(&dir, &|| false, &yes, &cache),
            ReleaseState::Modified
        );
        std::fs::write(dir.join("system.vhdx"), b"disk").unwrap();
        assert_eq!(
            verify_installed_with(&dir, &|| false, &yes, &cache),
            ReleaseState::Official
        );
        assert_eq!(
            verify_installed_with(&dir, &|| true, &yes, &cache),
            ReleaseState::Unknown
        );
        std::fs::write(dir.join("system.vhdx"), b"DISK").unwrap();
        assert_eq!(
            verify_installed_with(&dir, &|| false, &yes, &cache),
            ReleaseState::Modified
        );
        cache.forget();
        let _ = crate::reg::delete_tree(RegRoot::CurrentUser, &base);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_writes_or_removes() {
        let dir = scratch("record");
        let mut manifest = wsa_manifest::parse(manifest_text(&"1".repeat(64)).as_bytes()).unwrap();
        manifest.raw = b"raw".to_vec();
        manifest.catalog = Some(b"cat".to_vec());
        manifest.official = true;
        record(&dir, &manifest).unwrap();
        assert_eq!(std::fs::read(dir.join(INSTALLED_MANIFEST)).unwrap(), b"raw");
        assert_eq!(std::fs::read(dir.join(INSTALLED_CATALOG)).unwrap(), b"cat");
        manifest.official = false;
        record(&dir, &manifest).unwrap();
        assert!(!dir.join(INSTALLED_MANIFEST).exists());
        assert!(!dir.join(INSTALLED_CATALOG).exists());
        // An unsigned catalog never vouches.
        assert!(installed(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
