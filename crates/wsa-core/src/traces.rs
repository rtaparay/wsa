// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What WSA leaves in Windows outside its package registration (port of
//! `legacy/src/install/Traces.{h,cpp}`). Removing the package takes its own registry and files
//! with it, but WsaClient also writes, per user and on its own: a Start menu shortcut and an
//! "Installed apps" entry for every Android app, its RegisteredApplications value, its file and
//! link associations (`HKCU\Software\Classes\wsa.*`) and notification settings; and Windows keeps
//! per-app records of its own (tiles, window sizes, privacy consent, caches keyed by the install
//! folder). [`remove_traces`] touches none of them while a WSA package is still registered (the
//! caller decides); [`remove_android_app_traces`] takes only those of one app Android no longer has.
use crate::config::{APPS_FOLDER_SETTING, EXE_NAME, LOCAL_DATA_FOLDER, PACKAGE_FAMILY};
use crate::paths::{local_app_data, package_data_folder, start_menu_programs};
use crate::shell_link::{self, LinkInfo, NewLink};
use crate::sys;
use crate::text::{Message, Result, msg, path_arg};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use wsa_lang::ids::{IDS_CTX_DELETE, IDS_UNKNOWN_ERROR};
use wsa_win::handle::RegRoot;
use wsa_win::settings::Store;

const CURRENT_VERSION: &str = r"Software\Microsoft\Windows\CurrentVersion";
const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;

/// Android's own apps that WsaClient leaves out and WSA-Rust puts in the Start menu.
pub const ANDROID_SETTINGS_PACKAGE: &str = "com.android.settings";
pub const ANDROID_FILES_PACKAGE: &str = "com.android.documentsui";

/// Set next to `SystemComponent=1` in an "Installed apps" entry that this app hid: only those are
/// shown again (C++: `WsaNextHidden`).
pub const HIDDEN_MARKER: &str = "WsaRustHidden";
/// The RegisteredApplications values of hidden apps meanwhile: `<settings key>\HiddenRegisteredApps`.
#[must_use]
pub fn hidden_registrations_key() -> String {
    crate::config::settings_subkey("HiddenRegisteredApps")
}
const REGISTERED_APPLICATIONS: &str = r"Software\RegisteredApplications";

/// What [`remove_traces`] deleted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TraceReport {
    /// .lnk files deleted.
    pub shortcuts: u32,
    /// Registry keys deleted (with their subkeys).
    pub keys: u32,
    /// Registry values deleted.
    pub values: u32,
}

/// `towlower`-style comparison helpers (Traces.cpp `Contains`, `StartsWith`): an empty part never matches.
#[must_use]
pub fn contains_ci(text: &str, part: &str) -> bool {
    !part.is_empty() && text.to_lowercase().contains(&part.to_lowercase())
}

#[must_use]
pub fn starts_with_ci(text: &str, prefix: &str) -> bool {
    if prefix.is_empty() {
        return false;
    }
    let mut t = text.chars().flat_map(char::to_lowercase);
    prefix.chars().flat_map(char::to_lowercase).all(|p| t.next() == Some(p))
}

/// An Android package name ("com.example.app"): letters, digits and '_' in two or more parts
/// joined by single dots, at most 255 characters (`IsPackageName`, `AndroidPackageName`).
#[must_use]
pub fn android_package_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 || name.starts_with('.') || name.ends_with('.') || !name.contains('.') {
        return false;
    }
    let mut previous = '\0';
    for c in name.chars() {
        let allowed = c.is_ascii_alphanumeric() || c == '_' || c == '.';
        if !allowed || (c == '.' && previous == '.') {
            return false;
        }
        previous = c;
    }
    true
}

/// The app a `wsa.*` ProgID opens: `"...\<family>\WsaClient.exe" /launch wsa://<package> %1`
/// (`LaunchedPackage`); empty when it is none.
#[must_use]
pub fn launched_package(command: &str) -> String {
    let Some(at) = command.find("wsa://") else {
        return String::new();
    };
    if !contains_ci(command, PACKAGE_FAMILY) {
        return String::new();
    }
    let rest = &command[at + 6..];
    rest[..rest.find([' ', '"', '/']).unwrap_or(rest.len())].to_owned()
}

/// A shortcut that starts an Android app (WsaClient through the package's alias) or a program of
/// the install folder (`StartsWsa`, the decision on what the link holds).
#[must_use]
pub fn link_starts_wsa(link: &LinkInfo, folder_prefix: &str) -> bool {
    contains_ci(&link.target, PACKAGE_FAMILY)
        || starts_with_ci(&link.target, folder_prefix)
        || (link.target.ends_with(r"\WsaClient.exe") && contains_ci(&link.arguments, "wsa://"))
}

