// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The whole window on a desktop nobody sees, on a PC that is not there: its jobs, the keyboard,
//! its size, what screen readers find.
use super::fake::{Fake, Installed, RELEASE, bare_pc, fake_panel, manifest, wsa_pc};
use super::{on_hidden_desktop, use_german};
use crate::access::CHILD;
use crate::ids;
use crate::jobs::{Done, Event};
use crate::menus::accelerators;
use crate::model::Job;
use crate::sys::{Taskbar, bring_forward};
use crate::window::{BUTTONS, MainWindow, WM_HOST_CHANGED};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardState, SetKeyboardState, VIRTUAL_KEY, VK_CONTROL, VK_ESCAPE, VK_F5, VK_RETURN, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumThreadWindows, IDCANCEL, IsDialogMessageW, KillTimer, MSG, PM_REMOVE, PeekMessageW,
    SW_SHOWNORMAL, SetTimer, TranslateMessage, WM_CLOSE, WM_COMMAND, WM_KEYDOWN,
};
use windows::core::BOOL;
use wsa_app::host::{MAGISK, set_mode_enabled};
use wsa_bridges::apk::GoogleAnswer;
use wsa_core::Level;
use wsa_core::uninstall::RemovalOutcome;
use wsa_gui::access::{Content, Element, Role};
use wsa_gui::{dialogs, sys, text};
use wsa_lang::ids::*;

pub const CLASS: &str = "WSARust.Test.MainWindow";

/// The window on `pc`, once it has read it.
pub fn open(pc: &Fake) -> Rc<MainWindow> {
    let window = MainWindow::open(Arc::new(pc.clone()), fake_panel, CLASS, SW_SHOWNORMAL).unwrap();
    until("read", || !window.refreshing.get());
    window
}

/// The window on a PC with WSA installed from `installed`.
pub fn open_installed(installed: &Installed) -> (Fake, Rc<MainWindow>) {
    let pc = Fake::new(wsa_pc(&installed.0));
    let folder = installed.0.to_string_lossy();
    pc.settings().write("InstallFolder", &folder).unwrap();
    let window = open(&pc);
    pc.calls();
    (pc, window)
}

thread_local! {
    /// The window whose loop [`until`] runs.
    static LOOP: RefCell<Option<Rc<MainWindow>>> = const { RefCell::new(None) };
}

/// The message loop until `done`, as `MainWindow::run` has it.
fn until(what: &str, done: impl Fn() -> bool) {
    let window = LOOP.with_borrow(Clone::clone);
    let keys = accelerators();
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "{what}: not in time");
        let mut msg = MSG::default();
        // SAFETY: `msg` is written by PeekMessageW and only read by the others.
        unsafe {
            if !PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            if let Some(window) = &window {
                let hwnd = window.hwnd.get();
                if window.before_message(&msg)
                    || keys.as_ref().is_some_and(|k| k.translate(hwnd, &msg))
                    || IsDialogMessageW(hwnd, &raw const msg).as_bool()
                {
                    continue;
                }
            }
            let _ = TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    }
}

/// Everything waiting is handled.
fn settle() {
    let end = Instant::now() + Duration::from_millis(60);
    until("settle", || Instant::now() >= end);
}

/// Runs the keyboard of `window` in [`until`].
fn with_loop(window: &Rc<MainWindow>) {
    LOOP.set(Some(window.clone()));
}

fn press(key: VIRTUAL_KEY) {
    assert!(sys::post(sys::focus(), WM_KEYDOWN, usize::from(key.0), 1));
    settle();
}

fn press_ctrl(key: u8) {
    let mut state = [0u8; 256];
    // SAFETY: this thread's own key state, read and written whole.
    unsafe {
        GetKeyboardState(&mut state).unwrap();
        state[usize::from(VK_CONTROL.0)] = 0x80;
        SetKeyboardState(&state).unwrap();
        press(VIRTUAL_KEY(u16::from(key)));
        state[usize::from(VK_CONTROL.0)] = 0;
        SetKeyboardState(&state).unwrap();
    }
}

