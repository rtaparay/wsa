// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The background host as the commands see it ([`HostLink`]) and the settings it follows: the
//! getters and setters of `legacy/src/host/Host.cpp`. A setting is written to the app's key, then
//! a running host reads its settings again; without one the C++ started it when the setting
//! needs it.
//!
//! [`Background`] is the host of this session (`wsa-host`); the tests have one of their own.
use crate::system::System;
use std::path::{Path, PathBuf};
use wsa_bridges::folders::{WINDOWS_DRIVES_SETTING, WINDOWS_FOLDERS_SETTING};
use wsa_core::config::APPS_FOLDER_SETTING;
use wsa_core::{Message, Result};
use wsa_keymap::KEYMAPPER_SETTING;
use wsa_lang::ids::{IDS_APPS_FOLDER_BAD, IDS_ERR_WINDOWS_FOLDER, IDS_SYS_BT_UNOFFICIAL};
use wsa_win::settings::Store;

/// What a command asks of the background host of this session.
pub trait HostLink: Sync {
    /// `Host::Running`.
    fn running(&self) -> bool;
    /// `Host::Start`: starts it unless it runs.
    fn start(&self) -> Result<()>;
    /// `Signal(kReloadEvent)`: the running host reads its settings again.
    fn reload(&self);
    /// `RequestHostRegistration`: the host opens Google's registration page, at once or as soon as
    /// Android hands the device ID over. False without a host.
    fn request_registration(&self) -> bool;
}

/// The background host of this session.
#[derive(Debug, Clone, Copy, Default)]
pub struct Background;

impl HostLink for Background {
    fn running(&self) -> bool {
        wsa_host::running()
    }
    fn start(&self) -> Result<()> {
        wsa_host::start()
    }
    fn reload(&self) {
        wsa_host::reload();
    }
    fn request_registration(&self) -> bool {
        wsa_host::events::request_registration()
    }
}

const BLUETOOTH: &str = "Bluetooth";
const TRAY: &str = "Tray";
const NFC: &str = "Nfc";
const NFC_READER: &str = "NfcReader";
const ELEVATION: &str = "Elevation";
const ELEVATION_SU: &str = "ElevationSu";
const STOP_WITH_LAST_WINDOW: &str = "StopWithLastWindow";
const ANDROID_DRIVE: &str = "AndroidDrive";
const ANDROID_PROXY: &str = "AndroidProxy";
const APPS_IN_WINDOWS: &str = "AppsInWindows";
const HELLO_REMEMBER: &str = "HelloRemember";

fn on(store: &Store, name: &str, default: bool) -> bool {
    store.read_dword(name, u32::from(default)) != 0
}

/// `Settings::WriteDword`: a failure is not reported, as in the C++.
fn set(store: &Store, name: &str, value: u32) {
    let _ = store.write_dword(name, value);
}

/// A running host reads its settings again; otherwise it is started when `needed`.
fn apply(sys: &dyn System, needed: bool) -> Result<()> {
    let host = sys.host();
    if host.running() {
        host.reload();
        Ok(())
    } else if needed {
        host.start()
    } else {
        Ok(())
    }
}

pub fn bluetooth_enabled(store: &Store) -> bool {
    on(store, BLUETOOTH, false)
}

/// Bluetooth for Android; the host is started either way, as in the C++ (`SetBluetoothEnabled`).
pub fn set_bluetooth_enabled(sys: &dyn System, enabled: bool) -> Result<()> {
    set(sys.store(), BLUETOOTH, u32::from(enabled));
    apply(sys, true)
}

/// The host's icon in the notification area.
pub fn tray_enabled(store: &Store) -> bool {
    on(store, TRAY, true)
}

pub fn set_tray_enabled(sys: &dyn System, enabled: bool) -> Result<()> {
    set(sys.store(), TRAY, u32::from(enabled));
    apply(sys, false)
}

pub fn nfc_enabled(store: &Store) -> bool {
    on(store, NFC, false)
}

/// The reader chosen; empty: the contactless ones.
pub fn nfc_reader(store: &Store) -> String {
    store.read(NFC_READER, "")
}

pub fn set_nfc_enabled(sys: &dyn System, enabled: bool) -> Result<()> {
    if enabled && !sys.official_features() {
        return Err(Message::Id(IDS_SYS_BT_UNOFFICIAL));
    }
    set(sys.store(), NFC, u32::from(enabled));
    apply(sys, enabled)
}

pub fn set_nfc_reader(sys: &dyn System, reader: &str) {
    let _ = sys.store().write(NFC_READER, reader);
    let _ = apply(sys, false);
}

