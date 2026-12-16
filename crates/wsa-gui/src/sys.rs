// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Win32 calls on windows that every part of the GUI makes: rectangles, text, visibility, focus,
//! DPI, timers, the mouse, monitors, high contrast and the clipboard (`CopyToClipboard` and
//! `WheelStep`'s setting of `legacy/src/gui/Widgets.cpp`). Safe to call with a window that is gone:
//! the call fails and nothing happens. The unsafe blocks stay here.
//!
//! Those that deliver messages before they return are marked "sends": no `RefCell` borrow of a
//! window's state may be alive across them (see [`crate::win`]).
#![allow(unsafe_code)]

use crate::gdi::rect;
use crate::geom::{RectF, RectI};
use std::cell::Cell;
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, HMONITOR, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    MonitorFromRect, MonitorFromWindow, RDW_ALLCHILDREN, RDW_ERASE, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
    RedrawWindow, ScreenToClient, UpdateWindow,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::HOVER_DEFAULT;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetCapture, GetFocus, GetKeyState, IsWindowEnabled, ReleaseCapture, SetCapture, SetFocus, TME_HOVER,
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY,
};
use windows::Win32::UI::Shell::DragAcceptFiles;
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, DestroyWindow, GA_ROOT, GetAncestor, GetClassNameW, GetClientRect, GetCursorPos,
    GetDlgCtrlID, GetDlgItem, GetNextDlgTabItem, GetParent, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    HWND_TOP, IsChild, IsIconic, IsWindow, IsWindowVisible, KillTimer, MSGFLT_ALLOW, PostMessageW,
    RegisterWindowMessageW, SPI_GETHIGHCONTRAST, SPI_GETWHEELSCROLLLINES, SW_HIDE, SW_SHOW, SW_SHOWNA, SWP_NOACTIVATE,
    SWP_NOZORDER, SYSTEM_METRICS_INDEX, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW, SetTimer, SetWindowPos,
    SetWindowTextW, ShowWindow, SystemParametersInfoW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COPYDATA, WM_DPICHANGED,
    WM_DROPFILES,
};
use windows_core::HSTRING;
use wsa_win::wide::{from_wide, from_wide_z};

const CF_UNICODETEXT: u32 = 13;

/// High contrast is on.
#[must_use]
pub fn high_contrast() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: `contrast` is a HIGHCONTRASTW with its size set, as SPI_GETHIGHCONTRAST requires.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            size_of::<HIGHCONTRASTW>() as u32,
            Some((&raw mut contrast).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && (contrast.dwFlags & HCF_HIGHCONTRASTON).0 != 0
}

/// Windows' "lines per notch" of the mouse wheel (`WHEEL_PAGESCROLL` = u32::MAX).
#[must_use]
pub fn wheel_scroll_lines() -> u32 {
    let mut lines = 3u32;
    // SAFETY: SPI_GETWHEELSCROLLLINES writes one UINT to the pointer.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some((&raw mut lines).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    lines
}

/// A window's client rectangle (empty when it is gone).
#[must_use]
pub fn client_rect(hwnd: HWND) -> RectI {
    let mut r = RECT::default();
    // SAFETY: an invalid handle only makes the call fail; `r` stays empty.
    let _ = unsafe { GetClientRect(hwnd, &raw mut r) };
    RectI::new(r.left, r.top, r.right, r.bottom)
}

/// A window's rectangle in screen pixels.
#[must_use]
pub fn window_rect(hwnd: HWND) -> RectI {
    let mut r = RECT::default();
    // SAFETY: as in client_rect.
    let _ = unsafe { GetWindowRect(hwnd, &raw mut r) };
    RectI::new(r.left, r.top, r.right, r.bottom)
}

/// Repaints the whole window later (`InvalidateRect(hwnd, nullptr, FALSE)`).
pub fn invalidate(hwnd: HWND) {
    if !hwnd.is_invalid() {
        // SAFETY: a stale handle only makes the call fail.
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }
}

/// Repaints part of a window later.
pub fn invalidate_rect(hwnd: HWND, r: RectI) {
    if !hwnd.is_invalid() {
        let r = rect(r);
        // SAFETY: `r` lives across the call; a stale handle only makes it fail.
        let _ = unsafe { InvalidateRect(Some(hwnd), Some(&raw const r), false) };
    }
}

