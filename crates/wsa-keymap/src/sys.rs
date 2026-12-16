// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Small Win32 pieces of the keymapper: replacing a key map's file (`ReplaceFileW`, then
//! `MoveFileExW`, as `SaveProfile` of `legacy/src/keymap/Profile.cpp`), kernel events, the thread's DPI
//! awareness and the compositor's clock (the `KernelHandle` events and `tick` of
//! `legacy/src/keymap/Session.cpp`), the tick count and the keys' names in the keyboard layout
//! (`KeyLabel` of `legacy/src/keymap/Overlay.cpp`).
//!
//! Fixed against the C++ (and there too): K15, the Pause key was labelled as right Ctrl (its scan code
//! is a sequence that ends like right Ctrl's); K17, with the compositor's clock and DWM's next frame
//! both failing, frames went out back to back, a core busy.
#![allow(unsafe_code)]

use crate::keys::{self, vk};
use std::path::Path;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, FreeLibrary, GetLastError, HANDLE, HMODULE, WAIT_OBJECT_0};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MoveFileExW, REPLACEFILE_IGNORE_MERGE_ERRORS, ReplaceFileW,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyNameTextW, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW};
use windows_sys::core::{s, w};
use wsa_win::wide::path_to_wide_z;

/// Puts `temp` in place of `path`, the old file kept as `backup`; the first save (nothing to
/// replace yet), or a replace that failed part way, is a plain move. The Win32 error on failure.
pub(crate) fn replace_file(path: &Path, temp: &Path, backup: &Path) -> Result<(), u32> {
    let (path, temp, backup) = (path_to_wide_z(path), path_to_wide_z(temp), path_to_wide_z(backup));
    // SAFETY: three NUL-terminated paths that live across the call; no exclusion or reserved
    // pointers.
    let replaced = unsafe {
        ReplaceFileW(
            path.as_ptr(),
            temp.as_ptr(),
            backup.as_ptr(),
            REPLACEFILE_IGNORE_MERGE_ERRORS,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
    if replaced != 0 {
        return Ok(());
    }
    // SAFETY: two NUL-terminated paths that live across the call.
    if unsafe { MoveFileExW(temp.as_ptr(), path.as_ptr(), MOVEFILE_REPLACE_EXISTING) } != 0 {
        Ok(())
    } else {
        // SAFETY: reads the calling thread's last error.
        Err(unsafe { GetLastError() })
    }
}

/// Milliseconds since Windows started (`GetTickCount64`).
pub(crate) fn tick_count() -> u64 {
    // SAFETY: no arguments, no failure.
    unsafe { GetTickCount64() }
}

/// A kernel event, closed on drop (`KernelHandle` with `CreateEventW`).
#[derive(Debug)]
pub(crate) struct Event(HANDLE);

// SAFETY: a kernel event may be signaled, waited for and closed from any thread.
unsafe impl Send for Event {}
// SAFETY: as above; the methods only pass the handle to thread-safe kernel calls.
unsafe impl Sync for Event {}

impl Event {
    /// An auto-reset (`manual` false) or manual-reset event, not signaled; `None` when Windows
    /// cannot make one.
    pub(crate) fn new(manual: bool) -> Option<Self> {
        // SAFETY: default security, no name; the handle is owned by the returned value.
        let handle = unsafe { CreateEventW(std::ptr::null(), i32::from(manual), 0, std::ptr::null()) };
        (!handle.is_null()).then_some(Self(handle))
    }

    pub(crate) fn set(&self) {
        // SAFETY: a valid event handle owned by `self`.
        unsafe { SetEvent(self.0) };
    }

    /// Waits up to `limit`; whether the event was signaled.
    pub(crate) fn wait(&self, limit: Duration) -> bool {
        let limit = u32::try_from(limit.as_millis()).unwrap_or(INFINITE - 1);
        // SAFETY: a valid event handle owned by `self`.
        unsafe { WaitForSingleObject(self.0, limit) == WAIT_OBJECT_0 }
    }

    /// Waits for either event; true when it was `first` (which wins when both are signaled).
    pub(crate) fn wait_either(first: &Event, second: &Event) -> bool {
        let handles = [first.0, second.0];
        // SAFETY: two valid event handles in an array that lives across the call.
        unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) == WAIT_OBJECT_0 }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: a valid handle owned by `self`, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Physical pixels on this thread, whatever the process's awareness, until dropped: the overlay's
/// window, the cursor, the hooks' points and Android's display pixels.
#[derive(Debug)]
pub(crate) struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    pub(crate) fn new() -> Self {
        // SAFETY: a documented pseudo-handle; only this thread's awareness changes.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: puts back the context this thread had (the pointer is not Send: the same thread).
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

type CompositorClockWait = unsafe extern "system" fn(count: u32, handles: *const HANDLE, timeout_ms: u32) -> u32;

/// The display's frames: the compositor's clock on Windows 11, DWM's next frame on Windows 10 or when
/// the clock fails.
#[derive(Debug)]
pub(crate) struct FrameClock {
    dcomp: HMODULE,
    wait: Option<CompositorClockWait>,
    /// The clock's failure was logged.
    failed: bool,
}

impl FrameClock {
    pub(crate) fn new() -> Self {
        // SAFETY: a system library by its literal name, from System32 only.
        let dcomp = unsafe { LoadLibraryExW(w!("dcomp.dll"), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        let wait = if dcomp.is_null() {
            None
        } else {
            // SAFETY: the library stays loaded for as long as `self`; the function, when Windows has it,
            // has this signature (dcomp.h, DCompositionWaitForCompositorClock).
            unsafe {
                GetProcAddress(dcomp, s!("DCompositionWaitForCompositorClock"))
                    .map(|f| std::mem::transmute::<unsafe extern "system" fn() -> isize, CompositorClockWait>(f))
            }
        };
        Self {
            dcomp,
            wait,
            failed: false,
        }
    }

    /// Waits for the display's next frame or, with `input`, for that event too; false when `stopped`
    /// is signaled.
    pub(crate) fn tick(&mut self, stopped: &Event, input: Option<&Event>) -> bool {
        if let Some(wait) = self.wait {
            let handles = [stopped.0, input.map_or(stopped.0, |e| e.0)];
            let count = if input.is_some() { 2 } else { 1 };
            // SAFETY: `count` valid event handles in an array that lives across the call.
            let waited = unsafe { wait(count, handles.as_ptr(), INFINITE) };
            if waited == WAIT_OBJECT_0 {
                return false;
            }
            if waited <= WAIT_OBJECT_0 + count {
                return true;
            }
            // The compositor clock can answer at once with an error (0xC01E0006, present occluded, on a
            // T14 with Intel Arc): frames then went out back to back, a core busy for as long as a key
            // was held. DWM's next frame paces this one.
            if !self.failed {
                wsa_core::hooks::log(&format!(
                    "keymapper: the compositor clock failed (0x{waited:X}), frames follow DWM"
                ));
            }
            self.failed = true;
        }
        // SAFETY: no arguments.
        let flushed = unsafe { DwmFlush() } >= 0;
        !stopped.wait(Duration::from_millis(if flushed { 0 } else { 16 })) // K17
    }
}

impl Drop for FrameClock {
    fn drop(&mut self) {
        if !self.dcomp.is_null() {
            // SAFETY: the library loaded in `new`; its function is not called any more.
            unsafe { FreeLibrary(self.dcomp) };
        }
    }
}

/// The key's name in the keyboard layout's language ("Space", "Leertaste"), as Windows shows it
/// (`KeyLabel`).
pub(crate) fn key_label(key: u32) -> String {
    match key {
        vk::XBUTTON1 => return "X1".to_owned(),
        vk::XBUTTON2 => return "X2".to_owned(),
        _ => {}
    }
    // SAFETY: plain values in and out.
    let scan = unsafe { MapVirtualKeyW(key, MAPVK_VK_TO_VSC_EX) };
    let extended = matches!(scan & 0xFF00, 0xE000 | 0xE100); // arrows, right Ctrl...
    let code = match key {
        vk::PAUSE => 0x45 << 16, // it sends E1 1D 45; its name is at 45 (K15)
        _ => (scan & 0xFF) << 16 | u32::from(extended) << 24,
    };
    if scan != 0 {
        let mut name = [0u16; 64];
        // SAFETY: `name` has room for the 64 units given.
        let length = unsafe { GetKeyNameTextW(code as i32, name.as_mut_ptr(), name.len() as i32) };
        if length > 0
            && let Some(name) = name.get(..length as usize)
        {
            return wsa_win::wide::from_wide(name);
        }
    }
    keys::key_name(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events() {
        let (a, b) = (Event::new(false).unwrap(), Event::new(true).unwrap());
        assert!(!a.wait(Duration::ZERO));
        b.set();
        assert!(!Event::wait_either(&a, &b));
        a.set();
        assert!(Event::wait_either(&a, &b)); // the first wins, and resets
        assert!(!a.wait(Duration::ZERO) && b.wait(Duration::ZERO));
    }

    #[test]
    fn the_clock_ticks_until_the_stop() {
        let (stopped, input) = (Event::new(true).unwrap(), Event::new(false).unwrap());
        let mut clock = FrameClock::new();
        assert!(clock.tick(&stopped, None));
        input.set();
        assert!(clock.tick(&stopped, Some(&input)));
        stopped.set();
        assert!(!clock.tick(&stopped, Some(&input)));
        assert!(!clock.tick(&stopped, None));
    }

    #[test]
    fn labels_of_keys() {
        assert_eq!(key_label(vk::XBUTTON2), "X2");
        assert_eq!(key_label(u32::from(b'7')), "7");
        assert!(!key_label(vk::SPACE).is_empty());
        assert_eq!(key_label(vk::LBUTTON), "LButton"); // no scan code
        // K15: the C++ code of Pause names right Ctrl.
        let (pause, right_ctrl) = (key_label(vk::PAUSE), key_label(vk::RCONTROL));
        assert_ne!(pause, right_ctrl);
        eprintln!("{pause}, {right_ctrl}");
    }
}
