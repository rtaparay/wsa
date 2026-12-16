// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Follows the foreground window (`RunGameWindowWatch` and the Win32 half of
//! `legacy/src/keymap/GameWindow.cpp`), and tells WsaClient's windows from others (`AndroidWindow`,
//! `OfWsaClient` of `legacy/src/host/LastWindow.cpp`).
//!
//! Fixed against the C++ (and there too), K16: a refresh that could not be posted (the thread's queue
//! was full) counted as posted, and no later change of the window was seen.
#![allow(unsafe_code)]

use crate::game_window::{Caption, GameWindow, Measure, Next, Shape, package_like};
use crate::geometry::Rect;
use crate::sys::{PhysicalPixels, tick_count};
use std::cell::{Cell, RefCell};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HWND, LRESULT, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentThreadId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CHILDID_SELF, DispatchMessageW, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND,
    EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GA_PARENT, GetAncestor, GetClassNameW, GetClientRect,
    GetDesktopWindow, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, HTCLIENT, IsIconic, IsWindowVisible,
    MSG, OBJID_WINDOW, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SendMessageCallbackW, WINEVENT_OUTOFCONTEXT,
    WM_APP, WM_NCHITTEST, WM_QUIT, WM_USER,
};
use wsa_core::hooks::log;
use wsa_hyperv::StopToken;
use wsa_win::wide::from_wide;

/// WsaClient took this long to tell its caption: it is logged.
const SLOW_MS: u64 = 250;

fn process_of(window: HWND) -> u32 {
    let mut process = 0;
    // SAFETY: a window handle that may be stale (the process stays 0); `process` receives the id.
    unsafe { GetWindowThreadProcessId(window, &raw mut process) };
    process
}

/// A window of WsaClient's process, shown or not (`OfWsaClient`). `window` is an `HWND`.
#[must_use]
pub fn of_wsa_client(window: isize) -> bool {
    let mut image = [0u16; 1040];
    let mut length = image.len() as u32;
    // SAFETY: the process handle is checked and closed once; `image` has room for `length` units.
    let known = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_of(window as HWND));
        if process.is_null() {
            return false;
        }
        let known = QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &raw mut length) != 0;
        CloseHandle(process);
        known
    };
    let path = from_wide(&image[..if known { (length as usize).min(image.len()) } else { 0 }]);
    path.rsplit('\\')
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("WsaClient.exe"))
}

fn class_of(window: HWND) -> String {
    let mut name = [0u16; 256];
    // SAFETY: `name` has room for the units given.
    let length = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
    from_wide(&name[..usize::try_from(length).unwrap_or(0).min(name.len())])
}

/// A visible top-level window WsaClient shows for an Android app (`AndroidWindow`). `window` is an
/// `HWND`.
#[must_use]
pub fn android_window(window: isize) -> bool {
    let handle = window as HWND;
    // SAFETY: window handles that may be stale: the calls then fail.
    let top_level =
        unsafe { window != 0 && IsWindowVisible(handle) != 0 && GetAncestor(handle, GA_PARENT) == GetDesktopWindow() };
    top_level && package_like(&class_of(handle)) && of_wsa_client(window)
}

fn rect(r: &RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

/// The window's client area on the screen.
fn client_area(window: HWND) -> Option<Rect> {
    let (mut client, mut origin) = (RECT::default(), POINT::default());
    // SAFETY: a window handle that may be stale (the calls fail); both structures are written.
    let found = unsafe { GetClientRect(window, &raw mut client) != 0 && ClientToScreen(window, &raw mut origin) != 0 };
    found.then(|| rect(&client).offset(origin.x, origin.y))
}

/// `window` as a game window, if it is an Android app's window that is not minimized; its content is
/// the whole client area, the caption is the watch's to take away (`Describe`).
fn describe(window: HWND) -> Option<GameWindow> {
    // SAFETY: a window handle that may be stale.
    if window.is_null() || unsafe { IsIconic(window) } != 0 || !android_window(window as isize) {
        return None;
    }
    let client = client_area(window).filter(|r| !r.is_empty())?;
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: a window handle that may be stale; `monitor` has its size set and is written.
    let (dpi, found) = unsafe {
        let on = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        (GetDpiForWindow(window), GetMonitorInfoW(on, &raw mut monitor) != 0)
    };
    found.then(|| GameWindow {
        window: window as isize,
        package: class_of(window),
        content: client,
        client,
        monitor: rect(&monitor.rcMonitor),
        dpi,
    })
}

thread_local! {
    /// A refresh is posted.
    static PENDING: Cell<bool> = const { Cell::new(false) };
    /// The foreground window, a game or not, as the last refresh saw it.
    static FRONT: Cell<isize> = const { Cell::new(0) };
    static CAPTION: RefCell<Captions> = const { RefCell::new(Captions::new()) };
}

/// The last caption measured and the measurement on its way.
struct Captions {
    last: Option<Caption>,
    measure: Option<Measure>,
    last_id: usize,
}

impl Captions {
    const fn new() -> Self {
        Self {
            last: None,
            measure: None,
            last_id: 0,
        }
    }
}

fn queue_refresh() {
    // A drag brings a burst of notices: one refresh after everything queued so far.
    if !PENDING.get() {
        // SAFETY: a message without pointers to this thread's own queue.
        let posted = unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_APP, 0, 0) } != 0;
        PENDING.set(posted); // K16: not posted, the next notice tries again
    }
}

