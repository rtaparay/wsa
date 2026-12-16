// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Install, update, uninstall, backup and release verification of WSA-Rust, and the WSA package
//! registration (wave 3a of the Rust migration, `docs/plan-migracion-rust.md`).
//!
//! | `legacy/src/` | module |
//! |---|---|
//! | `core/Install.{h,cpp}` | [`install`] (pipeline), [`progress`] (`Progress`, `Meter`), [`paths`] (`DefaultFolder`, `HostFolder`, `AdminOnlyFolder`) |
//! | `core/Update.{h,cpp}` | [`update`] |
//! | `core/Uninstall.{h,cpp}` | [`uninstall`] |
//! | `core/Backup.{h,cpp}` | [`backup`] |
//! | `core/Release.{h,cpp}` (`Record`, `Installed`, `VerifyInstalled`), `core/Manifest.cpp` (`LoadManifest`) | [`release`] |
//! | `core/System.{h,cpp}` | [`system`] |
//! | `core/Magisk.*`, `core/KernelSu.*`, `core/ApkStore.*` | [`magisk`], [`kernelsu`], [`apk_store`] |
//! | `install/Package.{h,cpp}` | [`package`] (deployment), [`wsa_settings`] (WSA's settings), [`launch`] (starting Android), [`processes`] (`Stop`, `ReleaseFolder`, `CancelPendingDeletions`, processor checks) |
//! | `install/Setup.*`, `install/Privacy.*`, `install/Traces.*` | [`setup`], [`privacy`], [`traces`] |
//! | `install/Unpack.*` (the Windows glue) | [`unpack`] |
//! | `apk/AppsInWindows.*` (+ `LauncherAppsIn` of `apk/Transfer.cpp`) | [`apps_in_windows`], [`shell_link`] |
//! | `support/Config.h` (the constants used here) | [`config`] |
//! | `Result<>`, `Level`, `Text::Format` | [`text`] ([`Message`]: an id with arguments, rendered in the caller's language) |
//! | calls into `host/` (`Host::*`, `Adb::ForgetInAdbServer`, `Bt::Log`, `NotifyHostChanged`) | [`hooks`] (installed by the app) |
//!
//! Identity (2026-12-13): settings under `HKCU\Software\KVC\WSA` (derived from
//! `wsa_win::settings::REG_KEY`), install folder `%ProgramFiles%\WSA`, product name WSA-Rust and
//! executable `WSA-Rust.exe` ([`config`]).
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod apk_store;
pub mod apps_in_windows;
pub mod backup;
pub mod config;
pub mod hooks;
pub mod install;
pub mod kernelsu;
pub mod launch;
pub mod magisk;
pub mod package;
pub mod paths;
pub mod privacy;
pub mod processes;
pub mod progress;
mod reg;
pub mod release;
pub mod setup;
pub mod shell_link;
mod sys;
pub mod system;
pub mod text;
pub mod traces;
pub mod uninstall;
pub mod unpack;
pub mod update;
pub mod wsa_settings;

pub use text::{Level, Message, Result};
