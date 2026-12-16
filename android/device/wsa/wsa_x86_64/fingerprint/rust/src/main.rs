// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Fingerprint HAL of WSA: the Rust port of `WsaFingerprint.cpp` and `service.cpp`. Windows Hello is
//! the sensor.
//!
//! Android sees one fingerprint sensor of WEAK strength (the verification happens in Windows, not in
//! a TEE that could mint hardware auth tokens for KeyMint) with at most one template per user,
//! "Windows Hello". Enrolling links Android to the Windows Hello of the signed-in Windows user; it
//! needs no finger and no prompt, because every authentication is verified by Windows Hello itself.
//!
//! The Windows side is the Windows Hello bridge of WSA-Rust, which connects to this HAL over a
//! Hyper-V socket (vsock port "WSFP") when it starts and keeps the connection.
//!
//! `link` is that connection, `session` what `ISession` does, both without binder (tested on Linux
//! over real sockets); `service` joins them to `IFingerprint` and is the only module that needs AOSP.
#![deny(unsafe_code)]
// Without binder nothing calls the HAL but its tests.
#![cfg_attr(not(feature = "platform"), allow(dead_code))]

#[cfg(any(target_os = "android", target_os = "linux"))]
mod link;
#[cfg(feature = "platform")]
mod service;
#[cfg(any(target_os = "android", target_os = "linux"))]
mod session;

#[cfg(feature = "platform")]
fn main() -> std::process::ExitCode {
    service::run()
}

#[cfg(not(feature = "platform"))]
fn main() {}
