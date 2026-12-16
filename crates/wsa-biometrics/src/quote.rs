// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The helper's command line (`Quote` of `legacy/src/biometrics/WindowsHello.cpp`).
//!
//! The prompt in it holds text that an Android app chose (tamed by [`crate::shown`]), so the quoting
//! must not let it become another argument: the test reads lines back with `CommandLineToArgvW`.

/// `CreateProcessWithTokenW` documents at most 1024 characters for the command line, the NUL
/// included. A longer one is not tried: the dialog is then shown by this process (see
/// [`crate::hello`]).
pub const MAX_COMMAND_LINE: usize = 1024;

/// One command-line argument as `CommandLineToArgvW` reads it back.
#[must_use]
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    let mut slashes = 0usize;
    for c in text.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        let n = if c == '"' { slashes * 2 + 1 } else { slashes };
        out.extend(std::iter::repeat_n('\\', n));
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

/// `"<exe>" hello-verify "<event>" "<prompt>"` as UTF-16 with its NUL; `None` when it is longer than
/// [`MAX_COMMAND_LINE`] or holds a NUL itself (which would cut it).
#[must_use]
pub fn helper_command(exe: &str, event: &str, prompt: &str) -> Option<Vec<u16>> {
    let line = format!("{} hello-verify {} {}", quote(exe), quote(event), quote(prompt));
    let wide = wsa_win::wide::to_wide_z(&line);
    (wide.len() <= MAX_COMMAND_LINE && !line.contains('\0')).then_some(wide)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_read_back_as_they_were() {
        for prompt in [
            "",
            "plain",
            "two words\n\nand lines",
            r#"quotes " and \" and \\" here"#,
            r"ends with a slash \",
            r"C:\a b\\",
            r#"" hello-verify other "x"#,
            "“id” 日本語 😀 %PATH% ^& |",
        ] {
            let line = helper_command(r"C:\Program Files\WSA\WSA-Rust.exe", r"Local\E.1", prompt).unwrap();
            let argv = crate::sys::split_command_line(&line);
            assert_eq!(
                argv,
                [
                    r"C:\Program Files\WSA\WSA-Rust.exe",
                    "hello-verify",
                    r"Local\E.1",
                    prompt
                ]
            );
        }
    }

    #[test]
    fn too_long_or_cut_lines_are_not_used() {
        assert!(helper_command("a.exe", "e", &"\"".repeat(600)).is_none());
        assert!(helper_command("a.exe", "e", "one\0two").is_none());
        assert!(helper_command("a.exe", "e", &"x".repeat(900)).is_some());
    }
}
