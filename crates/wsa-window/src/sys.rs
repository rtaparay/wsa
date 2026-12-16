// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Windows calls only the main window makes: its place on the screen (`RestorePlacement`,
//! `FitApps`, `SavePlacement` of `legacy/src/gui/MainWindowLayout.cpp`), the taskbar button's progress,
//! the watch for Android's windows (`WatchLaunch`), the window of an instance that runs already. The
//! only module of this crate with `unsafe`.
#![allow(unsafe_code)]

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::OnceLock;
use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, RECT};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetStartupInfoW, STARTF_USESHOWWINDOW, STARTUPINFOW};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Shell::{
    ITaskbarList3, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW, TBPF_ERROR, TBPF_INDETERMINATE,
    TBPF_NOPROGRESS, TBPF_NORMAL, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, ChangeWindowMessageFilterEx, EVENT_OBJECT_SHOW, EnumWindows, FLASHW_TIMERNOFG, FLASHW_TRAY,
    FLASHWINFO, FindWindowW, FlashWindowEx, GetLastActivePopup, GetWindowPlacement, IsIconic, IsWindowVisible,
    IsZoomed, MB_ICONERROR, MB_OK, MSGFLT_ALLOW, MessageBoxW, OBJID_WINDOW, SHOW_WINDOW_CMD, SW_MINIMIZE, SW_RESTORE,
    SW_SHOW, SW_SHOWMINIMIZED, SW_SHOWNORMAL, SetForegroundWindow, SetWindowPlacement, ShowWindow, WINDOWPLACEMENT,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};
use windows::core::{BOOL, HSTRING, PCWSTR, s, w};
use wsa_gui::geom::RectI;

/// `C:\Windows\System32`, from Windows itself: the environment's `SystemRoot` is the user's to change,
/// and this process is elevated.
pub fn system_directory() -> PathBuf {
    let mut path = [0u16; 260];
    // SAFETY: the buffer holds the units given.
    let n = unsafe { GetSystemDirectoryW(Some(&mut path)) } as usize;
    PathBuf::from(String::from_utf16_lossy(path.get(..n).unwrap_or_default()))
}

/// A window of class `class` that is open already comes to the front (also when it is hidden or
/// minimized, and with its dialog if it shows one); false: there is none.
pub fn bring_forward(class: &str) -> bool {
    // SAFETY: the name lives across the call; the others take any window handle.
    unsafe {
        let Ok(existing) = FindWindowW(&HSTRING::from(class), None) else {
            return false;
        };
        if IsIconic(existing).as_bool() {
            let _ = ShowWindow(existing, SW_RESTORE);
        } else if !IsWindowVisible(existing).as_bool() {
            let _ = ShowWindow(existing, SW_SHOW);
        }
        // Its question waits for an answer: the window behind it is disabled.
        let _ = SetForegroundWindow(GetLastActivePopup(existing));
        true
    }
}

