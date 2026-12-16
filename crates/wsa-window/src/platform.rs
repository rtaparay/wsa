// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the window asks of the PC besides [`System`]: the part of it that only a window needs
//! (the Bluetooth adapter, the logon task, Android's windows, programs and pages it opens). The
//! tests put a fake here, so that nothing on the PC changes.
use std::path::Path;
use windows::Win32::Foundation::HWND;
use wsa_app::system::{Bytes, System, Windows};
use wsa_core::{Message, Result};
use wsa_gui::shell;
use wsa_hyperv::StopToken;
use wsa_manifest::AppRelease;

/// The PC, as the window sees it.
pub trait Platform: Send + Sync {
    /// For the window's own thread.
    fn system(&self) -> &dyn System;
    /// For one job on a worker thread: what takes long ends when `stop` asks for it.
    fn job(&self, stop: &StopToken) -> Box<dyn System>;

    /// The PC's Bluetooth adapter; none: it has no Bluetooth. On a worker thread (it waits).
    fn bluetooth_adapter(&self) -> Option<u64>;
    /// Android's Bluetooth is connected to the background host.
    fn bluetooth_connected(&self) -> bool;
    /// The background host starts with Windows.
    fn autostart_enabled(&self) -> bool;
    fn set_autostart(&self, on: bool) -> Result<()>;
    /// The event the background host signals when its state changes.
    fn host_changed_event(&self) -> String;
    /// The processor's virtualization is off in the BIOS/UEFI.
    fn virtualization_off(&self) -> bool;
    /// An Android app shows a window.
    fn android_window_shown(&self) -> bool;
    /// Windows keeps WSA-Rust Setup's product: `Core::Update::DownloadAndStartSetup`.
    fn update_app(
        &self,
        app: &AppRelease,
        progress: Bytes<'_>,
        log: &mut dyn FnMut(Message),
        stop: &StopToken,
    ) -> Result<()>;

    /// Opens a folder or a file of the PC.
    fn open(&self, owner: HWND, target: &str);
    /// Opens a page in the user's browser, not elevated.
    fn browse(&self, url: &str);
    /// `WSA-Rust.exe open-apk <file>`: the dialog of a double click, as a process of its own, so that
    /// the window stays free while it installs. The error is Windows'.
    fn install_app_file(&self, file: &Path) -> std::result::Result<(), u32>;
    fn restart_windows(&self);
    fn usb_devices(&self, owner: HWND);
}

/// This PC.
#[derive(Debug, Default)]
pub struct ThisPc(Windows);

impl ThisPc {
    #[must_use]
    pub fn new() -> Self {
        Self(Windows::new())
    }
}

impl Platform for ThisPc {
    fn system(&self) -> &dyn System {
        &self.0
    }
    fn job(&self, stop: &StopToken) -> Box<dyn System> {
        Box::new(Windows::with_stop(stop))
    }

    fn bluetooth_adapter(&self) -> Option<u64> {
        let adapter = windows::Devices::Bluetooth::BluetoothAdapter::GetDefaultAsync()
            .and_then(|pending| pending.join())
            .ok()?;
        adapter.BluetoothAddress().ok().filter(|&address| address != 0)
    }
    fn bluetooth_connected(&self) -> bool {
        wsa_bluetooth::android_connected()
    }
    fn autostart_enabled(&self) -> bool {
        wsa_host::task::enabled()
    }
    fn set_autostart(&self, on: bool) -> Result<()> {
        wsa_host::task::set(on)
    }
    fn host_changed_event(&self) -> String {
        wsa_host::names::Names::local().changed
    }
    fn virtualization_off(&self) -> bool {
        wsa_core::processes::virtualization_off_in_firmware()
    }
    fn android_window_shown(&self) -> bool {
        crate::sys::any_window(wsa_host::last_window::android_window)
    }
    fn update_app(
        &self,
        app: &AppRelease,
        progress: Bytes<'_>,
        log: &mut dyn FnMut(Message),
        stop: &StopToken,
    ) -> Result<()> {
        wsa_core::update::download_and_start_setup(app, progress, log, stop)
    }

    fn open(&self, owner: HWND, target: &str) {
        shell::shell_open(owner, target);
    }
    fn browse(&self, url: &str) {
        wsa_win::browser::open_in_browser(url);
    }
    fn install_app_file(&self, file: &Path) -> std::result::Result<(), u32> {
        std::process::Command::new(wsa_win::system::module_path())
            .arg("open-apk")
            .arg(file)
            .spawn()
            .map(drop) // its own process: not waited for
            .map_err(|e| e.raw_os_error().unwrap_or_default().cast_unsigned())
    }
    fn restart_windows(&self) {
        // By its full path: never a program of the same name in another folder, run elevated.
        let shutdown = crate::sys::system_directory().join("shutdown.exe");
        shell::shell_run_hidden(&shutdown.to_string_lossy(), "/r /t 0");
    }
    fn usb_devices(&self, owner: HWND) {
        wsa_dialogs::usb_dialog::show_usb_dialog(owner);
    }
}
