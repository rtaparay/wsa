// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Updates (port of `legacy/src/core/Update.{h,cpp}`): what the release source offers beyond what
//! runs and is installed, kept in the settings so the notification icon shows its dot without
//! going to the network, and the app's own update through its Setup (MSI). Nothing is downloaded
//! without a click.
use crate::config::{APP_VERSION, DOWNLOAD_ATTEMPTS, DOWNLOAD_FOLDER, EXE_NAME, PRODUCT};
use crate::text::{Message, Result, msg, path_arg};
use std::cmp::Ordering;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wsa_hyperv::StopToken;
use wsa_lang::ids::{IDS_APP_SETUP_UNSIGNED, IDS_CTX_OPEN, IDS_CTX_SETUP};
use wsa_manifest::{AppRelease, InstalledState, Manifest, compare_versions};
use wsa_win::settings::Store;

/// The background check reads the manifest at most once in this time.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(20 * 3600);

/// DWORD, 0 = no background check.
const AUTOMATIC_SETTING: &str = "UpdateCheck";
/// Seconds since 1970 of the last successful check.
const CHECKED_SETTING: &str = "UpdateChecked";
/// The newer app found, "" = none.
const APP_SETTING: &str = "UpdateApp";
/// The newer release found, "" = none.
const RELEASE_SETTING: &str = "UpdateRelease";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The downloaded Setup's prefix: `WSA-Rust-<version>.msi` (C++ `WSA-Next-`).
#[must_use]
pub fn setup_prefix() -> String {
    format!("{PRODUCT}-")
}

/// The manifest URL of the source chosen in the window (`SavedSourceUrl`): "custom" is the
/// `CustomManifest` setting, "mirror" and "local" theirs, anything else GitHub.
#[must_use]
pub fn saved_source_url_in(store: &Store) -> String {
    let key = store.read("Source", "github");
    if key == "custom" {
        return store.read("CustomManifest", "");
    }
    wsa_manifest::sources::manifest_url_for(&key)
}

/// [`saved_source_url_in`] with the app's settings.
#[must_use]
pub fn saved_source_url() -> String {
    saved_source_url_in(&Store::user())
}

/// The install folder chosen in the window, else the default (`SavedFolder`).
#[must_use]
pub fn saved_folder() -> PathBuf {
    let folder = Store::user().read("InstallFolder", "");
    if folder.is_empty() {
        crate::paths::default_folder()
    } else {
        PathBuf::from(folder)
    }
}

/// Help > Check for updates automatically (on by default).
#[must_use]
pub fn automatic_check() -> bool {
    Store::user().read_dword(AUTOMATIC_SETTING, 1) != 0
}

pub fn set_automatic_check(on: bool) {
    let _ = Store::user().write_dword(AUTOMATIC_SETTING, u32::from(on));
}

/// Whether the last check (`checked`, seconds since 1970 as text) is at least the interval ago at
/// `now`; text that is not digits, or a clock set back, counts as due.
#[must_use]
pub fn check_due_at(checked: &str, now: u64) -> bool {
    let mut last = 0u64;
    for c in checked.chars() {
        let Some(digit) = c.to_digit(10) else { return true };
        last = last.wrapping_mul(10).wrapping_add(u64::from(digit));
    }
    last > now || now - last >= CHECK_INTERVAL.as_secs()
}

/// The last successful check is at least [`CHECK_INTERVAL`] ago (`CheckDue`).
#[must_use]
pub fn check_due() -> bool {
    check_due_at(&Store::user().read(CHECKED_SETTING, ""), now())
}

/// Whether a manifest's Setup is this product's: its file is named `WSA-Rust*.msi`. The C++ product's
/// releases, which this one can install too, list `WSA-Next.msi`, with versions of its own line.
#[must_use]
pub fn own_setup(app: &AppRelease) -> bool {
    let path = app.url.split(['?', '#']).next().unwrap_or_default();
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    name.starts_with(&PRODUCT.to_ascii_lowercase()) && name.ends_with(".msi")
}

