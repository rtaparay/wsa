// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The bridges and watches of the crates ported so far, as `RunBackground` of
//! `legacy/src/host/Host.cpp` starts them. The app adds its own to [`standard`]:
//!
//! | Bridge of the C++ host | How the app adds it |
//! |---|---|
//! | USB (`Usb::Run`) | [`Bridge::when`] with [`official_release`] (debug builds serve an unofficial release without it) |
//! | Windows Hello, Android's lock screen, the modem | [`Bridge::always`] |
//! | Bluetooth | [`Bridge::when`] with [`HostSettings::bluetooth_enabled`] |
//! | keymapper | [`Bridge::when`] with [`HostSettings::keymapper_enabled`] |
//! | root (elevation) | [`Bridge::with_config`] with [`HostSettings::elevation_mode`] |
use crate::bridge::Bridge;
use crate::events;
use crate::log::log;
use crate::settings::HostSettings;
use crate::{last_window, updates};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use wsa_bridges::registration::WindowsRegistration;
use wsa_core::{Message, Result, kernelsu, magisk};
use wsa_hyperv::StopToken;
use wsa_win::release::{ReleaseState, host_verdict};

/// The host found the installed release official and unchanged (set before any bridge is asked).
#[must_use]
pub fn official_release() -> bool {
    host_verdict() == ReleaseState::Official
}

/// Where Android's apps are kept out of the Start menu's own list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum AppsPlace {
    /// Setting "AppsInWindows" off: hidden.
    Hidden,
    /// Setting "AppsFolder": in this folder of the Start menu.
    Folder(PathBuf),
}

/// Google Play registration, identity, Wi-Fi, device consent, app installation, updates, NFC, the
/// last window, the Android drive, Windows folders, proxy, Start menu, adb and the root modes' APKs.
#[must_use]
pub fn standard() -> Vec<Bridge> {
    let settings = HostSettings::user;
    vec![
        // Google Play registration of a new installation: offered in a Windows notification; a
        // click on Android's own notification does not come back to Android.
        Bridge::always("Google Play registration", |stop| {
            wsa_bridges::registration::run(stop, &registration_env(0));
        }),
        // This installation's own serial number for Android: DPAPI keeps its seed.
        Bridge::always("identity", wsa_bridges::identity::run),
        // The PC's Wi-Fi connection for Android's WifiManager; read only.
        Bridge::always("Wi-Fi", wsa_bridges::wifi::run),
        // Windows' consent for WSA's microphone and camera: each change is a change notice, on
        // which the icon tells once that Windows blocks a device.
        Bridge::always("device consent", wsa_core::privacy::watch_device_access),
        // Android apps installed from Windows (a double click on an .apk): this host relays them.
        Bridge::always("app installation", |stop| {
            wsa_bridges::apk::run_relay(stop, &wsa_bridges::apk::WsaApkHost::default());
        }),
        // A newer WSA-Rust or Android release: the icon's dot.
        Bridge::always("updates", updates::run),
        Bridge::with_config(
            "NFC",
            move || settings().nfc_enabled().then(|| settings().nfc_reader()),
            |stop, reader: &String| wsa_bridges::nfc::run(stop, reader),
        ),
        Bridge::when(
            "last window",
            move || settings().stop_with_last_window(),
            last_window::run,
        ),
        Bridge::when(
            "Android drive",
            move || settings().android_drive() && wsa_bridges::share::android_drive_supported(),
            wsa_bridges::share::run,
        ),
        // A running bridge sends Android a changed list.
        Bridge::when(
            "Windows folders",
            move || settings().windows_drives() || !settings().windows_folders().is_empty(),
            wsa_bridges::folders::run,
        )
        .on_reload(wsa_bridges::folders::windows_folders_changed),
        Bridge::when("proxy", move || settings().android_proxy(), wsa_bridges::proxy::run),
        // Android apps kept out of the Start menu and Settings while the setting is off, or kept in
        // their own Start menu folder (#53); back at once when neither is wanted any more (and at
        // the start, for what an earlier host left hidden).
        Bridge::with_config(
            "apps in Windows",
            move || {
                if settings().apps_in_windows() {
                    wsa_core::traces::apps_start_menu_folder().map(AppsPlace::Folder)
                } else {
                    Some(AppsPlace::Hidden)
                }
            },
            |stop, place| wsa_core::apps_in_windows::run_apps_placing(stop, *place == AppsPlace::Hidden),
        )
        .when_off(|| {
            let n = wsa_core::apps_in_windows::place_android_apps(false);
            if n != 0 {
                log!("apps in Windows: {n} shortcuts, entries or registrations shown again");
            }
        }),
        // adb on 127.0.0.1:58526 while WSA's developer mode is on. The relay ends at once while
        // WSA's own WsaClient holds the port (it serves adb itself then), and at the next adb
        // client once WSA Settings turned the mode off: each reload tries again.
        Bridge::when("adb", wsa_core::wsa_settings::developer_mode, |stop| {
            wsa_bridges::adb::run(stop, &wsa_bridges::adb::WsaAdb);
        })
        .retry_on_reload(),
        // A root mode that is on whose APK is not here any more (an uninstall that kept Android's
        // data takes the folder): fetched again, once per start of this host. Android keeps its
        // own copy meanwhile; the bridge hands it the new one at the next connection.
        Bridge::when(
            "root mode APKs",
            move || settings().elevation_enabled() && (settings().magisk_enabled() || settings().kernelsu_enabled()),
            refetch_root_apks_once,
        ),
    ]
}

