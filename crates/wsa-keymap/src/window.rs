// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The overlay's window: layered, topmost, never the active one (WSA would cover an Android window
//! that is not in front with its placeholder). Port of the window half of
//! `legacy/src/keymap/Overlay.cpp` (its class, `CreateWindowExW`, the `UpdateLayeredWindow` part of
//! `Render`, `OverlayProc`). Its messages go to [`crate::session`] on the same thread.
#![allow(unsafe_code)]

use crate::geometry::Rect;
use crate::keys::vk;
use std::sync::Once;
use windows::Win32::Graphics::Gdi::HDC;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_TOPMOST, IDC_ARROW, IDC_SIZEALL, IsWindowVisible, LoadCursorW,
    MA_NOACTIVATE, PostMessageW, RegisterClassExW, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetCursor, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WM_CAPTURECHANGED, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP,
    WM_SETCURSOR, WM_XBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP, XBUTTON2,
};
use wsa_core::config::PRODUCT;
use wsa_win::wide::to_wide_z;

/// A message of the overlay's window; places are the window's, which are the game's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Message {
    /// Windows asks which cursor to show.
    SetCursor,
    /// A wheel message as it came.
    Wheel {
        message: u32,
        wp: usize,
        lp: isize,
    },
    /// The left button went down.
    Press((i32, i32)),
    Motion((i32, i32)),
    /// The left button went up.
    Release,
    /// Another button went up.
    Click {
        button: u32,
        at: (i32, i32),
    },
    /// The mouse is another window's.
    CaptureLost,
}

/// The cursor over the overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cursor {
    /// While the mouse looks around.
    Hidden,
    Arrow,
    /// While the editor drags.
    Move,
}

/// The overlay's window, destroyed on drop. It belongs to the thread that made it (a raw `HWND` is
/// neither `Send` nor `Sync`).
#[derive(Debug)]
pub(crate) struct Window(HWND);

