// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The settings the host follows, and changing them (the `...Enabled` / `Set...` pairs of
//! `legacy/src/host/Host.{h,cpp}`): each change is written under `HKCU\Software\KVC\WSA` and told to
//! the running host, or starts one where the setting needs it.
//!
//! | Setting | Default | |
//! |---|---|---|
//! | `Bluetooth` | off | Bluetooth for Android |
//! | `Nfc`, `NfcReader` | off, "" | NFC; an empty reader: the contactless ones |
//! | `Elevation`, `ElevationSu` | off | root for Android apps; the name `su` for it |
//! | `ElevationMagisk`, `ElevationKernelSu` | off | one root mode at a time |
//! | `HelloRemember` | 0 | minutes a Windows Hello verification is remembered |
//! | `StopWithLastWindow` | off | excludes "Keep Android running" |
//! | `Keymapper` | on | key maps for games |
//! | `AndroidDrive`, `AndroidProxy` | off | Android's storage as a drive; Windows' proxy |
//! | `WindowsDrives`, `WindowsFolders` | off, none | Windows folders in Android |
//! | `AppsInWindows`, `AppsFolder` | on, "" | Android apps in the Start menu |
//! | `Tray` | on | the notification icon |
use crate::control::Control;
use crate::events;
use std::path::Path;
use wsa_bridges::folders::{WINDOWS_DRIVES_SETTING, WINDOWS_FOLDERS_SETTING};
use wsa_core::config::APPS_FOLDER_SETTING;
use wsa_core::{Message, Result, wsa_settings};
use wsa_lang::ids::{IDS_APPS_FOLDER_BAD, IDS_ERR_WINDOWS_FOLDER, IDS_SYS_BT_UNOFFICIAL};
use wsa_win::settings::Store;

const BLUETOOTH: &str = "Bluetooth";
const NFC: &str = "Nfc";
const NFC_READER: &str = "NfcReader";
const ELEVATION: &str = "Elevation";
const ELEVATION_SU: &str = "ElevationSu";
const TRAY: &str = "Tray";
const STOP_WITH_LAST_WINDOW: &str = "StopWithLastWindow";
const KEYMAPPER: &str = "Keymapper";
const ANDROID_DRIVE: &str = "AndroidDrive";
const ANDROID_PROXY: &str = "AndroidProxy";
const APPS_IN_WINDOWS: &str = "AppsInWindows";
const HELLO_REMEMBER: &str = "HelloRemember";

/// `HelloRemember`: until Windows is locked (`kHelloUntilLocked`).
pub const HELLO_UNTIL_LOCKED: u32 = 0xFFFF_FFFF;
/// `...InAndroid`: changed since Android last confirmed (`kMagiskUnconfirmed`).
const UNCONFIRMED: u32 = 2;

/// Magisk mode and KernelSU-Next mode keep the same three values each: the setting, an "off"
/// Android has not confirmed yet, and the state Android last confirmed (0 off, 1 on,
/// [`UNCONFIRMED`]).
#[derive(Debug, Clone, Copy)]
struct RootMode {
    setting: &'static str,
    off_pending: &'static str,
    in_android: &'static str,
}

const MAGISK: RootMode = RootMode {
    setting: "ElevationMagisk",
    off_pending: "MagiskOffPending",
    in_android: "MagiskInAndroid",
};
const KERNEL_SU: RootMode = RootMode {
    setting: "ElevationKernelSu",
    off_pending: "KernelSuOffPending",
    in_android: "KernelSuInAndroid",
};

/// What the elevation bridge tells Android (`Bio::Elevation::Mode`): "su for root apps", Magisk mode
/// or KernelSU-Next mode, or - with root off but a mode Android has not dropped yet - only that it
/// is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ElevationMode {
    /// Android offers apps the name `su` too.
    pub su: bool,
    /// Magisk starts with Android.
    pub magisk: bool,
    /// KernelSU-Next starts with Android. Only for images that have its module: an older daemon
    /// would read the manager APK as frames and drop the connection.
    pub kernel_su: bool,
    /// Root is off: the bridge only tells Android to drop the mode.
    pub cleanup_only: bool,
}

