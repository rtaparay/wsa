// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Text as the user's locale compares it: `LabelLess` and `ContainsText` of
//! `legacy/src/gui/AppsPanel.cpp`; and what a name from outside (a downloaded app, a USB device)
//! may look like on screen.
#![allow(unsafe_code)]

use windows::Win32::Foundation::LPARAM;
use windows::Win32::Globalization::{
    FIND_FROMSTART, FindNLSStringEx, LCMAP_SORTKEY, LCMapStringEx, LINGUISTIC_IGNORECASE, SORT_DIGITSASNUMBERS,
};
use windows_core::PCWSTR;
use wsa_win::wide::to_wide;

/// The user's locale (`LOCALE_NAME_USER_DEFAULT`).
const USER_LOCALE: PCWSTR = PCWSTR::null();
/// The longest name shown, in characters: an app file can say anything.
const MAX_SHOWN: usize = 200;

/// Labels in the order the user's locale sorts them, without case, "App 2" before "App 10" (the
/// order of `CompareStringEx` in `LabelLess`, as a key: sorting with it is always consistent).
pub(crate) fn sort_key(label: &str) -> Vec<u8> {
    let text = to_wide(label);
    if text.is_empty() {
        return Vec::new();
    }
    let flags = LCMAP_SORTKEY | LINGUISTIC_IGNORECASE.0 | SORT_DIGITSASNUMBERS.0;
    // SAFETY: without a destination the call tells the key's size in bytes.
    let size = unsafe { LCMapStringEx(USER_LOCALE, flags, &text, None, None, None, LPARAM(0)) };
    // For sort keys the destination's length counts bytes; a buffer of as many u16 has room.
    let mut key = vec![0u16; usize::try_from(size).unwrap_or(0)];
    if key.is_empty() {
        return label.to_lowercase().into_bytes();
    }
    // SAFETY: `key` holds twice the bytes told above.
    let written = unsafe { LCMapStringEx(USER_LOCALE, flags, &text, Some(&mut key), None, None, LPARAM(0)) };
    let bytes = key.iter().flat_map(|unit| unit.to_le_bytes());
    bytes.take(usize::try_from(written).unwrap_or(0)).collect()
}

/// `text` holds `part`, without case, as the user's locale compares.
pub(crate) fn contains(text: &str, part: &str) -> bool {
    let (text, part) = (to_wide(text), to_wide(part));
    if text.is_empty() || part.is_empty() {
        return part.is_empty();
    }
    let flags = FIND_FROMSTART | LINGUISTIC_IGNORECASE.0;
    // SAFETY: both strings live across the call; nothing is written.
    unsafe { FindNLSStringEx(USER_LOCALE, flags, &text, &part, None, None, None, LPARAM(0)) >= 0 }
}

/// A name from outside as one line of reasonable length: no control characters (a line break in an
/// app's label would write lines of its own into a question), no overrides of the writing direction
/// (which make "gpj.exe" read "exe.jpg").
pub(crate) fn shown(name: &str) -> String {
    let overrides = |c: &char| !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let line: String = name
        .chars()
        .filter(overrides)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let line = line.trim();
    if line.chars().count() <= MAX_SHOWN {
        return line.to_owned();
    }
    let mut short: String = line.chars().take(MAX_SHOWN - 1).collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_sort_as_people_read_them() {
        let mut labels = ["zoo", "App 10", "app 2", "Émile", "Banana", "eMule", ""];
        labels.sort_by_cached_key(|l| sort_key(l));
        assert_eq!(labels, ["", "app 2", "App 10", "Banana", "Émile", "eMule", "zoo"]);
        assert_eq!(sort_key("Firefox"), sort_key("fireFOX"));
    }

    #[test]
    fn a_filter_ignores_case() {
        assert!(contains("Firefox Nightly", "fox n"));
        assert!(contains("org.mozilla.FIREFOX", "firefox"));
        assert!(contains("Zażółć", "ŻÓŁ"));
        assert!(!contains("Firefox", "chrome"));
        assert!(!contains("", "a"));
        assert!(contains("a", "") && contains("", ""));
    }

    #[test]
    fn names_stay_one_honest_line() {
        assert_eq!(shown("  Signal\r\n\tPackage: org.x \0"), "Signal   Package: org.x");
        assert_eq!(shown("photo\u{202E}gpj.exe\u{2069}"), "photogpj.exe");
        assert_eq!(shown("عربي 👨‍👩‍👧"), "عربي 👨‍👩‍👧");
        let long = shown(&"x".repeat(5000));
        assert_eq!(long.chars().count(), 200);
        assert!(long.ends_with('…'));
    }
}