/// WSA's developer mode: the setting WSA reads at Android's start, and a running Android at once.
/// True when a running Android took it.
pub fn set_developer_mode(sys: &dyn System, enabled: bool) -> Result<bool> {
    sys.set_developer_mode(enabled)?;
    let live = sys.apply_developer_mode(enabled);
    let _ = apply(sys, enabled); // the adb relay follows the setting
    Ok(live)
}

/// Magisk mode and KernelSU-Next mode: three values each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootMode {
    setting: &'static str,
    /// An "off" Android has not confirmed yet.
    off_pending: &'static str,
    /// The state Android last confirmed: 0, 1 or [`UNCONFIRMED`].
    in_android: &'static str,
}

pub const MAGISK: RootMode = RootMode {
    setting: "ElevationMagisk",
    off_pending: "MagiskOffPending",
    in_android: "MagiskInAndroid",
};
pub const KERNELSU: RootMode = RootMode {
    setting: "ElevationKernelSu",
    off_pending: "KernelSuOffPending",
    in_android: "KernelSuInAndroid",
};
/// Changed since: Android has not said yet.
const UNCONFIRMED: u32 = 2;

pub fn mode_enabled(store: &Store, mode: RootMode) -> bool {
    on(store, mode.setting, false)
}

/// Android's last confirmation; `None` while a change waits for it.
pub fn mode_in_android(store: &Store, mode: RootMode) -> Option<bool> {
    match store.read_dword(mode.in_android, 0) {
        UNCONFIRMED => None,
        state => Some(state != 0),
    }
}

fn set_mode(store: &Store, mode: RootMode, enabled: bool) {
    if !enabled && mode_enabled(store, mode) {
        set(store, mode.off_pending, 1);
    }
    if enabled {
        set(store, mode.off_pending, 0);
    }
    set(store, mode.in_android, UNCONFIRMED);
    set(store, mode.setting, u32::from(enabled));
}

/// `SetMagiskEnabled` / `SetKernelSuEnabled`: one of the two at a time.
pub fn set_mode_enabled(sys: &dyn System, mode: RootMode, enabled: bool) -> Result<()> {
    let store = sys.store();
    let other = if mode == MAGISK { KERNELSU } else { MAGISK };
    if enabled && mode_enabled(store, other) {
        set_mode(store, other, false);
    }
    set_mode(store, mode, enabled);
    apply(sys, true)
}

pub fn elevation_enabled(store: &Store) -> bool {
    on(store, ELEVATION, false)
}

/// Root for Android apps. A mode that is on follows it in Android, which has to confirm.
pub fn set_elevation_enabled(sys: &dyn System, enabled: bool) -> Result<()> {
    let store = sys.store();
    for mode in [MAGISK, KERNELSU] {
        if mode_enabled(store, mode) {
            if !enabled {
                set(store, mode.off_pending, 1);
            }
            set(store, mode.in_android, UNCONFIRMED);
        }
    }
    set(store, ELEVATION, u32::from(enabled));
    apply(sys, true)
}

pub fn elevation_su_enabled(store: &Store) -> bool {
    on(store, ELEVATION_SU, false)
}

pub fn set_elevation_su_enabled(sys: &dyn System, enabled: bool) -> Result<()> {
    set(sys.store(), ELEVATION_SU, u32::from(enabled));
    apply(sys, false)
}

pub fn hello_remember_minutes(store: &Store) -> u32 {
    store.read_dword(HELLO_REMEMBER, 0)
}

/// The Windows Hello bridge reads it for every request: no reload.
pub fn set_hello_remember_minutes(store: &Store, minutes: u32) {
    set(store, HELLO_REMEMBER, minutes);
}

pub fn stop_with_last_window(store: &Store) -> bool {
    on(store, STOP_WITH_LAST_WINDOW, false)
}

/// It and keeping Android running exclude each other.
pub fn set_stop_with_last_window(sys: &dyn System, enabled: bool) -> Result<()> {
    if enabled {
        sys.set_keep_android_running(false)?;
    }
    set(sys.store(), STOP_WITH_LAST_WINDOW, u32::from(enabled));
    apply(sys, enabled)
}

pub fn set_keep_android_running(sys: &dyn System, enabled: bool) -> Result<()> {
    sys.set_keep_android_running(enabled)?;
    if enabled && stop_with_last_window(sys.store()) {
        set_stop_with_last_window(sys, false)
    } else {
        Ok(())
    }
}

pub fn keymapper_enabled(store: &Store) -> bool {
    on(store, KEYMAPPER_SETTING, true)
}

pub fn set_keymapper(sys: &dyn System, enabled: bool) -> Result<()> {
    set(sys.store(), KEYMAPPER_SETTING, u32::from(enabled));
    apply(sys, enabled)
}

