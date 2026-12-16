// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The apps panel and the dialogs with windows of their own: `AppsPanel`, `ApkDialog`, `UsbDialog`
//! and `ShareMenu` of `legacy/src/gui/`.
//!
//! [`apps_panel`] and [`usb_dialog`] belong to the main window (`wsa-window`); [`apk_dialog`] and
//! [`share_menu`] are modes of the process, with everything `legacy/src/app/main.cpp` sets up for
//! them but the process hardening. Each asks Windows and Android through a trait of its own, so the
//! tests show the real windows with made-up apps and devices.
//!
//! Names that come from outside (an app's label, a USB device's description) are shown on one line
//! of limited length (`nls::shown`).
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod apk_dialog;
pub mod apps_panel;
mod icons;
mod nls;
#[cfg(test)]
mod preview;
pub mod share_menu;
mod sys;
mod task_dialog;
pub mod usb_dialog;

pub use icons::IconSource;