thread_local! {
    /// What the next dialogs are answered.
    static ANSWERS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// Answers the modal dialogs that `what` opens, one after the other; their number must fit.
fn answering(answers: &[u32], what: impl FnOnce()) {
    unsafe extern "system" fn look(window: HWND, _: LPARAM) -> BOOL {
        if sys::class_name(window) == "WSARust.Dialog" && sys::is_visible(window) {
            let answer = ANSWERS.with_borrow_mut(|answers| (!answers.is_empty()).then(|| answers.remove(0)));
            let answer = answer.unwrap_or(IDCANCEL.0.cast_unsigned());
            sys::post(window, WM_COMMAND, answer as usize, 0);
            return BOOL(0);
        }
        BOOL(1)
    }
    unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
        // SAFETY: the windows of this thread; the callback needs no data.
        let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(look), LPARAM(0)) };
    }
    ANSWERS.set(answers.to_vec());
    // SAFETY: a timer of this thread with a callback of this module, ended below.
    let timer = unsafe { SetTimer(None, 0, 30, Some(tick)) };
    what();
    // SAFETY: the timer above.
    let _ = unsafe { KillTimer(None, timer) };
    assert!(ANSWERS.take().is_empty(), "a dialog did not come");
}

const YES: u32 = dialogs::OK;
const NO: u32 = dialogs::CANCEL;

fn status(window: &MainWindow) -> (Level, String) {
    window.status.borrow().clone()
}

fn enabled(window: &MainWindow, id: u32) -> bool {
    sys::is_enabled(window.child(id))
}

fn close(window: Rc<MainWindow>) {
    sys::destroy(window.hwnd.get());
    window.finish();
    LOOP.set(None);
    let weak = Rc::downgrade(&window);
    drop(window);
    // The quit message of this window must not end the loop of the next one.
    let mut msg = MSG::default();
    // SAFETY: as in `until`.
    while unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {}
    assert!(weak.upgrade().is_none(), "nothing keeps a window that is gone");
}

// ---------------------------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------------------------

#[test]
fn installs_after_a_question() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        let window = open(&pc);
        assert!(pc.calls().contains(&"host start".to_owned()));
        assert_eq!(sys::window_text(window.child(ids::INSTALL)), "Install");
        assert!(
            status(&window).1.starts_with("Ready to install"),
            "{:?}",
            status(&window)
        );
        assert!(enabled(&window, ids::INSTALL) && !enabled(&window, ids::LAUNCH) && !enabled(&window, ids::CANCEL));

        pc.change(|pc| pc.question = Some("Restart the host?"));
        answering(&[YES], || {
            window.on_command(ids::INSTALL);
            assert!(window.busy() && enabled(&window, ids::CANCEL) && !enabled(&window, ids::INSTALL));
            window.on_command(ids::STOP_WSA); // nothing beside a job
            until("installed", || !window.busy());
        });
        assert!(window.log.text().contains(&text::format(IDS_STATUS_DONE, &[&RELEASE])));
        assert_eq!(window.failed.get(), Some(false));
        until("read again", || !window.refreshing.get());
        let url = wsa_manifest::sources::github_manifest_url();
        let expected = [format!("install {RELEASE} older=false"), format!("manifest {url}")];
        assert_eq!(pc.calls(), expected);

        // Not accepted: it fails, says why, and everything is possible again.
        answering(&[NO], || {
            window.on_command(ids::INSTALL);
            until("refused", || !window.busy());
        });
        assert!(
            window
                .log
                .text()
                .contains(&text::format(IDS_STATUS_FAILED, &[&"refused"]))
        );
        assert_eq!(
            (window.failed.get(), window.taskbar_shows.get()),
            (Some(true), Taskbar::Failed)
        );
        until("read again", || !window.refreshing.get());
        assert!(enabled(&window, ids::INSTALL));
        // Reading again on request starts without the red bar.
        window.on_command(ids::CHECK);
        assert_eq!(
            (window.failed.get(), window.taskbar_shows.get()),
            (None, Taskbar::Nothing)
        );
        until("read again", || !window.refreshing.get());
        close(window);
    });
}

