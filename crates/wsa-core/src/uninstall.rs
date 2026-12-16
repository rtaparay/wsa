// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Removing the app (port of `legacy/src/core/Uninstall.{h,cpp}`), in one of two ways:
//!
//! - [`Removal::KeepData`]: the package registration and the install folder go. The Android data
//!   disk in the user's profile (apps, accounts, files) and the app's settings stay, so the next
//!   installation continues where this one ended.
//! - [`Removal::Everything`] (`uninstall --all`): also the Android data, everything WSA left in
//!   Windows ([`crate::traces`]), the app's settings, and developer mode / Virtual Machine Platform
//!   when the app turned them on.
//!
//! A WSA package registered from somewhere else (the Microsoft Store, another unpacked build) is
//! never touched, and neither is what belongs to it.
use crate::config::{
    DOWNLOAD_FOLDER, ENABLED_DEVELOPER_MODE, ENABLED_VMP, EXE_NAME, FILES_SHORTCUT_SETTING, INSTALL_FOLDER,
    PACKAGE_MANIFEST, PACKAGE_NAME, SEND_TO_SETTING, SETTINGS_KEY, SETTINGS_PARENT, STATE_FILE,
};
use crate::install::{Callbacks, read_state};
use crate::package::{OtherRegistration, PackageInfo};
use crate::paths::{equivalent, host_folder, normalized};
use crate::progress::Progress;
use crate::system::SystemInfo;
use crate::text::{Level, Message, Result, msg, path_arg};
use crate::traces::{delete_with_retry, folder_size};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use wsa_lang::ids::*;
use wsa_manifest::InstalledState;
use wsa_win::handle::RegRoot;
use wsa_win::settings::Store;

/// Added by Windows to a folder it registers a package from.
const PACKAGE_METADATA: &str = "microsoft.system.package.metadata";

/// How much goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Removal {
    KeepData,
    Everything,
}

/// What a removal left (`RemovalOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemovalOutcome {
    /// Virtual Machine Platform was disabled.
    pub restart_needed: bool,
    /// What could not be removed (each one is also logged).
    pub leftovers: Vec<Message>,
}

/// A WSA-Rust registration: in development mode from a folder with the state file (`IsWsaNext`).
#[must_use]
pub fn is_ours(package: &PackageInfo) -> bool {
    package.development_mode && package.location.join(STATE_FILE).exists()
}

/// A folder the app created for itself: named like the install folder (`WSA`, any case) and
/// holding the WSA package manifest (`OwnFolder`, the decision on what was read).
#[must_use]
pub fn own_folder_by(name: &str, package_manifest: &[u8]) -> bool {
    if !name.eq_ignore_ascii_case(INSTALL_FOLDER) {
        return false;
    }
    let needle = format!("Name=\"{PACKAGE_NAME}\"");
    package_manifest.windows(needle.len()).any(|w| w == needle.as_bytes())
}

fn own_folder(folder: &Path) -> bool {
    let name = folder
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    own_folder_by(&name, &std::fs::read(folder.join(PACKAGE_MANIFEST)).unwrap_or_default())
}

/// A name directly inside the folder: `wsa-rust.json` can be edited by whoever may write the
/// folder, and the removal runs elevated, so no paths and no ".." (`PlainName`).
#[must_use]
pub fn plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['\\', '/', ':'])
}

/// What goes from the install folder (`RemoveFolder`'s list): what the state lists (or, for an
/// installation from before the list, everything in an own folder: `listing`), the state file, the
/// downloads, Windows' package metadata, each with its `.new`; without the program when Setup owns
/// it.
#[must_use]
pub fn removal_names(
    state: &InstalledState,
    listing: Option<Vec<String>>,
    setup_owns_program: bool,
) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = state.entries.values().flatten().cloned().collect();
    if let Some(listing) = listing {
        names.extend(listing);
    }
    let mut all: BTreeSet<String> = [
        STATE_FILE.to_owned(),
        format!("{STATE_FILE}.new"),
        DOWNLOAD_FOLDER.to_owned(),
        PACKAGE_METADATA.to_owned(),
    ]
    .into();
    for name in names {
        all.insert(format!("{name}.new")); // left by an interrupted unpacking
        all.insert(name);
    }
    if setup_owns_program {
        for program in [EXE_NAME, "language"] {
            all.remove(program);
            all.remove(&format!("{program}.new"));
        }
    }
    all
}