impl Window {
    /// The window, not shown; `None` when Windows cannot make it.
    pub(crate) fn new() -> Option<Self> {
        static CLASS: Once = Once::new();
        let class = to_wide_z(&format!("{PRODUCT}.Keymapper"));
        // SAFETY: null asks for this program's own module.
        let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
        CLASS.call_once(|| {
            let info = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(procedure),
                hInstance: instance,
                lpszClassName: class.as_ptr(), // no class cursor: WM_SETCURSOR decides
                ..Default::default()
            };
            // SAFETY: `info` and the class name live across the call; `procedure` is a window procedure
            // for the life of the process.
            unsafe { RegisterClassExW(&raw const info) };
        });
        let title = to_wide_z(&format!("{PRODUCT} keymapper"));
        let style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
        let none = std::ptr::null_mut();
        // SAFETY: NUL-terminated names that live across the call; no parent, menu or parameter.
        let window = unsafe {
            CreateWindowExW(
                style,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                none,
                none,
                instance,
                std::ptr::null(),
            )
        };
        (!window.is_null()).then_some(Self(window))
    }

    /// Shows `source`'s pixels (premultiplied) over `place`, above every other window.
    pub(crate) fn present(&self, source: HDC, place: &Rect) {
        let position = POINT {
            x: place.left,
            y: place.top,
        };
        let origin = POINT { x: 0, y: 0 };
        let size = SIZE {
            cx: place.width(),
            cy: place.height(),
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let show = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW;
        // SAFETY: a window owned by `self`; `source` holds at least `size` pixels (the caller painted
        // them); every structure lives across the call.
        unsafe {
            UpdateLayeredWindow(
                self.0,
                std::ptr::null_mut(),
                &raw const position,
                &raw const size,
                source.0,
                &raw const origin,
                0,
                &raw const blend,
                ULW_ALPHA,
            );
            SetWindowPos(self.0, HWND_TOPMOST, 0, 0, 0, 0, show);
        }
    }

    pub(crate) fn hide(&self) {
        // SAFETY: a window owned by `self`.
        unsafe {
            if IsWindowVisible(self.0) != 0 {
                ShowWindow(self.0, SW_HIDE);
            }
        }
    }

    /// The mouse is this window's wherever it goes, or not any more.
    pub(crate) fn capture(&self, on: bool) {
        // SAFETY: a window owned by `self`, on its own thread.
        unsafe {
            let has = GetCapture() == self.0;
            if on && !has {
                SetCapture(self.0);
            } else if !on && has {
                ReleaseCapture();
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: the window is owned here and destroyed once, on its own thread.
        unsafe { DestroyWindow(self.0) };
    }
}

pub(crate) fn set_cursor(cursor: Cursor) {
    let none = std::ptr::null_mut();
    // SAFETY: the system's shared cursors by their documented ids, or none.
    unsafe {
        SetCursor(match cursor {
            Cursor::Hidden => none,
            Cursor::Arrow => LoadCursorW(none, IDC_ARROW),
            Cursor::Move => LoadCursorW(none, IDC_SIZEALL),
        })
    };
}

/// Posts a wheel message of the overlay to the game's window.
pub(crate) fn forward(window: isize, message: u32, wp: usize, lp: isize) {
    // SAFETY: posting to a window that may be gone fails without harm; a wheel message has no
    // pointers.
    unsafe { PostMessageW(window as HWND, message, wp, lp) };
}

/// The message as the overlay takes it, and what the procedure answers when it is taken.
fn decode(window: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> Option<(Message, LRESULT)> {
    let at = (i32::from(lp as i16), i32::from((lp >> 16) as i16)); // GET_X_LPARAM, GET_Y_LPARAM
    let click = |button| Message::Click { button, at };
    Some(match message {
        WM_SETCURSOR => (Message::SetCursor, 1),
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => (Message::Wheel { message, wp, lp }, 0),
        WM_LBUTTONDOWN => (Message::Press(at), 0),
        WM_MOUSEMOVE => (Message::Motion(at), 0),
        WM_LBUTTONUP => (Message::Release, 0),
        WM_RBUTTONUP => (click(vk::RBUTTON), 0),
        WM_MBUTTONUP => (click(vk::MBUTTON), 0),
        WM_XBUTTONUP if (wp >> 16) as u16 == XBUTTON2 => (click(vk::XBUTTON2), 1),
        WM_XBUTTONUP => (click(vk::XBUTTON1), 1),
        WM_CAPTURECHANGED if lp != window as isize => (Message::CaptureLost, 0),
        _ => return None,
    })
}

/// The overlay's window procedure.
///
/// # Safety
/// Windows calls it, for a window of the class registered in [`Window::new`].
unsafe extern "system" fn procedure(window: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if message == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE as LRESULT; // the game stays the foreground window
    }
    if let Some((decoded, answer)) = decode(window, message, wp, lp)
        && crate::session::window_message(decoded)
    {
        return answer;
    }
    // SAFETY: the arguments Windows gave, passed on unchanged.
    unsafe { DefWindowProcW(window, message, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_and_destroyed_unseen() {
        for _ in 0..2 {
            let window = Window::new().expect("a window");
            window.capture(false);
            window.hide();
            // SAFETY: a window this test owns.
            assert_eq!(unsafe { IsWindowVisible(window.0) }, 0);
        }
    }

    #[test]
    fn messages() {
        let none = std::ptr::null_mut();
        let at = |x: i16, y: i16| (i32::from(y) << 16 | i32::from(x as u16)) as isize;
        let decoded = |message, wp, lp| decode(none, message, wp, lp);
        assert_eq!(
            decoded(WM_LBUTTONDOWN, 1, at(30, 40)),
            Some((Message::Press((30, 40)), 0))
        );
        assert_eq!(
            decoded(WM_MOUSEMOVE, 1, at(-5, -300)),
            Some((Message::Motion((-5, -300)), 0))
        );
        let x = |button| Message::Click { button, at: (1, 2) };
        assert_eq!(decoded(WM_XBUTTONUP, 1 << 16, at(1, 2)), Some((x(vk::XBUTTON1), 1)));
        assert_eq!(decoded(WM_XBUTTONUP, 2 << 16, at(1, 2)), Some((x(vk::XBUTTON2), 1)));
        assert_eq!(decoded(WM_CAPTURECHANGED, 0, 0), None); // the window itself took it
        assert_eq!(decoded(WM_CAPTURECHANGED, 0, 99), Some((Message::CaptureLost, 0)));
        assert_eq!(decoded(0, 0, 0), None);
    }
}