#[test]
fn escape_cancels_and_closing_asks() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        pc.change(|pc| pc.install_waits = true);
        let window = open(&pc);
        with_loop(&window);
        window.on_command(ids::INSTALL);
        until("40 %", || window.progress.borrow().permille == 400);
        assert_eq!(status(&window).1, "40%  \u{B7}  Downloading system.vhdx");
        assert_eq!(window.taskbar_shows.get(), Taskbar::Progress(400));
        assert!((window.progress_percent() - 40.0).abs() < f64::EPSILON);
        sys::set_focus(window.child(ids::CANCEL));
        press(VK_ESCAPE);
        until("canceled", || !window.busy());
        // Said, until what was read again takes its place.
        assert!(window.log.text().contains(&text::get(IDS_STATUS_CANCELED)));
        assert_eq!(
            (window.failed.get(), window.taskbar_shows.get()),
            (None, Taskbar::Nothing)
        );
        until("read again", || !window.refreshing.get());

        // Closing in the middle of a job: a question, then the job is told to stop.
        window.on_command(ids::INSTALL);
        answering(&[NO], || {
            sys::post(window.hwnd.get(), WM_CLOSE, 0, 0);
            settle();
            settle();
        });
        assert!(sys::is_window(window.hwnd.get()) && window.busy());
        let hwnd = window.hwnd.get();
        answering(&[YES], || {
            sys::post(hwnd, WM_CLOSE, 0, 0);
            until("closed", || !sys::is_window(hwnd));
        });
        assert!(pc.settings().exists("WindowRect"));
        close(window);
    });
}

#[test]
fn a_change_for_the_next_start_restarts_android() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (pc, window) = open_installed(&installed);
        assert_eq!(sys::window_text(window.child(ids::INSTALL)), "Repair");
        // Android does not run: nothing more to do.
        window.on_command(ids::GLES31);
        assert!(pc.calls().is_empty() && !window.busy());
        pc.change(|pc| pc.vm_running = true);
        window.on_command(ids::MEMORY_8);
        assert!(window.job.get() == Job::Stopping && !enabled(&window, ids::CANCEL));
        until("stopped", || !window.busy());
        assert_eq!(pc.calls(), ["stop", "launch settings"]);
        window.on_command(ids::MEMORY_8); // the same again: no change
        assert!(!window.busy() && pc.calls().is_empty());

        // A restart that fails starts nothing.
        pc.change(|pc| (pc.vm_running, pc.stopped) = (true, wsa_hyperv::VmStop::Failed));
        window.on_command(ids::MEMORY_DEFAULT);
        until("not stopped", || !window.busy());
        assert_eq!(
            (pc.calls().as_slice(), status(&window).0),
            (&["stop".to_owned()][..], Level::Error)
        );
        assert!(!window.relaunch_after_stop.get());
        close(window);
    });
}

#[test]
fn root_modes_restart_android_once_it_confirms() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (pc, window) = open_installed(&installed);
        let store = pc.settings().clone();
        store.write_dword("Elevation", 1).unwrap();
        pc.change(|pc| pc.vm_running = true);
        answering(&[YES], || {
            window.on_command(ids::ELEVATION_MAGISK);
            until("downloaded", || !window.busy());
        });
        assert_eq!(store.read_dword("ElevationMagisk", 0), 1);
        assert!(status(&window).1.contains("v31.1"), "{:?}", status(&window));
        assert_eq!(pc.calls(), ["download Magisk", "host reload"]);
        assert!(enabled(&window, ids::LAUNCH));
        // Not confirmed yet, then confirmed: the host says so.
        sys::post(window.hwnd.get(), WM_HOST_CHANGED, 0, 0);
        settle();
        assert!(pc.calls().is_empty());
        store.write_dword("MagiskInAndroid", 1).unwrap();
        sys::post(window.hwnd.get(), WM_HOST_CHANGED, 0, 0);
        until("restarted", || !window.busy() && !pc.0.pc.lock().unwrap().vm_running);
        assert_eq!(pc.calls(), ["stop", "launch settings"]);
        assert_eq!(window.root_mode_restart.get(), None);

        // Off again: no download, the same restart.
        window.on_command(ids::ELEVATION_MAGISK);
        assert_eq!(window.root_mode_restart.get(), Some(MAGISK));
        assert!(set_mode_enabled(&pc, MAGISK, false).is_ok());
        close(window);
    });
}