/// A running executable cannot be deleted: when `path` is this program it is renamed out of the
/// way and the renamed file goes at the next restart (`ScheduleIfSelf`).
fn schedule_if_self(path: &Path) -> bool {
    if !equivalent(path, &wsa_win::system::module_path()) {
        return false;
    }
    let mut aside = path.as_os_str().to_owned();
    aside.push(format!(".{:x}.old", crate::sys::tick_count()));
    let aside = PathBuf::from(aside);
    if crate::sys::move_file(path, Some(&aside), 0).is_err() {
        return false;
    }
    crate::sys::move_file(&aside, None, crate::sys::MOVEFILE_DELAY_UNTIL_REBOOT).is_ok()
}

fn remove_folder(
    folder: &Path,
    state: &InstalledState,
    cb: &Callbacks<'_>,
    outcome: &mut RemovalOutcome,
    setup_owns_program: bool,
) {
    if !folder.is_dir() {
        return;
    }
    let mut listing = None;
    if !state.entries_complete() {
        if own_folder(folder) {
            listing = Some(
                std::fs::read_dir(folder)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect(),
            );
        } else {
            (cb.log)(Level::Warning, msg!(IDS_LOG_FOLDER_UNKNOWN, path_arg(folder)));
        }
    }
    let all = removal_names(state, listing, setup_owns_program);
    let before = folder_size(folder);
    let mut self_scheduled = false;
    for name in all.iter().filter(|n| plain_name(n)) {
        let path = folder.join(name);
        if schedule_if_self(&path) {
            self_scheduled = true;
        } else if let Err(e) = delete_with_retry(&path, 20) {
            outcome.leftovers.push(path_arg(&path));
            (cb.log)(Level::Warning, e);
        }
    }
    let after = folder_size(folder);
    (cb.log)(
        Level::Success,
        msg!(
            IDS_LOG_FILES_REMOVED,
            path_arg(folder),
            wsa_net::format_bytes(before - before.min(after))
        ),
    );
    if self_scheduled {
        let _ = crate::sys::move_file(folder, None, crate::sys::MOVEFILE_DELAY_UNTIL_REBOOT); // empty by then
    } else if std::fs::remove_dir(folder).is_err()
        && folder.exists()
        && !(setup_owns_program && equivalent(folder, &host_folder()))
    {
        (cb.log)(Level::Warning, msg!(IDS_LOG_FOLDER_KEPT, path_arg(folder)));
    }
}