/// How the process was asked to show its window (`nCmdShow` of `wWinMain`), never minimized.
pub fn startup_show() -> SHOW_WINDOW_CMD {
    let mut info = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` receives the structure.
    unsafe { GetStartupInfoW(&raw mut info) };
    let asked = SHOW_WINDOW_CMD(i32::from(info.wShowWindow));
    let given = info.dwFlags.0 & STARTF_USESHOWWINDOW.0 != 0;
    if !given || matches!(asked, SW_SHOWMINIMIZED | SW_MINIMIZE) {
        SW_SHOWNORMAL
    } else {
        asked
    }
}

/// `ShowWindow` (sends).
pub fn show_window(hwnd: HWND, how: SHOW_WINDOW_CMD) {
    // SAFETY: a stale handle only makes the call fail.
    let _ = unsafe { ShowWindow(hwnd, how) };
}

/// Maximized.
pub fn is_maximized(hwnd: HWND) -> bool {
    // SAFETY: a plain query; a stale handle gives false.
    unsafe { IsZoomed(hwnd) }.as_bool()
}

/// Snapped to a side or a corner of the screen (Windows 10 2004 and later): its size is Windows'.
pub fn is_arranged(hwnd: HWND) -> bool {
    type Function = unsafe extern "system" fn(HWND) -> BOOL;
    static FUNCTION: OnceLock<Option<Function>> = OnceLock::new();
    // Looked up, not imported: the program would not start on a Windows without it.
    let function = FUNCTION.get_or_init(|| {
        // SAFETY: user32.dll is loaded for the whole process; `IsWindowArranged` is documented as
        // `BOOL IsWindowArranged(HWND)`.
        unsafe {
            let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
            let address = GetProcAddress(user32, s!("IsWindowArranged"))?;
            Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, Function>(
                address,
            ))
        }
    });
    // SAFETY: a plain query; a stale handle gives false.
    function.is_some_and(|f| unsafe { f(hwnd) }.as_bool())
}

fn placement(hwnd: HWND) -> Option<WINDOWPLACEMENT> {
    let mut place = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: `place` has its size set and receives the placement.
    unsafe { GetWindowPlacement(hwnd, &raw mut place) }.ok()?;
    Some(place)
}

/// The place a window has when it is neither maximized nor minimized, in work-area coordinates (not
/// the screen's: they differ while the taskbar is at the top or the left).
pub fn normal_place(hwnd: HWND) -> Option<RectI> {
    let r = placement(hwnd)?.rcNormalPosition;
    Some(RectI::new(r.left, r.top, r.right, r.bottom))
}

/// Changes that place; how the window shows now stays as it is (sends).
pub fn set_normal_place(hwnd: HWND, r: RectI) {
    let Some(mut place) = placement(hwnd) else { return };
    place.rcNormalPosition = RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    // SAFETY: the structure Windows filled, with another rectangle.
    let _ = unsafe { SetWindowPlacement(hwnd, &raw const place) };
}

/// Lets a message of a program that is not elevated through to this elevated window.
pub fn allow_message(hwnd: HWND, message: u32) {
    // SAFETY: plain values.
    let _ = unsafe { ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, None) };
}

/// The taskbar button flashes until the window comes to the front.
pub fn flash(hwnd: HWND) {
    let info = FLASHWINFO {
        cbSize: size_of::<FLASHWINFO>() as u32,
        hwnd,
        dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
        uCount: 0,
        dwTimeout: 0,
    };
    // SAFETY: `info` has its size set and lives across the call.
    let _ = unsafe { FlashWindowEx(&raw const info) };
}

/// A message box for an error before there is a window.
pub fn error_box(title: &str, text: &str) {
    // SAFETY: the strings live across the call; no owner.
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from(title), MB_OK | MB_ICONERROR) };
}

/// `ShellExecuteExW("runas")` of this program without arguments: the error's code when it did not start.
pub fn run_self_as_administrator() -> Result<(), u32> {
    let program = HSTRING::from(wsa_win::system::module_path().as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(program.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: the structure has its size set; its strings live across the call, which does not return
    // before they are used (SEE_MASK_NOASYNC).
    unsafe {
        if ShellExecuteExW(&raw mut info).is_ok() {
            Ok(())
        } else {
            Err(GetLastError().0)
        }
    }
}

/// A top-level window for which `which` (it gets the handle's value) is true.
pub fn any_window(which: fn(isize) -> bool) -> bool {
    struct Search {
        which: fn(isize) -> bool,
        found: bool,
    }
    unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: the Search of the EnumWindows call below, which lives until that returns.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        search.found = (search.which)(window.0 as isize);
        BOOL::from(!search.found)
    }
    let mut search = Search { which, found: false };
    // SAFETY: the callback gets `search`, alive and not used otherwise during the call. Stopping at a
    // window found makes the call "fail".
    let _ = unsafe { EnumWindows(Some(look), LPARAM(&raw mut search as isize)) };
    search.found
}

// ---------------------------------------------------------------------------------------------
// Android's windows
// ---------------------------------------------------------------------------------------------

thread_local! {
    /// The window that watches (the hook's callbacks come on its thread) and the message it gets.
    static WATCHER: Cell<(HWND, u32)> = const { Cell::new((HWND(std::ptr::null_mut()), 0)) };
}

/// Posts a message to a window each time another program shows an Android app's window, until dropped.
#[derive(Debug)]
pub struct AndroidWatch(HWINEVENTHOOK);

unsafe extern "system" fn shown(_: HWINEVENTHOOK, _: u32, window: HWND, object: i32, child: i32, _: u32, _: u32) {
    let (watcher, message) = WATCHER.get();
    let itself = object == OBJID_WINDOW.0 && child == CHILDID_SELF as i32;
    if itself && !watcher.is_invalid() && wsa_host::last_window::android_window(window.0 as isize) {
        wsa_gui::sys::post(watcher, message, 0, 0);
    }
}

impl AndroidWatch {
    /// One at a time on a thread; the thread runs a message loop. `None` when Windows refuses the hook.
    pub fn start(watcher: HWND, message: u32) -> Option<Self> {
        let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
        // SAFETY: an out-of-context hook: no module; the callback is a function of this one.
        let hook = unsafe { SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(shown), 0, 0, flags) };
        if hook.is_invalid() {
            return None;
        }
        WATCHER.set((watcher, message));
        Some(Self(hook))
    }
}

impl Drop for AndroidWatch {
    fn drop(&mut self) {
        WATCHER.set((HWND::default(), 0));
        // SAFETY: the hook of `start`, removed once, on its thread.
        let _ = unsafe { UnhookWinEvent(self.0) };
    }
}

// ---------------------------------------------------------------------------------------------
// The taskbar button
// ---------------------------------------------------------------------------------------------

/// What the taskbar button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Taskbar {
    #[default]
    Nothing,
    /// A job runs, how far it is is not known.
    Busy,
    /// Permille of the job.
    Progress(i32),
    /// The last job failed.
    Failed,
}

/// The shell's taskbar, once it has made the window's button ("TaskbarButtonCreated").
#[derive(Debug)]
pub struct TaskbarButton(ITaskbarList3);

impl TaskbarButton {
    /// `None` without COM on this thread or without Explorer.
    pub fn new() -> Option<Self> {
        // SAFETY: no outer object; a live interface.
        unsafe {
            let list: ITaskbarList3 = CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok()?;
            list.HrInit().ok()?;
            Some(Self(list))
        }
    }

    pub fn show(&self, hwnd: HWND, what: Taskbar) {
        let (state, value) = match what {
            Taskbar::Nothing => (TBPF_NOPROGRESS, None),
            Taskbar::Busy => (TBPF_INDETERMINATE, None),
            Taskbar::Progress(permille) => (TBPF_NORMAL, Some(permille.clamp(0, 1000))),
            Taskbar::Failed => (TBPF_ERROR, Some(1000)),
        };
        // SAFETY: a live interface; plain values.
        unsafe {
            let _ = self.0.SetProgressState(hwnd, state);
            if let Some(value) = value {
                let _ = self.0.SetProgressValue(hwnd, u64::from(value.unsigned_abs()), 1000);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_queries() {
        assert!(system_directory().join("shutdown.exe").is_file());
        assert!(!bring_forward("WSARust.Test.NoSuchWindow"));
        assert!(any_window(|_| true));
        assert!(!any_window(|_| false));
        let none = HWND::default();
        assert!(!is_maximized(none) && !is_arranged(none) && normal_place(none).is_none());
        assert!(!matches!(startup_show(), SW_SHOWMINIMIZED | SW_MINIMIZE));
    }
}
