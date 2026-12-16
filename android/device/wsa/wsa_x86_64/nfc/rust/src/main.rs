// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! NFC HAL for WSA: the Rust port of `WsaNfc.cpp`, with the controller of `crates/wsa-nci`.
//!
//! An idle NFC controller while Windows is not connected; the same NCI controller on Windows takes
//! over the RF link through PC/SC when the connection appears (vsock port "WSNF", raw NCI packets).
//!
//! `hal` is the HAL without binder (tested on Linux over real sockets), `service` joins it to `INfc`
//! and is the only module that needs AOSP.
#![forbid(unsafe_code)]
// Without binder nothing calls the HAL but its tests.
#![cfg_attr(not(feature = "platform"), allow(dead_code))]

#[cfg(any(target_os = "android", target_os = "linux"))]
mod hal;
#[cfg(feature = "platform")]
mod service;

#[cfg(feature = "platform")]
fn main() -> std::process::ExitCode {
    service::run()
}

#[cfg(not(feature = "platform"))]
fn main() {}