/// The app name of a RegisteredApplications value pointing below `prefix`
/// (`<Uninstall>\<app>\Capabilities` -> `<app>`); `None` when it points elsewhere.
#[must_use]
pub fn registered_app<'a>(target: &'a str, prefix: &str) -> Option<&'a str> {
    if !starts_with_ci(target, prefix) || !target.is_char_boundary(prefix.len()) {
        return None;
    }
    let rest = &target[prefix.len()..];
    Some(&rest[..rest.find('\\').unwrap_or(rest.len())])
}

/// The consent store's form of a folder prefix ("C:#Program Files#WSA#").
#[must_use]
pub fn consent_prefix(folder_prefix: &str) -> String {
    folder_prefix.replace('\\', "#")
}

/// The MRT cache's form of a folder prefix ("C:%5CProgram Files%5CWSA%5C").
#[must_use]
pub fn mrt_prefix(folder_prefix: &str) -> String {
    folder_prefix.replace('\\', "%5C")
}

/// Deletes registry keys, values and shortcuts and counts them; failures other than "not found"
/// go to `log` (`Cleaner`).
pub(crate) struct Cleaner<'a> {
    root: RegRoot,
    log: &'a mut dyn FnMut(Message),
    report: TraceReport,
}

impl<'a> Cleaner<'a> {
    pub(crate) fn new(root: RegRoot, log: &'a mut dyn FnMut(Message)) -> Self {
        Self {
            root,
            log,
            report: TraceReport::default(),
        }
    }

    fn root_name(&self) -> &'static str {
        match self.root {
            RegRoot::CurrentUser => "HKCU",
            RegRoot::LocalMachine => "HKLM",
        }
    }

    pub(crate) fn key(&mut self, path: &str) {
        match crate::reg::delete_tree(self.root, path) {
            ERROR_SUCCESS => self.report.keys += 1,
            ERROR_FILE_NOT_FOUND => {}
            status => {
                let what = msg!(IDS_CTX_DELETE, format!(r"{}\{path}", self.root_name()));
                (self.log)(Message::error(what, status));
            }
        }
    }

    pub(crate) fn value(&mut self, path: &str, name: &str) {
        match crate::reg::delete_value(self.root, path, name) {
            None | Some(ERROR_FILE_NOT_FOUND) => {}
            Some(ERROR_SUCCESS) => self.report.values += 1,
            Some(status) => {
                let what = msg!(IDS_CTX_DELETE, format!(r"{}\{path}\{name}", self.root_name()));
                (self.log)(Message::error(what, status));
            }
        }
    }

    pub(crate) fn keys_starting_with(&mut self, parent: &str, prefix: &str) {
        for name in crate::reg::sub_keys(self.root, parent) {
            if starts_with_ci(&name, prefix) {
                self.key(&format!(r"{parent}\{name}"));
            }
        }
    }

    pub(crate) fn values_starting_with(&mut self, key: &str, prefix: &str) {
        for name in crate::reg::value_names(self.root, key) {
            if starts_with_ci(&name, prefix) {
                self.value(key, &name);
            }
        }
    }

    fn shortcut(&mut self, lnk: &Path) {
        match std::fs::remove_file(lnk) {
            Ok(()) => self.report.shortcuts += 1,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => (self.log)(Message::error(
                msg!(IDS_CTX_DELETE, path_arg(lnk)),
                e.raw_os_error().unwrap_or(0) as u32,
            )),
        }
    }

    pub(crate) fn report(&self) -> TraceReport {
        self.report
    }
}

/// The `.lnk` files directly in `folder` (or below it).
fn lnk_files(folder: &Path, recursive: bool) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                if recursive {
                    stack.push(path);
                }
            } else if kind.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
                found.push(path);
            }
        }
    }
    found
}

fn remove_shortcuts(clean: &mut Cleaner<'_>, folder: Option<PathBuf>, recursive: bool, folder_prefix: &str) {
    let Some(folder) = folder.filter(|f| f.is_dir()) else {
        return;
    };
    let found: Vec<PathBuf> = lnk_files(&folder, recursive)
        .into_iter()
        .filter(|lnk| shell_link::read(lnk).is_some_and(|l| link_starts_wsa(&l, folder_prefix)))
        .collect();
    for lnk in found {
        clean.shortcut(&lnk);
    }
}

