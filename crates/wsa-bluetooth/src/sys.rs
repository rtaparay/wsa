// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The plain Win32 pieces of the bridge: the named event that tells the window Android's HAL is
//! connected (`ConnectedSignal` and `AndroidConnected` of `legacy/src/bluetooth/Bridge.cpp`), the
//! local time of the log lines (`GetLocalTime` in `Log.cpp`), the system random source
//! (`RandomBytes` of `Crypto.cpp`, BCrypt) and Ctrl+C for the console bridge (`StopBluetooth` of
//! `legacy/src/app/Cli.cpp`).
#![allow(unsafe_code)]

use std::sync::{Mutex, PoisonError};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{CreateEventW, OpenEventW, ResetEvent, SetEvent, WaitForSingleObject};
use wsa_hyperv::StopSource;

const SYNCHRONIZE: u32 = 0x0010_0000;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Hours, minutes, seconds and milliseconds of the local time.
pub(crate) fn local_time() -> (u16, u16, u16, u16) {
    let mut t = windows_sys::Win32::Foundation::SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    // SAFETY: `t` is a SYSTEMTIME the call fills.
    unsafe { GetLocalTime(&raw mut t) };
    (t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// Fills `out` from the system's preferred random number generator; false when it fails.
pub(crate) fn random(out: &mut [u8]) -> bool {
    let Ok(length) = u32::try_from(out.len()) else {
        return false;
    };
    // SAFETY: no algorithm handle (BCRYPT_USE_SYSTEM_PREFERRED_RNG); the buffer is `length` bytes.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            out.as_mut_ptr(),
            length,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    status >= 0
}

/// A named manual-reset event, set while this value lives (`ConnectedSignal`).
#[derive(Debug)]
pub(crate) struct SignaledEvent {
    handle: HANDLE,
}

// SAFETY: an event handle may be used and closed from any thread.
unsafe impl Send for SignaledEvent {}

impl SignaledEvent {
    /// Creates (or opens) the event `name` and sets it; `None` when Windows refuses.
    pub(crate) fn set(name: &str) -> Option<Self> {
        let name = wide(name);
        // SAFETY: default security, manual reset, initially reset; `name` is NUL-terminated.
        let handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: `handle` is the event just created or opened.
        unsafe { SetEvent(handle) };
        Some(Self { handle })
    }
}

impl Drop for SignaledEvent {
    fn drop(&mut self) {
        // SAFETY: the event this value owns; reset before the handle is closed.
        unsafe {
            ResetEvent(self.handle);
            CloseHandle(self.handle);
        }
    }
}

/// Whether the named event exists and is set.
pub(crate) fn event_is_set(name: &str) -> bool {
    let name = wide(name);
    // SAFETY: `name` is NUL-terminated; the handle is closed below.
    let handle = unsafe { OpenEventW(SYNCHRONIZE, 0, name.as_ptr()) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: `handle` was opened with SYNCHRONIZE; it is closed right after.
    let set = unsafe { WaitForSingleObject(handle, 0) } == WAIT_OBJECT_0;
    // SAFETY: the handle opened above.
    unsafe { CloseHandle(handle) };
    set
}

/// The stop source Ctrl+C (and the other console events) requests.
static CTRL_STOP: Mutex<Option<StopSource>> = Mutex::new(None);

unsafe extern "system" fn on_console_event(_kind: u32) -> i32 {
    if let Some(source) = CTRL_STOP.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        source.request_stop();
    }
    1
}

/// While this value lives, Ctrl+C requests `source` instead of ending the process.
#[derive(Debug)]
pub(crate) struct CtrlHandler(());

impl CtrlHandler {
    pub(crate) fn install(source: StopSource) -> Self {
        *CTRL_STOP.lock().unwrap_or_else(PoisonError::into_inner) = Some(source);
        // SAFETY: a handler with the PHANDLER_ROUTINE signature that lives as long as the process.
        unsafe { SetConsoleCtrlHandler(Some(on_console_event), 1) };
        Self(())
    }
}

impl Drop for CtrlHandler {
    fn drop(&mut self) {
        // SAFETY: removes the handler installed by `install`.
        unsafe { SetConsoleCtrlHandler(Some(on_console_event), 0) };
        *CTRL_STOP.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn random_bytes_come() {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        assert!(super::random(&mut a) && super::random(&mut b));
        assert_ne!(a, b);
    }

    #[test]
    fn a_named_event_is_set_while_it_lives() {
        let name = format!("Local\\WSA-Rust.Bluetooth.Test.{}", std::process::id());
        assert!(!super::event_is_set(&name));
        let event = super::SignaledEvent::set(&name).expect("event");
        assert!(super::event_is_set(&name));
        drop(event);
        assert!(!super::event_is_set(&name));
    }

    #[test]
    fn local_time_is_plausible() {
        let (h, m, s, ms) = super::local_time();
        assert!(h < 24 && m < 60 && s < 61 && ms < 1000);
    }
}