#[must_use]
pub fn is_window(hwnd: HWND) -> bool {
    // SAFETY: IsWindow accepts any value.
    !hwnd.is_invalid() && unsafe { IsWindow(Some(hwnd)) }.as_bool()
}

#[must_use]
pub fn is_visible(hwnd: HWND) -> bool {
    // SAFETY: as in is_window.
    !hwnd.is_invalid() && unsafe { IsWindowVisible(hwnd) }.as_bool()
}

#[must_use]
pub fn is_enabled(hwnd: HWND) -> bool {
    // SAFETY: as in is_window.
    !hwnd.is_invalid() && unsafe { IsWindowEnabled(hwnd) }.as_bool()
}

/// A window's text.
#[must_use]
pub fn window_text(hwnd: HWND) -> String {
    // SAFETY: as in is_window.
    let n = unsafe { GetWindowTextLengthW(hwnd) };
    if n <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; n as usize + 1];
    // SAFETY: `buffer` holds n + 1 units, the text and its NUL.
    let got = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    from_wide(&buffer[..got.max(0) as usize])
}

/// Sets a window's text (only when it differs: a button repaints on every change).
pub fn set_window_text(hwnd: HWND, text: &str) {
    if window_text(hwnd) == text {
        return;
    }
    let wide = HSTRING::from(text);
    // SAFETY: `wide` is NUL-terminated and lives across the call.
    let _ = unsafe { SetWindowTextW(hwnd, &wide) };
}

/// `PostMessageW` with plain values; false when the window is gone. The messages whose structure or
/// handle [`crate::win::Msg`] reads are refused.
pub fn post(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> bool {
    if hwnd.is_invalid() || matches!(message, WM_DPICHANGED | WM_DROPFILES) {
        return false; // a null window would post to the thread
    }
    // SAFETY: posting copies the values; Windows itself refuses to post its messages that carry
    // pointers; a stale handle only makes the call fail.
    unsafe { PostMessageW(Some(hwnd), message, WPARAM(wparam), LPARAM(lparam)) }.is_ok()
}

/// `SendMessageW` (sends).
///
/// # Safety
/// A pointer in `wparam` or `lparam` is what `message` expects, valid until this returns.
pub unsafe fn send(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    // SAFETY: the caller's contract.
    unsafe { SendMessageW(hwnd, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) }.0
}

/// `RegisterWindowMessageW`: a message number shared by name ("TaskbarButtonCreated").
#[must_use]
pub fn registered_message(name: &str) -> u32 {
    let name = HSTRING::from(name);
    // SAFETY: the name lives across the call.
    unsafe { RegisterWindowMessageW(&name) }
}

/// Destroys a window of this thread (sends).
pub fn destroy(hwnd: HWND) {
    if !hwnd.is_invalid() {
        // SAFETY: a stale handle, or another thread's, only makes the call fail.
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}

/// Shows or hides a child window without activating it (sends).
pub fn show(hwnd: HWND, visible: bool) {
    // SAFETY: a stale handle only makes the call fail.
    let _ = unsafe { ShowWindow(hwnd, if visible { SW_SHOWNA } else { SW_HIDE }) };
}

/// Shows a top-level window and activates it (sends).
pub fn show_active(hwnd: HWND) {
    // SAFETY: as in `show`.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
}

/// Moves and sizes a window, its place in the Z order and the activation unchanged (sends).
pub fn place(hwnd: HWND, r: RectI) {
    // SAFETY: as in `show`.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            r.left,
            r.top,
            r.width(),
            r.height(),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

/// [`place`], above its sibling windows (sends).
pub fn place_on_top(hwnd: HWND, r: RectI) {
    // SAFETY: as in `show`.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            r.left,
            r.top,
            r.width(),
            r.height(),
            SWP_NOACTIVATE,
        )
    };
}

/// Child window `id` of `parent`; an invalid handle when there is none.
#[must_use]
pub fn child(parent: HWND, id: u32) -> HWND {
    // SAFETY: as in `show`.
    unsafe { GetDlgItem(Some(parent), id as i32) }.unwrap_or_default()
}

/// A child window's id.
#[must_use]
pub fn control_id(control: HWND) -> u32 {
    // SAFETY: as in `show`.
    unsafe { GetDlgCtrlID(control) as u32 }
}

#[must_use]
pub fn parent(hwnd: HWND) -> HWND {
    // SAFETY: as in `show`.
    unsafe { GetParent(hwnd) }.unwrap_or_default()
}

/// The top-level window a window is in.
#[must_use]
pub fn root(hwnd: HWND) -> HWND {
    // SAFETY: as in `show`.
    unsafe { GetAncestor(hwnd, GA_ROOT) }
}

/// `hwnd` is inside `parent`.
#[must_use]
pub fn is_child(parent: HWND, hwnd: HWND) -> bool {
    // SAFETY: as in `show`.
    !hwnd.is_invalid() && unsafe { IsChild(parent, hwnd) }.as_bool()
}

/// A window's class name.
#[must_use]
pub fn class_name(hwnd: HWND) -> String {
    let mut name = [0u16; 257];
    // SAFETY: as in `show`.
    let n = unsafe { GetClassNameW(hwnd, &mut name) };
    from_wide(&name[..n.max(0) as usize])
}

/// Minimized.
#[must_use]
pub fn is_minimized(hwnd: HWND) -> bool {
    // SAFETY: as in `show`.
    unsafe { IsIconic(hwnd) }.as_bool()
}

/// Repaints a window and every window in it later (a new theme, another DPI).
pub fn redraw_all(hwnd: HWND) {
    // SAFETY: as in `show`.
    let _ = unsafe { RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_ALLCHILDREN) };
}

