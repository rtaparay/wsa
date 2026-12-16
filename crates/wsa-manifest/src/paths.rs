// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Path rules shared by the manifest (component targets) and the unpacker (tar entries).
//!
//! Ports of `Install::ReservedName` (`legacy/src/install/Unpack.cpp`) and `SafeTarget`
//! (`legacy/src/core/Manifest.cpp`). The rules are Windows' rules on every OS: the install folder
//! is a Windows folder, and a test on Linux must reject what Windows would mangle.

/// Characters Windows does not allow in a file name (besides `:`, separators and controls,
/// which each rule handles itself).
pub const FORBIDDEN_CHARS: &[char] = &['*', '?', '"', '<', '>', '|'];

/// A path element Windows would not keep as written: a device name (`CON`, `PRN`, `AUX`, `NUL`,
/// `CONIN$`, `CONOUT$`, `COM0`-`COM9`, `LPT0`-`LPT9`, also with superscript ¹²³, whatever the
/// case and also with an extension: `nul.txt` is NUL), or a name ending in a dot or a space.
///
/// `""`, `"."` and `".."` are not reserved names (each caller rejects them its own way).
///
/// Case is folded with Unicode upper-casing (C++: `towupper`), which can only reject more.
pub fn reserved_name(element: &str) -> bool {
    if element.is_empty() || element == "." || element == ".." {
        return false;
    }
    if element.ends_with('.') || element.ends_with(' ') {
        return true; // Windows would drop them
    }
    // A device name counts up to the first dot, without trailing spaces ("CON .txt" is CON).
    let base = element.split('.').next().unwrap_or("").trim_end_matches(' ');
    let base: String = base.chars().flat_map(char::to_uppercase).collect();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&base.as_str()) {
        return true;
    }
    let chars: Vec<char> = base.chars().collect();
    if chars.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) {
        let n = chars[3];
        return n.is_ascii_digit() || matches!(n, '\u{00B9}' | '\u{00B2}' | '\u{00B3}');
    }
    false
}

/// Whether a component target stays inside the install folder: relative (no leading `\` or `/`,
/// no `:` anywhere, so no drive letter, `\\?\` or stream), and every element (split on `\` and
/// `/`) is non-empty, not `.` or `..`, not a [reserved name] and free of `*?"<>|`.
///
/// `"."` itself is not a safe target: only an archive may name the install folder that way, and
/// the manifest checks that case separately.
///
/// [reserved name]: reserved_name
pub fn safe_target(path: &str) -> bool {
    if path.is_empty() || path.contains(':') || path.starts_with(['\\', '/']) {
        return false;
    }
    path.split(['\\', '/']).all(|element| {
        !element.is_empty()
            && element != "."
            && element != ".."
            && !reserved_name(element)
            && !element.contains(FORBIDDEN_CHARS)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_are_reserved() {
        for name in [
            "CON",
            "con",
            "Con",
            "PRN",
            "aux",
            "NUL",
            "nul.txt",
            "NUL.tar.gz",
            "CON .txt",
            "conin$",
            "CONOUT$",
            "COM1",
            "com9",
            "COM0",
            "lpt1",
            "LPT9.log",
            "COM\u{00B9}",
            "lpt\u{00B2}",
            "COM\u{00B3}.x",
        ] {
            assert!(reserved_name(name), "{name}");
        }
    }

    #[test]
    fn trailing_dot_or_space_is_reserved() {
        for name in ["file.", "file ", "a..", "x. "] {
            assert!(reserved_name(name), "{name:?}");
        }
    }

    #[test]
    fn ordinary_names_are_not_reserved() {
        for name in [
            "",
            ".",
            "..",
            "CONSOLE",
            "COM10",
            "COMA",
            "LPT",
            "nulx",
            "xnul",
            " nul",
            "system.vhdx",
            "AppxManifest.xml",
            "COM\u{00B4}",
            "com1x.txt",
        ] {
            assert!(!reserved_name(name), "{name:?}");
        }
    }

    #[test]
    fn safe_targets() {
        for target in [
            "system.vhdx",
            "Tools/kernel",
            "Tools\\initrd.img",
            "WSAPatch.exe",
            "a/b/c.d",
        ] {
            assert!(safe_target(target), "{target}");
        }
    }

    #[test]
    fn unsafe_targets() {
        for target in [
            "",
            ".",
            "..",
            "../x",
            "a/../b",
            "a/./b",
            "./a",
            "a//b",
            "a/",
            "/abs",
            "\\abs",
            "C:\\x",
            "C:x",
            "c:/x",
            "\\\\?\\C:\\x",
            "\\\\server\\share",
            "a:b",
            "CON",
            "Tools/nul.txt",
            "x/COM1",
            "a*",
            "a?b",
            "a\"b",
            "a<b",
            "a>b",
            "a|b",
            "trailing.",
            "trailing ",
        ] {
            assert!(!safe_target(target), "{target:?}");
        }
    }
}