/// Deletes the ProgIDs `ids` and the references to them in the per-user "Open with" lists of file
/// types (`class_keys`: the subkeys of `HKCU\Software\Classes`).
fn remove_prog_ids(clean: &mut Cleaner<'_>, class_keys: &[String], ids: &BTreeSet<String>) {
    if ids.is_empty() {
        return;
    }
    const CLASSES: &str = r"Software\Classes";
    for kind in class_keys.iter().filter(|k| k.starts_with('.')) {
        let open_with = format!(r"{CLASSES}\{kind}\OpenWithProgids");
        for value in crate::reg::value_names(RegRoot::CurrentUser, &open_with) {
            if ids.contains(&value) {
                clean.value(&open_with, &value);
            }
        }
    }
    for id in ids {
        clean.key(&format!(r"{CLASSES}\{id}"));
    }
}

fn hkcu_string(path: &str, name: Option<&str>) -> String {
    crate::reg::string_value(RegRoot::CurrentUser, path, name)
}

/// WsaClient's "Installed apps" entry of `package`: its icon in WSA's package data and its
/// `AndroidPackageName` (`IsAndroidAppEntry`).
fn is_android_app_entry(key: &str, package: &str) -> bool {
    contains_ci(
        &hkcu_string(key, Some("DisplayIcon")),
        &format!(r"\Packages\{PACKAGE_FAMILY}\"),
    ) && hkcu_string(key, Some("AndroidPackageName")) == package
}

fn uninstall_key() -> String {
    format!(r"{CURRENT_VERSION}\Uninstall")
}

/// The "Installed apps" entries of Android apps: their package names.
fn android_app_entries() -> BTreeSet<String> {
    let uninstall = uninstall_key();
    crate::reg::sub_keys(RegRoot::CurrentUser, &uninstall)
        .into_iter()
        .filter(|name| android_package_name(name) && is_android_app_entry(&format!(r"{uninstall}\{name}"), name))
        .collect()
}

/// The install folder as a prefix with one trailing separator; empty for no folder.
fn folder_prefix_of(folder: &Path) -> String {
    if folder.as_os_str().is_empty() {
        return String::new();
    }
    let mut prefix = wsa_win::release::lexically_normal(&folder.to_string_lossy());
    if !prefix.ends_with('\\') {
        prefix.push('\\');
    }
    prefix
}

/// Removes this user's traces of WSA (`RemoveTraces`). `folder` is the install folder (Windows
/// caches entries under its path). Never fails as a whole: what cannot be removed goes to `log`.
pub fn remove_traces(folder: &Path, log: &mut dyn FnMut(Message)) -> TraceReport {
    let mut clean = Cleaner::new(RegRoot::CurrentUser, log);
    let cv = CURRENT_VERSION;
    let family = PACKAGE_FAMILY;
    let app_prefix = format!("{family}!");
    let folder_prefix = folder_prefix_of(folder);

    // Android apps in "Installed apps": the entries whose icon lives in WSA's package data.
    let uninstall = uninstall_key();
    let packages_part = format!(r"\Packages\{family}\");
    let apps: BTreeSet<String> = crate::reg::sub_keys(RegRoot::CurrentUser, &uninstall)
        .into_iter()
        .filter(|name| {
            contains_ci(
                &hkcu_string(&format!(r"{uninstall}\{name}"), Some("DisplayIcon")),
                &packages_part,
            )
        })
        .collect();
    let capabilities_prefix = format!(r"{uninstall}\");
    for name in crate::reg::value_names(RegRoot::CurrentUser, REGISTERED_APPLICATIONS) {
        let target = hkcu_string(REGISTERED_APPLICATIONS, Some(&name));
        if registered_app(&target, &capabilities_prefix).is_some_and(|app| apps.contains(app)) {
            clean.value(REGISTERED_APPLICATIONS, &name);
        }
    }
    for app in &apps {
        clean.key(&format!(r"{uninstall}\{app}"));
    }

    // File and link associations: ProgIDs "wsa.<hash>" that open an Android app.
    let classes = r"Software\Classes";
    let class_keys = crate::reg::sub_keys(RegRoot::CurrentUser, classes);
    let prog_ids: BTreeSet<String> = class_keys
        .iter()
        .filter(|name| {
            starts_with_ci(name, "wsa.")
                && contains_ci(
                    &hkcu_string(&format!(r"{classes}\{name}\Shell\Open\Command"), None),
                    family,
                )
        })
        .cloned()
        .collect();
    remove_prog_ids(&mut clean, &class_keys, &prog_ids);

    // Per-app records named after the package.
    clean.keys_starting_with(&format!(r"{cv}\Notifications\Settings"), &app_prefix);
    clean.keys_starting_with(&format!(r"{cv}\Start\TileProperties"), &format!("P~{app_prefix}"));
    clean.keys_starting_with(r"Software\Microsoft\Phone\ShellUI\WindowSizing", &app_prefix);
    clean.key(&format!(r"{cv}\BackgroundAccessApplications\{family}"));
    let consent = format!(r"{cv}\CapabilityAccessManager\ConsentStore");
    let consent_folder = consent_prefix(&folder_prefix);
    for capability in crate::reg::sub_keys(RegRoot::CurrentUser, &consent) {
        clean.key(&format!(r"{consent}\{capability}\{family}"));
        clean.keys_starting_with(&format!(r"{consent}\{capability}\NonPackaged"), &consent_folder);
    }

    // WsaClient's App Paths entry.
    let app_path = format!(r"{cv}\App Paths\WsaClient.exe");
    if contains_ci(&hkcu_string(&app_path, None), family) {
        clean.key(&app_path);
    }

    // Windows' caches keyed by the install folder or the package.
    clean.values_starting_with(
        r"Software\Classes\Local Settings\Software\Microsoft\Windows\Shell\MuiCache",
        &folder_prefix,
    );
    clean.values_starting_with(
        r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Compatibility Assistant\Store",
        &folder_prefix,
    );
    let usage = format!(r"{cv}\Explorer\FeatureUsage");
    for kind in crate::reg::sub_keys(RegRoot::CurrentUser, &usage) {
        clean.values_starting_with(&format!(r"{usage}\{kind}"), &folder_prefix);
        clean.values_starting_with(&format!(r"{usage}\{kind}"), &app_prefix);
    }
    clean.keys_starting_with(r"Software\Classes\Local Settings\MrtCache", &mrt_prefix(&folder_prefix));

    // What this app kept out of Windows for these apps (#51).
    remove_shortcuts(&mut clean, hidden_shortcuts_folder(), false, &folder_prefix);
    clean.key(&hidden_registrations_key());

    // Shortcuts: Start menu, desktop, taskbar pins.
    remove_shortcuts(&mut clean, start_menu_programs(), true, &folder_prefix);
    remove_shortcuts(
        &mut clean,
        sys::known_folder(&sys::FOLDERID_Desktop, sys::KF_FLAG_DONT_VERIFY),
        false,
        &folder_prefix,
    );
    remove_shortcuts(
        &mut clean,
        sys::known_folder(&sys::FOLDERID_UserPinned, sys::KF_FLAG_DONT_VERIFY),
        true,
        &folder_prefix,
    );
    // The folder of Android apps (#53), once nothing else is in it.
    if let Some(apps_folder) = apps_start_menu_folder()
        && std::fs::remove_dir(&apps_folder).is_ok()
    {
        sys::notify_shell(sys::SHCNE_RMDIR, Some(&apps_folder));
    }
    let report = clean.report();
    if report.shortcuts != 0 || report.keys != 0 || report.values != 0 {
        sys::notify_shell(sys::SHCNE_ASSOCCHANGED, None);
    }
    report
}

/// The Android apps WsaClient keeps records of in Windows (an "Installed apps" entry, a link or
/// file association, an icon in WSA's package data), read without Android (`AndroidAppTraces`).
#[must_use]
pub fn android_app_traces() -> Vec<String> {
    let mut packages = android_app_entries();
    let classes = r"Software\Classes";
    for name in crate::reg::sub_keys(RegRoot::CurrentUser, classes) {
        if !starts_with_ci(&name, "wsa.") {
            continue;
        }
        let package = launched_package(&hkcu_string(&format!(r"{classes}\{name}\Shell\Open\Command"), None));
        if android_package_name(&package) {
            packages.insert(package);
        }
    }
    // "<package>.ico" in LocalState: WsaClient's icon of every app it lists.
    if let Some(data) = package_data_folder()
        && let Ok(entries) = std::fs::read_dir(data.join("LocalState"))
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|t| t.is_file())
                || !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ico"))
            {
                continue;
            }
            let package = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if android_package_name(&package) {
                packages.insert(package);
            }
        }
    }
    packages.into_iter().collect()
}

