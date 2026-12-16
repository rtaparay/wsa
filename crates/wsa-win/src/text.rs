// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Small text helpers of `legacy/src/support/Common.cpp`: `Capitalize` and `FormatDuration`.
//!
//! `FormatBytes` is already `wsa_apk::format_bytes` (wave 1) and is not repeated here.
#![allow(unsafe_code)]

use windows_sys::Win32::UI::WindowsAndMessaging::CharUpperBuffW;

/// The first character upper-cased with the user's locale ("image" -> "Image"), for names at the
/// start of a sentence. Like the C++, only the first UTF-16 unit is converted (`CharUpperBuffW`
/// of length 1), so a character outside the BMP stays as it is.
#[must_use]
pub fn capitalize(text: &str) -> String {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() {
        return String::new();
    }
    // SAFETY: `wide` holds at least the one unit converted in place.
    unsafe { CharUpperBuffW(wide.as_mut_ptr(), 1) };
    String::from_utf16_lossy(&wide)
}

/// `"1:05"` / `"1:02:03"` style duration (hours only when there are any).
#[must_use]
pub fn format_duration(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h != 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(format_duration(0), "0:00");
        assert_eq!(format_duration(65), "1:05");
        assert_eq!(format_duration(3599), "59:59");
        assert_eq!(format_duration(3723), "1:02:03");
        assert_eq!(format_duration(360_000), "100:00:00");
    }

    #[test]
    fn capitalizes_the_first_character() {
        assert_eq!(capitalize("image"), "Image");
        assert_eq!(capitalize("łódź"), "Łódź");
        assert_eq!(capitalize("Image"), "Image");
        assert_eq!(capitalize(""), "");
        assert_eq!(capitalize("élan vital"), "Élan vital");
        assert_eq!(capitalize("𝔞b"), "𝔞b");
    }
}
