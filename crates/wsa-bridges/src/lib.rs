// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The simple host bridges to Android: proxy, Wi-Fi, NFC, adb relay, registration and identity, SMB drive and folders.
//!
//! One module per bridge, each porting specific files of `legacy/src/` (named in its docs) with
//! their behaviour, limits and log lines. Every bridge has a `run(&StopToken, ...)` entry that the
//! background host calls on a thread of its own; it serves the bridge's vsock port with
//! [`wsa_hyperv::serve`] (connecting whenever WSA runs). The session logic of each bridge is
//! generic over a [`io::Duplex`] stream and a small environment trait, so it is tested over TCP
//! loopback with fakes; the wire formats are [`wsa_proto`]'s and the sans-IO logic lives in
//! `wsa-nci` and `wsa-9p`.
//!
//! | Module | C++ | vsock |
//! |---|---|---|
//! | [`proxy`] | `proxy/ProxyBridge.{h,cpp}` | `WSPX`, `WSPD` |
//! | [`wifi`] | `wifi/WifiBridge.{h,cpp}` | `WSWF` |
//! | [`nfc`] | `nfc/NfcBridge.cpp`, `nfc/Bridge.h` | `WSNF` |
//! | [`adb`] | `host/AdbRelay.{h,cpp}` | 5555 (127.0.0.1:58526 on Windows) |
//! | [`registration`] | `host/Registration.{h,cpp}`, parts of `support/HostEvents.h` | `WSRG` |
//! | [`identity`] | `host/Identity.{h,cpp}` | `WSID` |
//! | [`share`] | `host/Share.{h,cpp}` | `WSSM` |
//! | [`folders`] | `host/Folders.{h,cpp}` | `WSFD` (and `WSP9` for Windows' Plan9 server) |
//! | [`apk`] | `apk/Transfer.{h,cpp}` (`core/ApkStore` is `wsa_core::apk_store`) | `WSAP` |
//!
//! The host installs its log file and its "something changed" notification once with
//! [`set_log_sink`] and [`set_host_changed`] (the C++ `Bt::Log` and `NotifyHostChanged`).
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

/// The product's name wherever the bridges show it or name a Windows object with it (WinHTTP's
/// agent, the named pipe of app installations, DPAPI's description, log lines): "WSA-Rust"
/// (2026-12-13), the Rust app's own identity beside the official WSA-Next
/// ([`wsa_core::config::PRODUCT`]). Never in a wire format.
pub use wsa_core::config::PRODUCT;

pub mod adb;
pub mod apk;
mod crypto;
pub mod folders;
pub mod hooks;
pub mod identity;
pub mod io;
pub mod nfc;
pub mod proxy;
pub mod registration;
pub mod share;
mod sys;
pub mod wifi;

pub use hooks::{set_host_changed, set_log_sink};
pub use wsa_hyperv::{StopSource, StopToken};
