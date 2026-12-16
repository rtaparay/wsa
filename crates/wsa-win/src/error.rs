// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Win32 / HRESULT errors and their text (`ErrorText` of `legacy/src/support/Common.cpp`).
//!
//! The C++ carried errors as finished strings (`Result<T> = std::expected<T, std::wstring>`, made
//! with `ErrorText(what, code)`). Here an [`Error`] keeps the code and the context apart and
//! renders the same text when displayed, so later crates can still match on the code.
#![allow(unsafe_code)]

use crate::wide::{from_wide, to_wide_z};
use std::fmt;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{ERROR_CANCELLED, GetLastError, HLOCAL, LocalFree};
use windows_sys::Win32::Globalization::LocaleNameToLCID;
use windows_sys::Win32::System::Diagnostics::Debug::{
    FORMAT_MESSAGE_ALLOCATE_BUFFER, FORMAT_MESSAGE_FROM_HMODULE, FORMAT_MESSAGE_FROM_SYSTEM,
    FORMAT_MESSAGE_IGNORE_INSERTS, FORMAT_MESSAGE_OPTIONS, FormatMessageW,
};
use windows_sys::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_AS_DATAFILE, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use wsa_lang::ids::{IDS_ERROR_FORMAT, IDS_UNKNOWN_ERROR};
use wsa_lang::{Catalog, English};

/// `MAKELANGID(LANG_ENGLISH, SUBLANG_ENGLISH_US)` (Text.cpp `kEnglish`).
pub const LANG_ENGLISH_US: u16 = 0x0409;

/// A failed Win32 call or COM method: the code (a Win32 error or an HRESULT, as `unsigned long`
/// like the C++ passed it to `ErrorText`) and what was being done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    context: String,
    code: u32,
}

/// `Result` with [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// An error with a Win32 code or an HRESULT (as its unsigned bits).
    pub fn new(context: impl Into<String>, code: u32) -> Self {
        Self {
            context: context.into(),
            code,
        }
    }

    /// `GetLastError()` of the call that just failed on this thread.
    pub fn last(context: impl Into<String>) -> Self {
        Self::new(context, last_error())
    }

    /// A failed HRESULT.
    pub fn hresult(context: impl Into<String>, hr: i32) -> Self {
        Self::new(context, hr as u32)
    }

    /// An error of the `windows` crate (its HRESULT).
    pub fn from_windows(context: impl Into<String>, error: &windows_core::Error) -> Self {
        Self::hresult(context, error.code().0)
    }

    /// The operation was canceled (`ERROR_CANCELLED`).
    pub fn canceled(context: impl Into<String>) -> Self {
        Self::new(context, ERROR_CANCELLED)
    }

    /// The code as given (Win32 error or HRESULT bits).
    #[must_use]
    pub fn code(&self) -> u32 {
        self.code
    }

    /// The code as an HRESULT: an HRESULT stays, a Win32 code becomes `HRESULT_FROM_WIN32`.
    #[must_use]
    pub fn as_hresult(&self) -> i32 {
        hresult_from_win32(self.code)
    }

    /// What was being done.
    #[must_use]
    pub fn context(&self) -> &str {
        &self.context
    }

    /// Whether this is `ERROR_CANCELLED` (or its HRESULT).
    #[must_use]
    pub fn is_canceled(&self) -> bool {
        self.as_hresult() == hresult_from_win32(ERROR_CANCELLED)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&error_text(&self.context, self.code))
    }
}

impl std::error::Error for Error {}

/// `GetLastError()`.
#[must_use]
pub fn last_error() -> u32 {
    // SAFETY: GetLastError only reads the calling thread's last-error value.
    unsafe { GetLastError() }
}

/// `HRESULT_FROM_WIN32`: codes that already are HRESULTs (high bit set) and 0 stay as they are.
#[must_use]
pub fn hresult_from_win32(code: u32) -> i32 {
    if code == 0 || code & 0x8000_0000 != 0 {
        code as i32
    } else {
        ((code & 0xFFFF) | 0x8007_0000) as i32
    }
}

/// How the code is shown: HRESULTs (from `0x80000000` on) in hex, `0x8007000E`; others in decimal.
#[must_use]
pub fn format_code(code: u32) -> String {
    if code >= 0x8000_0000 {
        format!("0x{code:08X}")
    } else {
        code.to_string()
    }
}

