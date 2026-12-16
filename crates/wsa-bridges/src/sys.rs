// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Small Win32 pieces several bridges share: kernel events and waits (`CreateEventW`,
//! `WaitForMultipleObjects`, the `KernelHandle` events of the C++), cancelling a socket's I/O, an
//! owned kernel handle and the system time.
#![allow(unsafe_code)]

use std::io;
use std::os::windows::io::RawSocket;
use std::time::Duration;

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::IO::CancelIoEx;
use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects};

/// An owned kernel handle, closed on drop (`KernelHandle` of `support/Handle.h`).
#[derive(Debug)]
pub(crate) struct Handle(HANDLE);

// SAFETY: a kernel handle may be used and closed from any thread.
unsafe impl Send for Handle {}
// SAFETY: as above; the methods only pass the value to thread-safe kernel calls.
unsafe impl Sync for Handle {}

impl Handle {
    /// Takes ownership of `raw` (null or `INVALID_HANDLE_VALUE`: `None`).
    pub(crate) fn new(raw: HANDLE) -> Option<Self> {
        if raw.is_null() || raw as isize == -1 {
            None
        } else {
            Some(Self(raw))
        }
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    /// Gives up ownership.
    pub(crate) fn into_raw(self) -> HANDLE {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned here and closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

/// A kernel event (`CreateEventW`).
#[derive(Debug)]
pub(crate) struct Event(Handle);

impl Event {
    /// An event; `manual` reset or auto-reset, set at once when `initial`.
    pub(crate) fn new(manual: bool, initial: bool) -> io::Result<Self> {
        // SAFETY: no security attributes and no name; the result is checked.
        let raw = unsafe {
            CreateEventW(
                std::ptr::null(),
                i32::from(manual),
                i32::from(initial),
                std::ptr::null(),
            )
        };
        Handle::new(raw).map(Self).ok_or_else(io::Error::last_os_error)
    }

    pub(crate) fn set(&self) {
        // SAFETY: a live event handle owned by `self`.
        unsafe { SetEvent(self.0.raw()) };
    }

    pub(crate) fn reset(&self) {
        // SAFETY: a live event handle owned by `self`.
        unsafe { ResetEvent(self.0.raw()) };
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0.raw()
    }

    /// Whether the event is set now (an auto-reset event is reset by asking).
    #[cfg(test)]
    pub(crate) fn is_set(&self) -> bool {
        wait_any(&[self.raw()], Some(Duration::ZERO)) == Some(0)
    }
}

/// `WaitForMultipleObjects(..., FALSE, ...)`: the index of the first signalled handle, `None` on a
/// time-out or a failure. `timeout` `None` waits for ever.
pub(crate) fn wait_any(handles: &[HANDLE], timeout: Option<Duration>) -> Option<usize> {
    let ms = timeout.map_or(INFINITE, |t| u32::try_from(t.as_millis()).unwrap_or(INFINITE - 1));
    let count = u32::try_from(handles.len()).ok()?;
    // SAFETY: `handles` holds `count` live handles for the duration of the call.
    let r = unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, ms) };
    let index = r.wrapping_sub(WAIT_OBJECT_0) as usize;
    (index < handles.len()).then_some(index)
}

/// Cancels every pending I/O of a socket, from any thread (`CancelIoEx`): a blocked `recv` or
/// `send` ends with `WSA_OPERATION_ABORTED`.
pub(crate) fn cancel_socket_io(socket: RawSocket) {
    // SAFETY: a SOCKET is a kernel handle for CancelIoEx; a closed or reused value at worst makes
    // the call fail or cancel I/O nobody waits for (the callers keep the socket open while calling).
    unsafe { CancelIoEx(socket as HANDLE, std::ptr::null()) };
}

/// `GetLastError()` of the call that just failed on this thread.
pub(crate) fn last_error() -> u32 {
    // SAFETY: reads the calling thread's last error; no arguments.
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

/// The system time in 100 ns units since 1601 (`GetSystemTimeAsFileTime`).
pub(crate) fn file_time_now() -> u64 {
    let mut now = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: `now` is a writable FILETIME.
    unsafe { GetSystemTimeAsFileTime(&mut now) };
    (u64::from(now.dwHighDateTime) << 32) | u64::from(now.dwLowDateTime)
}

/// Milliseconds since 1970 (`UnixMsNow` of `support/HostEvents.h`).
pub(crate) fn unix_ms_now() -> u64 {
    file_time_now().saturating_sub(116_444_736_000_000_000) / 10_000
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn events_and_waits() {
        let manual = Event::new(true, false).unwrap();
        let auto = Event::new(false, true).unwrap();
        assert_eq!(wait_any(&[manual.raw(), auto.raw()], Some(Duration::ZERO)), Some(1));
        assert!(!auto.is_set(), "auto-reset: reset by the wait");
        let t = Instant::now();
        assert_eq!(
            wait_any(&[manual.raw(), auto.raw()], Some(Duration::from_millis(30))),
            None
        );
        assert!(t.elapsed() >= Duration::from_millis(20));
        manual.set();
        assert!(manual.is_set() && manual.is_set(), "manual reset stays set");
        manual.reset();
        assert!(!manual.is_set());
    }

    #[test]
    fn time_is_after_2026() {
        assert!(unix_ms_now() > 1_767_225_600_000); // 2026-01-01
        assert!(file_time_now() > 116_444_736_000_000_000);
    }
}