#[test]
fn removing_everything_leaves_no_settings() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (pc, window) = open_installed(&installed);
        // The release is official and offers a newer app: worth a note for the host's icon.
        pc.change(|pc| pc.manifest.as_mut().unwrap().official = true);
        window.on_command(ids::CHECK);
        until("read", || !window.refreshing.get());
        assert_eq!(pc.settings().read("UpdateApp", ""), "9.9.9");
        assert!(sys::is_visible(window.child(ids::UPDATE_APP)));
        pc.calls();

        // Keep the data, or everything, with a second question.
        answering(&[dialogs::EXTRA, YES], || {
            window.on_command(ids::UNINSTALL);
            assert_eq!(window.job.get(), Job::Removing);
            sys::post(window.hwnd.get(), WM_CLOSE, 0, 0); // not now
            pc.settings().remove_key(); // what the removal does
            until("removed", || !window.busy());
        });
        assert!(sys::is_window(window.hwnd.get()) && window.forget_settings.get());
        until("read", || !window.refreshing.get());
        assert_eq!(status(&window).0, Level::Success);
        window.set_log_visible(true);
        let hwnd = window.hwnd.get();
        sys::post(hwnd, WM_CLOSE, 0, 0);
        until("closed", || !sys::is_window(hwnd));
        for name in ["UpdateApp", "UpdateChecked", "WindowRect", "LogVisible"] {
            assert!(!pc.settings().exists(name), "{name} was written again");
        }
        assert_eq!(pc.calls()[0], "uninstall Everything");
        close(window);
    });
}

#[test]
fn setup_removes_what_it_installed() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (pc, window) = open_installed(&installed);
        pc.change(|pc| pc.setup = Some("{GUID}".into()));
        let hwnd = window.hwnd.get();
        answering(&[YES], || {
            window.on_command(ids::UNINSTALL);
            until("closed", || !sys::is_window(hwnd));
        });
        assert_eq!(pc.calls(), ["setup {GUID} everything=false"]);
        close(window);
    });
}

#[test]
fn the_app_updates_itself() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        pc.change(|pc| pc.manifest.as_mut().unwrap().official = true);
        let window = open(&pc);
        assert_eq!(window.model.borrow().app_update, "9.9.9");
        pc.calls();
        window.on_command(ids::UPDATE_APP); // a ZIP: the page with the new one
        assert_eq!(
            pc.calls(),
            [format!("browse {}", wsa_manifest::sources::latest_release_page_url())]
        );
        pc.change(|pc| pc.setup = Some("{GUID}".into()));
        let hwnd = window.hwnd.get();
        window.on_command(ids::UPDATE_APP);
        until("closed for Setup", || !sys::is_window(hwnd));
        assert_eq!(pc.calls(), ["update to 9.9.9"]);
        close(window);
    });
}

#[test]
fn google_lets_the_id_in_or_not() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (pc, window) = open_installed(&installed);
        let answer = |allowed, until| GoogleAnswer {
            id: "123".into(),
            allowed,
            until,
        };
        let far = wsa_app::google_play::unix_ms_now() + 60 * 24 * 3_600_000;
        pc.change(|pc| pc.google = answer(true, far));
        window.on_command(ids::REFRESH_GOOGLE_PLAY);
        until("allowed", || !window.busy());
        assert_eq!((status(&window).0, window.failed.get()), (Level::Success, Some(false)));
        pc.change(|pc| pc.google = answer(true, far - 59 * 24 * 3_600_000));
        window.on_command(ids::REFRESH_GOOGLE_PLAY);
        until("for a day", || !window.busy());
        assert_eq!((status(&window).0, window.failed.get()), (Level::Warning, None));
        // Refused: the offer to register, taken.
        pc.calls();
        pc.settings().write_dword("GooglePlayIdKnown", 1).unwrap();
        pc.change(|pc| pc.google = answer(false, 0));
        answering(&[YES], || {
            window.on_command(ids::REFRESH_GOOGLE_PLAY);
            until("refused", || !window.busy());
            settle();
        });
        assert_eq!(pc.calls(), ["register"]);
        assert_eq!(status(&window).1, text::get(IDS_STATUS_REGISTER));
        close(window);
    });
}

