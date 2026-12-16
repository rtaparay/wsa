// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the session does to Windows: the low-level hooks, the cursor and the key maps' files, behind a
//! trait so that the session is tested without any of them. Port of the Win32 half of
//! `legacy/src/keymap/Session.cpp` (`OnKeyboard`, the decoding of `OnMouse`, `SetWindowsHookExW` of
//! `Hook`).
#![allow(unsafe_code)]

use crate::keys::vk;
use crate::profile::{self, Profile};
use crate::session;
use crate::touch_link::TouchLink;
use windows_sys::Win32::Foundation::{GetLastError, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLMHF_INJECTED, MSLLHOOKSTRUCT,
    SetCursorPos, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SYSKEYDOWN, WM_XBUTTONDOWN, WM_XBUTTONUP, XBUTTON2,
};
use wsa_core::hooks::log;

/// The session's hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hooked {
    Keyboard,
    Mouse,
}

/// What the mouse did, in physical screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MouseEvent {
    Move((i32, i32)),
    Wheel { at: (i32, i32), delta: i16 },
    Button { key: u32, down: bool, at: (i32, i32) },
}

/// Why there is no key map for a game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NoKeyMap {
    /// There is a file, and it is wrong.
    pub file: bool,
    pub why: String,
}

/// What the session does to Windows.
pub(crate) trait Desk {
    /// Where the cursor is.
    fn cursor(&self) -> Option<(i32, i32)>;
    fn set_cursor(&self, at: (i32, i32));
    /// The key is down, as Windows saw it.
    fn key_down(&self, key: u32) -> bool;
    fn hooked(&self, which: Hooked) -> bool;
    /// Puts the hook in place or takes it away.
    fn hook(&mut self, which: Hooked, on: bool);
    /// The connection to Android's touchscreen.
    fn link(&self) -> TouchLink;
    fn load(&self, package: &str) -> Result<Profile, NoKeyMap>;
    fn save(&self, profile: &Profile) -> Result<(), String>;
}

/// A low-level hook, removed on drop. Windows calls it through the messages of the thread that set it.
#[derive(Debug)]
struct Hook(HHOOK);

impl Hook {
    fn new(which: Hooked) -> Option<Self> {
        let (id, procedure): (_, unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT) = match which {
            Hooked::Keyboard => (WH_KEYBOARD_LL, on_keyboard),
            Hooked::Mouse => (WH_MOUSE_LL, on_mouse),
        };
        // SAFETY: hook procedures for the life of the process, in this module; every thread (0), as a
        // low-level hook asks.
        let hook = unsafe { SetWindowsHookExW(id, Some(procedure), GetModuleHandleW(std::ptr::null()), 0) };
        (!hook.is_null()).then_some(Self(hook))
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        // SAFETY: a hook owned here, removed once.
        unsafe { UnhookWindowsHookEx(self.0) };
    }
}

/// Windows itself.
#[derive(Debug, Default)]
pub(crate) struct Windows {
    keyboard: Option<Hook>,
    mouse: Option<Hook>,
}

impl Desk for Windows {
    fn cursor(&self) -> Option<(i32, i32)> {
        let mut at = POINT::default();
        // SAFETY: `at` is written.
        (unsafe { GetCursorPos(&raw mut at) } != 0).then_some((at.x, at.y))
    }

    fn set_cursor(&self, at: (i32, i32)) {
        // SAFETY: plain values.
        unsafe { SetCursorPos(at.0, at.1) };
    }

    fn key_down(&self, key: u32) -> bool {
        // SAFETY: a plain value.
        unsafe { GetAsyncKeyState(key as i32) < 0 }
    }

    fn hooked(&self, which: Hooked) -> bool {
        match which {
            Hooked::Keyboard => self.keyboard.is_some(),
            Hooked::Mouse => self.mouse.is_some(),
        }
    }

    fn hook(&mut self, which: Hooked, on: bool) {
        let (slot, name) = match which {
            Hooked::Keyboard => (&mut self.keyboard, "keyboard"),
            Hooked::Mouse => (&mut self.mouse, "mouse"),
        };
        if !on {
            *slot = None;
        } else if slot.is_none() {
            *slot = Hook::new(which);
            if slot.is_none() {
                // SAFETY: reads the calling thread's last error.
                let error = unsafe { GetLastError() };
                log(&format!("keymapper: cannot hook the {name} (error {error})"));
            }
        }
    }