/// An Android app WSA can open by its package name, read without Android (`AndroidAppListed`).
#[must_use]
pub fn android_app_listed(package: &str) -> bool {
    if package == ANDROID_SETTINGS_PACKAGE || package == ANDROID_FILES_PACKAGE {
        return true;
    }
    android_package_name(package) && is_android_app_entry(&format!(r"{}\{package}", uninstall_key()), package)
}

/// Removes WsaClient's records of the Android app `package` (`RemoveAndroidAppTraces`); call it
/// only for a package Android does not have. Best effort: what stays is tried again next time.
pub fn remove_android_app_traces(package: &str) {
    if !android_package_name(package) {
        return;
    }
    let mut quiet = |_: Message| {};
    let mut clean = Cleaner::new(RegRoot::CurrentUser, &mut quiet);
    let entry = format!(r"{}\{package}", uninstall_key());
    let capabilities = format!(r"{entry}\Capabilities");
    if is_android_app_entry(&entry, package) {
        for name in crate::reg::value_names(RegRoot::CurrentUser, REGISTERED_APPLICATIONS) {
            if hkcu_string(REGISTERED_APPLICATIONS, Some(&name)).eq_ignore_ascii_case(&capabilities) {
                clean.value(REGISTERED_APPLICATIONS, &name);
            }
        }
        clean.key(&entry);
    }
    let classes = r"Software\Classes";
    let class_keys = crate::reg::sub_keys(RegRoot::CurrentUser, classes);
    let prog_ids: BTreeSet<String> = class_keys
        .iter()
        .filter(|name| {
            starts_with_ci(name, "wsa.")
                && launched_package(&hkcu_string(&format!(r"{classes}\{name}\Shell\Open\Command"), None)) == package
        })
        .cloned()
        .collect();
    remove_prog_ids(&mut clean, &class_keys, &prog_ids);
    clean.key(&format!(
        r"{CURRENT_VERSION}\Notifications\Settings\{PACKAGE_FAMILY}!{package}"
    ));
    let hidden = hidden_registrations_key();
    for name in crate::reg::value_names(RegRoot::CurrentUser, &hidden) {
        if hkcu_string(&hidden, Some(&name)).eq_ignore_ascii_case(&capabilities) {
            clean.value(&hidden, &name);
        }
    }
    if let Some(data) = package_data_folder() {
        let local = data.join("LocalState");
        let _ = std::fs::remove_file(local.join(format!("{package}.ico")));
        let _ = std::fs::remove_file(local.join(format!("{package}.png")));
        let _ = std::fs::remove_dir_all(local.join(package));
    }
    let report = clean.report();
    if report.keys != 0 || report.values != 0 {
        sys::notify_shell(sys::SHCNE_ASSOCCHANGED, None);
    }
}

