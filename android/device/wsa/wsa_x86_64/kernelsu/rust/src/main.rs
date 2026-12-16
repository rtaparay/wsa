// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! KernelSU-Next mode: root for apps through KernelSU-Next (su for the apps granted in its manager,
//! App Profiles, modules such as Zygisk Next and LSPosed), chosen in WSA-Rust on Windows instead of
//! Magisk mode, next to "0" confirmed with Windows Hello (port of `../wsa-kernelsu.sh`).
//!
//! Its kernel part, `kernelsu.ko`, is in this image (`/system_ext/etc/kernelsu`), built together
//! with the kernel it runs on (`scripts/android/kernel/build-kernel.sh`). WSA-Rust downloads the
//! official KernelSU-Next manager APK of the same release, checks it on Windows and hands it to
//! wsa-elevated, which keeps it with the flag `enabled` in `/data/adb/wsa-kernelsu`. Without that
//! flag this program does nothing. With it, init runs it where KernelSU-Next's own init script
//! would run ksud (`../wsa-kernelsu.rc`), so the module and KernelSU's modules are there before
//! zygote starts.
//!
//! ```text
//!   wsa-kernelsu post-fs-data     load kernelsu.ko, then ksud's post-fs-data (modules, their rules)
//!   wsa-kernelsu services         ksud's late start of modules (service.sh)
//!   wsa-kernelsu boot-completed   ksud's boot-completed step; installs the manager if missing
//! ```
//!
//! Runs in su, AOSP's root domain of debuggable builds
//! (`sepolicy/system_ext/private/wsa_kernelsu.te`). ksud runs in KernelSU's own domain,
//! `u:r:ksu:s0`, as KernelSU-Next's init script starts it; the domain exists once `kernelsu.ko` is
//! loaded.
#![forbid(unsafe_code)]

#[cfg(any(target_os = "android", target_os = "linux"))]
mod kernelsu;

#[cfg(target_os = "android")]
fn main() -> std::process::ExitCode {
    wsa_rootmode::main("wsa-kernelsu", kernelsu::step)
}

#[cfg(not(target_os = "android"))]
fn main() {
    #[cfg(target_os = "linux")]
    let _ = kernelsu::step;
    eprintln!("wsa-kernelsu runs in Android only");
    std::process::exit(1);
}
