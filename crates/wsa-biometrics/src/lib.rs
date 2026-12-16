// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Windows Hello for Android: the fingerprint bridge (WSFP), the root confirmation bridge (WSEV)
//! and the question for Android's credential when it starts locked (WSLK).
//!
//! | Module | C++ (`legacy/src/`) | What |
//! |---|---|---|
//! | [`verify`], [`hello`] | `biometrics/WindowsHello.{h,cpp}` | the Windows Hello dialog, its helper process |
//! | [`hello_bridge`], [`remember`], [`session`], [`watch`] | `biometrics/HelloBridge.{h,cpp}` | Android's fingerprint sensor (WSFP) |
//! | [`elevation`], [`shown`] | `biometrics/ElevationBridge.{h,cpp}` | root for Android apps (WSEV) |
//! | [`root`] | the root settings of `host/Host.cpp` | `Elevation`, `ElevationSu`, Magisk and KernelSU-Next modes |
//! | [`lock`], [`lock_window`], [`pattern`], [`heartbeat`] | `host/AndroidLock.{h,cpp}` | Android's locked start (WSLK) |
//! | [`cli`] | `Hello`, `HelloRemember`, `Elevation` of `app/Cli.cpp` | the commands `hello` and `elevation` |
//! | [`hooks`], [`strings`] | `support/HostEvents.h`, `support/Text.h` | what the app installs at start-up |
//!
//! The wire formats are [`wsa_proto`]'s (`hello`, `elevation`, `lock`).
//!
//! # Security
//!
//! This crate decides whether an Android app becomes root. The rule everywhere is **deny unless**:
//! only [`verify::VerifyResult::Verified`] for the very request being asked, not withdrawn, in the
//! same unlocked period of Windows, with the setting still on, is a yes. Errors, time-outs, unknown
//! codes and races are a no. Root never uses a remembered verification. The decisions are listed in
//! [`elevation`] (who is asked, and when not), [`shown`] (what the dialog may show of a request) and
//! [`hello`] (the limits of the helper process).
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod cli;
pub mod elevation;
pub mod heartbeat;
pub mod hello;
pub mod hello_bridge;
pub mod hooks;
pub mod lock;
pub mod lock_window;
pub mod pattern;
mod quote;
pub mod remember;
pub mod root;
pub mod session;
pub mod shown;
pub mod strings;
mod sys;
#[cfg(test)]
mod test_support;
pub mod verify;
pub mod watch;

pub use wsa_hyperv::{StopSource, StopToken};

/// `Bt::Log` with `format!` arguments: the app's log ([`wsa_core::hooks::log`]).
macro_rules! log {
    ($($arg:tt)*) => {
        wsa_core::hooks::log(&format!($($arg)*))
    };
}
pub(crate) use log;

/// Locks a mutex whatever happened to the thread that held it last.
pub(crate) fn lock_of<T: ?Sized>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
