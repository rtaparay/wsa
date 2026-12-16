// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Log helpers, ported from `legacy/src/bluetooth/Log.{h,cpp}`. The file and console sink (with
//! its rotation at 2 MB) is the platform's: the stack hands lines to [`Logger`].

use core::fmt::Write as _;

/// Where the stack's log lines go (the bridge's `bluetooth.log` and the console).
pub trait Logger {
    fn log(&mut self, line: &str);
}

/// "Hex dump" of a packet, at most `limit` bytes; longer ones end in "... (N bytes)".
#[must_use]
pub fn hex(data: &[u8], limit: usize) -> String {
    let mut out = String::with_capacity(2 * data.len().min(limit) + 16);
    for b in data.iter().take(limit) {
        let _ = write!(out, "{b:02x}");
    }
    if data.len() > limit {
        let _ = write!(out, "... ({} bytes)", data.len());
    }
    out
}

/// The default limit of the C++ `Hex`.
pub const HEX_LIMIT: usize = 48;

#[cfg(test)]
mod tests {
    #[test]
    fn hex_limits() {
        assert_eq!(super::hex(&[0x01, 0xAB], 48), "01ab");
        assert_eq!(super::hex(&[1, 2, 3], 2), "0102... (3 bytes)");
        assert_eq!(super::hex(&[], 2), "");
    }
}