/// Asks the window whether `row` of its client area is client; false when it is gone or resized (the
/// refresh that follows the change measures anew) (`Ask`).
fn ask(measure: &Measure, row: i32) -> bool {
    let window = measure.of.window as HWND;
    let Some(client) = client_area(window) else {
        return false;
    };
    if client.width() != measure.of.width || client.height() != measure.of.height {
        return false;
    }
    let (x, y) = (client.left + client.width() / 2, client.top + row); // clear of the caption buttons
    let place = ((y & 0xFFFF) << 16 | (x & 0xFFFF)) as isize;
    // SAFETY: a message without pointers; `on_hit` is a callback for the life of the process and takes
    // the measurement's number, not a pointer.
    unsafe { SendMessageCallbackW(window, WM_NCHITTEST, 0, place, Some(on_hit), measure.id) != 0 }
}

/// WsaClient's answer to [`ask`], through this thread's messages.
///
/// # Safety
/// Windows calls it, for the messages [`ask`] sends.
unsafe extern "system" fn on_hit(_: HWND, _: u32, id: usize, hit: LRESULT) {
    CAPTION.with(|captions| {
        let Ok(mut captions) = captions.try_borrow_mut() else {
            return;
        };
        let Some(mut measure) = captions.measure.take_if(|m| m.id == id) else {
            return; // an older measurement's
        };
        match measure.answer(hit == HTCLIENT as LRESULT) {
            Next::Ask(row) => captions.measure = ask(&measure, row).then_some(measure),
            Next::Done(rows) => {
                captions.last = Some(Caption { of: measure.of, rows });
                let took = tick_count().saturating_sub(measure.started);
                if took >= SLOW_MS {
                    log(&format!(
                        "keymapper: WsaClient's window took {took} ms to tell its caption ({rows} rows)"
                    ));
                }
                queue_refresh();
            }
        }
    });
}

impl Captions {
    /// Takes the caption away from `game`'s content, measuring it when it is not known.
    fn apply(&mut self, game: &mut GameWindow) {
        if self.last.is_some_and(|caption| caption.take_from(game)) {
            return;
        }
        let (shape, now) = (Shape::of(game), tick_count());
        if let Some(running) = &self.measure {
            if running.of == shape {
                return; // asked already, the answer is on its way
            }
            let waited = now.saturating_sub(running.started);
            if waited >= SLOW_MS {
                log(&format!(
                    "keymapper: WsaClient's window did not tell its caption in {waited} ms, asking again"
                ));
            }
        }
        self.last_id = self.last_id.wrapping_add(1);
        let measure = Measure::new(shape, self.last_id, now);
        self.measure = ask(&measure, 0).then_some(measure);
    }
}

/// A WinEvent notice, through this thread's messages.
///
/// # Safety
/// Windows calls it, for the hooks of [`watch_game_window`].
unsafe extern "system" fn on_win_event(
    _: HWINEVENTHOOK,
    event: u32,
    window: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    // Of the foreground window only: its moves, and its showing. WsaClient can make an app's new window
    // the foreground one before it shows it, and that window, still hidden, was no game until something
    // else came to the front (#177).
    let of_window = matches!(event, EVENT_OBJECT_LOCATIONCHANGE | EVENT_OBJECT_SHOW);
    let front = object == OBJID_WINDOW && child == CHILDID_SELF as i32 && window as isize == FRONT.get();
    if !of_window || front {
        queue_refresh();
    }
}

/// A WinEvent hook on this thread, removed on drop.
struct EventHook(HWINEVENTHOOK);