/// `%LOCALAPPDATA%\WSA-Rust\Hidden apps` (`HiddenShortcutsFolder`).
#[must_use]
pub fn hidden_shortcuts_folder() -> Option<PathBuf> {
    local_app_data().map(|local| local.join(LOCAL_DATA_FOLDER).join("Hidden apps"))
}

/// The pure part of `IsAppsFolderName`: one folder name without the characters Windows refuses,
/// not "." or "..", no leading or trailing space, no trailing dot, at most 80 characters.
#[must_use]
pub fn apps_folder_name_shape(name: &str) -> bool {
    let length = name.encode_utf16().count();
    if name.is_empty()
        || length > 80
        || name == "."
        || name == ".."
        || name.ends_with(['.', ' '])
        || name.starts_with(' ')
    {
        return false;
    }
    !name.chars().any(|c| (c as u32) < 32 || "\\/:*?\"<>|".contains(c))
}

/// A usable name for the Start menu folder of Android apps, and never the Startup folder
/// (`IsAppsFolderName`).
#[must_use]
pub fn is_apps_folder_name(name: &str) -> bool {
    if !apps_folder_name_shape(name) {
        return false;
    }
    let (Some(programs), Some(startup)) = (
        start_menu_programs(),
        sys::known_folder(&sys::FOLDERID_Startup, sys::KF_FLAG_DONT_VERIFY),
    ) else {
        return true;
    };
    !crate::paths::same_folder(&programs.join(name), &startup)
}

/// The Start menu folder chosen for Android apps' shortcuts (`AppsStartMenuFolder`); `None` when
/// there is none.
#[must_use]
pub fn apps_start_menu_folder() -> Option<PathBuf> {
    let name = Store::user().read(APPS_FOLDER_SETTING, "");
    if !is_apps_folder_name(&name) {
        return None;
    }
    start_menu_programs().map(|p| p.join(name))
}

