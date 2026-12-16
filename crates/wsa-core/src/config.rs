// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The constants of `legacy/src/support/Config.h` that this crate uses.
//!
//! **Identity (decision of 2026-12-13):** the Rust app has its own identity, separate from the
//! official WSA-Next: settings under `HKCU\Software\KVC\WSA` (`wsa_win::settings::REG_KEY`, every
//! key here is derived from it) and the default install folder `%ProgramFiles%\WSA`
//! ([`INSTALL_FOLDER`]). Second decision of 2026-12-13: the product is called WSA-Rust
//! ([`PRODUCT`]), its executable `WSA-Rust.exe` ([`EXE_NAME`]); every name the app shows or
//! writes (files, folders, registry markers) is derived from [`PRODUCT`].
//! Microsoft's package identity ([`PACKAGE_NAME`], [`PACKAGE_FAMILY`]) cannot change: WsaClient
//! and WsaService depend on it.
use wsa_win::settings::{REG_KEY, REG_PARENT};

/// This executable's version, compared with a release's `app.minimum` (C++ `Config::kAppVersion`).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The product's name (C++ `Config::kAppTitle`, "WSA-Next").
pub const PRODUCT: &str = "WSA-Rust";
/// C++ `Config::kExeName` ("WSA-Next.exe").
pub const EXE_NAME: &str = "WSA-Rust.exe";
/// The app's settings key under HKCU (and HKLM for machine-wide state): `Software\KVC\WSA`.
pub const SETTINGS_KEY: &str = REG_KEY;
/// Shared with other KVC tools.
pub const SETTINGS_PARENT: &str = REG_PARENT;

/// Values under the settings key remembering what WSA-Rust turned on in Windows: a total removal
/// turns exactly that off again.
pub const ENABLED_DEVELOPER_MODE: &str = "EnabledDeveloperMode";
pub const ENABLED_VMP: &str = "EnabledVirtualMachinePlatform";
/// The Start menu folder of Android apps' shortcuts (#53), empty for none.
pub const APPS_FOLDER_SETTING: &str = "AppsFolder";
/// 1 once the "Send to > Android app" entry was made (#93).
pub const SEND_TO_SETTING: &str = "SendToShortcut";
/// 1 once the Start menu entry for Android's Files was made (D#103).
pub const FILES_SHORTCUT_SETTING: &str = "FilesShortcut";

/// WSA-Rust Setup's upgrade code (C++ `Config::kSetupUpgradeCode`), the same as `$upgradeCode` in
/// `scripts/build_msi.ps1`. It identifies the product across all its versions: never change it. The official
/// WSA-Rust has another one, so its Setup is never found or removed from here.
pub const SETUP_UPGRADE_CODE: &str = "{82096204-73F1-44AB-958E-4123E79C42F5}";

/// The architecture of this build: the dependency packages' `<Name>_<arch>.appx` (`Config::kArch`).
pub const ARCH: &str = wsa_manifest::sources::ARCH;

/// Microsoft's WSA 2407 package, registered from the install folder with its identity.
pub const PACKAGE_NAME: &str = "MicrosoftCorporationII.WindowsSubsystemForAndroid";
pub const PACKAGE_FAMILY: &str = "MicrosoftCorporationII.WindowsSubsystemForAndroid_8wekyb3d8bbwe";
pub use wsa_manifest::PACKAGE_MANIFEST;

/// `%ProgramFiles%\<INSTALL_FOLDER>` unless the user picks another folder (C++: `WSA-Next`).
pub const INSTALL_FOLDER: &str = "WSA";
pub use wsa_manifest::STATE_FILE;
/// Compressed downloads in progress, removed after a successful install.
pub const DOWNLOAD_FOLDER: &str = ".download";
/// `%LOCALAPPDATA%\<LOCAL_DATA_FOLDER>`: the host's logs (`Bt::LogFolder`) and the hidden
/// shortcuts of Android apps (C++: `WSA-Next`).
pub const LOCAL_DATA_FOLDER: &str = PRODUCT;

/// Windows 11 is required.
pub const MIN_WINDOWS_BUILD: u32 = 22000;
/// From this build on Windows refuses WSA unless WsaClient carries WSAPatch.
pub const PATCH_FROM_BUILD: u32 = 28000;
/// Download attempts per component (`Config::kDownloadAttempts`).
pub const DOWNLOAD_ATTEMPTS: u32 = wsa_net::DOWNLOAD_ATTEMPTS;

/// `HKLM\<settings key>\Digests` and friends are derived from [`SETTINGS_KEY`].
#[must_use]
pub fn settings_subkey(name: &str) -> String {
    format!(r"{SETTINGS_KEY}\{name}")
}