/// A job may begin while Windows and the release are still being read; neither waits for the other.
#[test]
fn reading_goes_on_beside_a_job() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (pc, window) = open_installed(&installed);
        window.on_command(ids::CHECK);
        window.on_command(ids::STOP_WSA);
        assert!(window.refreshing.get() && window.busy());
        until("both", || !window.refreshing.get() && !window.busy());
        assert_eq!(pc.calls().len(), 2);
        assert!(enabled(&window, ids::INSTALL) && enabled(&window, ids::LAUNCH));
        close(window);
    });
}

#[test]
fn files_become_install_dialogs() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        let window = open(&pc);
        pc.calls();
        let lines = window.log.count();
        window.install_app_files(&[PathBuf::from(r"C:\a b.apk"), PathBuf::from(r"C:\c.bad")]);
        assert_eq!(pc.calls(), [r"app C:\a b.apk", r"app C:\c.bad"]);
        assert_eq!(window.log.count(), lines + 1);
        assert!(window.log.text().contains("c.bad"));
        close(window);
    });
}

// ---------------------------------------------------------------------------------------------
// The keyboard
// ---------------------------------------------------------------------------------------------

#[test]
fn enter_tab_and_shortcuts() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        let window = open(&pc);
        with_loop(&window);
        // Enter presses the focused button, once for a key held down.
        let expander = window.child(ids::EXPAND);
        sys::set_focus(expander);
        press(VK_RETURN);
        assert!(window.log_visible.get());
        sys::post(expander, WM_KEYDOWN, usize::from(VK_RETURN.0), (1 << 30) | 1);
        settle();
        assert!(window.log_visible.get(), "a repetition of the key");
        press(VK_RETURN);
        assert!(!window.log_visible.get());
        // With the keyboard on no button it does nothing.
        sys::set_focus(window.hwnd.get());
        press(VK_RETURN);
        assert!(!window.log_visible.get());

        // Tab goes through the buttons that can be pressed, in their order.
        sys::set_focus(window.child(BUTTONS[0]));
        let mut order = vec![BUTTONS[0]];
        loop {
            press(VK_TAB);
            let id = sys::control_id(sys::focus());
            if id == BUTTONS[0] {
                break;
            }
            order.push(id);
            assert!(order.len() < 20);
        }
        assert_eq!(
            order,
            [
                ids::SOURCE_MENU,
                ids::CHANGE_FOLDER,
                ids::BT_TOGGLE,
                ids::INSTALL,
                ids::EXPAND,
                ids::APPS,
                ids::SUPPORT
            ]
        );

        press_ctrl(b'L');
        assert!(window.log_visible.get());
        press_ctrl(b'P');
        assert!(window.apps.is_open());
        pc.calls();
        press(VK_F5);
        until("read", || !window.refreshing.get());
        assert_eq!(pc.calls().len(), 1);
        close(window);
    });
}

#[test]
fn the_keyboard_never_stays_on_something_hidden() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (_pc, window) = open_installed(&installed);
        // The log closes under it: to its expander.
        window.set_log_visible(true);
        sys::set_focus(window.log.hwnd());
        window.set_log_visible(false);
        assert!(sys::has_focus(window.child(ids::EXPAND)));
        // The panel closes: to its button.
        window.on_command(ids::APPS);
        sys::set_focus(window.apps.hwnd());
        window.on_command(ids::APPS);
        assert!(sys::has_focus(window.child(ids::APPS)));
        // A button goes: to the window.
        let register = window.child(ids::REGISTER);
        assert!(sys::is_visible(register));
        sys::set_focus(register);
        window.model.borrow_mut().manifest = Some(manifest(RELEASE, "Plain"));
        window.lay_out();
        assert!(!sys::is_visible(register) && sys::has_focus(window.hwnd.get()));
        // A button is disabled: to the next one.
        sys::set_focus(window.child(ids::INSTALL));
        window.on_command(ids::STOP_WSA);
        assert!(!enabled(&window, ids::INSTALL) && !sys::has_focus(window.child(ids::INSTALL)));
        assert!(sys::is_child(window.hwnd.get(), sys::focus()));
        until("stopped", || !window.busy());
        close(window);
    });
}

