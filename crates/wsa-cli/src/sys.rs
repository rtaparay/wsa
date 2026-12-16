// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The process-level calls of `legacy/src/app/main.cpp` and the few system values the command
//! line needs before any backend: the hardening at start, the command line as
//! `CommandLineToArgvW` splits it, `Core::DefaultFolder()` (`legacy/src/core/Install.cpp`), the
//! PC's memory for `memory <GB>` (`GlobalMemoryStatusEx`) and a message box for the modes without
//! a console.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetErrorMode};
use windows_sys::Win32::System::Environment::GetCommandLineW;
use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use windows_sys::Win32::System::Memory::{HeapEnableTerminationOnCorruption, HeapSetInformation};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::UI::Shell::{CommandLineToArgvW, FOLDERID_ProgramFiles, SHGetKnownFolderPath};
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};

/// The hardening at the start of `wWinMain`: DLLs only from System32 (no planting next to the
/// executable or in the working directory), termination on heap corruption, and no loader message
/// boxes here or in the processes started from here (a failure shows in the exit code).
pub fn harden_process() {
    // SAFETY: plain flag-setting calls without pointers (HeapSetInformation's information class
    // takes no buffer: null and 0).
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        HeapSetInformation(
            std::ptr::null_mut(),
            HeapEnableTerminationOnCorruption,
            std::ptr::null(),
            0,
        );
        SetErrorMode(SetErrorMode(0) | SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
    }
}

/// The command line split by `CommandLineToArgvW`, as `main.cpp` does (its rules for quotes and
/// backslashes differ in corner cases from the CRT's, which `std::env::args` follows). Element 0
/// is the program. An argument that is not valid UTF-16 gets U+FFFD for the bad units. Falls back
/// to `std::env::args_os` if the call fails.
#[must_use]
pub fn command_line() -> Vec<String> {
    let mut argc: i32 = 0;
    // SAFETY: GetCommandLineW returns the process's command line, valid for its lifetime;
    // CommandLineToArgvW reads it and writes the count to `argc`.
    let argv = unsafe { CommandLineToArgvW(GetCommandLineW(), &raw mut argc) };
    if argv.is_null() {
        return std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    }
    let count = usize::try_from(argc).unwrap_or(0);
    let mut args = Vec::with_capacity(count);
    for i in 0..count {
        // SAFETY: CommandLineToArgvW returned `argc` pointers to NUL-terminated strings in one
        // LocalAlloc block, valid until LocalFree below.
        let arg = unsafe { *argv.add(i) };
        // SAFETY: `arg` is NUL-terminated (see above): the loop stops at the terminator.
        let len = unsafe { (0..).take_while(|&n| *arg.add(n) != 0).count() };
        // SAFETY: `len` units starting at `arg` are inside the string.
        let units = unsafe { std::slice::from_raw_parts(arg, len) };
        args.push(OsString::from_wide(units).to_string_lossy().into_owned());
    }
    // SAFETY: the block came from CommandLineToArgvW, which documents LocalFree; not used after.
    unsafe { LocalFree(argv.cast()) };
    args
}

/// `Core::DefaultFolder()`: `%ProgramFiles%\<INSTALL_FOLDER>`, `C:\Program Files\...` when the
/// known folder cannot be read.
#[must_use]
pub fn default_folder() -> PathBuf {
    let mut raw: *mut u16 = std::ptr::null_mut();
    // SAFETY: FOLDERID_ProgramFiles is a static GUID; `raw` receives a CoTaskMemAlloc string (or
    // null) that is freed below in every case.
    let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, std::ptr::null_mut(), &raw mut raw) };
    let mut folder = PathBuf::from(r"C:\Program Files");
    if hr >= 0 && !raw.is_null() {
        // SAFETY: on success `raw` is a NUL-terminated string.
        let len = unsafe { (0..).take_while(|&n| *raw.add(n) != 0).count() };
        // SAFETY: `len` units starting at `raw` are inside the string.
        folder = PathBuf::from(OsString::from_wide(unsafe { std::slice::from_raw_parts(raw, len) }));
    }
    // SAFETY: CoTaskMemFree accepts null and the string SHGetKnownFolderPath allocated.
    unsafe { CoTaskMemFree(raw.cast()) };
    folder.join(crate::INSTALL_FOLDER)
}

/// The physical memory Windows can use (`MEMORYSTATUSEX::ullTotalPhys`); `None` if the call fails.
#[must_use]
pub fn total_physical_memory() -> Option<u64> {
    // SAFETY: MEMORYSTATUSEX is plain data; all zeros is a valid value before dwLength is set.
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `status` is a MEMORYSTATUSEX with dwLength set, as the call requires.
    (unsafe { GlobalMemoryStatusEx(&raw mut status) } != 0).then_some(status.ullTotalPhys)
}

/// An information message box titled WSA-Rust (for modes started without a console).
pub fn message_box(text: &str) {
    let text = wsa_win::wide::to_wide_z(text);
    let title = wsa_win::wide::to_wide_z(crate::APP_TITLE);
    // SAFETY: both strings are NUL-terminated and outlive the call; no owner window.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_folder_is_under_program_files() {
        let folder = default_folder();
        assert!(folder.ends_with("WSA"), "{}", folder.display());
        assert!(folder.is_absolute());
    }

    #[test]
    fn memory_is_known() {
        assert!(total_physical_memory().is_some_and(|m| m > 1 << 30));
    }

    #[test]
    fn command_line_has_the_program() {
        let args = command_line();
        assert!(!args.is_empty());
    }
}
