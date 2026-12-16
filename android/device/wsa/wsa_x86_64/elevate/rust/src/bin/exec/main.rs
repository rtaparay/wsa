// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `wsa-elevate-exec`, started by `wsa-elevated` only (`wsa_elevate::exec`).
#![forbid(unsafe_code)]

#[cfg(any(target_os = "android", target_os = "linux"))]
mod platform;

#[cfg(any(target_os = "android", target_os = "linux"))]
fn main() {
    use std::os::unix::ffi::OsStringExt;

    let args: Vec<Vec<u8>> = std::env::args_os().map(OsStringExt::into_vec).collect();
    let android = wsa_elevate::exec::Android {
        wait_for_system_app: platform::wait_for_system_app,
        google_answer: platform::google_answer,
    };
    std::process::exit(wsa_elevate::exec::main(&args, &android));
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn main() {}
