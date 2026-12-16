// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Android apps in Windows (#51, #53; port of `legacy/src/apk/AppsInWindows.{h,cpp}`, and of
//! `LauncherAppsIn` / `CollectLauncherApps` of `legacy/src/apk/Transfer.cpp`, which it needs).
//! WsaClient puts every Android app in the Start menu and in Settings > Apps. With the setting
//! "AppsInWindows" off the background host keeps them out as they come (shortcuts moved to the
//! hidden folder, "Installed apps" entries hidden); with a Start menu folder chosen for them, it
//! moves WsaClient's shortcuts into that folder. The apps stay installed in Android either way.
#![allow(unsafe_code)]

use crate::paths::{same_folder, start_menu_programs};
use crate::processes::wsa_client_alias;
use crate::shell_link;
use crate::sys;
use crate::traces::{apps_start_menu_folder, hidden_shortcuts_folder, hide_android_app_entries};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, ReadDirectoryChangesW,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects};
use wsa_hyperv::StopToken;
use wsa_win::com::ComApartment;
use wsa_win::handle::RegRoot;

/// One of WSA's Start menu shortcuts of Android apps (`LauncherApp`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LauncherApp {
    pub package: String,
    /// The shortcut's name, as the Start menu shows it.
    pub label: String,
    pub shortcut: PathBuf,
    /// The shortcut's icon file and index.
    pub icon: PathBuf,
    pub icon_index: i32,
    /// WsaClient's own form: `/launch wsa://<package>` through the package's alias.
    pub wsa_alias: bool,
}

/// The package a shortcut's arguments start ("... wsa://<package>[ "/]..."); `None` for none and
/// for "system" (WSA-Rust's own entry starting Android itself).
#[must_use]
pub fn shortcut_package(arguments: &str) -> Option<String> {
    let at = arguments.find("wsa://")?;
    let rest = &arguments[at + 6..];
    let package = &rest[..rest.find([' ', '"', '/']).unwrap_or(rest.len())];
    (!package.is_empty() && package != "system").then(|| package.to_owned())
}

/// The shortcut is WsaClient's own form: exactly `/launch wsa://<package>` and the target is the
/// alias (compared without case).
#[must_use]
pub fn is_wsa_alias_link(link: &shell_link::LinkInfo, package: &str, alias: Option<&Path>) -> bool {
    alias.is_some_and(|alias| {
        link.arguments == format!("/launch wsa://{package}")
            && link.target.eq_ignore_ascii_case(&alias.to_string_lossy())
    })
}

fn collect_launcher_apps(folder: &Path, alias: Option<&Path>, found: &mut Vec<LauncherApp>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "lnk") {
            continue;
        }
        let Some(link) = shell_link::read(&path) else { continue };
        let Some(package) = shortcut_package(&link.arguments) else {
            continue;
        };
        // A shortcut in two folders for a moment (moved while WsaClient wrote it again): once.
        if found.iter().any(|app| app.package == package) {
            continue;
        }
        let wsa_alias = is_wsa_alias_link(&link, &package, alias);
        found.push(LauncherApp {
            label: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            icon: PathBuf::from(&link.icon),
            icon_index: link.icon_index,
            shortcut: path,
            wsa_alias,
            package,
        });
    }
}

/// WSA's shortcuts of Android apps read from one folder (`LauncherAppsIn`).
#[must_use]
pub fn launcher_apps_in(folder: &Path) -> Vec<LauncherApp> {
    let mut found = Vec::new();
    collect_launcher_apps(folder, wsa_client_alias().as_deref(), &mut found);
    found
}

/// WSA's shortcuts in the Start menu, the folder chosen for them and the hidden ones, in that
/// order (`LauncherApps`).
#[must_use]
pub fn launcher_apps() -> Vec<LauncherApp> {
    let alias = wsa_client_alias();
    let mut found = Vec::new();
    for folder in [
        start_menu_programs(),
        apps_start_menu_folder(),
        hidden_shortcuts_folder(),
    ]
    .into_iter()
    .flatten()
    {
        collect_launcher_apps(&folder, alias.as_deref(), &mut found);
    }
    found
}

/// Moves `lnk` into `to`. A shortcut of the same name already there stays when it is newer
/// (WsaClient wrote it again meanwhile), and `lnk` goes. False while its writer still has it open
/// (`PlaceShortcut`).
pub fn place_shortcut(lnk: &Path, to: &Path) -> bool {
    let Some(name) = lnk.file_name() else { return false };
    let target = to.join(name);
    let times = (
        std::fs::metadata(&target).and_then(|m| m.modified()),
        std::fs::metadata(lnk).and_then(|m| m.modified()),
    );
    if let (Ok(target_time), Ok(lnk_time)) = times
        && target_time >= lnk_time
    {
        if std::fs::remove_file(lnk).is_err() {
            return false;
        }
        sys::notify_shell(sys::SHCNE_DELETE, Some(lnk));
        return true;
    }
    let _ = std::fs::create_dir_all(to);
    const MOVEFILE_COPY_ALLOWED: u32 = 2;
    if sys::move_file(
        lnk,
        Some(&target),
        sys::MOVEFILE_REPLACE_EXISTING | MOVEFILE_COPY_ALLOWED,
    )
    .is_err()
    {
        return false;
    }
    sys::notify_shell(sys::SHCNE_DELETE, Some(lnk));
    sys::notify_shell(sys::SHCNE_CREATE, Some(&target));
    true
}

