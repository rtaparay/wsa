// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Small Win32 helpers: owned handles, manual-reset events and waits (`FileHandle`,
//! `KernelHandle` of `legacy/src/support/Handle.h`).
#![allow(unsafe_code)]

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
#[cfg(test)]
use windows_sys::Win32::System::Threading::ResetEvent;
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};

/// An owned kernel handle, closed on drop.
#[derive(Debug)]
pub(crate) struct Handle(HANDLE);

// SAFETY: a kernel handle may be used and closed from any thread.
unsafe impl Send for Handle {}
// SAFETY: shared use only passes the handle value to thread-safe kernel calls.
unsafe impl Sync for Handle {}

impl Handle {
    /// Owns `raw`; `None` for null or `INVALID_HANDLE_VALUE`.
    pub(crate) fn new(raw: HANDLE) -> Option<Self> {
        (!raw.is_null() && raw != INVALID_HANDLE_VALUE).then_some(Self(raw))
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owned here and closed exactly once.
        unsafe { CloseHandle(self.0) };
    }
}

/// An unnamed event.
#[derive(Debug)]
pub(crate) struct Event(Handle);

impl From<Handle> for Event {
    /// An event opened by name.
    fn from(handle: Handle) -> Self {
        Self(handle)
    }
}

impl Event {
    /// A manual-reset event, not signalled.
    pub(crate) fn manual() -> Option<Self> {
        // SAFETY: no security attributes, no name.
        Handle::new(unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) }).map(Self)
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0.raw()
    }

    pub(crate) fn set(&self) {
        // SAFETY: a live event.
        unsafe { SetEvent(self.raw()) };
    }

    #[cfg(test)]
    pub(crate) fn reset(&self) {
        // SAFETY: a live event.
        unsafe { ResetEvent(self.raw()) };
    }
}

/// `INFINITE`.
pub(crate) const FOREVER: u32 = INFINITE;

/// `WaitForMultipleObjects(any)`: the index of the signalled handle, `None` on timeout or failure.
pub(crate) fn wait_any(handles: &[HANDLE], timeout_ms: u32) -> Option<usize> {
    let count = u32::try_from(handles.len()).ok()?;
    // SAFETY: `handles` holds `count` live handles.
    let result = unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, timeout_ms) };
    let index = result as usize;
    (index < handles.len()).then_some(index)
}

/// The calling thread's last error.
pub(crate) fn last_error() -> u32 {
    // SAFETY: reads thread-local state.
    unsafe { GetLastError() }
}