pub fn android_proxy_enabled(store: &Store) -> bool {
    on(store, ANDROID_PROXY, false)
}

pub fn set_android_proxy(sys: &dyn System, enabled: bool) -> Result<()> {
    set(sys.store(), ANDROID_PROXY, u32::from(enabled));
    apply(sys, enabled)
}

pub fn android_drive_enabled(store: &Store) -> bool {
    on(store, ANDROID_DRIVE, false)
}

pub fn set_android_drive(sys: &dyn System, enabled: bool) -> Result<()> {
    set(sys.store(), ANDROID_DRIVE, u32::from(enabled));
    apply(sys, enabled)
}

pub fn windows_drives_enabled(store: &Store) -> bool {
    on(store, WINDOWS_DRIVES_SETTING, false)
}

/// The host follows the shares: told when it runs, started when something is shared now.
fn apply_windows_shares(sys: &dyn System) -> Result<()> {
    let store = sys.store();
    apply(
        sys,
        windows_drives_enabled(store) || !store.read_list(WINDOWS_FOLDERS_SETTING).is_empty(),
    )
}

pub fn set_windows_drives(sys: &dyn System, enabled: bool) -> Result<()> {
    set(sys.store(), WINDOWS_DRIVES_SETTING, u32::from(enabled));
    apply_windows_shares(sys)
}

/// The full path as the setting keeps it: normalized, "C:\Data\" as "C:\Data", "C:\" as it is.
fn full_path(path: &str) -> Option<String> {
    let absolute = std::path::absolute(path).ok()?;
    let mut text = wsa_win::release::lexically_normal(&absolute.to_string_lossy());
    while text.encode_utf16().count() > 3 && text.ends_with(['\\', '/']) {
        text.pop();
    }
    Some(text)
}

pub fn add_windows_folder(sys: &dyn System, path: &str) -> Result<()> {
    let text = full_path(path)
        .filter(|p| Path::new(p).is_dir())
        .ok_or_else(|| Message::Format(IDS_ERR_WINDOWS_FOLDER, vec![path.into()]))?;
    let store = sys.store();
    let mut folders = store.read_list(WINDOWS_FOLDERS_SETTING);
    if !folders.iter().any(|f| f.eq_ignore_ascii_case(&text)) {
        folders.push(text);
        let _ = store.write_list(WINDOWS_FOLDERS_SETTING, &folders);
    }
    apply_windows_shares(sys)
}

pub fn remove_windows_folder(sys: &dyn System, path: &str) -> Result<()> {
    let normalized = full_path(path).unwrap_or_else(|| path.to_owned());
    let store = sys.store();
    let mut folders = store.read_list(WINDOWS_FOLDERS_SETTING);
    folders.retain(|f| !f.eq_ignore_ascii_case(path) && !f.eq_ignore_ascii_case(&normalized));
    let _ = store.write_list(WINDOWS_FOLDERS_SETTING, &folders);
    apply_windows_shares(sys)
}

pub fn apps_in_windows(store: &Store) -> bool {
    on(store, APPS_IN_WINDOWS, true)
}

pub fn set_apps_in_windows(sys: &dyn System, shown: bool) -> Result<()> {
    set(sys.store(), APPS_IN_WINDOWS, u32::from(shown));
    // The host keeps them out, or in their folder; back in the Start menu nothing has to run.
    let host_needed = !shown || sys.apps_start_menu_folder().is_some();
    if !sys.host().running() && !host_needed {
        sys.show_android_apps();
        return Ok(());
    }
    apply(sys, host_needed)
}

/// The Start menu folder of Android apps; empty: none.
pub fn apps_folder(store: &Store) -> String {
    let name = store.read(APPS_FOLDER_SETTING, "");
    if wsa_core::traces::is_apps_folder_name(&name) {
        name
    } else {
        String::new()
    }
}

/// Only the letter case changed: the same folder.
fn same_text(a: &Path, b: Option<&PathBuf>) -> bool {
    b.is_some_and(|b| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()))
}

pub fn set_apps_folder(sys: &dyn System, name: &str) -> Result<()> {
    if !name.is_empty() && !wsa_core::traces::is_apps_folder_name(name) {
        return Err(Message::Id(IDS_APPS_FOLDER_BAD));
    }
    let before = sys.apps_start_menu_folder();
    let _ = sys.store().write(APPS_FOLDER_SETTING, name);
    // The folder chosen before gives its shortcuts back to the Start menu (the host takes them on
    // to the new folder) and goes once it is empty.
    if let Some(before) = before
        && !same_text(&before, sys.apps_start_menu_folder().as_ref())
    {
        sys.release_apps_folder(&before);
    }
    apply(sys, !name.is_empty() && apps_in_windows(sys.store()))
}
