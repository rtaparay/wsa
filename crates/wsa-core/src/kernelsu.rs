// WSA-Next © 2026 Marek Wesołowski - wesmar
//! KernelSU-Next mode (port of `legacy/src/core/KernelSu.{h,cpp}`): its kernel part is in the
//! signed system_ext image; a release that has it names its KernelSU-Next release in the manifest.
//! The app downloads that very release's manager APK from GitHub, checks it against the SHA-256
//! GitHub lists, and keeps it in `%ProgramFiles%\WSA\KernelSU-Next` ([`crate::apk_store`]).
use crate::apk_store::{self, ApkSource, StoreName, StoredApk};
use crate::text::{Message, Result, msg};
use std::path::PathBuf;
use wsa_hyperv::StopToken;
use wsa_lang::ids::IDS_KERNELSU_NO_RELEASE;
use wsa_manifest::KernelSuRelease;

const STORE: StoreName = StoreName {
    folder: "KernelSU-Next",
    apk: "KernelSU-Next.apk",
    info: "KernelSU-Next.txt",
};
const RELEASES: &str = "https://github.com/KernelSU-Next/KernelSU-Next/releases/download/";
const RELEASE_API: &str = "https://api.github.com/repos/KernelSU-Next/KernelSU-Next/releases/tags/";

/// The release this app was tested with, as GitHub lists it: for when the API refuses (#80).
pub const KNOWN_TAG: &str = "v3.4.2";
pub const KNOWN_VERSION: u32 = 33355;
pub const KNOWN_SIZE: u64 = 16_682_167;
pub const KNOWN_SHA256: &str = "774a5511f7034a4930e881114e202319cbdc34c5aaaa5c7c6b6d2902364e4c58";

/// The manager as KernelSU-Next names it (not the "spoofed" build).
#[must_use]
pub fn apk_name(release: &KernelSuRelease) -> String {
    format!("KernelSU_Next_{}_{}-release.apk", release.tag, release.version)
}

#[must_use]
pub fn apk_url(release: &KernelSuRelease) -> String {
    format!("{RELEASES}{}/{}", release.tag, apk_name(release))
}

/// The KernelSU-Next release of the installed Android release (its release.json, vouched for by
/// its catalog) (`Installed`).
#[must_use]
pub fn installed() -> Option<KernelSuRelease> {
    let package = crate::package::find_wsa()?;
    crate::release::installed(&package.location)?.kernelsu
}

/// The manager in GitHub's answer for `release`: only the one from KernelSU-Next's own release,
/// with the digest GitHub keeps for it.
pub fn parse_manager(json: &[u8], release: &KernelSuRelease) -> Result<ApkSource> {
    let name = apk_name(release);
    let (_, asset) = apk_store::release_asset(json, |n| n == name)
        .map_err(|()| msg!(IDS_KERNELSU_NO_RELEASE, &release.tag, "JSON"))?;
    let asset = asset.unwrap_or_default();
    if asset.url != apk_url(release) || asset.size == 0 || !apk_store::is_hex64(&asset.sha256) {
        return Err(msg!(IDS_KERNELSU_NO_RELEASE, &release.tag, name));
    }
    Ok(ApkSource {
        version: release.tag.clone(),
        url: asset.url,
        size: asset.size,
        sha256: asset.sha256,
    })
}

/// When GitHub cannot be asked: the APK kept here if it is of that release, else the release this
/// app knows if it is that one; `None` otherwise.
#[must_use]
pub fn fallback(release: &KernelSuRelease, stored: Option<StoredApk>) -> Option<ApkSource> {
    if let Some(stored) = stored.filter(|s| s.version == release.tag) {
        return Some(ApkSource {
            version: release.tag.clone(),
            url: apk_url(release),
            size: std::fs::metadata(&stored.apk).map_or(0, |m| m.len()),
            sha256: stored.sha256,
        });
    }
    (release.tag == KNOWN_TAG && release.version == KNOWN_VERSION).then(|| ApkSource {
        version: release.tag.clone(),
        url: apk_url(release),
        size: KNOWN_SIZE,
        sha256: KNOWN_SHA256.into(),
    })
}

/// The manager APK of `release` on GitHub (`Find`).
pub fn find(release: &KernelSuRelease, stop: &StopToken) -> Result<ApkSource> {
    let url = format!("{RELEASE_API}{}", release.tag);
    match wsa_net::fetch_text(&url, 1 << 20, stop, wsa_net::FETCH_CONNECT_MS, wsa_net::FETCH_IO_MS) {
        Ok(body) => parse_manager(&body, release),
        Err(e) if stop.is_stopped() => Err(Message::Net(e)),
        Err(e) => {
            fallback(release, verified()).ok_or_else(|| msg!(IDS_KERNELSU_NO_RELEASE, &release.tag, Message::Net(e)))
        }
    }
}

/// Downloads and checks it, then keeps it as the APK KernelSU-Next mode uses.
pub fn download(
    manager: &ApkSource,
    progress: &mut dyn FnMut(u64, u64),
    log: &mut dyn FnMut(Message),
    stop: &StopToken,
) -> Result<()> {
    apk_store::download(&STORE, manager, progress, log, stop)
}

/// The manager kept for KernelSU-Next mode, if its file still has the SHA-256 recorded with it.
#[must_use]
pub fn verified() -> Option<StoredApk> {
    apk_store::verified(&STORE)
}

/// `%ProgramFiles%\WSA\KernelSU-Next`; removed with the app.
#[must_use]
pub fn folder() -> PathBuf {
    apk_store::folder(&STORE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> KernelSuRelease {
        KernelSuRelease {
            tag: KNOWN_TAG.into(),
            version: KNOWN_VERSION,
        }
    }

    #[test]
    fn names_and_urls() {
        assert_eq!(apk_name(&release()), "KernelSU_Next_v3.4.2_33355-release.apk");
        assert_eq!(
            apk_url(&release()),
            "https://github.com/KernelSU-Next/KernelSU-Next/releases/download/v3.4.2/KernelSU_Next_v3.4.2_33355-release.apk"
        );
    }

    #[test]
    fn parses_only_its_own_release() {
        let r = release();
        let json = format!(
            r#"{{"assets": [{{"name": "{}", "browser_download_url": "{}", "size": 3, "digest": "sha256:{}"}}]}}"#,
            apk_name(&r),
            apk_url(&r),
            "d".repeat(64)
        );
        assert_eq!(parse_manager(json.as_bytes(), &r).unwrap().version, "v3.4.2");
        let other = KernelSuRelease {
            tag: "v3.4.3".into(),
            version: 1,
        };
        assert_eq!(
            parse_manager(json.as_bytes(), &other).unwrap_err(),
            msg!(IDS_KERNELSU_NO_RELEASE, "v3.4.3", apk_name(&other))
        );
    }

    #[test]
    fn fallbacks() {
        let r = release();
        assert_eq!(fallback(&r, None).unwrap().sha256, KNOWN_SHA256);
        let other = KernelSuRelease {
            tag: "v9".into(),
            version: 9,
        };
        assert!(fallback(&other, None).is_none());
        let stored = StoredApk {
            apk: PathBuf::from(r"C:\no\such.apk"),
            version: "v9".into(),
            sha256: "e".repeat(64),
        };
        assert_eq!(fallback(&other, Some(stored)).unwrap().sha256, "e".repeat(64));
    }
}
