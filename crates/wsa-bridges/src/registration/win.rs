// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Windows side of registration (`CopyToClipboard` of `legacy/src/host/Registration.cpp`,
//! `OpenInBrowser`, `HostRegistrationNotice`).
#![allow(unsafe_code)]

use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
use wsa_win::settings::Store;
use wsa_win::wide::to_wide_z;

use super::RegistrationEnv;

/// The real environment: the app's settings, the clipboard, the browser and the host's icon.
#[derive(Debug, Clone)]
pub struct WindowsRegistration {
    /// The app's settings (`Store::user()`: `HKCU\Software\KVC\WSA`).
    pub store: Store,
    /// `HostRegistrationNotice`: the host's icon shows the notification; false without the icon.
    pub notice: fn() -> bool,
    /// The clipboard's owner: a window of the calling thread, or 0.
    pub owner: isize,
}

impl WindowsRegistration {
    /// The app's settings, no clipboard owner.
    #[must_use]
    pub fn new(notice: fn() -> bool) -> Self {
        Self {
            store: Store::user(),
            notice,
            owner: 0,
        }
    }
}

/// `CopyToClipboard`: `text` as CF_UNICODETEXT.
fn copy_to_clipboard(owner: HWND, text: &str) -> bool {
    // SAFETY: `owner` is a window of this thread or null.
    if unsafe { OpenClipboard(owner) } == 0 {
        return false;
    }
    let wide = to_wide_z(text);
    let bytes = wide.len() * 2;
    let mut copied = false;
    // SAFETY: the clipboard is open on this thread; the memory is moveable, locked while written,
    // owned by the clipboard once SetClipboardData succeeds and freed here otherwise.
    unsafe {
        EmptyClipboard();
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if !memory.is_null() {
            let target = GlobalLock(memory);
            if !target.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), target.cast::<u16>(), wide.len());
                GlobalUnlock(memory);
                copied = !SetClipboardData(u32::from(CF_UNICODETEXT), memory).is_null();
            }
            if !copied {
                GlobalFree(memory);
            }
        }
        CloseClipboard();
    }
    copied
}

impl RegistrationEnv for WindowsRegistration {
    fn store(&self) -> &Store {
        &self.store
    }
    fn notice(&self) -> bool {
        (self.notice)()
    }
    fn copy_to_clipboard(&self, text: &str) -> bool {
        copy_to_clipboard(self.owner as HWND, text)
    }
    fn open_in_browser(&self, url: &str) {
        wsa_win::browser::open_in_browser(url);
    }
}
