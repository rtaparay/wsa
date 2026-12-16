// WSA-Next © 2026 Marek Wesołowski - wesmar
//! An APK that a root mode hands to Android: Magisk or KernelSU-Next's manager (port of
//! `legacy/src/core/ApkStore.{h,cpp}`, here because [`crate::magisk`] and [`crate::kernelsu`] need
//! it and this crate cannot depend on the bridges). The app does not ship them: it downloads one
//! from its publisher's GitHub release, checks it against the SHA-256 GitHub lists, and keeps it
//! in a folder of the host folder (`%ProgramFiles%\WSA`, administrators only) with
//! `"<version> <sha256>"` beside it. The elevated host checks the file's SHA-256 again before it
//! hands it to Android.
use crate::text::{Message, Result, msg, path_arg};
use std::path::PathBuf;
use wsa_hyperv::StopToken;
use wsa_lang::ids::IDS_CTX_WRITE;

/// Where an APK comes from: its publisher's GitHub release (`ApkStore::Source`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApkSource {
    /// "v31.1".
    pub version: String,
    pub url: String,
    pub size: u64,
    /// Lower-case hex, as GitHub lists it.
    pub sha256: String,
}

/// The APK kept in a store (`ApkStore::Stored`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredApk {
    pub apk: PathBuf,
    pub version: String,
    pub sha256: String,
}

/// What a store is called: its folder in the host's folder and its two files (`ApkStore::Store`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreName {
    /// "Magisk".
    pub folder: &'static str,
    /// "Magisk.apk".
    pub apk: &'static str,
    /// "Magisk.txt": "<version> <sha256>".
    pub info: &'static str,
}

/// 64 hex digits (`IsHex64`, either case).
#[must_use]
pub fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The store's folder in the host folder.
#[must_use]
pub fn folder(store: &StoreName) -> PathBuf {
    crate::paths::host_folder().join(store.folder)
}

/// `"<version> <sha256>"` (read as `wifstream >> version >> sha256`); `None` unless the digest is
/// 64 hex digits.
#[must_use]
pub fn parse_info(text: &str) -> Option<(String, String)> {
    let mut words = text.split_whitespace();
    let version = words.next()?.to_owned();
    let sha256 = words.next()?.to_owned();
    is_hex64(&sha256).then_some((version, sha256))
}

/// The APK kept in the store, if its file still has the SHA-256 recorded with it (`Verified`).
#[must_use]
pub fn verified(store: &StoreName) -> Option<StoredApk> {
    verified_in(&folder(store), store)
}

pub(crate) fn verified_in(folder: &std::path::Path, store: &StoreName) -> Option<StoredApk> {
    let text = std::fs::read(folder.join(store.info)).ok()?;
    let (version, sha256) = parse_info(&String::from_utf8_lossy(&text))?;
    let apk = folder.join(store.apk);
    let actual = wsa_net::hash_file(&apk, &mut |_, _| {}, &StopToken::never()).ok()?;
    (actual == sha256).then_some(StoredApk { apk, version, sha256 })
}

/// Downloads `source` and checks it, then keeps it as the store's APK; nothing to do when the store
/// holds that very file already (`Download`). Three attempts, as the C++.
pub fn download(
    store: &StoreName,
    source: &ApkSource,
    progress: &mut dyn FnMut(u64, u64),
    log: &mut dyn FnMut(Message),
    stop: &StopToken,
) -> Result<()> {
    download_in(&folder(store), store, source, progress, log, stop)
}

pub(crate) fn download_in(
    folder: &std::path::Path,
    store: &StoreName,
    source: &ApkSource,
    progress: &mut dyn FnMut(u64, u64),
    log: &mut dyn FnMut(Message),
    stop: &StopToken,
) -> Result<()> {
    if verified_in(folder, store).is_some_and(|s| s.sha256 == source.sha256) {
        return Ok(()); // already here, unchanged
    }
    let _ = std::fs::create_dir_all(folder);
    let part = folder.join(format!("{}.part", store.apk));
    wsa_net::download(
        &source.url,
        &part,
        source.size,
        &source.sha256,
        3,
        progress,
        &mut |event| log(Message::from(event)),
        stop,
    )?;
    let apk = folder.join(store.apk);
    std::fs::rename(&part, &apk).map_err(|e| {
        Message::error(
            msg!(IDS_CTX_WRITE, path_arg(&apk)),
            e.raw_os_error().unwrap_or(0) as u32,
        )
    })?;
    let _ = std::fs::write(folder.join(store.info), format!("{} {}", source.version, source.sha256));
    Ok(())
}