/// The host's settings in a registry key and the host that follows them.
#[derive(Debug, Clone)]
pub struct HostSettings {
    store: Store,
    control: Control,
}

impl HostSettings {
    /// The app's settings and this session's host.
    #[must_use]
    pub fn user() -> Self {
        Self {
            store: Store::user(),
            control: Control::user(),
        }
    }

    fn on(&self, name: &str) -> bool {
        self.store.read_dword(name, 0) != 0
    }

    /// Writes a switch. The C++ ignored a failed write; here the caller hears of it.
    fn write(&self, name: &str, value: bool) -> Result<()> {
        Ok(self.store.write_dword(name, u32::from(value))?)
    }

    /// Writes a switch and has the host follow it; one is started when it is turned on.
    fn switch(&self, name: &str, value: bool) -> Result<()> {
        self.write(name, value)?;
        self.control.apply(value)
    }

    /// Bluetooth for Android.
    #[must_use]
    pub fn bluetooth_enabled(&self) -> bool {
        self.on(BLUETOOTH)
    }

    /// Turns Bluetooth for Android on or off; the host is started either way, as in the C++.
    pub fn set_bluetooth_enabled(&self, enabled: bool) -> Result<()> {
        self.write(BLUETOOTH, enabled)?;
        self.control.apply(true)
    }

    /// NFC for Android.
    #[must_use]
    pub fn nfc_enabled(&self) -> bool {
        self.on(NFC)
    }

    /// Turns NFC on or off; on only in an official build.
    pub fn set_nfc_enabled(&self, enabled: bool) -> Result<()> {
        if enabled && !wsa_win::signature::official_features() {
            return Err(Message::Id(IDS_SYS_BT_UNOFFICIAL));
        }
        self.switch(NFC, enabled)
    }

    /// The smart card reader shared with Android; empty: every contactless one.
    #[must_use]
    pub fn nfc_reader(&self) -> String {
        self.store.read(NFC_READER, "")
    }

    /// Chooses the reader; a running NFC bridge starts again with it.
    pub fn set_nfc_reader(&self, reader: &str) -> Result<()> {
        self.store.write(NFC_READER, reader)?;
        self.control.apply(false)
    }

    /// WSA's developer mode (adb), without restarting Android: the setting WSA reads at Android's
    /// start, applied to a running Android at once, and this host's adb relay, which follows the
    /// setting. True when a running Android took it at once (`SetDeveloperMode`).
    pub fn set_developer_mode(&self, enabled: bool) -> Result<bool> {
        wsa_settings::set_developer_mode(enabled)?;
        let live = wsa_bridges::apk::apply_developer_mode(enabled, &wsa_bridges::apk::WsaApkHost::default());
        let _ = self.control.apply(enabled);
        Ok(live)
    }

    /// Root for Android apps, each request confirmed with Windows Hello.
    #[must_use]
    pub fn elevation_enabled(&self) -> bool {
        self.on(ELEVATION)
    }

    /// Turns root on or off. Off also turns Magisk or KernelSU-Next mode off in Android: the
    /// bridge stays until Android confirms.
    pub fn set_elevation_enabled(&self, enabled: bool) -> Result<()> {
        for mode in [MAGISK, KERNEL_SU] {
            if self.on(mode.setting) {
                if !enabled {
                    self.write(mode.off_pending, true)?;
                }
                self.store.write_dword(mode.in_android, UNCONFIRMED)?;
            }
        }
        self.write(ELEVATION, enabled)?;
        self.control.apply(true)
    }

    /// Android also offers apps the name `su` (other apps' root checks see it too).
    #[must_use]
    pub fn elevation_su_enabled(&self) -> bool {
        self.on(ELEVATION_SU)
    }

    /// Turns the name `su` on or off.
    pub fn set_elevation_su_enabled(&self, enabled: bool) -> Result<()> {
        self.write(ELEVATION_SU, enabled)?;
        self.control.apply(false)
    }

    fn write_mode(&self, mode: RootMode, enabled: bool) -> Result<()> {
        if enabled {
            self.write(mode.off_pending, false)?;
        } else if self.on(mode.setting) {
            self.write(mode.off_pending, true)?;
        }
        self.store.write_dword(mode.in_android, UNCONFIRMED)?;
        self.write(mode.setting, enabled)
    }

