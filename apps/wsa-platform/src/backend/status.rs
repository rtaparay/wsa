// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `status` (`Status` of `legacy/src/app/Cli.cpp`).
use super::{folder_of, on_off};
use crate::google_play::{self, GooglePlay};
use crate::host;
use crate::sys::Gpu;
use crate::system::System;
use wsa_apk::format_bytes;
use wsa_cli::backend::hello_remember_text;
use wsa_cli::{Args, Output, exit};
use wsa_core::config::{APP_VERSION, ARCH, PRODUCT};
use wsa_core::privacy::{Access, Device};
use wsa_core::release::ReleaseState;
use wsa_win::signature::Origin;

fn yes_no(v: Option<bool>) -> &'static str {
    match v {
        None => "unknown",
        Some(true) => "yes",
        Some(false) => "no",
    }
}

/// The PC's memory: installed, and what Windows can use (an integrated GPU keeps a part of it).
fn memory_text((installed, usable): (Option<u64>, Option<u64>)) -> String {
    let parts: Vec<String> = [(installed, "installed"), (usable, "usable")]
        .into_iter()
        .filter_map(|(bytes, what)| Some(format!("{} {what}", format_bytes(bytes?))))
        .collect();
    if parts.is_empty() {
        "unknown".to_owned()
    } else {
        parts.join(", ")
    }
}

/// The GPU WsaClient renders Android on (it picks it with the same DXGI call from its
/// `GraphicsPreference`), and its driver's version, which most graphics reports need.
fn gpu_text(sys: &dyn System) -> String {
    let preference = sys.graphics_preference();
    match sys.first_gpu(preference == 1) {
        Gpu::Unknown => "unknown".to_owned(),
        Gpu::None => "none (no hardware GPU)".to_owned(),
        Gpu::Adapter { name, driver } => {
            let mut text = name;
            if let Some(v) = driver {
                let part = |shift: u32| (v >> shift) & 0xFFFF;
                text += &format!(", driver {}.{}.{}.{}", part(48), part(32), part(16), part(0));
            }
            if preference == 2 {
                text += " (WSA Settings may name another GPU)";
            }
            text
        }
    }
}

/// Windows' consent for WSA's microphone or camera: Android's own permission says nothing about it.
fn device_text(device: Device, access: Access) -> String {
    let page = match device {
        Device::Microphone => "Microphone",
        Device::Camera => "Camera",
    };
    let settings = format!("(Settings > Privacy & security > {page})");
    match access {
        Access::Allowed => "allowed by Windows".to_owned(),
        Access::Ask => "Windows asks when Android first uses it".to_owned(),
        Access::BlockedForWsa => format!("blocked by Windows for WSA {settings}"),
        Access::BlockedForApps => format!("blocked by Windows for all apps {settings}"),
        Access::BlockedOnPc => format!("turned off for this PC {settings}"),
        Access::Unknown => "not asked yet".to_owned(),
    }
}

/// What the Launch button opens (#150).
pub(super) fn launch_button_text(sys: &dyn System) -> String {
    let app = sys.launch_button_app();
    if app.is_empty() {
        "default (the Play Store, or Android's Settings)".to_owned()
    } else if sys.android_app_listed(&app) {
        app
    } else {
        format!("{app} (not installed any more: the default)")
    }
}

pub(super) fn vm_memory_text(bytes: u64) -> String {
    if bytes == 0 {
        "WSA's default".to_owned()
    } else {
        format_bytes(bytes)
    }
}

pub(super) fn gles_text(on: bool) -> &'static str {
    if on { "3.1 (experimental)" } else { "3.0" }
}

pub(super) fn vulkan_text(on: bool) -> &'static str {
    if on { "on (experimental)" } else { "off" }
}

fn google_play_text(state: GooglePlay, now_ms: u64) -> String {
    let mut text = match state {
        GooglePlay::Refused => "device ID NOT allowed by Google (last refresh): register it".to_owned(),
        GooglePlay::Registered => "registered from this PC".to_owned(),
        GooglePlay::NotRegistered => "not registered from this PC".to_owned(),
        GooglePlay::Allowed(0) => "device ID allowed by Google (last refresh)".to_owned(),
        GooglePlay::Allowed(until) => format!(
            "device ID allowed by Google until {} (last refresh)",
            crate::sys::local_time_text(until)
        ),
    };
    if google_play::ends_soon(state, now_ms) {
        text += ": register it"; // a new ID's day without a registration
    }
    text
}

