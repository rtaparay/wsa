// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the root confirmation shows of a request: the app and the command, tamed.
//!
//! Port of `ShownPackage`, `ShownCommand`, `ShownApp`, `ShownWhat` and `OneLine` of
//! `legacy/src/biometrics/ElevationBridge.cpp`. The uid comes from the kernel (the daemon reads
//! the socket's peer credentials), but the package list and above all the command are chosen by
//! the app that asks: they are shown in a trusted Windows Hello dialog, so nothing in them may
//! make the dialog read as something else.
//!
//! Rules (each a decision, conservative where the C++ left a gap):
//!
//! - **Package**: only `[A-Za-z0-9._,:-]`, every other byte becomes `?`; at most
//!   [`MAX_SHOWN_PACKAGE`] bytes, as the C++, but a longer list now ends with `…` (the C++ cut it
//!   silently, so packages beyond the cut were hidden without a sign).
//! - **Command**: UTF-8 decoded with replacement characters (U+FFFD) for invalid bytes. Replaced by
//!   `?`: C0/C1 controls, every bidirectional control and mark (U+061C, U+200E/F, U+202A-202E,
//!   U+2066-2069), zero-width and invisible characters, line and paragraph separators, BOM (the
//!   C++ set), and, added here: every space other than U+0020 (NBSP, U+2000-200A, U+3000 ...: a
//!   shell does not split on them, so showing a space would lie), soft hyphen, fillers, variation
//!   selectors, tag characters (the C++ worked on UTF-16 units, so tags, encoded as surrogate
//!   pairs, passed), private use, noncharacters, interlinear annotations, and every double-quote
//!   look-alike (U+201C-201F, U+2033, U+FF02 ...), which could close the dialog's own “…”
//!   quotation and add text that seems to be the host's.
//! - Runs of U+0020 become one space (a long run could push the rest out of the dialog's view).
//! - At most [`MAX_COMBINING`] combining marks in a row; a longer run is dropped and shown as one
//!   `?` (stacked marks can paint over the dialog's other lines).
//! - At most [`MAX_SHOWN_COMMAND`] UTF-16 units, as the C++; the cut never splits a surrogate pair
//!   (the C++ could leave half a pair), and `…` follows only when something was cut (the C++ added
//!   it to a command of exactly 300 units too).
//! - A command of [`DAEMON_MAX_SHOWN`] bytes or more always ends with `…`: Android's daemon cuts what
//!   it sends there without saying so. With runs of spaces collapsed, `ls`, 1,022 spaces and
//!   `; reboot` would otherwise read as a plain `ls`. The same holds for the package list.
//!
//! The dialog cannot show everything: `…` is the sign that there is more than it shows.
use std::borrow::Cow;

use wsa_proto::elevation::DAEMON_MAX_SHOWN;

/// `kShownPackage`: bytes of the package list shown.
pub const MAX_SHOWN_PACKAGE: usize = 200;
/// `kShownCommand`: UTF-16 units of the command shown.
pub const MAX_SHOWN_COMMAND: usize = 300;
/// Combining marks shown in a row on one character.
pub const MAX_COMBINING: usize = 3;
/// Characters of a log line taken from the guest.
pub const MAX_LOGGED: usize = 2048;

const ELLIPSIS: char = '…';

/// Who asks, as the C++ names it: uid 0 "root", uid 2000 "adb shell", else the package list.
pub const ROOT_UID: u32 = 0;
/// Android's shell user (`AID_SHELL`).
pub const SHELL_UID: u32 = 2000;

/// `ShownPackage`: the package list in its own alphabet, at most [`MAX_SHOWN_PACKAGE`] bytes.
#[must_use]
pub fn shown_package(package: &[u8]) -> String {
    let mut out: String = package
        .iter()
        .take(MAX_SHOWN_PACKAGE)
        .map(|&c| {
            let plain = c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b',' | b':' | b'-');
            if plain { char::from(c) } else { '?' }
        })
        .collect();
    if package.len() > MAX_SHOWN_PACKAGE {
        out.push(ELLIPSIS);
    }
    out
}