    /// One of the two modes at a time: turning one on turns the other off.
    fn set_mode(&self, mode: RootMode, other: RootMode, enabled: bool) -> Result<()> {
        if enabled && self.on(other.setting) {
            self.write_mode(other, false)?;
        }
        self.write_mode(mode, enabled)?;
        self.control.apply(true)
    }

    fn confirm(&self, mode: RootMode, on_in_android: bool) {
        let _ = self.store.write_dword(mode.in_android, u32::from(on_in_android));
        if !on_in_android && self.on(mode.off_pending) {
            let _ = self.write(mode.off_pending, false);
            self.control.reload(); // a bridge that ran only to say so stops
        }
        events::notify_host_changed(); // the window restarts Android once Android has what it needs
    }

    fn in_android(&self, mode: RootMode) -> Option<bool> {
        match self.store.read_dword(mode.in_android, 0) {
            UNCONFIRMED => None,
            state => Some(state != 0),
        }
    }

    /// Magisk mode: with root on, Android starts the official Magisk before zygote.
    #[must_use]
    pub fn magisk_enabled(&self) -> bool {
        self.on(MAGISK.setting)
    }

    /// Turns Magisk mode on (and KernelSU-Next mode off) or off, at Android's next start.
    pub fn set_magisk_enabled(&self, enabled: bool) -> Result<()> {
        self.set_mode(MAGISK, KERNEL_SU, enabled)
    }

    /// Magisk mode was turned off and Android has not confirmed it yet.
    #[must_use]
    pub fn magisk_off_pending(&self) -> bool {
        self.on(MAGISK.off_pending)
    }

    /// The elevation bridge, with the state Android reports.
    pub fn confirm_magisk(&self, on_in_android: bool) {
        self.confirm(MAGISK, on_in_android);
    }

    /// Magisk at Android's next start as Android last confirmed; `None` while a change waits for it.
    #[must_use]
    pub fn magisk_in_android(&self) -> Option<bool> {
        self.in_android(MAGISK)
    }

    /// KernelSU-Next mode: with root on, Android loads its module and starts its manager's daemon.
    #[must_use]
    pub fn kernelsu_enabled(&self) -> bool {
        self.on(KERNEL_SU.setting)
    }

    /// Turns KernelSU-Next mode on (and Magisk mode off) or off, at Android's next start.
    pub fn set_kernelsu_enabled(&self, enabled: bool) -> Result<()> {
        self.set_mode(KERNEL_SU, MAGISK, enabled)
    }

    /// KernelSU-Next mode was turned off and Android has not confirmed it yet.
    #[must_use]
    pub fn kernelsu_off_pending(&self) -> bool {
        self.on(KERNEL_SU.off_pending)
    }

    /// The elevation bridge, with the state Android reports.
    pub fn confirm_kernelsu(&self, on_in_android: bool) {
        self.confirm(KERNEL_SU, on_in_android);
    }

    /// KernelSU-Next at Android's next start as Android last confirmed; `None` while a change waits.
    #[must_use]
    pub fn kernelsu_in_android(&self) -> Option<bool> {
        self.in_android(KERNEL_SU)
    }

    /// What the elevation bridge serves now; `None`: it does not run. The configuration of its
    /// [`crate::Bridge::with_config`].
    #[must_use]
    pub fn elevation_mode(&self) -> Option<ElevationMode> {
        self.elevation_mode_for(|| wsa_core::kernelsu::installed().is_some())
    }

    fn elevation_mode_for(&self, images_have_kernelsu: impl Fn() -> bool) -> Option<ElevationMode> {
        let root = self.elevation_enabled();
        let mode = ElevationMode {
            su: root && self.elevation_su_enabled(),
            magisk: root && self.magisk_enabled(),
            kernel_su: root && self.kernelsu_enabled() && images_have_kernelsu(),
            cleanup_only: !root && (self.magisk_off_pending() || self.kernelsu_off_pending()),
        };
        (root || mode.cleanup_only).then_some(mode)
    }