/// The newer app an official manifest offers to this official executable (`NewerApp`); never another
/// product's ([`own_setup`]).
#[must_use]
pub fn newer_app(manifest: &Manifest) -> Option<&AppRelease> {
    wsa_manifest::newer_app(manifest, APP_VERSION, wsa_win::signature::official_features()).filter(|app| own_setup(app))
}

/// This executable is older than the release requires (`AppTooOld`).
#[must_use]
pub fn app_too_old(manifest: &Manifest) -> bool {
    wsa_manifest::app_too_old(manifest, APP_VERSION)
}

/// What an official manifest offers: (newer app version, newer release version), "" for none.
#[must_use]
pub fn offered(manifest: &Manifest, newer: Option<&AppRelease>, state: &InstalledState) -> (String, String) {
    let app = newer.map(|a| a.version.clone()).unwrap_or_default();
    let release = if wsa_manifest::release_newer_than_installed(manifest, state) {
        manifest.version.clone()
    } else {
        String::new()
    };
    (app, release)
}

/// Keeps what an official manifest offers in `store`; true when that changed (`Record`).
pub fn record_in(
    store: &Store,
    manifest: &Manifest,
    state: &InstalledState,
    newer: Option<&AppRelease>,
    now: u64,
) -> bool {
    if !manifest.official {
        return false;
    }
    let (app, release) = offered(manifest, newer, state);
    let changed = store.read(APP_SETTING, "") != app || store.read(RELEASE_SETTING, "") != release;
    let _ = store.write(APP_SETTING, &app);
    let _ = store.write(RELEASE_SETTING, &release);
    let _ = store.write(CHECKED_SETTING, &now.to_string());
    changed
}

/// [`record_in`] with the app's settings and the state installed in `folder`.
pub fn record(manifest: &Manifest, folder: &Path) -> bool {
    let state = crate::install::read_state(folder);
    record_in(&Store::user(), manifest, &state, newer_app(manifest), now())
}

/// What was found newer than this executable and the release installed (`Pending`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pending {
    /// A newer app, "" = none.
    pub app: String,
    /// A newer Android release than the installed one, "" = none.
    pub release: String,
}

impl Pending {
    #[must_use]
    pub fn any(&self) -> bool {
        !self.app.is_empty() || !self.release.is_empty()
    }
}

/// Compared again with what runs and is installed now: an update done since clears it.
#[must_use]
pub fn available_in(store: &Store, app_version: &str, state: &InstalledState) -> Pending {
    let mut pending = Pending::default();
    let app = store.read(APP_SETTING, "");
    if !app.is_empty() && compare_versions(&app, app_version) == Ordering::Greater {
        pending.app = app;
    }
    let release = store.read(RELEASE_SETTING, "");
    if !release.is_empty() && state.is_installed() && compare_versions(&release, &state.version) == Ordering::Greater {
        pending.release = release;
    }
    pending
}

/// [`available_in`] with the app's settings, this executable and the state in `folder` (`Available`).
#[must_use]
pub fn available(folder: &Path) -> Pending {
    available_in(&Store::user(), APP_VERSION, &crate::install::read_state(folder))
}

/// A version as part of a file name: digits and dots only, at most 32 characters (`PlainVersion`).
#[must_use]
pub fn plain_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 32 && v.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// `WSA-Rust-<version>.msi`, or `WSA-Rust-update.msi` for a version that is not plain.
#[must_use]
pub fn setup_file_name(version: &str) -> String {
    format!(
        "{}{}.msi",
        setup_prefix(),
        if plain_version(version) { version } else { "update" }
    )
}

/// Setup of another version left by an update that was stopped (this one's part is resumed).
#[must_use]
pub fn stale_setup(name: &str, current: &str) -> bool {
    name != current && name.starts_with(&setup_prefix()) && Path::new(name).extension().is_some_and(|e| e == "msi")
}

/// cmd's arguments: run Windows Installer, delete the Setup file once it is done (and the folder if
/// that leaves it empty), then open the app again.
#[must_use]
pub fn setup_command(system: &Path, setup: &Path, folder: &Path, exe: &Path) -> String {
    format!(
        "/d /s /c \"start \"\" /wait \"{sys}\\msiexec.exe\" /i \"{setup}\" /passive /norestart & del /f /q \"{setup}\" & rd \"{folder}\" 2>nul & start \"\" \"{exe}\"\"",
        sys = system.display(),
        setup = setup.display(),
        folder = folder.display(),
        exe = exe.display()
    )
}