/// The LANGID of a language code of the interface (Text.cpp `SystemLanguage`): "en" is English
/// (US); others go through `LocaleNameToLCID` ("pl" -> Polish, "pt-br" -> Portuguese (Brazil));
/// 0 (the user's default) when Windows does not know the code.
#[must_use]
pub fn language_id(code: &str) -> u16 {
    if code == "en" {
        return LANG_ENGLISH_US;
    }
    let name = to_wide_z(code);
    // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call.
    let lcid = unsafe { LocaleNameToLCID(name.as_ptr(), 0) };
    (lcid & 0xFFFF) as u16
}

/// FormatMessageW with an allocated buffer; empty when the code has no message there.
fn load_message(flags: FORMAT_MESSAGE_OPTIONS, source: *const core::ffi::c_void, code: u32, language: u32) -> Vec<u16> {
    let mut buffer: *mut u16 = std::ptr::null_mut();
    // SAFETY: with FORMAT_MESSAGE_ALLOCATE_BUFFER, lpBuffer is the address of a pointer that
    // receives a LocalAlloc'ed buffer; inserts are ignored, so `Arguments` may be null. `source`
    // is null (system table) or a module loaded as a data file that is never freed.
    let length = unsafe {
        FormatMessageW(
            flags | FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_IGNORE_INSERTS,
            source,
            code,
            language,
            (&raw mut buffer).cast(),
            0,
            std::ptr::null(),
        )
    };
    if buffer.is_null() {
        return Vec::new();
    }
    let text = if length == 0 {
        Vec::new()
    } else {
        // SAFETY: FormatMessageW wrote `length` UTF-16 units (no NUL counted) to `buffer`.
        unsafe { std::slice::from_raw_parts(buffer, length as usize) }.to_vec()
    };
    // SAFETY: `buffer` was allocated by FormatMessageW with LocalAlloc and is freed once.
    unsafe { LocalFree(buffer as HLOCAL) };
    text
}

/// wmiutils.dll as a data file: WMI (`WBEM_E_*`) codes are not in the system message table.
///
/// The C++ asked for `wmiutils.dll` in System32, but it lives in `System32\wbem`: the load always
/// failed and every WMI error read "unknown error". Here the full path is used.
fn wmi_messages() -> *const core::ffi::c_void {
    static MODULE: OnceLock<usize> = OnceLock::new();
    *MODULE.get_or_init(|| {
        let mut system = [0u16; 260];
        // SAFETY: the buffer holds `system.len()` UTF-16 units.
        let n = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
        if n == 0 || n >= system.len() {
            return 0;
        }
        let mut name = system[..n].to_vec();
        name.extend(r"\wbem\wmiutils.dll".encode_utf16());
        name.push(0);
        // SAFETY: `name` is a NUL-terminated full path; a module loaded as a data file only serves
        // resources and is never freed (the C++ kept it in a function-local static too).
        let module = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_AS_DATAFILE) };
        module as usize
    }) as *const core::ffi::c_void
}

/// winhttp.dll as a data file: WinHTTP's codes (`ERROR_WINHTTP_*`, 12000-12999) are in its own
/// message table. The C++ never read it, and every network error said "unknown error".
fn winhttp_messages() -> *const core::ffi::c_void {
    static MODULE: OnceLock<usize> = OnceLock::new();
    *MODULE.get_or_init(|| {
        let name = to_wide_z("winhttp.dll");
        let flags = LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_SEARCH_SYSTEM32;
        // SAFETY: a NUL-terminated name, searched in System32 only; a data-file module is never freed.
        (unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), flags) }) as usize
    }) as *const core::ffi::c_void
}

