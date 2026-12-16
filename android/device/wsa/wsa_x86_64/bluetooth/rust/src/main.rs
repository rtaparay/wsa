// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Bluetooth HCI HAL for WSA: the Rust port of `BluetoothHci.cpp` and `service.cpp`.
//!
//! The controller is the Bluetooth bridge on the Windows host, which connects to this HAL over a
//! Hyper-V socket (vsock port "WSBT") when it starts. HCI packets travel in H4 framing in both
//! directions. Whether a bridge is connected is published in `sys.wsa.bluetooth.bridge`; the WSA
//! services in system_server turn that into the no_bluetooth user restriction, so without the bridge
//! Android offers no Bluetooth at all instead of a stack that cannot start.
//!
//! `packets` reads the stream, `hal` is the HAL without binder (tested on Linux over real sockets),
//! `service` joins it to `IBluetoothHci` and is the only module that needs AOSP.
#![forbid(unsafe_code)]
// Without binder nothing calls the HAL but its tests.
#![cfg_attr(not(feature = "platform"), allow(dead_code))]

#[cfg(any(target_os = "android", target_os = "linux"))]
mod hal;
mod packets;
#[cfg(feature = "platform")]
mod service;

#[cfg(feature = "platform")]
fn main() -> std::process::ExitCode {
    service::run()
}

#[cfg(not(feature = "platform"))]
fn main() {}
