// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WSA-Rust's main window: `MainWindow*.{h,cpp}` of `legacy/src/gui/`, and what
//! `legacy/src/app/main.cpp` does around it. A menu bar over four cards (the release, this PC, the
//! components, the log) and the apps panel beside them; every action also in the menus.
//!
//! | Module | Ports |
//! |---|---|
//! | `window` | `MainWindow.{h,cpp}`: creation, messages, state shown, the window's place (`MainWindowLayout.cpp`), status and log (`MainWindowState.cpp`) |
//! | `layout`, `paint` | `MainWindowLayout.cpp`: the rectangles (pure), the cards |
//! | `model` | `MainWindowState.cpp`: the plan, the rows and texts, `Can`, the checked items (pure) |
//! | `menus` | `MainWindowMenus.cpp` |
//! | `commands`, `jobs` | `MainWindowCommands.cpp`: the commands; installation and the other jobs of worker threads |
//! | `access` | `MainWindowAccess.cpp`: what screen readers find and hear |
//! | `ids` | `MainWindowDetail.h` |
//! | `platform`, `panel` | what the window asks of the PC and of the apps panel, as traits: the tests use fakes |
//! | `sys` | the Windows calls `wsa-gui` does not have |
//!
//! The window's object follows the rule of [`wsa_gui::win`]: its state is in cells, and no `RefCell`
//! borrow is alive across a call that can deliver a message.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod access;
mod commands;
mod ids;
mod jobs;
mod layout;
mod menus;
mod model;
mod paint;
mod panel;
mod platform;
mod sys;
#[cfg(test)]
mod tests;
mod window;

use std::sync::Arc;
use wsa_core::config::PRODUCT;
use wsa_gui::text;
use wsa_host::names::MAIN_WINDOW_CLASS;
use wsa_lang::ids::{IDS_ERR_ELEVATE, IDS_ERR_WINDOW};
use wsa_win::com::ComApartment;

/// `RelaunchElevated`: the window needs administrator rights (Program Files, developer mode, Windows
/// features), and the executable's manifest stays `asInvoker` so that the command line can report a
/// missing elevation instead of a UAC prompt in a script. 0: an elevated instance was started; 1: not
/// (said in a message box, unless the user refused).
#[must_use]
pub fn relaunch_elevated() -> i32 {
    const ERROR_CANCELLED: u32 = 1223;
    text::use_saved();
    let _com = ComApartment::sta_gui();
    match sys::run_self_as_administrator() {
        Ok(()) => 0,
        Err(ERROR_CANCELLED) => 1,
        Err(code) => {
            let what = text::get(IDS_ERR_ELEVATE);
            sys::error_box(PRODUCT, &wsa_win::error::error_text_in(&text::catalog(), &what, code));
            1
        }
    }
}

/// The window's whole life, from `Ui::MainWindow::Create` to the end of its message loop: the exit
/// code of the process (0; 1 when the window could not be made). One window per session: with one open
/// already, that one comes to the front and this returns at once.
///
/// The process is already elevated and hardened, and the crates' hooks are installed
/// (`install_hooks` of the app), as for the command line.
#[must_use]
pub fn run() -> i32 {
    text::use_saved(); // the Windows language unless the user picked one
    let _com = ComApartment::sta_gui(); // file dialogs, the taskbar's progress, UI Automation
    if sys::bring_forward(MAIN_WINDOW_CLASS) {
        return 0;
    }
    let platform = Arc::new(platform::ThisPc::new());
    match window::MainWindow::open(platform, panel::apps_panel, MAIN_WINDOW_CLASS, sys::startup_show()) {
        Ok(window) => window.run(),
        Err(e) => {
            sys::error_box(PRODUCT, &text::format(IDS_ERR_WINDOW, &[&text::error(&e)]));
            1
        }
    }
}