/// One asset of a GitHub release (`assets[]`): name, download URL, size, `digest` "sha256:<hex>"
/// lowered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// The first asset of a GitHub release JSON whose name `wanted` accepts, with the release's
/// `tag_name`; `Err(())` when the text is no JSON object.
pub(crate) fn release_asset(
    json: &[u8],
    wanted: impl Fn(&str) -> bool,
) -> std::result::Result<(String, Option<Asset>), ()> {
    let root = wsa_manifest::json::parse(json).map_err(|_| ())?;
    if !root.is_object() {
        return Err(());
    }
    let tag = root.string_or("tag_name", "");
    let asset = root.get("assets").items().iter().find_map(|asset| {
        let name = asset.string_or("name", "");
        if !wanted(&name) {
            return None;
        }
        let digest = asset.string_or("digest", "");
        Some(Asset {
            url: asset.string_or("browser_download_url", ""),
            size: asset.get("size").uint().unwrap_or(0),
            sha256: digest.strip_prefix("sha256:").unwrap_or("").to_lowercase(),
            name,
        })
    });
    Ok((tag, asset))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STORE: StoreName = StoreName {
        folder: "Test",
        apk: "Test.apk",
        info: "Test.txt",
    };

    #[test]
    fn info_lines() {
        let sha = "a".repeat(64);
        assert_eq!(parse_info(&format!("v1 {sha}")), Some(("v1".into(), sha.clone())));
        assert_eq!(parse_info(&format!("  v1\n{sha}  ")), Some(("v1".into(), sha.clone())));
        assert_eq!(parse_info("v1 abc"), None);
        assert_eq!(parse_info(""), None);
        assert!(is_hex64(&"F".repeat(64)) && !is_hex64(&"g".repeat(64)));
    }

    #[test]
    fn verified_checks_the_file_digest() {
        let dir = crate::unpack::tests::scratch("apkstore");
        std::fs::write(dir.join(STORE.apk), b"apk").unwrap();
        let sha = wsa_win::sha256::digest_hex(b"apk").unwrap();
        std::fs::write(dir.join(STORE.info), format!("v2 {sha}")).unwrap();
        let stored = verified_in(&dir, &STORE).unwrap();
        assert_eq!(stored.version, "v2");
        assert_eq!(stored.apk, dir.join(STORE.apk));
        std::fs::write(dir.join(STORE.apk), b"changed").unwrap();
        assert!(verified_in(&dir, &STORE).is_none());
        // Already there, unchanged: no download at all.
        std::fs::write(dir.join(STORE.apk), b"apk").unwrap();
        let source = ApkSource {
            version: "v2".into(),
            url: "https://invalid.invalid/x.apk".into(),
            size: 3,
            sha256: sha,
        };
        download_in(&dir, &STORE, &source, &mut |_, _| {}, &mut |_| {}, &StopToken::never()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn github_assets() {
        let json = br#"{"tag_name": "v31.1", "assets": [
            {"name": "Magisk-v31.1-debug.apk", "browser_download_url": "https://x/d", "size": 5, "digest": "sha256:AA"},
            {"name": "Magisk-v31.1.apk", "browser_download_url": "https://x/r", "size": 7, "digest": "sha256:ABCD"}]}"#;
        let (tag, asset) = release_asset(json, |n| n == "Magisk-v31.1.apk").unwrap();
        assert_eq!(tag, "v31.1");
        let asset = asset.unwrap();
        assert_eq!(
            (asset.url.as_str(), asset.size, asset.sha256.as_str()),
            ("https://x/r", 7, "abcd")
        );
        assert_eq!(release_asset(b"[1]", |_| true), Err(()));
        assert_eq!(release_asset(b"{}", |_| true), Ok((String::new(), None)));
    }
}
