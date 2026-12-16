// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The background host of the app (`Host::RunBackground` as `wWinMain` starts it): the user's
//! language, every bridge to Android, and what the crates call back into the host.
use std::sync::{Arc, LazyLock};
use wsa_biometrics::elevation::Mode;
use wsa_biometrics::hello::WindowsHello;
use wsa_biometrics::verify::Verifier;
use wsa_host::{Bridge, ElevationMode, HostOptions, HostSettings};
use wsa_lang::Catalog;

/// The user's language, read once per process: the host, unlike the command line, speaks it.
static CATALOG: LazyLock<Arc<Catalog<'static>>> = LazyLock::new(|| Arc::new(wsa_win::language::saved()));

/// Connects the crates to the host and to each other; once, at the start of every mode.
pub fn install_hooks() {
    wsa_host::install_hooks();
    wsa_biometrics::hooks::set_notice(Some(wsa_host::events::host_notice));
    wsa_biometrics::hooks::set_reload(Some(wsa_host::reload));
    wsa_biometrics::hooks::set_apply(Some(apply));
}

/// `ApplyRootModes`: a running host reads its settings again, else one is started.
fn apply() -> wsa_core::Result<()> {
    if wsa_host::running() {
        wsa_host::reload();
        Ok(())
    } else {
        wsa_host::start()
    }
}

fn mode(m: ElevationMode) -> Mode {
    Mode {
        su: m.su,
        magisk: m.magisk,
        kernel_su: m.kernel_su,
        cleanup_only: m.cleanup_only,
    }
}

/// Every bridge of the host: those of `wsa-bridges` and `wsa-core`, and the ones with crates of
/// their own.
fn bridges() -> Vec<Bridge> {
    let settings = HostSettings::user;
    let hello: Arc<dyn Verifier> = Arc::new(WindowsHello);
    let root = Arc::clone(&hello);
    let mut bridges = wsa_host::bridges::standard();
    bridges.extend([
        // Also keeps Windows' lock state, which the root bridge reads: always on.
        Bridge::always("Windows Hello", move |stop| {
            let _ = wsa_biometrics::hello_bridge::run(Arc::clone(&hello), stop);
        }),
        Bridge::always("Android lock", wsa_biometrics::lock::run),
        Bridge::always("modem", wsa_telephony::run),
        // A USB device is given only to an Android that is official and unchanged.
        Bridge::when("USB", wsa_host::bridges::official_release, wsa_usb::run),
        Bridge::when(
            "Bluetooth",
            move || settings().bluetooth_enabled(),
            |stop| {
                let _ = wsa_bluetooth::run(stop);
            },
        ),
        Bridge::when("keymapper", move || settings().keymapper_enabled(), wsa_keymap::run),
        Bridge::with_config(
            "root",
            move || settings().elevation_mode(),
            move |stop, m: &ElevationMode| wsa_biometrics::elevation::run(Arc::clone(&root), mode(*m), stop),
        ),
    ]);
    bridges
}

/// `host --background`: until it is told to stop. The process's exit code.
pub fn run() -> i32 {
    let catalog: &'static Catalog<'static> = &CATALOG;
    wsa_biometrics::strings::set_catalog(Some(catalog));
    wsa_keymap::set_catalog(Some(|| Arc::clone(&CATALOG)));
    let options = HostOptions {
        catalog,
        bluetooth_connected: wsa_bluetooth::android_connected,
    };
    wsa_host::run_background(options, bridges())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_root_mode_is_passed_on_unchanged() {
        for bits in 0..16 {
            let on = |bit: u32| bits & (1 << bit) != 0;
            let m = ElevationMode {
                su: on(0),
                magisk: on(1),
                kernel_su: on(2),
                cleanup_only: on(3),
            };
            let Mode {
                su,
                magisk,
                kernel_su,
                cleanup_only,
            } = mode(m);
            assert_eq!((su, magisk, kernel_su, cleanup_only), (on(0), on(1), on(2), on(3)));
        }
    }

    #[test]
    fn every_bridge_is_there() {
        assert_eq!(bridges().len(), wsa_host::bridges::standard().len() + 7);
    }
}
