// WSA-Next © 2026 Marek Wesołowski - wesmar
//! "Stop WSA when the last Android window closes" (setting "StopWithLastWindow", off by default;
//! #28). Port of `legacy/src/host/LastWindow.{h,cpp}`.
//!
//! WSA's own "As needed" mode ends Android only after a long idle time. The host follows the
//! top-level windows WsaClient shows for Android apps (their class is the app's package name, e.g.
//! "com.android.settings"; WsaClient's start screen and helper windows have other classes) through
//! WinEvent notifications, no polling, and stops WSA once the last one is gone. Android started
//! without a window (an app installed from Windows, Google Play registration) is left running.
//!
//! Fault of the C++ fixed here: a close seen while the queued notices were handled stayed noted
//! after WSA had been stopped, so the next window event of any program stopped WSA once more, also
//! an Android started without a window meanwhile.
#![allow(unsafe_code)]

use crate::log::log;
use std::cell::RefCell;
use std::collections::HashSet;
use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DispatchMessageW, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE, EVENT_OBJECT_SHOW, EnumWindows, GA_PARENT,
    GetAncestor, GetClassNameW, GetDesktopWindow, GetMessageW, GetWindowThreadProcessId, IsWindowVisible, MSG,
    OBJID_WINDOW, PM_NOREMOVE, PM_REMOVE, PeekMessageW, PostThreadMessageW, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_APP, WM_QUIT, WM_USER,
};
use wsa_hyperv::StopToken;
use wsa_win::error::last_error;
use wsa_win::handle::owned_handle;

/// An Android app's window class: its package name, ASCII letters, digits and _ in two or more parts.
fn package_like(name: &[u16]) -> bool {
    let Some(name) = name
        .iter()
        .map(|&c| u8::try_from(c).ok().filter(u8::is_ascii))
        .collect::<Option<Vec<u8>>>()
    else {
        return false;
    };
    name.first().is_some_and(u8::is_ascii_alphabetic)
        && name.contains(&b'.')
        && name
            .split(|&c| c == b'.')
            .all(|part| !part.is_empty() && part.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_'))
}

/// A window of WsaClient's process, shown or not (`OfWsaClient`). `window` is a window handle, also
/// one of a window that is gone.
#[must_use]
pub fn of_wsa_client(window: isize) -> bool {
    use std::os::windows::io::AsRawHandle;
    let mut pid = 0u32;
    // SAFETY: any value is a valid window handle to ask about; `pid` is a valid out-parameter.
    unsafe { GetWindowThreadProcessId(window as HWND, &raw mut pid) };
    // SAFETY: the process handle, null when refused, is adopted.
    let Some(process) = (unsafe { owned_handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)) }) else {
        return false;
    };
    let mut image = [0u16; 1040];
    let mut size = image.len() as u32;
    // SAFETY: an open process handle; the buffer holds `size` units.
    if unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            image.as_mut_ptr(),
            &raw mut size,
        )
    } == 0
    {
        return false;
    }
    let path = String::from_utf16_lossy(&image[..size as usize]);
    path.rsplit('\\')
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("WsaClient.exe"))
}

/// A visible top-level window WsaClient shows for an Android app (`AndroidWindow`).
#[must_use]
pub fn android_window(window: isize) -> bool {
    let hwnd = window as HWND;
    // SAFETY: any value is a valid window handle to ask about; null is refused first.
    if window == 0 || unsafe { IsWindowVisible(hwnd) == 0 || GetAncestor(hwnd, GA_PARENT) != GetDesktopWindow() } {
        return false;
    }
    let mut name = [0u16; 256];
    // SAFETY: the buffer holds the number of units given.
    let length = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    usize::try_from(length).is_ok_and(|n| package_like(&name[..n])) && of_wsa_client(window)
}

/// The Android windows shown now.
#[derive(Debug, Default)]
struct Watch {
    windows: HashSet<isize>,
    /// The last one closed; not looked at yet.
    last_closed: bool,
}

impl Watch {
    fn shown(&mut self, window: isize) {
        self.windows.insert(window);
    }

    /// Hidden or destroyed; true when it was the last one.
    fn gone(&mut self, window: isize) -> bool {
        if self.windows.remove(&window) && self.windows.is_empty() {
            self.last_closed = true;
            return true;
        }
        false
    }
}

thread_local! {
    /// The watch of this thread: WinEvent callbacks come on it, through its messages.
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
}

fn with_watch<T>(work: impl FnOnce(&mut Watch) -> T) -> Option<T> {
    WATCH.with_borrow_mut(|watch| watch.as_mut().map(work))
}

unsafe extern "system" fn on_win_event(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if window.is_null() || object != OBJID_WINDOW || child != CHILDID_SELF as i32 {
        return;
    }
    let window = window as isize;
    if event == EVENT_OBJECT_SHOW {
        if android_window(window) {
            with_watch(|w| w.shown(window));
        }
    } else if with_watch(|w| w.gone(window)) == Some(true) {
        // This callback runs inside GetMessage, which then goes on waiting: wake the loop.
        // SAFETY: a message without pointers to this thread.
        unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_APP, 0, 0) };
    }
}

