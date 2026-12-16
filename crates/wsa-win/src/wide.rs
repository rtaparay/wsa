// WSA-Next © 2026 Marek Wesołowski - wesmar
//! UTF-8 <-> UTF-16 for Win32 calls (`ToUtf8` / `FromUtf8` of `legacy/src/support/Common.cpp`).
//!
//! Rust strings are UTF-8 and Win32 wants UTF-16, so the direction of the C++ helpers is reversed
//! here: `to_wide` makes the `std::wstring` a Win32 call takes, `from_wide` reads what it returns.
//! An unpaired surrogate becomes U+FFFD, as `WideCharToMultiByte(CP_UTF8, 0, ...)` does.
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

/// UTF-16 of `text`, without a terminating NUL.
#[must_use]
pub fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// UTF-16 of `text` with a terminating NUL, for `PCWSTR` parameters. An embedded NUL ends the
/// string for Windows, as it would in a `const wchar_t*`.
#[must_use]
pub fn to_wide_z(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 of an OS string (a path from `std`, which may hold unpaired surrogates) with a NUL.
#[must_use]
pub fn os_to_wide_z(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// UTF-16 of a path with a NUL.
#[must_use]
pub fn path_to_wide_z(path: &Path) -> Vec<u16> {
    os_to_wide_z(path.as_os_str())
}

/// UTF-8 of UTF-16 text (the whole slice, NULs included).
#[must_use]
pub fn from_wide(text: &[u16]) -> String {
    String::from_utf16_lossy(text)
}

/// UTF-8 of UTF-16 text up to its first NUL (the whole slice when it has none): what a C++
/// `std::wstring(buffer.data())` keeps of a buffer a Win32 call filled.
#[must_use]
pub fn from_wide_z(text: &[u16]) -> String {
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let text = "Open Source Developer Marek Wesołowski ✓ 𝄞";
        assert_eq!(from_wide(&to_wide(text)), text);
        assert_eq!(from_wide_z(&to_wide_z(text)), text);
        assert_eq!(to_wide_z("ab"), vec![97, 98, 0]);
        assert!(to_wide("").is_empty());
    }

    #[test]
    fn nul_ends_text() {
        assert_eq!(from_wide_z(&[104, 105, 0, 120]), "hi");
        assert_eq!(from_wide_z(&[104, 105]), "hi");
        assert_eq!(from_wide(&[104, 0, 105]), "h\0i");
    }

    #[test]
    fn unpaired_surrogate_is_replaced() {
        assert_eq!(from_wide(&[0xD800, 65]), "\u{FFFD}A");
    }

    #[test]
    fn paths() {
        assert_eq!(path_to_wide_z(Path::new(r"C:\a")), vec![67, 58, 92, 97, 0]);
    }
}