// ---------------------------------------------------------------------------------------------
// Size and place
// ---------------------------------------------------------------------------------------------

#[test]
fn the_window_grows_and_goes_back() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (pc, window) = open_installed(&installed);
        let hwnd = window.hwnd.get();
        let before = sys::window_rect(hwnd);

        // The apps panel.
        window.on_command(ids::APPS);
        let with = sys::window_rect(hwnd);
        assert!(with.width() > before.width(), "{before:?} {with:?}");
        assert!(sys::is_visible(window.apps.hwnd()));
        // Closing now saves the place without it.
        window.save_placement();
        let saved = pc.settings().read("WindowRect", "");
        let expected = format!("{} {} {} {} ", before.left, before.top, before.width(), before.height());
        assert!(saved.starts_with(&expected), "{saved} / {expected}");
        window.on_command(ids::APPS);
        assert_eq!(sys::window_rect(hwnd), before);

        // The log.
        window.on_command(ids::VIEW_LOG);
        let taller = sys::window_rect(hwnd);
        assert!(taller.height() > before.height() && sys::is_visible(window.log.hwnd()));
        assert_eq!(pc.settings().read_dword("LogVisible", 0), 1);
        window.on_command(ids::VIEW_LOG);
        assert_eq!(sys::window_rect(hwnd).height(), before.height());

        // Opened again it is where it was.
        window.save_placement();
        close(window);
        let window = open(&pc);
        assert_eq!(sys::window_rect(window.hwnd.get()), before);
        close(window);
    });
}

#[test]
fn it_is_never_smaller_than_what_it_shows() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        let window = open(&pc);
        let hwnd = window.hwnd.get();
        let now = sys::window_rect(hwnd);
        sys::place(
            hwnd,
            wsa_gui::geom::RectI::new(now.left, now.top, now.left + 100, now.top + 100),
        );
        let least = sys::window_rect(hwnd);
        let client = sys::client_rect(hwnd);
        let fits = |window: &MainWindow| {
            let client = sys::client_rect(window.hwnd.get());
            let least = crate::layout::smallest(&window.fonts.get(), &window.content());
            client.width() >= least.0 && client.height() >= least.1
        };
        assert!(least.width() > 500 && fits(&window), "{client:?}");
        // A newer app brings a third button to the menu bar's line; German needs more room.
        window.model.borrow_mut().app_update = "9.9.9".into();
        window.fit_content();
        assert!(fits(&window));
        use_german();
        window.apply_language();
        assert_eq!(sys::window_text(window.child(ids::INSTALL)), text::get(IDS_BTN_INSTALL));
        assert_ne!(sys::window_text(window.child(ids::CHANGE_FOLDER)), "Change");
        assert_eq!(text::current(), "de");
        assert!(fits(&window));
        close(window);
    });
}

#[test]
fn a_second_start_finds_the_window() {
    on_hidden_desktop(|| {
        assert!(!bring_forward(CLASS));
        let pc = Fake::new(bare_pc());
        let window = open(&pc);
        assert!(bring_forward(CLASS));
        crate::sys::show_window(window.hwnd.get(), windows::Win32::UI::WindowsAndMessaging::SW_MINIMIZE);
        assert!(sys::is_minimized(window.hwnd.get()));
        assert!(bring_forward(CLASS) && !sys::is_minimized(window.hwnd.get()));
        close(window);
    });
}

// ---------------------------------------------------------------------------------------------
// The log, the host, screen readers
// ---------------------------------------------------------------------------------------------