    /// How long a Windows Hello verification is remembered for Android apps that ask for a
    /// fingerprint, in minutes: 0 asks every time, [`HELLO_UNTIL_LOCKED`] until Windows is locked.
    #[must_use]
    pub fn hello_remember_minutes(&self) -> u32 {
        self.store.read_dword(HELLO_REMEMBER, 0)
    }

    /// Changes it; the Windows Hello bridge reads it for every request.
    pub fn set_hello_remember_minutes(&self, minutes: u32) -> Result<()> {
        Ok(self.store.write_dword(HELLO_REMEMBER, minutes)?)
    }

    /// WSA stops when the last Android window closes.
    #[must_use]
    pub fn stop_with_last_window(&self) -> bool {
        self.on(STOP_WITH_LAST_WINDOW)
    }

    /// Turning it on turns "Keep Android running" off.
    pub fn set_stop_with_last_window(&self, enabled: bool) -> Result<()> {
        if enabled {
            wsa_settings::set_keep_android_running(false)?;
        }
        self.switch(STOP_WITH_LAST_WINDOW, enabled)
    }

    /// Android keeps running in the background (D#117, WSA's "Continuous" resources).
    #[must_use]
    pub fn keep_android_running(&self) -> bool {
        wsa_settings::keep_android_running()
    }

    /// Turning it on turns stopping WSA with the last window off.
    pub fn set_keep_android_running(&self, enabled: bool) -> Result<()> {
        wsa_settings::set_keep_android_running(enabled)?;
        if enabled && self.stop_with_last_window() {
            return self.set_stop_with_last_window(false);
        }
        Ok(())
    }

    /// Android follows the proxy Windows uses (D#112).
    #[must_use]
    pub fn android_proxy(&self) -> bool {
        self.on(ANDROID_PROXY)
    }

    /// Turns that on or off.
    pub fn set_android_proxy(&self, enabled: bool) -> Result<()> {
        self.switch(ANDROID_PROXY, enabled)
    }

    /// Android's storage as a drive in Windows (Windows 11 24H2:
    /// `wsa_bridges::share::android_drive_supported`).
    #[must_use]
    pub fn android_drive(&self) -> bool {
        self.on(ANDROID_DRIVE)
    }

    /// Turns the drive on or off.
    pub fn set_android_drive(&self, enabled: bool) -> Result<()> {
        self.switch(ANDROID_DRIVE, enabled)
    }

    /// Every local drive in Android, at /sdcard/PC.
    #[must_use]
    pub fn windows_drives(&self) -> bool {
        self.on(WINDOWS_DRIVES_SETTING)
    }

    /// Turns the drives on or off.
    pub fn set_windows_drives(&self, enabled: bool) -> Result<()> {
        self.write(WINDOWS_DRIVES_SETTING, enabled)?;
        self.apply_windows_shares()
    }

    /// The folders added to Android, at /sdcard/PC.
    #[must_use]
    pub fn windows_folders(&self) -> Vec<String> {
        self.store.read_list(WINDOWS_FOLDERS_SETTING)
    }

    /// The host follows the shares: told when it runs, started when something is shared now.
    fn apply_windows_shares(&self) -> Result<()> {
        self.control
            .apply(self.windows_drives() || !self.windows_folders().is_empty())
    }

    /// Adds a folder by its full path, once; one that does not exist is an error.
    pub fn add_windows_folder(&self, path: &str) -> Result<()> {
        let text = full_path(path);
        if !Path::new(&text).is_dir() {
            return Err(Message::Format(IDS_ERR_WINDOWS_FOLDER, vec![path.into()]));
        }
        let mut folders = self.windows_folders();
        if !folders.iter().any(|f| same_path(f, &text)) {
            folders.push(text);
            self.store.write_list(WINDOWS_FOLDERS_SETTING, &folders)?;
        }
        self.apply_windows_shares()
    }

    /// Removes a folder, as it was added or in any other spelling of its full path.
    pub fn remove_windows_folder(&self, path: &str) -> Result<()> {
        let full = full_path(path);
        let mut folders = self.windows_folders();
        folders.retain(|f| !same_path(f, path) && !same_path(f, &full));
        self.store.write_list(WINDOWS_FOLDERS_SETTING, &folders)?;
        self.apply_windows_shares()
    }