/// One pass: WsaClient's shortcuts moved where they belong now (`hide`: the hidden folder; else
/// the chosen Start menu folder, else the Start menu), and the "Installed apps" entries hidden or
/// shown with them. How many things changed (`PlaceAndroidApps`).
pub fn place_android_apps(hide: bool) -> u32 {
    let _com = ComApartment::mta();
    let start = start_menu_programs();
    let group = apps_start_menu_folder();
    let hidden = hidden_shortcuts_folder();
    let shown = group.clone().or_else(|| start.clone());
    let to = if hide { hidden.clone() } else { shown };
    let mut changed = 0u32;
    for from in [start, group, hidden].into_iter().flatten() {
        for app in launcher_apps_in(&from) {
            // WsaClient's own entries, and WSA-Rust's of Android's Settings and Files, made the
            // same way: hidden with the apps too (#138).
            if !app.wsa_alias {
                continue;
            }
            let Some(to) = to.as_deref() else { continue };
            if same_folder(&from, to) {
                continue;
            }
            if place_shortcut(&app.shortcut, to) {
                changed += 1;
            }
        }
    }
    changed + hide_android_app_entries(hide)
}

/// A Start menu folder no longer chosen for Android apps: WsaClient's shortcuts in it go back to
/// the Start menu, and the folder goes once nothing else is in it (`ReleaseAppsFolder`).
pub fn release_apps_folder(folder: &Path) {
    let _com = ComApartment::mta();
    let Some(start) = start_menu_programs() else { return };
    if folder.as_os_str().is_empty() || same_folder(folder, &start) {
        return;
    }
    for app in launcher_apps_in(folder) {
        if app.wsa_alias {
            place_shortcut(&app.shortcut, &start);
        }
    }
    if std::fs::remove_dir(folder).is_ok() {
        sys::notify_shell(sys::SHCNE_RMDIR, Some(folder)); // only when empty
    }
}

struct Event(HANDLE);

impl Event {
    fn new(manual: bool) -> Option<Self> {
        // SAFETY: an unnamed event with default security.
        let handle = unsafe { CreateEventW(std::ptr::null(), i32::from(manual), 0, std::ptr::null()) };
        (!handle.is_null()).then_some(Self(handle))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: an event created by `new` and owned here.
        unsafe { CloseHandle(self.0) };
    }
}

