// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Tests on a PC that is not there ([`fake`]): the rules and the layout ([`pure`]), the whole window
//! on a desktop nobody sees ([`window`]), and pictures of it to look at ([`preview`]).
#![allow(unsafe_code)]

mod fake;
mod preview;
mod pure;
mod window;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, CreateDesktopW, DESKTOP_CONTROL_FLAGS, SetThreadDesktop,
};
use windows::core::w;
use wsa_gui::{text, theme};

/// One test at a time that depends on the process's language (and one hidden desktop).
fn in_english() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(text::use_language("en", false));
    one
}

/// Switches to German: its file goes next to the test program, where the app has its languages.
fn use_german() {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/language/de.lng");
    let folder = wsa_win::language::directory();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::copy(source, folder.join("de.lng")).unwrap();
    assert!(text::use_language("de", false));
}

/// Runs `test` on a thread of its own with a desktop of its own, so it can show windows, menus and
/// modal dialogs while nothing appears on the user's screen (from `wsa-gui`'s `preview.rs`).
fn on_hidden_desktop(test: impl FnOnce() + Send + 'static) {
    let _one = in_english();
    let ended = std::thread::spawn(|| {
        const GENERIC_ALL: u32 = 0x1000_0000;
        // SAFETY: a new thread without windows moves to a desktop of its own, closed at its end.
        let desktop = unsafe {
            let desktop = CreateDesktopW(
                w!("WSA-Test-window"),
                None,
                None,
                DESKTOP_CONTROL_FLAGS(0),
                GENERIC_ALL,
                None,
            )
            .unwrap();
            SetThreadDesktop(desktop).unwrap();
            desktop
        };
        let _com = wsa_win::com::ComApartment::sta_gui();
        theme::set_mica(false);
        test();
        // SAFETY: the handle above; the desktop goes once this thread has ended.
        let _ = unsafe { CloseDesktop(desktop) };
    })
    .join();
    if let Err(panic) = ended {
        fake::remove_keys(); // the window that panicked still holds them
        std::panic::resume_unwind(panic);
    }
}
