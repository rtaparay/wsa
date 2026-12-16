// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Dotted version numbers (port of `Update::CompareVersions`, `legacy/src/core/Update.cpp`).

use std::cmp::Ordering;

/// Compares dotted numbers field by field (`"0.10.0" > "0.9.3"`, `"15.0.20261212.3" >
/// "15.0.20261212"`); a missing field is 0.
///
/// Each field is its leading ASCII digits (a field without any is 0, `"1rc2"` reads as 1); the
/// rest up to the next dot is ignored. A field stops growing past 10^11 so that no text overflows.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    while !a.is_empty() || !b.is_empty() {
        let (x, y) = (next_field(&mut a), next_field(&mut b));
        if x != y {
            return x.cmp(&y);
        }
    }
    Ordering::Equal
}

/// The next field of `s` as a number; `s` moves past it and its dot.
fn next_field(s: &mut &str) -> u64 {
    let mut value = 0u64;
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    for d in s.bytes().take(digits) {
        if value < 100_000_000_000 {
            value = value * 10 + u64::from(d - b'0');
        }
    }
    *s = match s[digits..].find('.') {
        Some(dot) => &s[digits + dot + 1..],
        None => "",
    };
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use Ordering::{Equal, Greater, Less};

    #[test]
    fn compares_like_the_cpp() {
        let cases = [
            ("0.10.0", "0.9.3", Greater),
            ("0.4.3", "0.4.3", Equal),
            ("0.4", "0.4.0", Equal),
            ("0.4.0.0", "0.4", Equal),
            ("15.0.20261212.3", "15.0.20261212.2", Greater),
            ("15.0.20261212", "15.0.20261212.1", Less),
            ("", "0", Equal),
            ("", "0.0.1", Less),
            ("1rc2", "1", Equal),
            ("1.x", "1.0", Equal),
            ("v1", "0", Equal), // no leading digit: 0
            ("1..2", "1.0.2", Equal),
            ("99999999999999999999", "100000000000", Greater),
            ("999999999999999999999999", "999999999999999999998", Equal), // clamped alike
        ];
        for (a, b, expected) in cases {
            assert_eq!(compare_versions(a, b), expected, "{a} vs {b}");
            assert_eq!(compare_versions(b, a), expected.reverse(), "{b} vs {a}");
        }
    }
}
