// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Magisk mode (port of `legacy/src/core/Magisk.{h,cpp}`): root for Android apps through the
//! official Magisk. The app downloads the newest release of topjohnwu/Magisk from GitHub
//! (`Magisk-v*.apk`), checks it against the SHA-256 GitHub lists, and keeps it in
//! `%ProgramFiles%\WSA\Magisk` ([`crate::apk_store`]).
use crate::apk_store::{self, ApkSource, StoreName, StoredApk};
use crate::text::{Message, Result, msg};
use std::path::PathBuf;
use wsa_hyperv::StopToken;
use wsa_lang::ids::IDS_MAGISK_NO_RELEASE;

const LATEST_RELEASE: &str = "https://api.github.com/repos/topjohnwu/Magisk/releases/latest";
const RELEASES: &str = "https://github.com/topjohnwu/Magisk/releases/download/";
const STORE: StoreName = StoreName {
    folder: "Magisk",
    apk: "Magisk.apk",
    info: "Magisk.txt",
};

/// The release this app was tested with, as GitHub lists it: for when the API refuses (#80).
pub const KNOWN_VERSION: &str = "v31.1";
pub const KNOWN_URL: &str = "https://github.com/topjohnwu/Magisk/releases/download/v31.1/Magisk-v31.1.apk";
pub const KNOWN_SIZE: u64 = 10_679_283;
pub const KNOWN_SHA256: &str = "89cefac0a318afa39fb3880c45c87b036c05bc1ebf02a7a715b7f8d7c26ac6e7";

/// "Magisk-v31.1.apk", not the debug build or anything else of the release (`IsReleaseApk`).
#[must_use]
pub fn is_release_apk(name: &str) -> bool {
    name.starts_with("Magisk-v") && name.ends_with(".apk") && !name.contains("debug")
}

fn known() -> ApkSource {
    ApkSource {
        version: KNOWN_VERSION.into(),
        url: KNOWN_URL.into(),
        size: KNOWN_SIZE,
        sha256: KNOWN_SHA256.into(),
    }
}

/// The release in GitHub's answer: only an APK from topjohnwu's own release, with the digest GitHub
/// keeps for it.
pub fn parse_latest(json: &[u8]) -> Result<ApkSource> {
    let (tag, asset) =
        apk_store::release_asset(json, is_release_apk).map_err(|()| msg!(IDS_MAGISK_NO_RELEASE, "JSON"))?;
    let asset = asset.unwrap_or_default();
    if asset.url.is_empty()
        || !asset.url.starts_with(RELEASES)
        || asset.size == 0
        || !apk_store::is_hex64(&asset.sha256)
    {
        return Err(msg!(
            IDS_MAGISK_NO_RELEASE,
            if tag.is_empty() { "?".to_owned() } else { tag }
        ));
    }
    Ok(ApkSource {
        version: tag,
        url: asset.url,
        size: asset.size,
        sha256: asset.sha256,
    })
}

/// What to use when GitHub cannot be asked: the APK already kept here (as it is), else the release
/// this app knows.
#[must_use]
pub fn fallback(stored: Option<StoredApk>) -> ApkSource {
    match stored {
        Some(stored) => ApkSource {
            size: std::fs::metadata(&stored.apk).map_or(0, |m| m.len()),
            version: stored.version,
            url: KNOWN_URL.into(),
            sha256: stored.sha256,
        },
        None => known(),
    }
}

/// The newest release on GitHub (`Latest`). When the API refuses (60 anonymous requests an hour,
/// #80) or cannot be reached: [`fallback`].
pub fn latest(stop: &StopToken) -> Result<ApkSource> {
    match wsa_net::fetch_text(
        LATEST_RELEASE,
        1 << 20,
        stop,
        wsa_net::FETCH_CONNECT_MS,
        wsa_net::FETCH_IO_MS,
    ) {
        Ok(body) => parse_latest(&body),
        Err(e) if stop.is_stopped() => Err(Message::Net(e)),
        Err(_) => Ok(fallback(verified())),
    }
}

/// Downloads and checks it, then keeps it as the APK Magisk mode uses.
pub fn download(
    release: &ApkSource,
    progress: &mut dyn FnMut(u64, u64),
    log: &mut dyn FnMut(Message),
    stop: &StopToken,
) -> Result<()> {
    apk_store::download(&STORE, release, progress, log, stop)
}

/// The APK kept for Magisk mode, if its file still has the SHA-256 recorded with it.
#[must_use]
pub fn verified() -> Option<StoredApk> {
    apk_store::verified(&STORE)
}

/// `%ProgramFiles%\WSA\Magisk`; removed with the app.
#[must_use]
pub fn folder() -> PathBuf {
    apk_store::folder(&STORE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_apk_names() {
        assert!(is_release_apk("Magisk-v31.1.apk"));
        assert!(!is_release_apk("Magisk-v31.1-debug.apk"));
        assert!(!is_release_apk("app-release.apk"));
    }

    #[test]
    fn parses_githubs_answer() {
        let sha = "AB".repeat(32);
        let json = format!(
            r#"{{"tag_name": "v31.2", "assets": [{{"name": "Magisk-v31.2.apk", "size": 9,
            "browser_download_url": "{RELEASES}v31.2/Magisk-v31.2.apk", "digest": "sha256:{sha}"}}]}}"#
        );
        let release = parse_latest(json.as_bytes()).unwrap();
        assert_eq!(release.version, "v31.2");
        assert_eq!(release.sha256, sha.to_lowercase());
        let elsewhere = json.replace("https://github.com/topjohnwu/", "https://evil.example/");
        assert_eq!(
            parse_latest(elsewhere.as_bytes()).unwrap_err(),
            msg!(IDS_MAGISK_NO_RELEASE, "v31.2")
        );
        assert_eq!(parse_latest(b"{}").unwrap_err(), msg!(IDS_MAGISK_NO_RELEASE, "?"));
        assert_eq!(parse_latest(b"nope").unwrap_err(), msg!(IDS_MAGISK_NO_RELEASE, "JSON"));
    }

    #[test]
    fn fallbacks() {
        assert_eq!(fallback(None), known());
        let stored = StoredApk {
            apk: PathBuf::from(r"C:\no\such.apk"),
            version: "v30".into(),
            sha256: "c".repeat(64),
        };
        let source = fallback(Some(stored));
        assert_eq!(
            (source.version.as_str(), source.size, source.url.as_str()),
            ("v30", 0, KNOWN_URL)
        );
        assert!(folder().ends_with(r"WSA\Magisk"));
    }
}