    /// The keymapper for games; it does nothing for an app without a key map.
    #[must_use]
    pub fn keymapper_enabled(&self) -> bool {
        self.store.read_dword(KEYMAPPER, 1) != 0
    }

    /// Turns the keymapper on or off.
    pub fn set_keymapper(&self, enabled: bool) -> Result<()> {
        self.switch(KEYMAPPER, enabled)
    }

    /// Android apps in the Start menu and in Settings > Apps (#51).
    #[must_use]
    pub fn apps_in_windows(&self) -> bool {
        self.store.read_dword(APPS_IN_WINDOWS, 1) != 0
    }

    /// Off: the host keeps them out as WsaClient writes them. On: back at once, also without a
    /// running host.
    pub fn set_apps_in_windows(&self, shown: bool) -> Result<()> {
        self.write(APPS_IN_WINDOWS, shown)?;
        if !shown || wsa_core::traces::apps_start_menu_folder().is_some() {
            return self.control.apply(true); // the host keeps them out, or in their folder
        }
        if !self.control.running() {
            wsa_core::apps_in_windows::place_android_apps(false); // nothing has to run for that
        }
        self.control.apply(false)
    }

    /// The Start menu folder of Android apps (#53); empty: none.
    #[must_use]
    pub fn apps_folder(&self) -> String {
        let name = self.store.read(APPS_FOLDER_SETTING, "");
        if wsa_core::traces::is_apps_folder_name(&name) {
            name
        } else {
            String::new()
        }
    }

    /// Chooses the folder; empty: the shortcuts go back to the Start menu itself.
    pub fn set_apps_folder(&self, name: &str) -> Result<()> {
        if !name.is_empty() && !wsa_core::traces::is_apps_folder_name(name) {
            return Err(Message::Id(IDS_APPS_FOLDER_BAD));
        }
        let before = wsa_core::traces::apps_start_menu_folder();
        self.store.write(APPS_FOLDER_SETTING, name)?;
        // The folder chosen before gives its shortcuts back to the Start menu (the host takes them
        // on to the new folder) and goes once it is empty. Only the letter case changed: the same
        // folder.
        if let Some(before) = before {
            let now = wsa_core::traces::apps_start_menu_folder();
            if !now.is_some_and(|now| same_path(&before.to_string_lossy(), &now.to_string_lossy())) {
                wsa_core::apps_in_windows::release_apps_folder(&before);
            }
        }
        // The host moves them as WsaClient writes them.
        self.control.apply(!name.is_empty() && self.apps_in_windows())
    }

    /// The host's icon in the notification area.
    #[must_use]
    pub fn tray_enabled(&self) -> bool {
        self.store.read_dword(TRAY, 1) != 0
    }

    /// Shows or hides the icon.
    pub fn set_tray_enabled(&self, enabled: bool) -> Result<()> {
        self.write(TRAY, enabled)?;
        self.control.apply(false)
    }
}

/// The full path, normal, without a trailing separator ("C:\Data\" -> "C:\Data"; "C:\" stays).
fn full_path(path: &str) -> String {
    let Ok(full) = std::path::absolute(path) else {
        return path.to_owned();
    };
    let mut text = wsa_win::release::lexically_normal(&full.to_string_lossy());
    while text.len() > 3 && text.ends_with(['\\', '/']) {
        text.pop();
    }
    text
}