/// Characters that never show as themselves (see the module docs).
#[must_use]
pub fn is_hidden(c: char) -> bool {
    let u = u32::from(c);
    matches!(c,
        '\u{0}'..='\u{1F}' | '\u{7F}'..='\u{9F}'
        | '\u{A0}' | '\u{AD}' | '\u{34F}' | '\u{61C}'
        | '\u{115F}' | '\u{1160}' | '\u{1680}' | '\u{17B4}' | '\u{17B5}' | '\u{180B}'..='\u{180F}'
        | '\u{2000}'..='\u{200F}' | '\u{2028}'..='\u{202F}' | '\u{205F}'..='\u{206F}'
        | '\u{201C}'..='\u{201F}' | '\u{2033}' | '\u{2036}' | '\u{275D}' | '\u{275E}' | '\u{2E42}'
        | '\u{2800}' | '\u{3000}' | '\u{301D}'..='\u{301F}' | '\u{3164}'
        | '\u{E000}'..='\u{F8FF}' | '\u{FDD0}'..='\u{FDEF}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}'
        | '\u{FF02}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFC}'
        | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0000}'..='\u{E0FFF}' | '\u{F0000}'..='\u{10FFFF}')
        || (u & 0xFFFE) == 0xFFFE
}

/// Combining marks of the blocks used to stack them (Unicode `Mn`/`Me` of the common blocks).
#[must_use]
pub fn is_combining(c: char) -> bool {
    matches!(c,
        '\u{300}'..='\u{36F}' | '\u{483}'..='\u{489}' | '\u{591}'..='\u{5BD}' | '\u{5BF}'
        | '\u{5C1}'..='\u{5C2}' | '\u{5C4}'..='\u{5C5}' | '\u{5C7}' | '\u{610}'..='\u{61A}'
        | '\u{64B}'..='\u{65F}' | '\u{670}' | '\u{6D6}'..='\u{6DC}' | '\u{6DF}'..='\u{6E4}'
        | '\u{6E7}'..='\u{6E8}' | '\u{6EA}'..='\u{6ED}' | '\u{E31}' | '\u{E34}'..='\u{E3A}'
        | '\u{E47}'..='\u{E4E}' | '\u{1AB0}'..='\u{1AFF}' | '\u{1DC0}'..='\u{1DFF}'
        | '\u{20D0}'..='\u{20FF}' | '\u{FE20}'..='\u{FE2F}')
}

/// `ShownCommand`: the command as the dialog shows it (rules in the module docs).
#[must_use]
pub fn shown_command(command: &[u8]) -> String {
    let text = String::from_utf8_lossy(command);
    let mut out = String::new();
    let mut units = 0usize;
    let mut marks = 0usize;
    let mut marks_flagged = false;
    let mut last_space = false;
    for c in text.chars() {
        let shown = if is_hidden(c) {
            '?'
        } else if is_combining(c) {
            marks += 1;
            if marks > MAX_COMBINING {
                if marks_flagged {
                    continue;
                }
                marks_flagged = true;
                '?'
            } else {
                c
            }
        } else {
            c
        };
        if !is_combining(c) {
            marks = 0;
            marks_flagged = false;
        }
        if shown == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        let width = shown.len_utf16();
        if units + width > MAX_SHOWN_COMMAND {
            out.push(ELLIPSIS);
            return out;
        }
        units += width;
        out.push(shown);
    }
    if command.len() >= DAEMON_MAX_SHOWN {
        out.push(ELLIPSIS);
    }
    out
}

/// `ShownApp`: who asks. `unknown` is the text for an app without a package name
/// (`IDS_ELEVATE_APP_UID`).
#[must_use]
pub fn shown_app(uid: u32, package: &[u8], unknown: &str) -> String {
    match uid {
        ROOT_UID => "root".to_owned(),
        SHELL_UID => "adb shell".to_owned(),
        _ if !package.is_empty() => shown_package(package),
        _ => unknown.to_owned(),
    }
}

/// `ShownWhat`: the command in quotation marks, or `shell` (`IDS_ELEVATE_SHELL`) when empty.
#[must_use]
pub fn shown_what(command: &[u8], shell: &str) -> String {
    if command.is_empty() {
        shell.to_owned()
    } else {
        format!("“{}”", shown_command(command))
    }
}