/// Hides (`hide`) or shows again WsaClient's "Installed apps" entries of Android apps and their
/// RegisteredApplications values (`HideAndroidAppEntries`); how many entries and values changed.
pub fn hide_android_app_entries(hide: bool) -> u32 {
    let mut changed = 0u32;
    let uninstall = uninstall_key();
    let apps = android_app_entries();
    for app in &apps {
        let entry = format!(r"{uninstall}\{app}");
        let system_component = crate::reg::dword_value(RegRoot::CurrentUser, &entry, "SystemComponent");
        let marker = crate::reg::dword_value(RegRoot::CurrentUser, &entry, HIDDEN_MARKER);
        // Hidden: whoever hid it, it stays as it is. Shown again: only what this app hid.
        if if hide {
            system_component == Some(1)
        } else {
            marker != Some(1)
        } {
            continue;
        }
        let Some(key) = crate::reg::open(RegRoot::CurrentUser, &entry, crate::reg::SET_VALUE) else {
            continue;
        };
        if hide {
            if !crate::reg::set_dword_in(&key, "SystemComponent", 1) {
                continue;
            }
            crate::reg::set_dword_in(&key, HIDDEN_MARKER, 1);
        } else {
            crate::reg::delete_value_in(&key, "SystemComponent");
            crate::reg::delete_value_in(&key, HIDDEN_MARKER);
        }
        changed += 1;
    }
    let hidden = hidden_registrations_key();
    if hide {
        let prefix = format!(r"{uninstall}\");
        for name in crate::reg::value_names(RegRoot::CurrentUser, REGISTERED_APPLICATIONS) {
            let target = hkcu_string(REGISTERED_APPLICATIONS, Some(&name));
            if !registered_app(&target, &prefix).is_some_and(|app| apps.contains(app)) {
                continue;
            }
            if Store::new(RegRoot::CurrentUser, &hidden).write(&name, &target).is_err() {
                continue;
            }
            if crate::reg::delete_key_value(RegRoot::CurrentUser, REGISTERED_APPLICATIONS, &name) == ERROR_SUCCESS {
                changed += 1;
            }
        }
    } else {
        for name in crate::reg::value_names(RegRoot::CurrentUser, &hidden) {
            let target = hkcu_string(&hidden, Some(&name));
            // Only for an entry that is still there: its app may have gone meanwhile.
            let present = !target.is_empty()
                && crate::reg::open(RegRoot::CurrentUser, &target, crate::reg::QUERY_VALUE).is_some();
            let restored = present
                && Store::new(RegRoot::CurrentUser, REGISTERED_APPLICATIONS)
                    .write(&name, &target)
                    .is_ok();
            if restored {
                changed += 1;
            }
            if restored || !present {
                crate::reg::delete_key_value(RegRoot::CurrentUser, &hidden, &name);
            }
        }
    }
    if changed != 0 {
        sys::notify_shell(sys::SHCNE_ASSOCCHANGED, None);
    }
    changed
}

fn launch_arguments(package: &str) -> String {
    format!("/launch wsa://{package}")
}

/// This user's shortcuts that start `package` (whatever their name), in the Start menu, the folder
/// of Android apps and among the hidden ones (`SystemAppShortcuts`).
fn system_app_shortcuts(package: &str) -> Vec<PathBuf> {
    let wanted = launch_arguments(package);
    let folders = [
        start_menu_programs(),
        apps_start_menu_folder(),
        hidden_shortcuts_folder(),
    ];
    let mut found = Vec::new();
    for folder in folders.into_iter().flatten().filter(|f| f.is_dir()) {
        for lnk in lnk_files(&folder, false) {
            if shell_link::read(&lnk).is_some_and(|l| l.arguments.eq_ignore_ascii_case(&wanted)) {
                found.push(lnk);
            }
        }
    }
    found
}

/// A Start menu entry for Android's Settings or Files, in the form of WsaClient's own entries
/// (alias, `/launch wsa://<package>`, AppUserModelID `<package>`); an earlier one is replaced
/// (`CreateSystemAppShortcut`).
pub fn create_system_app_shortcut(package: &str, name: &str, icon_file: &Path, icon_index: i32) -> Result<()> {
    let (Some(local), Some(programs)) = (local_app_data(), start_menu_programs()) else {
        return Err(Message::Id(IDS_UNKNOWN_ERROR));
    };
    let client = local
        .join(r"Microsoft\WindowsApps")
        .join(PACKAGE_FAMILY)
        .join("WsaClient.exe");
    for old in system_app_shortcuts(package) {
        let _ = std::fs::remove_file(old);
    }
    let lnk = programs.join(format!("{name}.lnk"));
    let arguments = launch_arguments(package);
    shell_link::create(
        &NewLink {
            target: &client,
            arguments: &arguments,
            icon: icon_file,
            icon_index,
            description: name,
            app_user_model_id: Some(package),
        },
        &lnk,
    )
    .map_err(|hr| Message::error(path_arg(&lnk), hr as u32))?;
    sys::notify_shell(sys::SHCNE_CREATE, Some(&lnk));
    Ok(())
}

/// Removes the entries made by [`create_system_app_shortcut`] (`RemoveSystemAppShortcut`).
pub fn remove_system_app_shortcut(package: &str) {
    for lnk in system_app_shortcuts(package) {
        if std::fs::remove_file(&lnk).is_ok() {
            sys::notify_shell(sys::SHCNE_DELETE, Some(&lnk));
        }
    }
}

const SHARE_ARGUMENTS: &str = "share";

/// Whether a link is this app's "Send to" entry: `WSA-Rust.exe share`.
#[must_use]
pub fn is_send_to_link(link: &LinkInfo) -> bool {
    Path::new(&link.target)
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(EXE_NAME))
        && link.arguments.eq_ignore_ascii_case(SHARE_ARGUMENTS)
}

