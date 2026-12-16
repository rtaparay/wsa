// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Windows side of WSA-Rust's Android integration: one background process of the user's session,
//! `WSA-Rust.exe host --background`, that runs the bridges to Android, and the functions the window,
//! the command line and the installer control it with.
//!
//! | `legacy/src/` | module |
//! |---|---|
//! | `host/Host.{h,cpp}`: `RunBackground` | [`run_background`] (process, loop), [`Bridge`] and [`bridges`] (what it runs) |
//! | `Running`, `Start`, `Stop`, `Restart`, `Reload`, `Executable` | [`control`] |
//! | `...Enabled` / `Set...`, `Confirm...`, `...InAndroid`, Windows folders | [`settings`] ([`HostSettings`]) |
//! | `AutostartEnabled`, `SetAutostart` | [`task`] |
//! | `host/Tray.{h,cpp}` | the notification icon (private; [`events`] reaches it) |
//! | `host/Updates.{h,cpp}` | [`updates`] |
//! | `host/LastWindow.{h,cpp}` | [`last_window`] |
//! | `support/HostEvents.h`: events and notices | [`events`], [`names`] |
//! | `bluetooth/Log.{h,cpp}` | [`log`] |
//!
//! The app's part:
//!
//! ```no_run
//! # fn connected() -> bool { false }
//! # fn use_saved() -> &'static wsa_lang::Catalog<'static> { unimplemented!() }
//! # fn hello(_: &wsa_hyperv::StopToken) {}
//! # fn bluetooth(_: &wsa_hyperv::StopToken) {}
//! use wsa_host::{Bridge, HostOptions, HostSettings};
//!
//! wsa_host::install_hooks(); // in every mode of the app, before anything else
//! // host --background:
//! let mut bridges = wsa_host::bridges::standard();
//! bridges.push(Bridge::always("Windows Hello", hello));
//! bridges.push(Bridge::when("Bluetooth", || HostSettings::user().bluetooth_enabled(), bluetooth));
//! let options = HostOptions { catalog: use_saved(), bluetooth_connected: connected };
//! std::process::exit(wsa_host::run_background(options, bridges));
//! ```
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod bridge;
pub mod bridges;
pub mod control;
pub mod events;
mod host;
pub mod last_window;
pub mod log;
pub mod names;
pub mod settings;
mod sys;
pub mod task;
mod tray;
pub mod updates;

pub use bridge::Bridge;
pub use control::{Control, Status, reload, restart, running, start, status, stop};
pub use host::{EXIT_FAILED, EXIT_OK, EXIT_UNOFFICIAL_APP, EXIT_UNOFFICIAL_RELEASE, HostOptions, run_background};
pub use settings::{ElevationMode, HostSettings};

/// Connects the crates below to the host, as the C++ was by direct calls: the one log
/// ([`log::line`]), the change notice ([`events::notify_host_changed`]), the host's control for the
/// installer and the removal ([`control::HOST`]) and adb's disconnection before WSA stops.
pub fn install_hooks() {
    wsa_core::hooks::set_host(Some(&control::HOST));
    wsa_core::hooks::set_adb_forget(Some(wsa_bridges::adb::forget_in_adb_server));
    wsa_core::hooks::set_log_sink(Some(log::line));
    wsa_core::hooks::set_host_changed(Some(events::notify_host_changed));
    wsa_bridges::set_log_sink(Some(log::line));
    wsa_bridges::set_host_changed(Some(events::notify_host_changed));
    wsa_hyperv::set_log_sink(Some(log::line));
    wsa_hyperv::set_host_changed(Some(events::notify_host_changed));
}