/// The system's text for `code` in `language` (0: the default), else in the system default, else
/// from winhttp.dll (12000-12999) or wmiutils.dll; trailing CR, LF and spaces removed. `None` when nobody knows the code.
#[must_use]
pub fn system_message(code: u32, language: u16) -> Option<String> {
    let language = u32::from(language);
    let mut message = load_message(FORMAT_MESSAGE_FROM_SYSTEM, std::ptr::null(), code, language);
    if message.is_empty() && language != 0 {
        message = load_message(FORMAT_MESSAGE_FROM_SYSTEM, std::ptr::null(), code, 0);
    }
    if message.is_empty() && (12000..=12999).contains(&code) {
        let http = winhttp_messages();
        if !http.is_null() {
            message = load_message(FORMAT_MESSAGE_FROM_HMODULE, http, code, 0);
        }
    }
    if message.is_empty() {
        let wmi = wmi_messages();
        if !wmi.is_null() {
            message = load_message(FORMAT_MESSAGE_FROM_HMODULE, wmi, code, 0);
        }
    }
    while matches!(message.last(), Some(&c) if c == u16::from(b'\r') || c == u16::from(b'\n') || c == u16::from(b' ')) {
        message.pop();
    }
    (!message.is_empty()).then(|| from_wide(&message))
}

/// `"what: <system message> (code N)"` in English (`IDS_ERROR_FORMAT`), the message in US English
/// when Windows has it. The text the command line prints.
#[must_use]
pub fn error_text(what: &str, code: u32) -> String {
    error_text_in(&Catalog::english_only(English::builtin()), what, code)
}

/// `ErrorText` in the language of `catalog`: the message in that language when Windows has it,
/// `IDS_ERROR_FORMAT` and `IDS_UNKNOWN_ERROR` from the catalog.
#[must_use]
pub fn error_text_in(catalog: &Catalog<'_>, what: &str, code: u32) -> String {
    let message = system_message(code, language_id(catalog.code()))
        .unwrap_or_else(|| catalog.get(IDS_UNKNOWN_ERROR).into_owned());
    catalog.format(IDS_ERROR_FORMAT, &[&what, &message, &format_code(code)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND};

    #[test]
    fn codes_are_shown_like_the_cpp() {
        assert_eq!(format_code(5), "5");
        assert_eq!(format_code(0x8007_000E), "0x8007000E");
        assert_eq!(format_code(0x8004_1010), "0x80041010");
        assert_eq!(format_code(0x7FFF_FFFF), "2147483647");
    }

    #[test]
    fn known_code_has_text() {
        let text = error_text("Opening the file", ERROR_FILE_NOT_FOUND);
        assert!(text.starts_with("Opening the file: "), "{text}");
        assert!(text.ends_with(" (code 2)"), "{text}");
        // The message itself, trimmed (no CR/LF before " (code").
        assert!(!text.contains('\r') && !text.contains('\n'), "{text}");
        let message = system_message(ERROR_FILE_NOT_FOUND, LANG_ENGLISH_US).unwrap();
        assert_eq!(text, format!("Opening the file: {message} (code 2)"));
    }

    #[test]
    fn wmi_code_comes_from_wmiutils() {
        // WBEM_E_INVALID_CLASS is not in the system table.
        assert!(system_message(0x8004_1010, 0).is_some());
    }

    #[test]
    fn network_codes_come_from_winhttp() {
        // ERROR_WINHTTP_TIMEOUT, CANNOT_CONNECT and SECURE_FAILURE: "unknown error" in the C++.
        for code in [12002, 12029, 12175] {
            assert!(system_message(code, 0).is_some(), "{code}");
        }
    }

    #[test]
    fn unknown_code_says_so() {
        assert_eq!(error_text("x", 0x2FFF_FFF1), "x: unknown error (code 805306353)");
    }

    #[test]
    fn hresults() {
        assert_eq!(hresult_from_win32(5), 0x8007_0005_u32 as i32);
        assert_eq!(hresult_from_win32(0), 0);
        assert_eq!(hresult_from_win32(0x8004_1010), 0x8004_1010_u32 as i32);
        let e = Error::new("Writing", ERROR_ACCESS_DENIED);
        assert_eq!(e.code(), 5);
        assert_eq!(e.context(), "Writing");
        assert!(e.to_string().starts_with("Writing: "));
        assert!(Error::canceled("x").is_canceled());
        assert!(Error::hresult("x", hresult_from_win32(ERROR_CANCELLED)).is_canceled());
        assert!(!e.is_canceled());
    }

    #[test]
    fn language_ids() {
        assert_eq!(language_id("en"), 0x0409);
        assert_eq!(language_id("pl"), 0x0415);
        assert_eq!(language_id("pt-br"), 0x0416);
        assert_eq!(language_id("not a language"), 0);
    }
}