unsafe extern "system" fn collect(window: HWND, param: LPARAM) -> i32 {
    if android_window(window as isize) {
        // SAFETY: `param` is the set `android_windows_now` passes, borrowed for EnumWindows, which
        // calls this on the same thread.
        unsafe { &mut *(param as *mut HashSet<isize>) }.insert(window as isize);
    }
    1
}

fn android_windows_now() -> HashSet<isize> {
    let mut found = HashSet::new();
    // SAFETY: the callback gets `found`, which outlives the call.
    unsafe { EnumWindows(Some(collect), &raw mut found as LPARAM) };
    found
}

/// Stops WSA each time the last Android window closes, until `stop` (`RunLastWindowWatch`).
pub fn run(stop: &StopToken) {
    run_with(stop, &mut || {
        let _ = wsa_core::processes::stop(); // up to half a minute; the notices wait in the queue
    });
}

/// Handles what is queued; false once the thread is asked to end.
fn drain() -> bool {
    let mut msg = MSG::default();
    // SAFETY: `msg` is a valid message structure; a null window means this thread's messages.
    unsafe {
        while PeekMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            if msg.message == WM_QUIT {
                return false;
            }
            DispatchMessageW(&raw const msg);
        }
    }
    true
}

fn run_with(stop: &StopToken, stop_wsa: &mut dyn FnMut()) {
    let mut msg = MSG::default();
    // SAFETY: as in `drain`; this makes the thread's queue, before anyone posts to it.
    unsafe { PeekMessageW(&raw mut msg, std::ptr::null_mut(), WM_USER, WM_USER, PM_NOREMOVE) };
    // SAFETY: no arguments.
    let thread = unsafe { GetCurrentThreadId() };
    let _quit = stop.on_stop(move || {
        // SAFETY: a message without pointers; the thread is alive, as it drops this guard.
        unsafe { PostThreadMessageW(thread, WM_QUIT, 0 as WPARAM, 0) };
    });
    WATCH.set(Some(Watch::default()));
    // SAFETY: an out-of-context hook: the callback runs on this thread, in its message loop.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_OBJECT_DESTROY,
            EVENT_OBJECT_HIDE,
            std::ptr::null_mut(),
            Some(on_win_event),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };
    if hook.is_null() {
        let error = last_error();
        log!("host: cannot follow Android's windows (error {error}): WSA is not stopped with the last one");
        WATCH.set(None);
        return;
    }
    let windows = android_windows_now();
    log!(
        "host: WSA stops when the last Android window closes ({} open now)",
        windows.len()
    );
    with_watch(|w| w.windows = windows);
    // SAFETY: `msg` is a valid message structure; a null window means this thread's messages.
    while unsafe { GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        // SAFETY: the message just received.
        unsafe { DispatchMessageW(&raw const msg) };
        if with_watch(|w| w.last_closed) != Some(true) {
            continue;
        }
        // The notices come after the fact: an app that swapped one window for another may already
        // show the new one, its notice still queued. What is on screen decides.
        if !drain() {
            break;
        }
        let windows = android_windows_now();
        let none = windows.is_empty();
        with_watch(|w| {
            w.windows = windows;
            w.last_closed = false; // also one noted while the queue was handled
        });
        if none {
            log!("host: the last Android window closed - stopping WSA");
            stop_wsa();
        }
    }
    // SAFETY: the hook set above, on the thread that set it.
    unsafe { UnhookWinEvent(hook) };
    WATCH.set(None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_hyperv::StopSource;

    fn like(name: &str) -> bool {
        package_like(&name.encode_utf16().collect::<Vec<_>>())
    }

    #[test]
    fn package_names() {
        assert!(like("com.android.settings") && like("a.b_2") && like("org.x.Y1"));
        for other in [
            "",
            "Shell_TrayWnd",
            "com",
            "com.",
            ".com",
            "com..x",
            "1com.x",
            "com.x y",
            "com.\u{e9}",
            "\u{e9}.x",
            "_a.b",
            "Windows.UI.Core-1",
        ] {
            assert!(!like(other), "{other}");
        }
    }

    #[test]
    fn only_the_last_window_counts() {
        let mut watch = Watch::default();
        assert!(!watch.gone(1)); // not Android's
        watch.shown(1);
        watch.shown(2);
        watch.shown(2);
        assert!(!watch.gone(1) && !watch.last_closed);
        assert!(watch.gone(2) && watch.last_closed);
        assert!(!watch.gone(2)); // hidden, then destroyed
    }

    #[test]
    fn other_windows_are_not_androids() {
        // SAFETY: no arguments.
        let desktop = unsafe { GetDesktopWindow() } as isize;
        assert!(!android_window(0) && !android_window(desktop) && !of_wsa_client(desktop));
    }

    /// The watch runs for a moment with a fake in place of WSA's stop, then ends.
    #[test]
    fn ends_on_stop() {
        let source = StopSource::new();
        let token = source.token();
        let worker = std::thread::spawn(move || run_with(&token, &mut || {}));
        std::thread::sleep(std::time::Duration::from_millis(100));
        source.request_stop();
        worker.join().unwrap();
        let token = source.token(); // already stopped
        std::thread::spawn(move || run_with(&token, &mut || {})).join().unwrap();
    }
}
