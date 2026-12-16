// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Release sources and project addresses: port of the source part of
//! `legacy/src/support/Config.h` (`kGitHubRepo`, `kSupportUrl`, `kManifestAsset`, `kArch`,
//! `kComponentsTag`, `kMirrorManifest`, `kLocalManifest`) and of the URL formats built from them in
//! `legacy/src/core/Update.cpp`, `legacy/src/app/Cli.cpp` and `legacy/src/gui/MainWindowCommands.cpp`.
//!
//! Each source is a `manifest.json`; the component URLs in it are relative to it. On GitHub,
//! `releases/download/<components tag>/<asset>` holds the manifest and the Android disk images,
//! while the `latest` release stays clean with only WSA-Rust.msi and WSA-Rust.zip.
//!
//! Since 2026-12-12 the project lives at `github.com/rtaparay/wsa` and its page at
//! `https://wsa.factueco.com/wsa` (the C++ in `legacy/` still names `wesmar/wsa-next` and
//! `https://kvc.pl/wsa-next`).

/// The GitHub repository (`owner/name`) of the releases.
pub const GITHUB_REPO: &str = "rtaparay/wsa";

/// The project's page, with the ways to support it (the window's "Support" button).
pub const SUPPORT_URL: &str = "https://wsa.factueco.com/wsa";

/// The asset name of the manifest in every source.
pub const MANIFEST_ASSET: &str = "manifest.json";

/// The architecture of this build: a release is built for one architecture and WSA-Rust installs
/// only releases of its own (manifest `arch`, absent: x64).
#[cfg(target_arch = "aarch64")]
pub const ARCH: &str = "arm64";
/// The architecture of this build: a release is built for one architecture and WSA-Rust installs
/// only releases of its own (manifest `arch`, absent: x64).
#[cfg(not(target_arch = "aarch64"))]
pub const ARCH: &str = "x64";

/// The GitHub release that holds the manifest and the disk images of this architecture.
#[cfg(target_arch = "aarch64")]
pub const COMPONENTS_TAG: &str = "arm64-preview";
/// The GitHub release that holds the manifest and the disk images of this architecture.
#[cfg(not(target_arch = "aarch64"))]
pub const COMPONENTS_TAG: &str = "components";

/// The mirror's manifest (unchanged: the mirror has not moved).
#[cfg(target_arch = "aarch64")]
pub const MIRROR_MANIFEST: &str = "https://kvc.pl/android-arm64/manifest.json";
/// The mirror's manifest (unchanged: the mirror has not moved).
#[cfg(not(target_arch = "aarch64"))]
pub const MIRROR_MANIFEST: &str = "https://kvc.pl/android/manifest.json";

/// A release built from source and served on this computer by any local web server.
#[cfg(target_arch = "aarch64")]
pub const LOCAL_MANIFEST: &str = "http://localhost/wsa-rust-arm64/manifest.json";
/// A release built from source and served on this computer by any local web server
/// (the folder `package-release.sh` writes, published as `/wsa-rust`).
#[cfg(not(target_arch = "aarch64"))]
pub const LOCAL_MANIFEST: &str = "http://localhost/wsa-rust/manifest.json";

/// The manifest URL on GitHub: `https://github.com/<repo>/releases/download/<tag>/manifest.json`.
#[must_use]
pub fn github_manifest_url() -> String {
    format!("https://github.com/{GITHUB_REPO}/releases/download/{COMPONENTS_TAG}/{MANIFEST_ASSET}")
}

/// The releases page (menu "Releases").
#[must_use]
pub fn releases_page_url() -> String {
    format!("https://github.com/{GITHUB_REPO}/releases")
}

/// The latest release's page (where a newer WSA-Rust is offered).
#[must_use]
pub fn latest_release_page_url() -> String {
    format!("https://github.com/{GITHUB_REPO}/releases/latest")
}

/// The GitHub API address of the latest release.
#[must_use]
pub fn latest_release_api_url() -> String {
    format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest")
}

/// The manifest URL of a source key as `Update.cpp` resolves it: `mirror`, `local`, anything
/// else GitHub. (The command line's `--source` also accepts a manifest URL; that stays with the
/// CLI.)
#[must_use]
pub fn manifest_url_for(key: &str) -> String {
    match key {
        "mirror" => MIRROR_MANIFEST.to_owned(),
        "local" => LOCAL_MANIFEST.to_owned(),
        _ => github_manifest_url(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(GITHUB_REPO, "rtaparay/wsa");
        assert_eq!(SUPPORT_URL, "https://wsa.factueco.com/wsa");
        assert_eq!(
            latest_release_api_url(),
            "https://api.github.com/repos/rtaparay/wsa/releases/latest"
        );
        assert_eq!(releases_page_url(), "https://github.com/rtaparay/wsa/releases");
        assert_eq!(
            latest_release_page_url(),
            "https://github.com/rtaparay/wsa/releases/latest"
        );
    }

    #[test]
    fn manifest_urls() {
        let github = format!("https://github.com/rtaparay/wsa/releases/download/{COMPONENTS_TAG}/manifest.json");
        assert_eq!(github_manifest_url(), github);
        assert_eq!(manifest_url_for("github"), github);
        assert_eq!(manifest_url_for(""), github);
        assert_eq!(manifest_url_for("mirror"), MIRROR_MANIFEST);
        assert_eq!(manifest_url_for("local"), LOCAL_MANIFEST);
    }
}
