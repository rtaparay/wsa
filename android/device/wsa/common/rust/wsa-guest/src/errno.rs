// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Errors in log lines as the C++ daemons write them (`strerror(errno)`).

use std::io;

/// The system's text for `e` without the " (os error N)" that Rust adds, so that the log lines are
/// the ones of the C++ daemons.
#[must_use]
pub fn text(e: &io::Error) -> String {
    let mut text = e.to_string();
    if let Some(code) = e.raw_os_error() {
        let suffix = format!(" (os error {code})");
        if let Some(at) = text.strip_suffix(&suffix).map(str::len) {
            text.truncate(at);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_is_left_out() {
        let e = io::Error::from_raw_os_error(2);
        assert!(e.to_string().ends_with("(os error 2)"));
        assert!(!text(&e).is_empty());
        assert!(!text(&e).contains("os error"));
        assert_eq!(text(&io::Error::other("short write")), "short write");
    }
}