/// Windows' names do not tell letter case.
fn same_path(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::tests::{fake_launch, started};
    use crate::names::tests::unique;
    use wsa_win::handle::RegRoot;

    /// Settings in a throwaway key with a host that only counts its starts.
    struct Fake(HostSettings);
    impl Fake {
        fn new(tag: &str) -> Self {
            let key = format!(r"Software\KVC\WSA-Host-Test-{}-{tag}", std::process::id());
            let store = Store::new(RegRoot::CurrentUser, &key);
            store.remove_key();
            Self(HostSettings {
                store,
                control: Control::for_test(unique(), fake_launch),
            })
        }
    }
    impl Drop for Fake {
        fn drop(&mut self) {
            self.0.store.remove_key();
        }
    }

    #[test]
    fn defaults() {
        let fake = Fake::new("defaults");
        let s = &fake.0;
        assert!(!s.bluetooth_enabled() && !s.nfc_enabled() && !s.elevation_enabled() && !s.elevation_su_enabled());
        assert!(!s.magisk_enabled() && !s.kernelsu_enabled() && !s.stop_with_last_window());
        assert!(!s.android_drive() && !s.android_proxy() && !s.windows_drives() && s.windows_folders().is_empty());
        assert!(s.keymapper_enabled() && s.apps_in_windows() && s.tray_enabled());
        assert_eq!(s.hello_remember_minutes(), 0);
        assert_eq!(s.magisk_in_android(), Some(false));
        assert_eq!(s.elevation_mode_for(|| true), None);
    }

    #[test]
    fn a_host_is_started_where_the_setting_needs_one() {
        let fake = Fake::new("starts");
        let s = &fake.0;
        s.set_android_proxy(false).unwrap();
        s.set_tray_enabled(false).unwrap();
        s.set_nfc_reader("Reader 0").unwrap();
        s.set_elevation_su_enabled(true).unwrap();
        assert_eq!(started(), 0);
        s.set_android_proxy(true).unwrap();
        s.set_bluetooth_enabled(false).unwrap();
        assert_eq!(started(), 2);
        assert!(s.android_proxy() && !s.tray_enabled());
        assert_eq!(s.nfc_reader(), "Reader 0");
    }

    #[test]
    fn one_root_mode_at_a_time_and_android_confirms_the_off() {
        let fake = Fake::new("root");
        let s = &fake.0;
        s.set_elevation_enabled(true).unwrap();
        s.set_magisk_enabled(true).unwrap();
        assert_eq!(s.magisk_in_android(), None);
        s.confirm_magisk(true);
        assert_eq!(s.magisk_in_android(), Some(true));
        s.set_kernelsu_enabled(true).unwrap();
        assert!(s.kernelsu_enabled() && !s.magisk_enabled() && s.magisk_off_pending());
        let mode = s.elevation_mode_for(|| true).unwrap();
        assert!(mode.kernel_su && !mode.magisk && !mode.cleanup_only);
        assert!(!s.elevation_mode_for(|| false).unwrap().kernel_su);
        s.confirm_magisk(false);
        assert!(!s.magisk_off_pending());

        s.set_elevation_enabled(false).unwrap();
        assert!(s.kernelsu_off_pending());
        let only_off = ElevationMode {
            su: false,
            magisk: false,
            kernel_su: false,
            cleanup_only: true,
        };
        assert_eq!(s.elevation_mode_for(|| true), Some(only_off));
        s.confirm_kernelsu(false);
        assert_eq!(s.elevation_mode_for(|| true), None);
    }

    #[test]
    fn windows_folders_once_and_by_full_path() {
        let fake = Fake::new("folders");
        let s = &fake.0;
        let folder = std::env::temp_dir();
        let text = full_path(&folder.to_string_lossy());
        s.add_windows_folder(&format!(r"{text}\")).unwrap();
        s.add_windows_folder(&text.to_uppercase()).unwrap();
        s.add_windows_folder(r"C:\").unwrap();
        assert_eq!(s.windows_folders(), [text.clone(), r"C:\".to_owned()]);
        let error = s.add_windows_folder(r"C:\does not exist").unwrap_err();
        assert_eq!(
            error.to_string(),
            r"C:\does not exist is not a folder Windows can find."
        );
        s.remove_windows_folder(&format!(r"{text}\x\..\")).unwrap();
        assert_eq!(s.windows_folders(), [r"C:\"]);
        s.remove_windows_folder("c:/").unwrap();
        assert!(s.windows_folders().is_empty());
    }

    #[test]
    fn a_bad_start_menu_folder_is_refused() {
        let fake = Fake::new("apps");
        assert!(fake.0.set_apps_folder(r"a\b").is_err());
        assert_eq!(fake.0.apps_folder(), "");
    }
}