    fn link(&self) -> TouchLink {
        TouchLink::new()
    }

    fn load(&self, package: &str) -> Result<Profile, NoKeyMap> {
        profile::load_profile(package).map_err(|why| NoKeyMap {
            file: profile::profile_folder().is_some_and(|folder| profile::profile_path(&folder, package).exists()),
            why,
        })
    }

    fn save(&self, profile: &Profile) -> Result<(), String> {
        profile::save_profile(profile)
    }
}

/// The keyboard's low-level hook.
///
/// # Safety
/// Windows calls it as a `WH_KEYBOARD_LL` hook: `data` is a `KBDLLHOOKSTRUCT` when `code` is
/// `HC_ACTION`.
unsafe extern "system" fn on_keyboard(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: as the function's contract says; the structure lives across the call.
        let key = unsafe { &*(data as *const KBDLLHOOKSTRUCT) };
        let down = matches!(message as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if key.flags & LLKHF_INJECTED == 0 && session::keyboard(key.vkCode, down) {
            return 1;
        }
    }
    // SAFETY: the arguments Windows gave, passed on unchanged (the first is ignored).
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, message, data) }
}

/// The mouse's event in a hook's message; `None` for what the keymapper leaves alone.
fn decode(message: u32, at: (i32, i32), data: u32) -> Option<MouseEvent> {
    let high = data >> 16;
    let side = if high as u16 == XBUTTON2 {
        vk::XBUTTON2
    } else {
        vk::XBUTTON1
    };
    let button = |key, down| Some(MouseEvent::Button { key, down, at });
    match message {
        WM_MOUSEMOVE => Some(MouseEvent::Move(at)),
        WM_MOUSEWHEEL => Some(MouseEvent::Wheel {
            at,
            delta: high as u16 as i16,
        }),
        WM_LBUTTONDOWN => button(vk::LBUTTON, true),
        WM_LBUTTONUP => button(vk::LBUTTON, false),
        WM_RBUTTONDOWN => button(vk::RBUTTON, true),
        WM_RBUTTONUP => button(vk::RBUTTON, false),
        WM_MBUTTONDOWN => button(vk::MBUTTON, true),
        WM_MBUTTONUP => button(vk::MBUTTON, false),
        WM_XBUTTONDOWN => button(side, true),
        WM_XBUTTONUP => button(side, false),
        _ => None,
    }
}

/// The mouse's low-level hook.
///
/// # Safety
/// Windows calls it as a `WH_MOUSE_LL` hook: `data` is an `MSLLHOOKSTRUCT` when `code` is `HC_ACTION`.
unsafe extern "system" fn on_mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: as the function's contract says; the structure lives across the call.
        let mouse = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
        if mouse.flags & LLMHF_INJECTED == 0
            && let Some(event) = decode(message as u32, (mouse.pt.x, mouse.pt.y), mouse.mouseData)
            && session::mouse(event)
        {
            return 1;
        }
    }
    // SAFETY: the arguments Windows gave, passed on unchanged (the first is ignored).
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, message, data) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_messages() {
        let button = |key, down| Some(MouseEvent::Button { key, down, at: (3, 4) });
        assert_eq!(decode(WM_MOUSEMOVE, (3, 4), 0), Some(MouseEvent::Move((3, 4))));
        assert_eq!(
            decode(WM_MOUSEWHEEL, (3, 4), (-120i16 as u16 as u32) << 16),
            Some(MouseEvent::Wheel {
                at: (3, 4),
                delta: -120
            })
        );
        assert_eq!(decode(WM_LBUTTONDOWN, (3, 4), 0), button(vk::LBUTTON, true));
        assert_eq!(decode(WM_MBUTTONUP, (3, 4), 0), button(vk::MBUTTON, false));
        assert_eq!(decode(WM_XBUTTONDOWN, (3, 4), 1 << 16), button(vk::XBUTTON1, true));
        assert_eq!(decode(WM_XBUTTONUP, (3, 4), 2 << 16), button(vk::XBUTTON2, false));
        assert_eq!(decode(0, (3, 4), 0), None);
    }
}