/// The background host while Android apps are hidden or kept in a folder: places them at once,
/// and again each time WsaClient writes a shortcut, an entry or a registration (directory and
/// registry change notifications, no polling), until `stop` (`RunAppsPlacing`).
pub fn run_apps_placing(stop: &StopToken, hide: bool) {
    let _com = ComApartment::mta();
    let Some(stopped) = Event::new(true) else { return };
    let raw = stopped.0 as usize;
    let _on_stop = stop.on_stop(move || {
        // SAFETY: the event outlives this guard, which deregisters the callback before the event
        // is closed.
        unsafe { SetEvent(raw as HANDLE) };
    });
    // WsaClient writes "<label>.lnk" in the Start menu's Programs folder, its "Installed apps"
    // entry below Uninstall, and the entry's registration in RegisteredApplications.
    const FILE_LIST_DIRECTORY: u32 = 1;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    let folder = start_menu_programs().and_then(|start| {
        std::fs::OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .share_mode(7)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
            .open(start)
            .ok()
    });
    let (Some(folder_changed), Some(entries_changed), Some(defaults_changed)) =
        (Event::new(true), Event::new(false), Event::new(false))
    else {
        return;
    };
    // SAFETY: OVERLAPPED is plain data; zeroed is its initial state.
    let mut overlapped: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
    overlapped.hEvent = folder_changed.0;
    let mut changes = vec![0u32; 1024]; // 4 KiB, DWORD-aligned; not read: any change means a new pass
    let entries = crate::reg::open(
        RegRoot::CurrentUser,
        r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
        crate::reg::NOTIFY,
    );
    let defaults = crate::reg::open(
        RegRoot::CurrentUser,
        r"Software\RegisteredApplications",
        crate::reg::NOTIFY,
    );
    let (mut folder_armed, mut entries_armed, mut defaults_armed) = (false, false, false);
    loop {
        // Armed before each pass, so that nothing written during it is missed.
        if !folder_armed && let Some(folder) = &folder {
            // SAFETY: an event owned above.
            unsafe { ResetEvent(folder_changed.0) };
            // SAFETY: a directory handle opened for overlapped I/O; the buffer and the OVERLAPPED
            // live (boxed, not moved) until the operation completes or is canceled below.
            folder_armed = unsafe {
                ReadDirectoryChangesW(
                    folder.as_raw_handle(),
                    changes.as_mut_ptr().cast(),
                    (changes.len() * 4) as u32,
                    0,
                    FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_LAST_WRITE,
                    std::ptr::null_mut(),
                    &raw mut *overlapped,
                    None,
                )
            } != 0;
        }
        if !entries_armed && let Some(key) = &entries {
            entries_armed = crate::reg::notify_change(key, entries_changed.0, true, true);
        }
        if !defaults_armed && let Some(key) = &defaults {
            defaults_armed = crate::reg::notify_change(key, defaults_changed.0, false, false);
        }
        let n = place_android_apps(hide);
        if n != 0 && hide {
            crate::hooks::log(&format!(
                "apps in Windows: {n} shortcuts, entries or registrations of Android apps hidden"
            ));
        } else if n != 0 {
            crate::hooks::log(&format!(
                "apps in Windows: {n} shortcuts of Android apps moved to their Start menu folder"
            ));
        }
        let events = [stopped.0, folder_changed.0, entries_changed.0, defaults_changed.0];
        // SAFETY: four open event handles.
        let wait = unsafe { WaitForMultipleObjects(4, events.as_ptr(), 0, INFINITE) };
        if wait == WAIT_OBJECT_0 + 1 {
            if let Some(folder) = &folder {
                let mut bytes = 0u32;
                // SAFETY: the operation armed above on this handle, completed.
                unsafe { GetOverlappedResult(folder.as_raw_handle(), &raw const *overlapped, &raw mut bytes, 0) };
            }
            folder_armed = false;
        } else if wait == WAIT_OBJECT_0 + 2 {
            entries_armed = false;
        } else if wait == WAIT_OBJECT_0 + 3 {
            defaults_armed = false;
        } else {
            break; // stopped (or the wait failed)
        }
    }
    if folder_armed && let Some(folder) = &folder {
        let mut bytes = 0u32;
        // SAFETY: cancels the pending operation on this handle and waits for it to finish, so the
        // buffer and the OVERLAPPED are no longer in use when they are dropped.
        unsafe {
            CancelIoEx(folder.as_raw_handle(), &raw const *overlapped);
            GetOverlappedResult(folder.as_raw_handle(), &raw const *overlapped, &raw mut bytes, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_link::{LinkInfo, NewLink};

    #[test]
    fn packages_of_shortcuts() {
        assert_eq!(shortcut_package("/launch wsa://com.a.b").as_deref(), Some("com.a.b"));
        assert_eq!(
            shortcut_package("/launch wsa://com.a.b \"%1\"").as_deref(),
            Some("com.a.b")
        );
        assert_eq!(shortcut_package("/launch wsa://system"), None);
        assert_eq!(shortcut_package("/launch wsa://"), None);
        assert_eq!(shortcut_package("share"), None);
        let alias = Path::new(r"C:\Users\u\AppData\Local\Microsoft\WindowsApps\fam\WsaClient.exe");
        let link = LinkInfo {
            target: alias.to_string_lossy().to_uppercase(),
            arguments: "/launch wsa://com.a.b".into(),
            ..LinkInfo::default()
        };
        assert!(is_wsa_alias_link(&link, "com.a.b", Some(alias)));
        assert!(!is_wsa_alias_link(&link, "com.a.b", None));
        let other = LinkInfo {
            arguments: "/launch wsa://com.a.b extra".into(),
            ..link
        };
        assert!(!is_wsa_alias_link(&other, "com.a.b", Some(alias)));
    }

    #[test]
    fn collects_and_places_shortcuts_in_temporary_folders() {
        let dir = crate::unpack::tests::scratch("apps");
        let (from, to) = (dir.join("from"), dir.join("to"));
        std::fs::create_dir_all(&from).unwrap();
        let alias = dir.join("WsaClient.exe");
        let make = |name: &str, package: &str| {
            shell_link::create(
                &NewLink {
                    target: &alias,
                    arguments: &format!("/launch wsa://{package}"),
                    icon: &alias,
                    icon_index: 0,
                    description: name,
                    app_user_model_id: None,
                },
                &from.join(format!("{name}.lnk")),
            )
            .unwrap();
        };
        make("App", "com.a.b");
        make("Again", "com.a.b");
        make("System", "system");
        let mut found = Vec::new();
        collect_launcher_apps(&from, Some(&alias), &mut found);
        assert_eq!(found.len(), 1);
        assert!(found[0].wsa_alias);
        assert!(place_shortcut(&found[0].shortcut, &to));
        assert!(to.join(format!("{}.lnk", found[0].label)).exists());
        assert!(!found[0].shortcut.exists());
        // A newer one already there stays; the older one goes.
        let label = found[0].label.clone();
        make(&label, "com.a.b");
        make_newer(&to.join(format!("{label}.lnk")));
        assert!(place_shortcut(&from.join(format!("{label}.lnk")), &to));
        assert!(!from.join(format!("{label}.lnk")).exists());
        assert!(to.join(format!("{label}.lnk")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn make_newer(path: &Path) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();
    }
}