#[test]
fn unread_lines_and_the_host() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        pc.change(|pc| pc.blocked = true);
        let window = open(&pc);
        assert!(window.unread.get() > 2);
        assert_eq!(window.unread.get(), window.log.count());
        let blocked = text::get(IDS_LOG_MIC_BLOCKED);
        assert_eq!(window.log.text().matches(&blocked).count(), 1);
        window.update_host_state(); // still blocked: not again
        assert_eq!(window.log.text().matches(&blocked).count(), 1);
        window.on_command(ids::CLEAR_LOG);
        assert_eq!((window.unread.get(), window.log.count()), (0, 0));

        // Bluetooth, switched on here and served by the host.
        pc.calls();
        window.on_command(ids::BT_TOGGLE);
        assert!(window.model.borrow().bluetooth.running);
        assert_eq!(pc.calls(), ["host reload"]);
        assert!(!window.can(ids::BT_START) && window.can(ids::BT_STOP));
        pc.change(|pc| pc.bluetooth_connected = true);
        sys::post(window.hwnd.get(), WM_HOST_CHANGED, 0, 0);
        until("connected", || window.model.borrow().bluetooth.connected);
        pc.change(|pc| pc.host_running = false); // it ended
        window.update_host_state();
        assert!(!window.model.borrow().bluetooth.running);
        close(window);
    });
}

/// A menu as it opens: what is possible, what is checked, the folders shared.
#[test]
fn menus_are_updated_as_they_open() {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMenuItemCount, GetMenuState, HMENU, MF_BYCOMMAND, MF_CHECKED, MF_GRAYED,
    };
    // SAFETY: plain queries of menus the window holds.
    let state = |menu: HMENU, id: u32| unsafe { GetMenuState(menu, id, MF_BYCOMMAND) };
    on_hidden_desktop(move || {
        let installed = Installed::new(RELEASE);
        let (pc, window) = open_installed(&installed);
        let menus = window.menus.get();
        pc.settings().write("Source", "mirror").unwrap();
        window.on_menu_opens(menus.source);
        assert_ne!(state(menus.source, ids::SOURCE_MIRROR) & MF_CHECKED.0, 0);
        assert_eq!(state(menus.source, ids::SOURCE_GITHUB) & MF_CHECKED.0, 0);
        assert_eq!(state(menus.source, ids::SOURCE_GITHUB) & MF_GRAYED.0, 0);
        window.job.set(Job::Cancelable);
        window.on_menu_opens(menus.source);
        assert_ne!(state(menus.source, ids::SOURCE_GITHUB) & MF_GRAYED.0, 0);
        window.job.set(Job::None);

        let folders = [r"C:\One", r"D:\Two"];
        let setting = wsa_bridges::folders::WINDOWS_FOLDERS_SETTING;
        pc.settings().write_list(setting, &folders).unwrap();
        window.on_menu_opens(menus.folders);
        window.on_menu_opens(menus.folders); // filled again, not twice
        // SAFETY: as above.
        assert_eq!(unsafe { GetMenuItemCount(Some(menus.folders)) }, 4);
        assert_ne!(state(menus.folders, ids::WINDOWS_FOLDER_FIRST) & MF_CHECKED.0, 0);
        window.on_command(ids::WINDOWS_FOLDER_FIRST); // a click removes it
        assert_eq!(pc.settings().read_list(setting), [r"D:\Two"]);
        window.on_menu_opens(menus.app);
        assert_ne!(state(menus.app, ids::APP_STORE) & MF_GRAYED.0, 0);
        close(window);
    });
}

#[test]
fn a_panel_command_reports_to_the_window() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        let window = open(&pc);
        assert!(window.can(ids::APP_LAUNCH) && !window.can(ids::APP_STORE));
        window.on_command(ids::APP_LAUNCH);
        assert_eq!(status(&window), (Level::Success, "the app did it".to_owned()));
        window.on_command(ids::APP_STORE);
        assert_eq!(window.log.text().matches("the app did it").count(), 1);
        close(window);
    });
}

fn elements(window: &MainWindow) -> Vec<Element> {
    let mut all = Vec::new();
    window.access_elements(&mut all);
    all
}