/// Repaints a window with its frame and background now (sends).
pub fn redraw_now(hwnd: HWND) {
    // SAFETY: as in `show`.
    let _ = unsafe {
        RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_UPDATENOW,
        )
    };
}

/// Paints what is invalid now (sends).
pub fn update(hwnd: HWND) {
    // SAFETY: as in `show`.
    let _ = unsafe { UpdateWindow(hwnd) };
}

/// Lets Explorer, which is not elevated, drop files on an elevated window (`WM_DROPFILES`).
pub fn accept_files(hwnd: HWND) {
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    // SAFETY: plain values.
    unsafe {
        DragAcceptFiles(hwnd, true);
        for message in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
            let _ = ChangeWindowMessageFilterEx(hwnd, message, MSGFLT_ALLOW, None);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Keyboard focus
// ---------------------------------------------------------------------------------------------

/// The window of this thread with the keyboard focus (invalid: none).
#[must_use]
pub fn focus() -> HWND {
    // SAFETY: plain query.
    unsafe { GetFocus() }
}

#[must_use]
pub fn has_focus(hwnd: HWND) -> bool {
    !hwnd.is_invalid() && focus() == hwnd
}

/// Gives a window the keyboard focus (sends).
pub fn set_focus(hwnd: HWND) {
    if !hwnd.is_invalid() {
        // SAFETY: as in `show`.
        let _ = unsafe { SetFocus(Some(hwnd)) };
    }
}

/// Enables or disables a window (sends); true when it was disabled before.
pub fn enable(hwnd: HWND, on: bool) -> bool {
    // SAFETY: as in `show`.
    unsafe { EnableWindow(hwnd, on) }.as_bool()
}

/// Enables or disables a control (sends). The focus does not stay on a disabled one, where the
/// keyboard would be dead: it moves on to the next control of `dialog` first. (The C++ sent
/// `WM_NEXTDLGCTL`, which only real dialog boxes answer.)
pub fn enable_control(dialog: HWND, control: HWND, on: bool) {
    if on == is_enabled(control) {
        return;
    }
    if !on && has_focus(control) {
        // SAFETY: both are windows of this thread; without another control the same one comes back.
        let next = unsafe { GetNextDlgTabItem(dialog, Some(control), false) };
        set_focus(next.ok().filter(|&next| next != control).unwrap_or(dialog));
    }
    enable(control, on);
}

/// The control that had the keyboard when a window was left (a dialog, another program), so it
/// gets it back: `m_focusBefore` of `MainWindow.cpp`. `WM_ACTIVATE` (left): [`FocusKeeper::leave`].
/// `WM_SETFOCUS`, before screen readers hear of it: `if keeper.restore(hwnd) { return Some(0) }`.
#[derive(Debug, Default)]
pub struct FocusKeeper(Cell<HWND>);

impl FocusKeeper {
    pub fn leave(&self, window: HWND) {
        let now = focus();
        if is_child(window, now) {
            self.0.set(now);
        }
    }

    /// Gives the focus back (sends); false when there is nothing to give it to.
    pub fn restore(&self, window: HWND) -> bool {
        let before = self.0.get();
        if !is_child(window, before) || !is_visible(before) || !is_enabled(before) {
            return false;
        }
        set_focus(before);
        true
    }
}

/// A key is down, as of the message being handled (`GetKeyState`).
#[must_use]
pub fn key_down(key: VIRTUAL_KEY) -> bool {
    // SAFETY: plain query.
    unsafe { GetKeyState(i32::from(key.0)) < 0 }
}

// ---------------------------------------------------------------------------------------------
// DPI
// ---------------------------------------------------------------------------------------------

/// A window's DPI; the system's for no window.
#[must_use]
pub fn dpi(hwnd: HWND) -> u32 {
    // SAFETY: plain queries; an invalid window gives 0.
    unsafe {
        match GetDpiForWindow(hwnd) {
            0 => GetDpiForSystem(),
            dpi => dpi,
        }
    }
}

/// `GetSystemMetricsForDpi`.
#[must_use]
pub fn metric(index: SYSTEM_METRICS_INDEX, dpi: u32) -> i32 {
    // SAFETY: plain query.
    unsafe { GetSystemMetricsForDpi(index, dpi) }
}

/// The window size whose client area is `width` x `height` pixels at `dpi` (no native menu).
#[must_use]
pub fn window_size(width: i32, height: i32, style: WINDOW_STYLE, ex_style: WINDOW_EX_STYLE, dpi: u32) -> (i32, i32) {
    let mut r = rect(RectI::new(0, 0, width, height));
    // SAFETY: `r` is read and written by the call.
    let _ = unsafe { AdjustWindowRectExForDpi(&raw mut r, style, false, ex_style, dpi) };
    (r.right - r.left, r.bottom - r.top)
}

// ---------------------------------------------------------------------------------------------
// Timers
// ---------------------------------------------------------------------------------------------

/// Starts (or restarts) timer `id` of a window: `WM_TIMER` with `wparam == id` every `period` until
/// [`kill_timer`] or the window's end.
pub fn set_timer(hwnd: HWND, id: usize, period: Duration) {
    if !hwnd.is_invalid() {
        let ms = u32::try_from(period.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: no callback: the window gets WM_TIMER.
        unsafe { SetTimer(Some(hwnd), id, ms, None) };
    }
}

pub fn kill_timer(hwnd: HWND, id: usize) {
    if !hwnd.is_invalid() {
        // SAFETY: as in `show`; a timer that does not run only makes the call fail.
        let _ = unsafe { KillTimer(Some(hwnd), id) };
    }
}

// ---------------------------------------------------------------------------------------------
// Mouse
// ---------------------------------------------------------------------------------------------

/// Asks for `WM_MOUSELEAVE` when the pointer leaves the window, and with `hover` also for
/// `WM_MOUSEHOVER` once it rests for Windows' hover time. False when it failed.
pub fn track_mouse(hwnd: HWND, hover: bool) -> bool {
    let mut track = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: if hover { TME_HOVER | TME_LEAVE } else { TME_LEAVE },
        hwndTrack: hwnd,
        dwHoverTime: if hover { HOVER_DEFAULT } else { 0 },
    };
    // SAFETY: `track` has its size set and lives across the call.
    unsafe { TrackMouseEvent(&raw mut track) }.is_ok()
}

/// All mouse messages go to this window until [`release_capture`] (sends).
pub fn capture(hwnd: HWND) {
    // SAFETY: as in `show`.
    unsafe { SetCapture(hwnd) };
}

/// Ends the capture if this window has it (sends `WM_CAPTURECHANGED`).
pub fn release_capture(hwnd: HWND) {
    // SAFETY: plain calls.
    unsafe {
        if GetCapture() == hwnd {
            let _ = ReleaseCapture();
        }
    }
}

/// The pointer, in screen pixels.
#[must_use]
pub fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    // SAFETY: `p` is written by the call.
    let _ = unsafe { GetCursorPos(&raw mut p) };
    (p.x, p.y)
}

/// Client pixels of `hwnd` to screen pixels.
#[must_use]
pub fn to_screen(hwnd: HWND, (x, y): (i32, i32)) -> (i32, i32) {
    let mut p = POINT { x, y };
    // SAFETY: `p` is read and written by the call; a stale window leaves it.
    let _ = unsafe { ClientToScreen(hwnd, &raw mut p) };
    (p.x, p.y)
}

/// Screen pixels to client pixels of `hwnd`.
#[must_use]
pub fn to_client(hwnd: HWND, (x, y): (i32, i32)) -> (i32, i32) {
    let mut p = POINT { x, y };
    // SAFETY: as in `to_screen`.
    let _ = unsafe { ScreenToClient(hwnd, &raw mut p) };
    (p.x, p.y)
}

/// Repaints the pixels a layout rectangle touches later.
pub fn invalidate_f(hwnd: HWND, r: RectF) {
    invalidate_rect(
        hwnd,
        RectI::new(
            r.left.floor() as i32 - 1,
            r.top.floor() as i32 - 1,
            r.right.ceil() as i32 + 1,
            r.bottom.ceil() as i32 + 1,
        ),
    );
}

// ---------------------------------------------------------------------------------------------
// Monitors
// ---------------------------------------------------------------------------------------------

/// The work area (the screen without the taskbar) of the monitor a rectangle is on, or nearest to.
#[must_use]
pub fn work_area_of(r: RectI) -> RectI {
    let r = rect(r);
    // SAFETY: `r` lives across the call.
    let monitor = unsafe { MonitorFromRect(&raw const r, MONITOR_DEFAULTTONEAREST) };
    monitor_rects(monitor).1
}

/// The monitor and work area of a window's screen.
#[must_use]
pub fn monitor_of_window(hwnd: HWND) -> (RectI, RectI) {
    // SAFETY: MonitorFromWindow accepts any handle with MONITOR_DEFAULTTONEAREST.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    monitor_rects(monitor)
}

/// The work area of the monitor at a screen point.
#[must_use]
pub fn work_area_at(x: i32, y: i32) -> RectI {
    // SAFETY: plain value call.
    let monitor = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    monitor_rects(monitor).1
}

fn monitor_rects(monitor: HMONITOR) -> (RectI, RectI) {
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `mi` has its size set; a null monitor only makes the call fail.
    let _ = unsafe { GetMonitorInfoW(monitor, &raw mut mi) };
    let m = mi.rcMonitor;
    let w = mi.rcWork;
    (
        RectI::new(m.left, m.top, m.right, m.bottom),
        RectI::new(w.left, w.top, w.right, w.bottom),
    )
}

/// Opens the clipboard for `owner`. Another program (a clipboard manager) may have it open for a
/// moment: tried for a tenth of a second, or a copy now and then would silently do nothing.
fn open_clipboard(owner: HWND) -> bool {
    for attempt in 0..10 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        // SAFETY: `owner` is a window of this thread or null; the caller closes the clipboard.
        if unsafe { OpenClipboard((!owner.is_invalid()).then_some(owner)) }.is_ok() {
            return true;
        }
    }
    false
}

