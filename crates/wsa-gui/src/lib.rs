// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WSA-Rust's GUI toolkit: what its windows are built with. Port of `Theme`, `Widgets`, `Menus`,
//! `Tooltip`, `Accessibility` and `Dialogs` of `legacy/src/gui/`, of the GUI half of
//! `legacy/src/support/Text.*` and of the GDI owners of `legacy/src/support/Handle.h`.
//!
//! | Module | What it holds |
//! |---|---|
//! | [`win`] | window classes, the [`win::Handler`] pattern (read it first), subclassing, message loops |
//! | [`sys`], [`shell`], [`gdi`] | safe calls on windows (focus, DPI, timers, mouse, clipboard), file dialogs, GDI owners |
//! | [`work`] | worker threads and how their results reach a window |
//! | [`theme`], [`d2d`], [`geom`] | palette and Mica, fonts and the Direct2D canvas, rectangles and colours |
//! | [`button`], [`log`], [`scroll`], [`icon`] | controls |
//! | [`menus`], [`tooltip`], [`dialogs`] | menu bar and popup menus, cut text shown whole, modal dialogs |
//! | [`access`], [`uia`] | what screen readers see, and UI Automation |
//! | [`text`] | the interface language |
//!
//! # A program that shows windows
//!
//! On the thread that owns the windows: enter `wsa_win::com::ComApartment::sta_gui()` (the shell's
//! dialogs, UI Automation), call [`text::use_saved`], check [`d2d::ready`], create the window and run
//! [`win::message_loop`]. Palette, fonts and drawing surfaces belong to that thread. The executable
//! needs the manifest `resources/app.manifest` (Common Controls 6, per-monitor DPI v2); this crate's
//! `build.rs` gives it to the test programs, and a crate with window tests of its own needs the same.
//!
//! In a top-level window: `WM_CREATE` calls [`d2d::apply_backdrop`] (title bar and Mica) and
//! `fonts.set_dpi(sys::dpi(hwnd))`; `WM_DPICHANGED` sets the fonts' DPI, lays out again and calls
//! `relayout`/`remeasure` of what it contains; `WM_SETTINGCHANGE`, `WM_THEMECHANGED` and
//! `WM_DWMCOMPOSITIONCHANGED` call [`theme::refresh_theme`], [`d2d::apply_backdrop`] and
//! [`sys::redraw_all`] (and rebuild the menus when the palette changed). Colours are read from
//! [`theme::palette`] at paint time, never kept.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod access;
pub mod button;
pub mod d2d;
pub mod dialogs;
pub mod gdi;
pub mod geom;
mod help;
pub mod icon;
pub mod log;
pub mod menus;
#[cfg(test)]
mod preview;
pub mod scroll;
pub mod shell;
pub mod sys;
pub mod text;
pub mod theme;
pub mod tooltip;
pub mod uia;
pub mod win;
pub mod work;