fn send_to_shortcuts() -> Vec<PathBuf> {
    let Some(folder) = sys::known_folder(&sys::FOLDERID_SendTo, sys::KF_FLAG_DONT_VERIFY).filter(|f| f.is_dir()) else {
        return Vec::new();
    };
    lnk_files(&folder, false)
        .into_iter()
        .filter(|lnk| shell_link::read(lnk).is_some_and(|l| is_send_to_link(&l)))
        .collect()
}

/// A translation may hold a character file names cannot: those become spaces.
#[must_use]
pub fn file_name_of(name: &str) -> String {
    name.chars()
        .map(|c| {
            if (c as u32) < 32 || "\\/:*?\"<>|".contains(c) {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// "Send to > <name>" for this user (#93): `exe share` (`CreateSendToShortcut`).
pub fn create_send_to_shortcut(name: &str, exe: &Path) -> Result<()> {
    let Some(send_to) = sys::known_folder(&sys::FOLDERID_SendTo, sys::KF_FLAG_DONT_VERIFY).filter(|_| !name.is_empty())
    else {
        return Err(Message::Id(IDS_UNKNOWN_ERROR));
    };
    for old in send_to_shortcuts() {
        let _ = std::fs::remove_file(old);
    }
    let lnk = send_to.join(format!("{}.lnk", file_name_of(name)));
    shell_link::create(
        &NewLink {
            target: exe,
            arguments: SHARE_ARGUMENTS,
            icon: exe,
            icon_index: 1,
            description: name,
            app_user_model_id: None,
        },
        &lnk,
    )
    .map_err(|hr| Message::error(path_arg(&lnk), hr as u32))?;
    sys::notify_shell(sys::SHCNE_CREATE, Some(&lnk));
    Ok(())
}

/// Removes the "Send to" entry (`RemoveSendToShortcut`).
pub fn remove_send_to_shortcut() {
    for lnk in send_to_shortcuts() {
        if std::fs::remove_file(&lnk).is_ok() {
            sys::notify_shell(sys::SHCNE_DELETE, Some(&lnk));
        }
    }
}

/// Total size of the files below `folder` (0 when it does not exist).
#[must_use]
pub fn folder_size(folder: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}

fn remove_all(path: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

/// Deletes `path` (file or folder tree), retrying locked files once a second for up to `seconds`
/// (`DeleteWithRetry`: disks of a VM that has just stopped stay locked a few seconds).
pub fn delete_with_retry(path: &Path, seconds: u32) -> Result<()> {
    let mut last = 0u32;
    for attempt in 0.. {
        if std::fs::symlink_metadata(path).is_err() {
            return Ok(());
        }
        match remove_all(path) {
            Ok(()) => return Ok(()),
            Err(e) => last = e.raw_os_error().unwrap_or(0) as u32,
        }
        if attempt >= seconds {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    Err(Message::error(msg!(IDS_CTX_DELETE, path_arg(path)), last))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_names() {
        assert!(android_package_name("com.example.app"));
        assert!(android_package_name("a_b.c1"));
        assert!(!android_package_name("single"));
        assert!(!android_package_name(".com.x"));
        assert!(!android_package_name("com.x."));
        assert!(!android_package_name("com..x"));
        assert!(!android_package_name("com.x/y"));
        assert!(!android_package_name("com.ex-ample"));
        assert!(!android_package_name(&format!("a.{}", "b".repeat(254))));
    }

    #[test]
    fn launched_packages() {
        let family = PACKAGE_FAMILY;
        assert_eq!(
            launched_package(&format!(
                r#""C:\Users\u\AppData\Local\Microsoft\WindowsApps\{family}\WsaClient.exe" /launch wsa://com.a.b "%1""#
            )),
            "com.a.b"
        );
        assert_eq!(
            launched_package(&format!(r"C:\x\{family}\WsaClient.exe /launch wsa://com.a.b/x")),
            "com.a.b"
        );
        assert_eq!(launched_package("C:\\Other\\app.exe wsa://com.a.b"), "");
        assert_eq!(launched_package(&format!(r"C:\x\{family}\WsaClient.exe /launch")), "");
    }

    #[test]
    fn case_insensitive_helpers() {
        assert!(contains_ci("C:\\PROGRAM FILES\\x", "program files"));
        assert!(!contains_ci("abc", ""));
        assert!(starts_with_ci("Wsa.123", "wsa."));
        assert!(!starts_with_ci("ws", "wsa."));
        assert!(!starts_with_ci("anything", ""));
    }

    #[test]
    fn links_that_start_wsa() {
        let prefix = r"C:\Program Files\WSA\";
        let link = |target: &str, arguments: &str| LinkInfo {
            target: target.into(),
            arguments: arguments.into(),
            ..Default::default()
        };
        assert!(link_starts_wsa(
            &link(&format!(r"C:\x\{PACKAGE_FAMILY}\WsaClient.exe"), ""),
            prefix
        ));
        assert!(link_starts_wsa(&link(r"c:\program files\wsa\WSA-Rust.exe", ""), prefix));
        assert!(link_starts_wsa(
            &link(r"D:\old\WsaClient.exe", "/launch WSA://x.y"),
            prefix
        ));
        assert!(!link_starts_wsa(&link(r"D:\old\WsaClient.exe", "/launch"), prefix));
        assert!(!link_starts_wsa(&link(r"C:\Windows\notepad.exe", ""), ""));
        assert!(is_send_to_link(&link(r"C:\Program Files\WSA\wsa-rust.exe", "SHARE")));
        assert!(!is_send_to_link(&link(
            r"C:\Program Files\WSA-Next\WSA-Next.exe",
            "share"
        )));
    }

    #[test]
    fn prefixes_and_registered_apps() {
        let prefix = r"C:\Program Files\WSA\";
        assert_eq!(consent_prefix(prefix), "C:#Program Files#WSA#");
        assert_eq!(mrt_prefix(prefix), "C:%5CProgram Files%5CWSA%5C");
        let uninstall = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\";
        assert_eq!(
            registered_app(&format!(r"{uninstall}com.a.b\Capabilities"), uninstall),
            Some("com.a.b")
        );
        assert_eq!(registered_app(r"Software\Clients\x", uninstall), None);
        assert_eq!(folder_prefix_of(Path::new(r"C:\Program Files\WSA")), prefix);
        assert_eq!(folder_prefix_of(Path::new("")), "");
    }

    #[test]
    fn apps_folder_names() {
        assert!(apps_folder_name_shape("Android apps"));
        assert!(!apps_folder_name_shape(""));
        assert!(!apps_folder_name_shape(" x"));
        assert!(!apps_folder_name_shape("x."));
        assert!(!apps_folder_name_shape("a/b"));
        assert!(!apps_folder_name_shape(".."));
        assert!(!apps_folder_name_shape(&"x".repeat(81)));
        assert!(apps_folder_name_shape(&"x".repeat(80)));
        assert_eq!(file_name_of("Android: app?"), "Android  app ");
    }

    #[test]
    fn cleaner_in_a_throwaway_key() {
        let base = format!(r"Software\KVC\WSA-Core-Test-Clean-{}", std::process::id());
        let store = Store::new(RegRoot::CurrentUser, &base);
        store.write("wsa.1", "x").unwrap();
        store.write("WSA.2", "x").unwrap();
        store.write("other", "x").unwrap();
        Store::new(RegRoot::CurrentUser, &format!(r"{base}\P~Fam!a"))
            .write("v", "1")
            .unwrap();
        Store::new(RegRoot::CurrentUser, &format!(r"{base}\Keep"))
            .write("v", "1")
            .unwrap();
        let mut logged = Vec::new();
        let mut log = |m: Message| logged.push(m);
        let mut clean = Cleaner::new(RegRoot::CurrentUser, &mut log);
        clean.values_starting_with(&base, "wsa.");
        clean.keys_starting_with(&base, "p~fam!");
        clean.key(&format!(r"{base}\Missing"));
        clean.value(&base, "missing");
        let report = clean.report();
        assert_eq!(
            report,
            TraceReport {
                shortcuts: 0,
                keys: 1,
                values: 2
            }
        );
        assert!(logged.is_empty());
        assert_eq!(crate::reg::value_names(RegRoot::CurrentUser, &base), ["other"]);
        assert_eq!(crate::reg::sub_keys(RegRoot::CurrentUser, &base), ["Keep"]);
        crate::reg::delete_tree(RegRoot::CurrentUser, &base);
    }

    #[test]
    fn delete_with_retry_and_folder_size() {
        let dir = crate::unpack::tests::scratch("delete");
        std::fs::create_dir_all(dir.join("a").join("b")).unwrap();
        std::fs::write(dir.join("a").join("b").join("f"), [0u8; 10]).unwrap();
        std::fs::write(dir.join("g"), [0u8; 5]).unwrap();
        assert_eq!(folder_size(&dir), 15);
        assert_eq!(folder_size(&dir.join("missing")), 0);
        delete_with_retry(&dir.join("g"), 0).unwrap();
        delete_with_retry(&dir, 0).unwrap();
        assert!(!dir.exists());
        delete_with_retry(&dir, 0).unwrap();
    }
}
