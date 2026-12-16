// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Small private Win32 helpers: event objects, Winsock start-up and UTF-16 text.
//!
//! The C++ took these from `legacy/src/support/Handle.h` (`KernelHandle`) and the `Utf8` helper of
//! `legacy/src/host/Guest.cpp`. They duplicate what `wsa-win` will offer; they are to be
//! consolidated there.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::sync::Once;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree, WAIT_OBJECT_0};
use windows_sys::Win32::Networking::WinSock::{WSADATA, WSAStartup};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

/// A manual-reset event object (`CreateEventW(nullptr, TRUE, FALSE, nullptr)`).
#[derive(Debug)]
pub(crate) struct Event {
    handle: HANDLE,
}

// SAFETY: an event handle is a kernel object reference that every thread of the process may use;
// SetEvent/ResetEvent/WaitFor* are thread-safe.
unsafe impl Send for Event {}
// SAFETY: as above; `&Event` only exposes thread-safe calls.
unsafe impl Sync for Event {}

impl Event {
    /// A new non-signalled manual-reset event; `None` when Windows refuses one.
    pub(crate) fn new() -> Option<Self> {
        // SAFETY: no security attributes, no name: plain arguments; the handle is checked below.
        let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        (!handle.is_null()).then_some(Self { handle })
    }

    pub(crate) fn set(&self) {
        // SAFETY: `handle` is a live event handle owned by `self`.
        unsafe { SetEvent(self.handle) };
    }

    pub(crate) fn reset(&self) {
        // SAFETY: `handle` is a live event handle owned by `self`.
        unsafe { ResetEvent(self.handle) };
    }

    /// Waits up to `timeout`; true when the event is (or becomes) signalled.
    pub(crate) fn wait(&self, timeout: Duration) -> bool {
        // SAFETY: `handle` is a live event handle owned by `self`.
        unsafe { WaitForSingleObject(self.handle, millis(timeout)) == WAIT_OBJECT_0 }
    }

    /// True when the event is signalled now.
    pub(crate) fn is_set(&self) -> bool {
        self.wait(Duration::ZERO)
    }

    /// Waits up to `timeout` for either event (`WaitForMultipleObjects`, any).
    pub(crate) fn wait_any(a: &Event, b: &Event, timeout: Duration) {
        let handles = [a.handle, b.handle];
        // SAFETY: two live event handles in a local array that outlives the call.
        unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, millis(timeout)) };
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: `handle` is owned by `self` and closed exactly once, here.
        unsafe { CloseHandle(self.handle) };
    }
}

/// Milliseconds for a Win32 wait, capped below `INFINITE`.
pub(crate) fn millis(d: Duration) -> u32 {
    u32::try_from(d.as_millis()).unwrap_or(u32::MAX - 1).min(u32::MAX - 1)
}

/// Starts Winsock 2.2 once for the process (the C++ `Serve` paired WSAStartup/WSACleanup; this one
/// is never undone, as in Rust's `std::net`).
pub(crate) fn winsock() {
    static START: Once = Once::new();
    START.call_once(|| {
        let mut data = std::mem::MaybeUninit::<WSADATA>::zeroed();
        // SAFETY: `data` is a writable WSADATA; WSAStartup only fills it in.
        unsafe { WSAStartup(0x0202, data.as_mut_ptr()) };
    });
}

/// NUL-terminated UTF-16 for a `PCWSTR` argument.
pub(crate) fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// The text of a NUL-terminated UTF-16 string (lossy), or empty for null.
///
/// # Safety
/// `p` is null or points to a NUL-terminated UTF-16 string that stays valid during the call.
pub(crate) unsafe fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    // SAFETY: the caller guarantees a NUL-terminated string: every read up to the NUL is in bounds.
    while unsafe { *p.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` UTF-16 units starting at `p` were just read above.
    let units = unsafe { std::slice::from_raw_parts(p, len) };
    OsString::from_wide(units).to_string_lossy().into_owned()
}

/// A `PWSTR` allocated by Windows with `LocalAlloc` (HCS result documents): freed on drop.
#[derive(Debug)]
pub(crate) struct LocalWide(pub(crate) *mut u16);

impl LocalWide {
    pub(crate) fn null() -> Self {
        Self(std::ptr::null_mut())
    }

    pub(crate) fn text(&self) -> String {
        // SAFETY: null or a NUL-terminated string Windows allocated and that `self` owns.
        unsafe { from_wide_ptr(self.0) }
    }
}

impl Drop for LocalWide {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the string was allocated with LocalAlloc by HCS and is freed once, here.
            unsafe { LocalFree(self.0.cast()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_set_reset_wait() {
        let e = Event::new().unwrap();
        assert!(!e.is_set());
        e.set();
        assert!(e.is_set() && e.wait(Duration::from_secs(1)));
        e.reset();
        assert!(!e.wait(Duration::from_millis(10)));
        let other = Event::new().unwrap();
        other.set();
        Event::wait_any(&e, &other, Duration::from_secs(5)); // returns at once
    }

    #[test]
    fn wide_round_trip() {
        let w = wide("Podsystem Windows dla systemu Android™");
        assert_eq!(*w.last().unwrap(), 0);
        // SAFETY: `w` is NUL-terminated and alive.
        let back = unsafe { from_wide_ptr(w.as_ptr()) };
        assert_eq!(back, "Podsystem Windows dla systemu Android™");
        // SAFETY: null is allowed.
        assert_eq!(unsafe { from_wide_ptr(std::ptr::null()) }, "");
        assert_eq!(millis(Duration::from_secs(u64::MAX)), u32::MAX - 1);
    }
}