/// Copies text to the clipboard (CF_UNICODETEXT).
pub fn copy_to_clipboard(owner: HWND, text: &str) -> bool {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes = wide.len() * 2;
    if !open_clipboard(owner) {
        return false;
    }
    let result = (|| {
        // SAFETY: the clipboard is open for this thread.
        unsafe { EmptyClipboard() }.ok()?;
        // SAFETY: a movable block of `bytes` bytes; freed below unless the clipboard takes it.
        let memory: HGLOBAL = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }.ok()?;
        // SAFETY: `memory` was just allocated; the lock gives a pointer to `bytes` writable bytes.
        let p = unsafe { GlobalLock(memory) };
        if p.is_null() {
            // SAFETY: we still own `memory`.
            let _ = unsafe { GlobalFree(Some(memory)) };
            return None;
        }
        // SAFETY: `p` points to `bytes` bytes, `wide` holds exactly `bytes` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), p.cast::<u8>(), bytes);
            let _ = GlobalUnlock(memory);
        }
        // SAFETY: on success the clipboard owns `memory`; on failure we free it.
        if unsafe { SetClipboardData(CF_UNICODETEXT, Some(HANDLE(memory.0))) }.is_err() {
            // SAFETY: still ours.
            let _ = unsafe { GlobalFree(Some(memory)) };
            return None;
        }
        Some(())
    })();
    // SAFETY: opened above.
    let _ = unsafe { CloseClipboard() };
    result.is_some()
}