impl EventHook {
    fn new(first: u32, last: u32, process: u32) -> Option<Self> {
        // SAFETY: a callback for the life of the process, called through this thread's messages (out of
        // context, so no module).
        let hook = unsafe {
            SetWinEventHook(
                first,
                last,
                std::ptr::null_mut(),
                Some(on_win_event),
                process,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        (!hook.is_null()).then_some(Self(hook))
    }
}

impl Drop for EventHook {
    fn drop(&mut self) {
        // SAFETY: a hook owned here, removed once on the thread that set it (raw handles are not Send).
        unsafe { UnhookWinEvent(self.0) };
    }
}

/// Moves and showing in WsaClient's process while one of its windows is in front, a game window or one
/// that is about to be (hidden yet, or without its size) (`FollowFront`).
#[derive(Default)]
struct Follow {
    process: u32,
    hooks: Vec<EventHook>,
}

impl Follow {
    fn front(&mut self, window: HWND) {
        let process = if !window.is_null() && of_wsa_client(window as isize) {
            process_of(window)
        } else {
            0
        };
        if process == self.process {
            return;
        }
        self.process = process;
        self.hooks.clear();
        if process != 0 {
            self.hooks = [EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW]
                .into_iter()
                .filter_map(|event| EventHook::new(event, event, process))
                .collect();
        }
    }
}

/// Follows the foreground window on the calling thread until `stop` (WinEvent notifications, no
/// polling): `changed` runs on that thread first with the window in the foreground now, then each time
/// another one comes to the foreground, the foreground window is shown (WsaClient can bring an app's new
/// window to the front before it shows it), or the game window is moved, resized, minimized or restored
/// (`None`: no Android app in the foreground). The caption is asked without waiting for WsaClient: a
/// window that has not told it yet is the game already, with the caption it had before it was resized (or
/// none), and `changed` runs again once the answer comes (`RunGameWindowWatch`).
pub fn watch_game_window(stop: &StopToken, mut changed: impl FnMut(Option<&GameWindow>)) {
    let mut message = MSG::default();
    // SAFETY: `message` is written; makes this thread's queue before anyone posts to it.
    let thread = unsafe {
        PeekMessageW(&raw mut message, std::ptr::null_mut(), WM_USER, WM_USER, PM_NOREMOVE);
        GetCurrentThreadId()
    };
    let _quit = stop.on_stop(move || {
        // SAFETY: a message without pointers; the registration ends before this thread does.
        unsafe { PostThreadMessageW(thread, WM_QUIT, 0, 0) };
    });
    let _pixels = PhysicalPixels::new();
    PENDING.set(false);
    CAPTION.set(Captions::new());
    let foreground = EventHook::new(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, 0);
    let minimize = EventHook::new(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, 0);
    if foreground.is_none() || minimize.is_none() {
        // SAFETY: reads the calling thread's last error.
        let error = unsafe { GetLastError() };
        log(&format!(
            "keymapper: cannot follow the foreground window (error {error})"
        ));
        return;
    }
    let mut follow = Follow::default();
    let mut current: Option<GameWindow> = None;
    let mut first = true;
    loop {
        // SAFETY: no arguments.
        let front = unsafe { GetForegroundWindow() };
        FRONT.set(front as isize);
        let mut now = describe(front);
        if let Some(game) = &mut now {
            CAPTION.with_borrow_mut(|captions| captions.apply(game));
        }
        follow.front(front);
        if first || now != current {
            first = false;
            current = now;
            changed(current.as_ref()); // the first time also when there is no game window
        }
        // Until the next refresh is asked for.
        loop {
            // SAFETY: `message` is written with this thread's next message, then dispatched as it came.
            let refresh = unsafe {
                if GetMessageW(&raw mut message, std::ptr::null_mut(), 0, 0) <= 0 {
                    return; // the stop
                }
                let refresh = message.message == WM_APP && message.hwnd.is_null();
                if !refresh {
                    DispatchMessageW(&raw const message);
                }
                refresh
            };
            if refresh {
                PENDING.set(false);
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_hyperv::StopSource;

    #[test]
    fn no_window_is_no_game() {
        assert!(!android_window(0) && !of_wsa_client(0));
        assert!(describe(std::ptr::null_mut()).is_none());
        // SAFETY: no arguments.
        let desktop = unsafe { GetDesktopWindow() };
        assert!(describe(desktop).is_none());
        assert!(client_area(desktop).is_some());
    }

    #[test]
    #[ignore = "follows the desktop's real foreground window"]
    fn watches_until_the_stop() {
        let source = StopSource::new();
        let token = source.token();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(10));
            source.request_stop();
        });
        watch_game_window(&token, |game| eprintln!("{game:?}"));
        stopper.join().unwrap();
    }
}