#[allow(clippy::too_many_lines)]
pub(super) fn status(con: &mut dyn Output, sys: &dyn System, args: &Args) -> i32 {
    let store = sys.store();
    let mut row = |name: &str, value: &str| con.line(&format!("{name:<25} {value}"));
    let s = sys.inspect();

    row(&format!("{PRODUCT} version"), &format!("{APP_VERSION} ({ARCH})"));
    row(
        &format!("{PRODUCT} build"),
        match sys.origin() {
            Origin::Official if wsa_win::signature::TEST_BUILD => "test build (test certificate)",
            Origin::Official => "official (publisher signature)",
            Origin::Unsigned => "unofficial (not signed)",
            Origin::OtherSigner => "unofficial (signed by someone else)",
            Origin::Invalid => "modified after signing",
        },
    );
    row("Windows", &s.version());
    row("Memory (PC)", &memory_text(sys.memory()));
    let supported = if s.supported() {
        "yes"
    } else {
        "no (Windows 11 required)"
    };
    row("Supported", supported);
    row("Virtual Machine Platform", yes_no(s.virtual_machine_platform));
    if s.x64_on_arm64 {
        row(
            "Architecture",
            &format!("x64 build on an ARM64 PC: x64 Android cannot run here, install {PRODUCT}-arm64.msi"),
        );
    }
    if s.virtualization_off {
        row(
            "Virtualization",
            "OFF in the BIOS/UEFI: turn on Intel VT-x or AMD SVM there, Android cannot start",
        );
    }
    row("Developer mode", on_off(s.developer_mode));
    if s.needs_patch() {
        row("WSAPatch", "needed on this build");
    }
    if let Some(package) = &s.package {
        let store_package = if package.development_mode {
            ""
        } else {
            ", Microsoft Store"
        };
        row(
            "WSA package",
            &format!("{} ({}{store_package})", package.version, package.location.display()),
        );
        row("Memory for Android", &vm_memory_text(sys.vm_memory()));
    } else {
        row("WSA package", "not registered");
    }
    row("GPU for Android", &gpu_text(sys));
    for (name, device) in [
        ("Microphone for Android", Device::Microphone),
        ("Camera for Android", Device::Camera),
    ] {
        row(name, &device_text(device, sys.device_access(device)));
    }

    let folder = folder_of(args, store);
    let state = wsa_core::install::read_state(&folder);
    row("Install folder", &folder.display().to_string());
    let release = if state.version.is_empty() {
        "none"
    } else {
        &state.version
    };
    row("Installed release", release);
    row(
        "Release check (host)",
        match wsa_win::release::host_verdict_in(store) {
            ReleaseState::Official => "official release, unchanged",
            ReleaseState::Checking => "checking the Android disks",
            ReleaseState::Unsigned => "not an official release",
            ReleaseState::Modified => "official release changed after installing",
            ReleaseState::Missing => "WSA not installed",
            ReleaseState::Unknown => "not checked yet",
        },
    );
    // Only read: `status` must not leave a seed behind after a total removal.
    let serial = wsa_bridges::identity::device_serial_in(store, false);
    let serial = if serial.is_empty() {
        "made at the background host's next start"
    } else {
        &serial
    };
    row("Android serial number", serial);
    // Google Play installations only: Android has handed a device ID over, or Google answered (#148).
    let google_play = [
        wsa_bridges::registration::ID_SETTING,
        wsa_bridges::registration::ANSWER_SETTING,
    ];
    if google_play.iter().any(|name| !store.read(name, "").is_empty()) {
        let now = google_play::unix_ms_now();
        row("Google Play", &google_play_text(google_play::read(store, now), now));
    }
    let drive = store.read(wsa_bridges::share::DRIVE_SETTING, "");
    if !drive.is_empty() {
        row("Android's storage", &drive);
    }
    let names: Vec<String> = sys.windows_shares().into_iter().map(|(name, _)| name).collect();
    if !names.is_empty() {
        row("Windows in Android", &format!("/sdcard/PC: {}", names.join(", ")));
    }

    row("Windows Hello", wsa_biometrics::verify::status_text(sys.hello_status()));
    let remember = hello_remember_text(host::hello_remember_minutes(store));
    row("Remember Windows Hello", &remember);
    let root = if host::elevation_enabled(store) {
        "on (confirmed with Windows Hello)"
    } else {
        "off"
    };
    row("Root for Android apps", root);
    let stop = if host::stop_with_last_window(store) {
        "on"
    } else {
        "off (WSA stops on its own after a while)"
    };
    row("Stop with last window", stop);
    if !sys.launch_button_app().is_empty() {
        row("Launch button", &launch_button_text(sys));
    }
    if sys.smart_app_control_on() {
        row(
            "Smart App Control",
            "on: Windows starts only signed or well-known programs",
        );
    }
    row("OpenGL ES", gles_text(sys.gles31()));
    row("Vulkan for apps", vulkan_text(sys.vulkan_for_apps()));
    exit::OK
}