/// The registration's Windows side with this host's icon; `owner`: the clipboard's, a window of the
/// calling thread or 0.
pub(crate) fn registration_env(owner: isize) -> WindowsRegistration {
    WindowsRegistration {
        owner,
        ..WindowsRegistration::new(events::registration_notice)
    }
}

fn refetch_root_apks_once(stop: &StopToken) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if !DONE.swap(true, Ordering::SeqCst) {
        refetch_root_apks(stop);
        if stop.is_stopped() {
            DONE.store(false, Ordering::SeqCst); // root went off meanwhile: the next time it is on
        }
    }
}

/// The APK of a root mode that is on, fetched again when it is not here or is of another release
/// than the installed images want (`RefetchRootApks`).
fn refetch_root_apks(stop: &StopToken) {
    let settings = HostSettings::user();
    let mut quiet = |_: u64, _: u64| {};
    let mut note = |text: Message| log!("root mode: {text}");
    let report = |what: &str, version: &str, result: Result<()>| match result {
        Ok(()) => log!("root mode: {what} {version} fetched again and checked; Android gets it at its next connection"),
        Err(e) => log!("root mode: {what} could not be fetched again: {e}"),
    };
    if settings.magisk_enabled() && magisk::verified().is_none() {
        log!("root mode: Magisk mode is on, but its APK is not here");
        match magisk::latest(stop) {
            Ok(release) => report(
                "Magisk",
                &release.version,
                magisk::download(&release, &mut quiet, &mut note, stop),
            ),
            Err(e) => report("Magisk", "?", Err(e)),
        }
    }
    if settings.kernelsu_enabled()
        && !stop.is_stopped()
        && let Some(wanted) = kernelsu::installed()
        && kernelsu::verified().is_none_or(|stored| stored.version != wanted.tag)
    {
        log!(
            "root mode: KernelSU-Next mode is on, but the manager of {} is not here",
            wanted.tag
        );
        let fetched =
            kernelsu::find(&wanted, stop).and_then(|manager| kernelsu::download(&manager, &mut quiet, &mut note, stop));
        report("the KernelSU-Next manager", &wanted.tag, fetched);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_standard_list() {
        // Made, not run: every name once.
        let names: Vec<_> = standard().iter().map(Bridge::name).collect();
        let mut unique = names.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), names.len());
        assert_eq!(names.len(), 14);
    }
}
