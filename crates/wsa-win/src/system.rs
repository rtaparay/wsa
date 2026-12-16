// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The process: elevation and the executable's path (`IsElevated` and `ModulePath` of
//! `legacy/src/support/Common.cpp`).
#![allow(unsafe_code)]

use crate::handle::owned_handle;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// True when the process token is elevated (administrator); false when it cannot be asked.
#[must_use]
pub fn is_elevated() -> bool {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: the current-process pseudo handle needs no closing; `raw` receives the token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut raw) } == 0 {
        return false;
    }
    // SAFETY: OpenProcessToken succeeded: `raw` is a token handle we own.
    let Some(token) = (unsafe { owned_handle(raw) }) else {
        return false;
    };
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut size: u32 = 0;
    // SAFETY: the buffer is a TOKEN_ELEVATION of the size given; `size` receives the bytes.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut size,
        )
    };
    ok != 0 && elevation.TokenIsElevated != 0
}

/// The full path of this executable, with no `MAX_PATH` limit; empty when it cannot be read.
#[must_use]
pub fn module_path() -> PathBuf {
    let mut buffer = vec![0u16; 260];
    loop {
        // SAFETY: `buffer` has room for `len` UTF-16 units; a null module is this executable.
        let n = unsafe { GetModuleFileNameW(std::ptr::null_mut(), buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        if n == 0 {
            return PathBuf::new();
        }
        if n < buffer.len() {
            buffer.truncate(n);
            return PathBuf::from(OsString::from_wide(&buffer));
        }
        buffer.resize(buffer.len() * 2, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevation_query_runs() {
        // Whatever the answer, the query works; print it for the log.
        println!("elevated: {}", is_elevated());
    }

    #[test]
    fn module_path_is_this_test() {
        let path = module_path();
        assert!(path.is_absolute(), "{}", path.display());
        assert_eq!(path, std::env::current_exe().unwrap());
    }
}