/// The host's copy in the host folder when Android was installed elsewhere (`RemoveHostCopy`).
fn remove_host_copy(folder: &Path, cb: &Callbacks<'_>, outcome: &mut RemovalOutcome) {
    let host = host_folder();
    let exe = host.join(EXE_NAME);
    if equivalent(&normalized(folder), &host) || !exe.exists() {
        return;
    }
    let self_scheduled = schedule_if_self(&exe);
    if !self_scheduled && let Err(e) = delete_with_retry(&exe, 20) {
        outcome.leftovers.push(path_arg(&exe));
        (cb.log)(Level::Warning, e);
    }
    let languages = host.join("language");
    for entry in std::fs::read_dir(&languages).into_iter().flatten().flatten() {
        if entry.path().extension().is_some_and(|e| e == "lng") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let _ = std::fs::remove_dir(&languages);
    if self_scheduled {
        let _ = crate::sys::move_file(&host, None, crate::sys::MOVEFILE_DELAY_UNTIL_REBOOT);
    } else {
        let _ = std::fs::remove_dir(&host);
    }
}

/// With the Android data kept, WSA's marker that it created the Windows entries of Android apps
/// goes, so that its next start creates them again (`ForgetPopulatedApps`).
fn forget_populated_apps(data: &Path) {
    let _ = std::fs::remove_file(data.join("LocalState").join("language_list_for_populated_apps"));
}

/// The settings key under HKCU, and its parent when no other KVC tool keeps anything in it;
/// true when the key was removed (`RemoveSettings` without the digest cache).
pub fn remove_settings_in(key: &str, parent: &str) -> bool {
    let removed = crate::reg::delete_tree(RegRoot::CurrentUser, key) == 0;
    if crate::reg::counts(RegRoot::CurrentUser, parent) == Some((0, 0)) {
        crate::reg::delete_key(RegRoot::CurrentUser, parent);
    }
    removed
}

fn remove_settings(cb: &Callbacks<'_>) {
    crate::release::forget_digests(); // the background host's digest cache (HKLM)
    if remove_settings_in(SETTINGS_KEY, SETTINGS_PARENT) {
        (cb.log)(Level::Success, msg!(IDS_LOG_SETTINGS_REMOVED, SETTINGS_KEY));
    }
}

/// Whether there is anything to remove for `folder`: an own package or installed files (`Removable`).
#[must_use]
pub fn removable(folder: &Path, system: &SystemInfo) -> bool {
    system.package.as_ref().is_some_and(is_ours) || folder.join(STATE_FILE).exists()
}

/// Which WSA a total removal leaves running that needs Virtual Machine Platform, in the C++ order
/// (WSL 2 first); `None`: it may be disabled.
#[must_use]
pub fn vmp_kept_by(wsl2: u32, other: Option<&OtherRegistration>, foreign: Option<&PackageInfo>) -> Option<String> {
    if wsl2 > 0 {
        return Some("WSL 2".into());
    }
    if let Some(other) = other {
        return Some(format!("WSA ({})", other.user));
    }
    foreign.map(|p| format!("WSA {}", p.version))
}

/// Removes the app (`Uninstall`). `folder` is where it was installed; when the registered package
/// is an own one from another folder, that folder is used. Blocking (package manager): a worker
/// thread. Progress is indeterminate (phases only).
#[allow(clippy::too_many_lines)]
pub fn uninstall(requested: &Path, mode: Removal, cb: &Callbacks<'_>) -> Result<RemovalOutcome> {
    let mut outcome = RemovalOutcome::default();
    let everything = mode == Removal::Everything;
    let log = |level: Level, text: Message| (cb.log)(level, text);
    let phase = |text: u32, permille: i32| {
        (cb.progress)(&Progress {
            phase: Message::Id(text),
            permille,
            ..Progress::default()
        });
    };
    let warn = |outcome: &mut RemovalOutcome, text: Message| {
        outcome.leftovers.push(text.clone());
        log(Level::Warning, text);
    };

    phase(IDS_PHASE_CHECKING, -1);
    let mut folder = normalized(requested);
    let package = crate::package::find_wsa();
    if let Some(p) = package.as_ref().filter(|p| is_ours(p)) {
        folder = normalized(&p.location); // the installation that is registered
    }
    let ours = package
        .as_ref()
        .is_some_and(|p| p.development_mode && equivalent(&p.location, &folder));
    let state = read_state(&folder);
    let files = folder.join(STATE_FILE).exists();
    if !ours && !files && !everything {
        return Err(msg!(IDS_UNINSTALL_NOTHING, path_arg(&folder)));
    }
    if let Some(p) = package.as_ref().filter(|_| !ours) {
        log(
            Level::Warning,
            msg!(IDS_LOG_FOREIGN_PACKAGE, &p.version, path_arg(&p.location)),
        );
    }
    // WSA registered from this folder for another Windows user: its files, its host's logon task
    // and what it needs in Windows stay.
    let mut other = None;
    if !ours {
        other = crate::package::find_wsa_of_other_user()
            .filter(|o| o.location.as_os_str().is_empty() || equivalent(&normalized(&o.location), &folder));
        if let Some(o) = &other {
            log(
                Level::Warning,
                msg!(IDS_LOG_OTHER_USER_KEPT, &o.user, path_arg(&folder)),
            );
        }
    }

    // 1. The background host stops, and stops starting at logon.
    let host_was_running = crate::hooks::host_running();
    let host_was_autostart = crate::hooks::host_autostart_enabled();
    crate::hooks::host_stop();
    if other.is_none()
        && let Err(e) = crate::hooks::host_set_autostart(false)
        && host_was_autostart
    {
        warn(&mut outcome, e);
    }

    // 2. The package. WSA is shut down first: its disks are about to go.
    let data = crate::paths::package_data_folder().unwrap_or_default();
    if ours && let Some(package) = &package {
        phase(IDS_PHASE_UNREGISTER, -1);
        log(Level::Info, Message::Id(IDS_LOG_SHUTDOWN));
        let _ = crate::processes::stop();
        crate::processes::release_folder(&folder);
        crate::package::unregister(package, !everything)?;
        if everything {
            log(Level::Success, Message::Id(IDS_LOG_UNREGISTERED_ALL));
        } else {
            if !data.as_os_str().is_empty() {
                forget_populated_apps(&data);
            }
            log(
                Level::Success,
                msg!(
                    IDS_LOG_UNREGISTERED_KEEP,
                    path_arg(&data),
                    wsa_net::format_bytes(folder_size(&data))
                ),
            );
        }
    }

    // 3. The install folder (this program too, when it runs from there), except what Setup
    //    installed: Windows Installer removes that.
    phase(IDS_PHASE_REMOVE_FILES, -1);
    let setup_owns_program = crate::setup::setup_product().is_some();
    // The APKs of Magisk mode and KernelSU-Next mode: downloaded, not installed.
    for apks in [crate::magisk::folder(), crate::kernelsu::folder()] {
        if other.is_some() || !apks.exists() {
            continue;
        }
        if let Err(e) = delete_with_retry(&apks, 20) {
            // The folder is the leftover; the error goes to the log only. `warn` listed it a second
            // time, as `Uninstall.cpp` did (legacy bug L5, fixed in both on 2026-12-13).
            outcome.leftovers.push(path_arg(&apks));
            log(Level::Warning, e);
        }
    }
    if other.is_none() {
        let callbacks = *cb;
        remove_folder(&folder, &state, &callbacks, &mut outcome, setup_owns_program);
        if !setup_owns_program {
            remove_host_copy(&folder, &callbacks, &mut outcome);
        }
    }
    // The Start menu entries for Android's Settings and Files go in both kinds of removal.
    crate::traces::remove_system_app_shortcut(crate::traces::ANDROID_SETTINGS_PACKAGE);
    crate::traces::remove_system_app_shortcut(crate::traces::ANDROID_FILES_PACKAGE);
    let settings = Store::user();
    let _ = settings.write_dword(FILES_SHORTCUT_SETTING, 0);
    crate::traces::remove_send_to_shortcut();
    let _ = settings.write_dword(SEND_TO_SETTING, 0);
    if !everything {
        phase(IDS_PHASE_DONE, 1000);
        return Ok(outcome);
    }

    // 4. The Android data and everything WSA left in Windows, unless another WSA owns them.
    phase(IDS_PHASE_CLEANUP, -1);
    let foreign = package.as_ref().filter(|_| !ours);
    if foreign.is_some() {
        log(Level::Warning, Message::Id(IDS_LOG_TRACES_KEPT));
    } else {
        // This user's Android data is this user's own, also when another user's WSA stays.
        if !data.as_os_str().is_empty() && data.exists() {
            let size = folder_size(&data);
            match delete_with_retry(&data, 20) {
                Ok(()) => log(
                    Level::Success,
                    msg!(IDS_LOG_PACKAGE_DATA, path_arg(&data), wsa_net::format_bytes(size)),
                ),
                Err(e) => warn(&mut outcome, e),
            }
        }
        if other.is_none() {
            let mut errors = Vec::new();
            let report = crate::traces::remove_traces(&folder, &mut |e| errors.push(e));
            for e in errors {
                warn(&mut outcome, e);
            }
            log(
                Level::Success,
                msg!(IDS_LOG_TRACES, report.shortcuts, report.keys, report.values),
            );
        }
    }

    // 5. What the app turned on in Windows, unless something else needs it now.
    let other_wsa = other.as_ref().map(|o| format!("WSA ({})", o.user)).unwrap_or_default();
    if settings.read_dword(ENABLED_DEVELOPER_MODE, 0) != 0 {
        if other.is_some() {
            log(Level::Info, msg!(IDS_LOG_DEVMODE_KEPT, &other_wsa));
        } else {
            let others = crate::package::other_development_packages();
            if !others.is_empty() {
                log(Level::Info, msg!(IDS_LOG_DEVMODE_KEPT, others.join(", ")));
            } else {
                match crate::system::disable_developer_mode() {
                    Ok(()) => log(Level::Success, Message::Id(IDS_LOG_DEVMODE_OFF)),
                    Err(e) => warn(&mut outcome, e),
                }
            }
        }
    }
    if settings.read_dword(ENABLED_VMP, 0) != 0 {
        match vmp_kept_by(crate::system::wsl2_distributions(), other.as_ref(), foreign) {
            Some(by) => log(Level::Info, msg!(IDS_LOG_VMP_KEPT, by)),
            None => match crate::system::disable_virtual_machine_platform(&mut |t| log(Level::Info, t)) {
                Ok(restart) => {
                    outcome.restart_needed = restart;
                    log(Level::Success, Message::Id(IDS_LOG_VMP_OFF));
                }
                Err(e) => warn(&mut outcome, e),
            },
        }
    }

    // WSA's Vulkan driver choice and the OpenGL ES 3.1 backend the app made; another product's WSA
    // keeps its own.
    if foreign.is_none() && crate::wsa_settings::vulkan_for_apps() {
        let _ = crate::wsa_settings::set_vulkan_for_apps(false);
    }
    if foreign.is_none() && crate::wsa_settings::gles31() {
        let _ = crate::wsa_settings::set_gles31(false);
    }

    // 6. What the bridges left: Hyper-V socket service registrations of test builds, the log folder.
    let bluetooth_service = wsa_hyperv::remove_legacy_service_registration(wsa_proto::bluetooth::PORT);
    let hello_service = wsa_hyperv::remove_legacy_service_registration(wsa_proto::hello::PORT);
    let mut logs = false;
    if let Some(log_folder) = crate::paths::log_folder().filter(|f| f.exists()) {
        match delete_with_retry(&log_folder, 5) {
            Ok(()) => logs = true,
            Err(e) => warn(&mut outcome, e),
        }
    }
    if host_was_running || host_was_autostart || bluetooth_service || hello_service || logs {
        log(Level::Success, Message::Id(IDS_LOG_BLUETOOTH_REMOVED));
    }

    // 7. The app's own settings.
    remove_settings(cb);
    phase(IDS_PHASE_DONE, 1000);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_only() {
        assert!(plain_name("system.vhdx") && plain_name("Tools"));
        assert!(!plain_name("") && !plain_name(".") && !plain_name(".."));
        assert!(!plain_name(r"..\x") && !plain_name("a/b") && !plain_name("C:x"));
    }

    #[test]
    fn own_folders() {
        let manifest = format!(r#"<Identity Name="{PACKAGE_NAME}" Publisher="CN=Microsoft"/>"#);
        assert!(own_folder_by("WSA", manifest.as_bytes()));
        assert!(own_folder_by("wsa", manifest.as_bytes()));
        assert!(!own_folder_by("WSA-Next", manifest.as_bytes()));
        assert!(!own_folder_by("WSA", b"<Identity Name=\"Other\"/>"));
    }

    #[test]
    fn names_to_remove() {
        let mut state = InstalledState::default();
        state
            .entries
            .insert("windows".into(), vec!["AppxManifest.xml".into(), "WsaClient".into()]);
        state
            .entries
            .insert("host".into(), vec![EXE_NAME.into(), "language".into()]);
        let all = removal_names(&state, None, false);
        for name in [
            "wsa-rust.json",
            "wsa-rust.json.new",
            ".download",
            PACKAGE_METADATA,
            "WsaClient.new",
            EXE_NAME,
        ] {
            assert!(all.contains(name), "{name}");
        }
        let setup = removal_names(&state, Some(vec!["extra".into()]), true);
        assert!(!setup.contains(EXE_NAME) && !setup.contains("language") && !setup.contains("language.new"));
        assert!(setup.contains("extra") && setup.contains("extra.new"));
    }

    #[test]
    fn what_keeps_virtual_machine_platform() {
        let other = OtherRegistration {
            user: "Ana".into(),
            location: PathBuf::new(),
        };
        let foreign = PackageInfo {
            version: "2407.1".into(),
            ..PackageInfo::default()
        };
        assert_eq!(vmp_kept_by(1, Some(&other), Some(&foreign)).as_deref(), Some("WSL 2"));
        assert_eq!(
            vmp_kept_by(0, Some(&other), Some(&foreign)).as_deref(),
            Some("WSA (Ana)")
        );
        assert_eq!(vmp_kept_by(0, None, Some(&foreign)).as_deref(), Some("WSA 2407.1"));
        assert_eq!(vmp_kept_by(0, None, None), None);
    }

    #[test]
    fn settings_and_parent_in_throwaway_keys() {
        let parent = format!(r"Software\KVC\WSA-Core-Test-Parent-{}", std::process::id());
        let key = format!(r"{parent}\WSA");
        Store::new(RegRoot::CurrentUser, &key).write("x", "1").unwrap();
        assert!(remove_settings_in(&key, &parent));
        assert!(crate::reg::counts(RegRoot::CurrentUser, &parent).is_none()); // empty parent removed
        Store::new(RegRoot::CurrentUser, &key).write("x", "1").unwrap();
        Store::new(RegRoot::CurrentUser, &parent)
            .write("other tool", "1")
            .unwrap();
        assert!(remove_settings_in(&key, &parent));
        assert_eq!(crate::reg::counts(RegRoot::CurrentUser, &parent), Some((0, 1))); // kept
        assert!(!remove_settings_in(&key, &parent));
        crate::reg::delete_tree(RegRoot::CurrentUser, &parent);
    }

    #[test]
    fn removable_folders() {
        let dir = crate::unpack::tests::scratch("removable");
        let system = SystemInfo::default();
        assert!(!removable(&dir, &system));
        std::fs::write(dir.join(STATE_FILE), b"{}").unwrap();
        assert!(removable(&dir, &system));
        let package = PackageInfo {
            location: dir.clone(),
            development_mode: true,
            ..PackageInfo::default()
        };
        assert!(is_ours(&package));
        // The official WSA-Next's Android is never taken for ours: its state file has another name.
        std::fs::rename(dir.join(STATE_FILE), dir.join("wsa-next.json")).unwrap();
        assert!(!is_ours(&package));
        std::fs::rename(dir.join("wsa-next.json"), dir.join(STATE_FILE)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "removes the real installation (package, files, settings): never run on a machine with WSA-Next"]
    fn uninstalls_everything() {
        let progress = |_: &Progress| {};
        let log = |level: Level, m: Message| eprintln!("{level:?}: {m}");
        let confirm = |_: &Message| false;
        let cb = Callbacks {
            progress: &progress,
            log: &log,
            confirm: &confirm,
            localize: &crate::install::english,
        };
        let folder = std::env::var("WSA_CORE_FOLDER").expect("WSA_CORE_FOLDER");
        uninstall(Path::new(&folder), Removal::Everything, &cb).unwrap();
    }
}