/// From the signature check on, the Setup file stays open (write and delete not shared): Windows
/// Installer gets exactly the bytes that were checked. Closed when this process ends.
static CHECKED: Mutex<Option<File>> = Mutex::new(None);

/// Downloads the app's Setup into the download folder of the host folder, checks its size, SHA-256
/// and publisher signature, and starts Windows Installer on it (`DownloadAndStartSetup`). The
/// caller (the window) closes right after.
pub fn download_and_start_setup(
    app: &AppRelease,
    progress: &mut dyn FnMut(u64, u64),
    log: &mut dyn FnMut(Message),
    stop: &StopToken,
) -> Result<()> {
    let folder = crate::paths::host_folder().join(DOWNLOAD_FOLDER);
    let name = setup_file_name(&app.version);
    let setup = folder.join(&name);
    if let Ok(entries) = std::fs::read_dir(&folder) {
        for entry in entries.flatten() {
            if stale_setup(&entry.file_name().to_string_lossy(), &name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    wsa_net::download(
        &app.url,
        &setup,
        app.size,
        &app.sha256.to_hex(),
        DOWNLOAD_ATTEMPTS,
        progress,
        &mut |event| log(Message::from(event)),
        stop,
    )?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // FILE_SHARE_READ
        .open(&setup)
        .map_err(|e| {
            Message::error(
                msg!(IDS_CTX_OPEN, path_arg(&setup)),
                e.raw_os_error().unwrap_or(0) as u32,
            )
        })?;
    if wsa_win::signature::check_file(&setup, Some(&file)) != wsa_win::signature::Origin::Official {
        drop(file);
        let _ = std::fs::remove_file(&setup);
        return Err(Message::Id(IDS_APP_SETUP_UNSIGNED));
    }
    *CHECKED.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(file);
    let system = crate::sys::system_directory();
    let arguments = setup_command(&system, &setup, &folder, &crate::paths::host_folder().join(EXE_NAME));
    // This session's background host holds the executable open: stopped first.
    crate::hooks::host_stop();
    if let Err(e) = std::process::Command::new(system.join("cmd.exe"))
        .raw_arg(arguments)
        .creation_flags(CREATE_NO_WINDOW)
        .current_dir(&system)
        .spawn()
    {
        let _ = crate::hooks::host_start();
        return Err(Message::error(
            Message::Id(IDS_CTX_SETUP),
            e.raw_os_error().unwrap_or(0) as u32,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_win::handle::RegRoot;

    fn store(tag: &str) -> Store {
        Store::new(
            RegRoot::CurrentUser,
            &format!(r"Software\KVC\WSA-Core-Test-Update-{tag}-{}", std::process::id()),
        )
    }

    fn manifest(version: &str, official: bool) -> Manifest {
        let text = format!(
            r#"{{"format": 1, "version": "{version}", "arch": "{}", "components": [{{"id": "kernel",
            "kind": "file", "target": "Tools/kernel", "url": "k.zst", "packedSize": 1, "packedSha256": "{}"}}],
            "app": {{"version": "9.0.0", "url": "x.msi", "size": 1, "sha256": "{}"}}}}"#,
            wsa_manifest::HOST_ARCH,
            "0".repeat(64),
            "1".repeat(64)
        );
        let mut m = wsa_manifest::parse(text.as_bytes()).unwrap();
        m.official = official;
        m
    }

    #[test]
    fn source_urls() {
        let s = store("source");
        assert_eq!(saved_source_url_in(&s), wsa_manifest::sources::github_manifest_url());
        s.write("Source", "mirror").unwrap();
        assert_eq!(saved_source_url_in(&s), wsa_manifest::sources::MIRROR_MANIFEST);
        s.write("Source", "custom").unwrap();
        s.write("CustomManifest", "https://x/m.json").unwrap();
        assert_eq!(saved_source_url_in(&s), "https://x/m.json");
        s.write("Source", "bogus").unwrap();
        assert_eq!(saved_source_url_in(&s), wsa_manifest::sources::github_manifest_url());
        s.remove_key();
    }

    #[test]
    fn only_this_products_setup() {
        let mut app = manifest("15.0.2", true).app.unwrap();
        for (url, own) in [
            (
                "https://github.com/rtaparay/wsa/releases/download/components/WSA-Rust.msi",
                true,
            ),
            ("https://x/WSA-Rust-arm64.msi?a=/b", true),
            ("https://x/wsa-rust-0.6.0.msi", true),
            ("https://kvc.pl/android/WSA-Next.msi", false),
            ("https://x/WSA-Rust.msi/WSA-Next.msi", false),
            ("https://x/WSA-Next.msi?WSA-Rust.msi", false),
            ("https://x/WSA-Rust.exe", false),
            ("", false),
        ] {
            app.url = url.into();
            assert_eq!(own_setup(&app), own, "{url}");
        }
        // Newer and official, but the C++ product's: not offered.
        let mut m = manifest("15.0.2", true);
        assert_eq!(newer_app(&m), None);
        m.app.as_mut().unwrap().url = "https://x/WSA-Rust.msi".into();
        assert_eq!(newer_app(&m).is_some(), wsa_win::signature::official_features());
    }

    #[test]
    fn due_checks() {
        let interval = CHECK_INTERVAL.as_secs();
        assert!(check_due_at("", 0) || interval > 0);
        assert!(check_due_at("abc", 100));
        assert!(!check_due_at("1000", 1000 + interval - 1));
        assert!(check_due_at("1000", 1000 + interval));
        assert!(check_due_at("5000", 10)); // a clock set back
    }

    #[test]
    fn record_and_available() {
        let s = store("record");
        let state = InstalledState {
            version: "15.0.1".into(),
            ..Default::default()
        };
        let newer = manifest("15.0.2", true);
        assert!(record_in(&s, &newer, &state, newer.app.as_ref(), 42));
        assert!(!record_in(&s, &newer, &state, newer.app.as_ref(), 43));
        assert_eq!(s.read("UpdateChecked", ""), "43");
        let pending = available_in(&s, "0.5.0", &state);
        assert_eq!(
            pending,
            Pending {
                app: "9.0.0".into(),
                release: "15.0.2".into()
            }
        );
        assert!(pending.any());
        // An update done since clears it.
        let updated = InstalledState {
            version: "15.0.2".into(),
            ..Default::default()
        };
        assert_eq!(available_in(&s, "9.0.0", &updated), Pending::default());
        assert!(!record_in(&s, &manifest("15.0.3", false), &state, None, 44));
        s.remove_key();
    }

    #[test]
    fn setup_files_and_command() {
        assert_eq!(setup_file_name("0.5.1"), "WSA-Rust-0.5.1.msi");
        assert_eq!(setup_file_name("1.0-beta"), "WSA-Rust-update.msi");
        assert!(stale_setup("WSA-Rust-0.5.0.msi", "WSA-Rust-0.5.1.msi"));
        assert!(!stale_setup("WSA-Rust-0.5.1.msi", "WSA-Rust-0.5.1.msi"));
        assert!(!stale_setup("WSA-Next-0.4.3.msi", "WSA-Rust-0.5.1.msi"));
        assert!(!stale_setup("WSA-Rust-0.5.0.msi.part", "WSA-Rust-0.5.1.msi"));
        let line = setup_command(
            Path::new(r"C:\Windows\system32"),
            Path::new(r"C:\Program Files\WSA\.download\WSA-Rust-1.msi"),
            Path::new(r"C:\Program Files\WSA\.download"),
            Path::new(r"C:\Program Files\WSA\WSA-Rust.exe"),
        );
        assert_eq!(
            line,
            r#"/d /s /c "start "" /wait "C:\Windows\system32\msiexec.exe" /i "C:\Program Files\WSA\.download\WSA-Rust-1.msi" /passive /norestart & del /f /q "C:\Program Files\WSA\.download\WSA-Rust-1.msi" & rd "C:\Program Files\WSA\.download" 2>nul & start "" "C:\Program Files\WSA\WSA-Rust.exe"""#
        );
    }
}