/// The clipboard's text (Ctrl+V into a filter).
#[must_use]
pub fn clipboard_text(owner: HWND) -> Option<String> {
    if !open_clipboard(owner) {
        return None;
    }
    let text = (|| {
        // SAFETY: the clipboard is open; the handle stays owned by the clipboard.
        let data = unsafe { GetClipboardData(CF_UNICODETEXT) }.ok()?;
        let global = HGLOBAL(data.0);
        // SAFETY: CF_UNICODETEXT data is a NUL-terminated UTF-16 string in a global block.
        let p = unsafe { GlobalLock(global) }.cast::<u16>();
        if p.is_null() {
            return None;
        }
        // SAFETY: the locked block holds GlobalSize bytes; a program that left out the final NUL
        // cannot make this read past it.
        let units = unsafe { std::slice::from_raw_parts(p, GlobalSize(global) / 2) };
        let text = from_wide_z(units);
        // SAFETY: locked above.
        let _ = unsafe { GlobalUnlock(global) };
        Some(text)
    })();
    // SAFETY: opened above.
    let _ = unsafe { CloseClipboard() };
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::{Class, ClassLook, Create, Handler, Msg};
    use crate::{button, preview::on_hidden_desktop};
    use std::rc::Rc;
    use windows::Win32::UI::WindowsAndMessaging::{WM_NEXTDLGCTL, WS_OVERLAPPEDWINDOW};

    struct Plain;
    impl Handler for Plain {
        fn handle(self: &Rc<Self>, _: &Msg) -> Option<isize> {
            None
        }
    }

    fn window() -> HWND {
        let class = Class::<Plain>::register("WSARust.Test.Sys", ClassLook::default()).unwrap();
        let with = Create {
            style: WS_OVERLAPPEDWINDOW,
            rect: RectI::new(50, 50, 450, 350),
            ..Default::default()
        };
        class.create(&Rc::new(Plain), &with).unwrap()
    }

    #[test]
    fn the_focus_leaves_a_disabled_control_and_comes_back() {
        on_hidden_desktop(|| {
            let hwnd = window();
            let [a, b] = [1, 2].map(|id| button::create(hwnd, id, "x").unwrap());
            show_active(hwnd);
            set_focus(a);
            // SAFETY: plain values. Why enable_control does it itself:
            unsafe { send(hwnd, WM_NEXTDLGCTL, 0, 0) };
            assert!(has_focus(a));
            enable_control(hwnd, a, false);
            assert!(has_focus(b) && !is_enabled(a));
            let keeper = FocusKeeper::default();
            keeper.leave(hwnd);
            set_focus(hwnd);
            assert!(keeper.restore(hwnd) && has_focus(b));
            enable_control(hwnd, b, false);
            assert!(has_focus(hwnd), "no other control");
            assert!(!keeper.restore(hwnd));
            destroy(hwnd);
        });
    }

    #[test]
    fn a_window_that_is_gone_is_harmless() {
        let hwnd = window();
        assert!(is_window(hwnd) && !is_visible(hwnd));
        assert!(dpi(hwnd) >= 96);
        set_window_text(hwnd, "Zażółć 𝄞");
        assert_eq!(window_text(hwnd), "Zażółć 𝄞");
        destroy(hwnd);
        for hwnd in [hwnd, HWND::default()] {
            assert!(!is_window(hwnd) && !post(hwnd, 0x8000, 0, 0));
            assert_eq!(client_rect(hwnd), RectI::default());
            assert!(window_text(hwnd).is_empty());
            show(hwnd, true);
            set_focus(hwnd);
            set_timer(hwnd, 1, Duration::from_secs(1));
            invalidate(hwnd);
            destroy(hwnd);
            assert!(dpi(hwnd) >= 96);
        }
    }

    #[test]
    fn the_client_area_fits_the_window() {
        let (w, h) = window_size(400, 300, WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0), 144);
        assert!(w > 400 && h > 340);
        let work = work_area_at(0, 0);
        assert!(work.width() > 0 && work.height() > 0);
    }
}
