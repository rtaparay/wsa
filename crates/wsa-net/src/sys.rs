// WSA-Next © 2026 Marek Wesołowski - wesmar
//! UTF-16 text for the WinHTTP calls.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

/// NUL-terminated UTF-16 for a `PCWSTR` argument.
pub(crate) fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

/// The UTF-16 units of a (not NUL-terminated) slice as text, lossy.
pub(crate) fn from_wide(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16() {
        assert_eq!(*wide("ab").last().unwrap(), 0);
        assert_eq!(from_wide(&[0x61, 0x62]), "ab");
    }
}