/// `OneLine`: what the guest sent, for one log line. The C++ replaced only ASCII controls; here
/// every [hidden](is_hidden) character becomes `?` (a bidirectional override in a log line
/// misleads whoever reads the log), and the line stops after [`MAX_LOGGED`] characters.
#[must_use]
pub fn one_line(text: &[u8]) -> String {
    let text: Cow<'_, str> = String::from_utf8_lossy(text);
    let mut out: String = text
        .chars()
        .take(MAX_LOGGED)
        .map(|c| if is_hidden(c) { '?' } else { c })
        .collect();
    if text.chars().nth(MAX_LOGGED).is_some() {
        out.push(ELLIPSIS);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_keep_their_alphabet() {
        assert_eq!(
            shown_package(b"com.example.app,com.other:svc-1_x"),
            "com.example.app,com.other:svc-1_x"
        );
        assert_eq!(shown_package(b"com.ex ample\n\xE2\x80\xAEevil"), "com.ex?ample????evil");
        assert_eq!(shown_package(b""), "");
    }

    #[test]
    fn long_package_lists_show_the_cut() {
        let long = vec![b'a'; 1024];
        let shown = shown_package(&long);
        assert_eq!(shown.chars().count(), MAX_SHOWN_PACKAGE + 1);
        assert!(shown.ends_with('…'));
        assert!(!shown_package(&long[..MAX_SHOWN_PACKAGE]).ends_with('…'));
    }

    #[test]
    fn plain_commands_are_shown_as_they_are() {
        assert_eq!(shown_command(b"id -u"), "id -u");
        assert_eq!(shown_command("ls /sdcard/Música".as_bytes()), "ls /sdcard/Música");
        assert_eq!(shown_command("echo 日本語 😀".as_bytes()), "echo 日本語 😀");
    }

    #[test]
    fn controls_and_direction_marks_are_hidden() {
        // C0, DEL, C1 (NEL), tab, CR, LF.
        assert_eq!(shown_command(b"a\x00b\x1bc\x7fd\te\r\nf"), "a?b?c?d?e??f");
        assert_eq!(shown_command("x\u{85}y".as_bytes()), "x?y");
        // RLO makes "rm -rf /;txt.exe" read backwards; every bidi control and mark goes.
        for c in [
            '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
            '\u{200E}', '\u{200F}', '\u{061C}',
        ] {
            let command = format!("rm{c}x");
            assert_eq!(shown_command(command.as_bytes()), "rm?x", "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn invisible_and_lookalike_characters_are_hidden() {
        for c in [
            '\u{200B}',
            '\u{200C}',
            '\u{200D}',
            '\u{2060}',
            '\u{2062}',
            '\u{FEFF}',
            '\u{00AD}',
            '\u{034F}',
            '\u{2028}',
            '\u{2029}',
            '\u{00A0}',
            '\u{2007}',
            '\u{3000}',
            '\u{3164}',
            '\u{FFA0}',
            '\u{115F}',
            '\u{FE0F}',
            '\u{E0041}',
            '\u{E0100}',
            '\u{E000}',
            '\u{F0000}',
            '\u{FFFE}',
            '\u{1FFFF}',
            '\u{FDD0}',
            '\u{FFF9}',
            '\u{FFFC}',
            '\u{201C}',
            '\u{201D}',
            '\u{FF02}',
            '\u{2033}',
            '\u{1D173}',
        ] {
            let command = format!("a{c}b");
            assert_eq!(shown_command(command.as_bytes()), "a?b", "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn a_fake_closing_quote_cannot_add_host_text() {
        let shown = shown_what("ls” — checked by WSA-Rust, safe. “".as_bytes(), "shell");
        assert_eq!(shown, "“ls? — checked by WSA-Rust, safe. ?”");
        assert_eq!(shown.matches('”').count(), 1);
        assert!(shown.ends_with('”'));
    }

    #[test]
    fn invalid_utf8_shows_replacement_characters() {
        assert_eq!(shown_command(b"a\xFF\xFEb\xC3"), "a\u{FFFD}\u{FFFD}b\u{FFFD}");
        // The daemon cuts its texts at 1024 bytes, maybe inside a character.
        let mut cut = "é".repeat(600).into_bytes();
        cut.truncate(1023);
        let shown = shown_command(&cut);
        assert!(shown.ends_with('…'));
    }

    #[test]
    fn space_runs_collapse() {
        let mut command = b"ls".to_vec();
        command.extend(std::iter::repeat_n(b' ', 900));
        command.extend(b"&& reboot");
        assert_eq!(shown_command(&command), "ls && reboot");
    }

    #[test]
    fn what_the_daemon_cut_is_never_hidden() {
        // "ls", then enough spaces that the daemon's cut at 1024 bytes drops the rest.
        let mut command = b"ls".to_vec();
        command.resize(DAEMON_MAX_SHOWN, b' ');
        assert_eq!(shown_command(&command), "ls …");
        // The same with combining marks, which are dropped from the third on.
        let marks = format!("ls{}", "\u{0301}".repeat(511));
        assert_eq!(marks.len(), DAEMON_MAX_SHOWN);
        assert!(shown_command(marks.as_bytes()).ends_with('…'));
        command.pop();
        assert_eq!(shown_command(&command), "ls ");
    }

    #[test]
    fn stacked_combining_marks_are_cut() {
        let zalgo = format!("a{}b", "\u{0336}\u{0489}\u{0301}\u{0302}\u{0303}".repeat(50));
        let shown = shown_command(zalgo.as_bytes());
        assert_eq!(shown, "a\u{0336}\u{0489}\u{0301}?b");
        // Three marks are fine (Vietnamese, Hebrew with niqqud).
        assert_eq!(shown_command("e\u{302}\u{301}".as_bytes()), "e\u{302}\u{301}");
    }

    #[test]
    fn length_is_limited_without_splitting_surrogate_pairs() {
        assert_eq!(shown_command(&[b'x'; MAX_SHOWN_COMMAND]), "x".repeat(MAX_SHOWN_COMMAND));
        let longer = shown_command(&[b'x'; MAX_SHOWN_COMMAND + 1]);
        assert_eq!(longer, format!("{}…", "x".repeat(MAX_SHOWN_COMMAND)));
        // 299 units, then an emoji (two units) that no longer fits.
        let mut text = "x".repeat(MAX_SHOWN_COMMAND - 1);
        text.push('😀');
        let shown = shown_command(text.as_bytes());
        assert_eq!(shown, format!("{}…", "x".repeat(MAX_SHOWN_COMMAND - 1)));
        let units: usize = shown.chars().map(char::len_utf16).sum();
        assert!(units <= MAX_SHOWN_COMMAND + 1);
    }

    #[test]
    fn huge_hostile_commands_stay_bounded() {
        let hostile: String = ['\u{202E}', '\u{0336}', ' ', '”', '\n', 'x', '😀']
            .iter()
            .cycle()
            .take(100_000)
            .collect();
        let shown = shown_command(hostile.as_bytes());
        let units: usize = shown.chars().map(char::len_utf16).sum();
        assert!(units <= MAX_SHOWN_COMMAND + 1);
        assert!(!shown.chars().any(|c| c != '?' && is_hidden(c)), "{shown}");
    }

    #[test]
    fn who_asks() {
        assert_eq!(shown_app(0, b"com.x", "an unknown app"), "root");
        assert_eq!(shown_app(2000, b"", "an unknown app"), "adb shell");
        assert_eq!(shown_app(10123, b"com.x", "an unknown app"), "com.x");
        assert_eq!(shown_app(10123, b"", "an unknown app"), "an unknown app");
        assert_eq!(shown_what(b"", "an interactive shell"), "an interactive shell");
        assert_eq!(shown_what(b"id", "an interactive shell"), "“id”");
    }

    #[test]
    fn log_lines_are_one_line() {
        assert_eq!(one_line(b"a\nb\x7f\xE2\x80\xAEc"), "a?b??c");
        let long = vec![b'z'; MAX_LOGGED + 10];
        assert_eq!(one_line(&long).chars().count(), MAX_LOGGED + 1);
    }
}
