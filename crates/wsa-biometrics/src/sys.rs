// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Small Win32 pieces shared by the modules: events, the clock, the instance mutex.
#![allow(unsafe_code)]

use std::os::windows::io::{AsRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, SetLastError, WAIT_OBJECT_0};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForMultipleObjects,
};
use wsa_win::handle::owned_handle;
use wsa_win::wide::to_wide_z;

/// Milliseconds since Windows started, sleep included (`GetTickCount64`).
pub(crate) fn tick_count() -> u64 {
    // SAFETY: no arguments.
    unsafe { GetTickCount64() }
}

/// A manual-reset event.
#[derive(Debug)]
pub(crate) struct Event(OwnedHandle);

impl Event {
    /// An event without a name, not set.
    pub(crate) fn new() -> wsa_win::Result<Self> {
        Self::create(None)
    }

    /// The event `name`, made or opened.
    pub(crate) fn named(name: &str) -> wsa_win::Result<Self> {
        Self::create(Some(name))
    }

    fn create(name: Option<&str>) -> wsa_win::Result<Self> {
        let wide = name.map(to_wide_z);
        let pointer = wide.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());
        // SAFETY: default security; `pointer` is null or NUL-terminated and outlives the call.
        let raw = unsafe { CreateEventW(std::ptr::null(), 1, 0, pointer) };
        // SAFETY: null, or an event handle that we own from here on.
        unsafe { owned_handle(raw) }
            .map(Self)
            .ok_or_else(|| wsa_win::Error::last("CreateEventW"))
    }

    pub(crate) fn set(&self) {
        // SAFETY: a live event handle owned by `self`.
        unsafe { SetEvent(self.raw()) };
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

/// Sets the event `name` of another process; false when there is none.
pub(crate) fn set_named_event(name: &str) -> bool {
    let wide = to_wide_z(name);
    // SAFETY: `wide` is NUL-terminated.
    let raw = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr()) };
    // SAFETY: null, or a handle that we own from here on.
    let Some(event) = (unsafe { owned_handle(raw) }) else {
        return false;
    };
    // SAFETY: a live event handle with EVENT_MODIFY_STATE.
    unsafe { SetEvent(event.as_raw_handle()) != 0 }
}

/// Waits for the first of `handles` to be signaled, up to `timeout` milliseconds (for ever when
/// `None`): its index, `None` after the time or an error.
pub(crate) fn wait_any(handles: &[HANDLE], timeout: Option<u32>) -> Option<usize> {
    let count = u32::try_from(handles.len()).ok()?;
    // SAFETY: `count` handles that the callers keep open during the wait.
    let wait = unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, timeout.unwrap_or(INFINITE)) };
    let index = wait.checked_sub(WAIT_OBJECT_0)?;
    (index < count).then_some(index as usize)
}

/// What [`instance_mutex`] found.
#[derive(Debug)]
pub(crate) enum Instance {
    /// This process holds the name until the handle is dropped.
    First(OwnedHandle),
    /// Another instance has it.
    Another,
    /// The mutex could not be made (the Win32 error).
    Failed(u32),
}

/// `CreateMutexW` as a "one instance per session" guard.
pub(crate) fn instance_mutex(name: &str) -> Instance {
    let wide = to_wide_z(name);
    // SAFETY: no pointer; a success does not always reset the last error.
    unsafe { SetLastError(0) };
    // SAFETY: default security, `wide` is NUL-terminated.
    let raw = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
    // SAFETY: no arguments; read before anything else can change it.
    let error = unsafe { GetLastError() };
    // SAFETY: null, or a mutex handle that we own from here on.
    match unsafe { owned_handle(raw) } {
        None => Instance::Failed(error),
        Some(_) if error == ERROR_ALREADY_EXISTS => Instance::Another,
        Some(handle) => Instance::First(handle),
    }
}

/// `CommandLineToArgvW`, for the test of the quoting.
#[cfg(test)]
pub(crate) fn split_command_line(line: &[u16]) -> Vec<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;
    assert_eq!(line.last(), Some(&0));
    let mut count = 0i32;
    // SAFETY: `line` is NUL-terminated and `count` receives the number of arguments.
    let argv = unsafe { CommandLineToArgvW(line.as_ptr(), &raw mut count) };
    assert!(!argv.is_null());
    let mut out = Vec::new();
    for i in 0..usize::try_from(count).unwrap() {
        // SAFETY: argv has `count` pointers to NUL-terminated strings, valid until LocalFree.
        let text = unsafe {
            let start = *argv.add(i);
            let length = (0..).take_while(|&n| *start.add(n) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(start, length))
        };
        out.push(text);
    }
    // SAFETY: the block CommandLineToArgvW allocated, not used any more.
    unsafe { LocalFree(argv.cast()) };
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_events_reach_each_other() {
        let name = format!(r"Local\WSA-Test.Biometrics.{}", std::process::id());
        assert!(!set_named_event(&name));
        let event = Event::named(&name).unwrap();
        assert_eq!(wait_any(&[event.raw()], Some(0)), None);
        assert!(set_named_event(&name));
        let other = Event::new().unwrap();
        assert_eq!(wait_any(&[other.raw(), event.raw()], Some(0)), Some(1));
    }

    #[test]
    fn one_instance() {
        let name = format!(r"Local\WSA-Test.Biometrics.Mutex.{}", std::process::id());
        let first = instance_mutex(&name);
        assert!(matches!(first, Instance::First(_)));
        assert!(matches!(instance_mutex(&name), Instance::Another));
        drop(first);
        assert!(matches!(instance_mutex(&name), Instance::First(_)));
        assert!(tick_count() > 0);
    }
}
