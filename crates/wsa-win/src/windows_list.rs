// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Looks for a window among the top-level ones of the desktop: `cargo xtask appcompat` asks whether
//! an Android app shows one.
#![allow(unsafe_code)]

use crate::handle::owned_handle;
use crate::wide::from_wide;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindowVisible,
};

struct Search<'a> {
    class: &'a str,
    program: &'a str,
    found: bool,
}

/// Whether a visible top-level window of `class` belongs to a process of `program` (a file name such
/// as `WsaClient.exe`). Neither depends on upper and lower case.
#[must_use]
pub fn window_shown(class: &str, program: &str) -> bool {
    let mut search = Search {
        class,
        program,
        found: false,
    };
    // SAFETY: the callback gets `search`, which outlives the call. The result only says whether the
    // callback ended the enumeration.
    unsafe { EnumWindows(Some(look), &raw mut search as LPARAM) };
    search.found
}

unsafe extern "system" fn look(window: HWND, param: LPARAM) -> i32 {
    // SAFETY: `param` is the Search of `window_shown`, which nothing else uses during EnumWindows;
    // that calls this on the same thread.
    let search = unsafe { &mut *(param as *mut Search<'_>) };
    // SAFETY: any value is a valid window handle to ask about.
    let visible = unsafe { IsWindowVisible(window) } != 0;
    // Only a window of the class is worth opening its process for.
    if visible && class_of(window).eq_ignore_ascii_case(search.class) {
        search.found = program_of(window).eq_ignore_ascii_case(search.program);
    }
    i32::from(!search.found)
}

fn class_of(window: HWND) -> String {
    let mut name = [0u16; 257]; // a class name has at most 256 characters
    // SAFETY: the buffer holds the number of units given.
    let length = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
    from_wide(&name[..usize::try_from(length).unwrap_or(0)])
}

/// The file name of the program a window belongs to; empty when it cannot be asked.
fn program_of(window: HWND) -> String {
    let mut pid = 0u32;
    // SAFETY: any value is a valid window handle to ask about; `pid` is a valid out-parameter.
    unsafe { GetWindowThreadProcessId(window, &raw mut pid) };
    // SAFETY: the process handle, null when refused, is adopted.
    let Some(process) = (unsafe { owned_handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)) }) else {
        return String::new();
    };
    let mut path = [0u16; 1040];
    let mut size = path.len() as u32;
    // SAFETY: an open process handle; the buffer holds `size` units.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            path.as_mut_ptr(),
            &raw mut size,
        )
    };
    if ok == 0 {
        return String::new();
    }
    let path = from_wide(&path[..size as usize]);
    path.rsplit('\\').next().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wide::to_wide_z;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
    };

    #[test]
    fn finds_a_window_by_class_and_program() {
        let own = crate::system::module_path();
        let own = own.file_name().unwrap().to_str().unwrap();
        assert!(!window_shown("Static", own));
        let class = to_wide_z("Static");
        // SAFETY: a system class and no title, parent, menu or parameter; a small window outside the
        // screen, destroyed below.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP | WS_VISIBLE,
                -30_000,
                -30_000,
                1,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!window.is_null());
        assert!(window_shown("static", own));
        assert!(!window_shown("Static", "no such program.exe"));
        assert!(!window_shown("no such class", own));
        // SAFETY: the window created above, on this thread.
        unsafe { DestroyWindow(window) };
        assert!(!window_shown("Static", own));
    }
}