#[test]
fn what_screen_readers_find() {
    on_hidden_desktop(|| {
        let installed = Installed::new(RELEASE);
        let (_pc, window) = open_installed(&installed);
        window.on_command(ids::APPS);
        window.set_log_visible(true);
        let all = elements(&window);
        let ids: HashSet<i32> = all.iter().map(|e| e.id).collect();
        assert_eq!(ids.len(), all.len(), "ids are unique");
        let client = sys::client_rect(window.hwnd.get());
        for (i, e) in all.iter().enumerate() {
            assert!(
                e.parent == 0 || all[..i].iter().any(|p| p.id == e.parent),
                "{e:?} before its parent"
            );
            assert!(e.role == Role::Window || !e.name.is_empty(), "{e:?}");
            assert!(e.bounds.inside(&client) || e.offscreen, "{e:?} outside {client:?}");
        }
        let find = |id: i32| all.iter().find(|e| e.id == id);
        // Every visible button has its place; a hidden one has none.
        for id in BUTTONS {
            let child = window.child(id);
            let element = find(CHILD + id.cast_signed());
            assert_eq!(element.is_some(), sys::is_visible(child), "{id}");
            assert!(element.is_none_or(|e| e.hwnd == child));
        }
        // The menus, the rows and the components by name.
        let names = |role| all.iter().filter(move |e| e.role == role).map(|e| e.name.as_str());
        let menus: Vec<&str> = names(Role::MenuItem).collect();
        assert_eq!(menus, ["File", "Source", "Bluetooth", "Android", "View", "Help"]);
        assert!(names(Role::Text).any(|n| n == "Virtual Machine Platform: enabled"));
        assert!(names(Role::ListItem).any(|n| n.starts_with("Linux kernel, ") && n.ends_with(", installed")));
        assert_eq!(names(Role::ListItem).count(), 9);
        assert_eq!(names(Role::ProgressBar).count(), 1);
        let file = all.iter().find(|e| e.role == Role::MenuItem).unwrap();
        assert_eq!((file.access_key.as_str(), file.expanded), ("Alt+F", Some(false)));
        close(window);
    });
}

/// What is said of a job: each phase, then every tenth.
#[test]
fn progress_is_spoken_in_tenths() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        let window = open(&pc);
        let at = |permille| {
            window.announce_progress(&wsa_core::progress::Progress {
                phase: "Downloading".into(),
                permille,
                ..Default::default()
            });
            let spoken = window.spoken.borrow();
            (spoken.tenth, spoken.percent)
        };
        assert_eq!(at(-1), (-1, -1));
        assert_eq!(at(5), (0, 0));
        assert_eq!(at(95), (0, 9));
        assert_eq!(at(400), (4, 40));
        close(window);
    });
}

#[test]
fn a_closed_window_takes_no_results() {
    on_hidden_desktop(|| {
        let pc = Fake::new(bare_pc());
        pc.change(|pc| pc.install_waits = true);
        let window = open(&pc);
        window.on_command(ids::INSTALL);
        let out = window.inbox.outbox();
        sys::destroy(window.hwnd.get());
        let done = Done::Removal {
            result: Ok(RemovalOutcome {
                restart_needed: false,
                leftovers: Vec::new(),
            }),
            everything: false,
        };
        assert!(!out.post(Event::Done { done, canceled: false }));
        assert_eq!(out.ask(|reply| Event::Confirm("?".into(), reply)), None);
        close(window); // waits for the worker, which is told to stop
    });
}

/// A test that fails leaves its window behind, but nothing in the registry.
#[test]
fn a_panic_leaves_no_settings() {
    let pc = std::sync::Mutex::new(None);
    let pc = Arc::new(pc);
    let made = pc.clone();
    let failed = std::panic::catch_unwind(move || {
        on_hidden_desktop(move || {
            let fake = Fake::new(bare_pc());
            *made.lock().unwrap() = Some(fake.settings().clone());
            let _window = open(&fake);
            panic!("on purpose");
        });
    });
    assert!(failed.is_err());
    let settings = pc.lock().unwrap().take().unwrap();
    assert!(!settings.exists("InstallFolder"), "{}", settings.path());
}
