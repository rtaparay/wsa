// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Magisk mode: root for apps through Magisk (su for the apps granted in the Magisk app, Zygisk,
//! modules such as LSPosed), chosen in WSA-Rust on Windows next to "0" confirmed with Windows Hello
//! (port of `../wsa-magisk.sh`).
//!
//! WSA-Rust downloads the official Magisk APK from topjohnwu's GitHub releases, checks it on
//! Windows and hands it to wsa-elevated, which keeps it with the flag `enabled` in
//! `/data/adb/wsa-magisk`. Without that flag this program does nothing. With it, init runs it at
//! the points where a patched boot image would run Magisk (`../wsa-magisk.rc`), before zygote
//! starts, so Zygisk and its modules are there for every app - and the signed WSA-Rust images stay
//! untouched.
//!
//! ```text
//!   wsa-magisk post-fs-data     unpack Magisk, patch the running SELinux policy, start magiskd
//!   wsa-magisk service          late start of modules (service.d, service.sh)
//!   wsa-magisk boot-complete    Magisk's boot-complete step; installs the Magisk app if missing
//!   wsa-magisk zygote-restart   Zygisk again after zygote restarts
//! ```
//!
//! Runs in su, AOSP's root domain of debuggable builds (`sepolicy/system_ext/private/wsa_magisk.te`).
#![forbid(unsafe_code)]

#[cfg(any(target_os = "android", target_os = "linux"))]
mod magisk;

#[cfg(target_os = "android")]
fn main() -> std::process::ExitCode {
    wsa_rootmode::main("wsa-magisk", magisk::step)
}

#[cfg(not(target_os = "android"))]
fn main() {
    #[cfg(target_os = "linux")]
    let _ = magisk::step;
    eprintln!("wsa-magisk runs in Android only");
    std::process::exit(1);
}
