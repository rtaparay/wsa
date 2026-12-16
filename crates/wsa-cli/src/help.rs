// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The `--help` content and its layout: `HelpRows`, `WrapWords`, `Justify` and `HelpText` of
//! `legacy/src/app/Cli.cpp`, byte for byte.
//!
//! The rows are the C++ ones with the intended differences of the Rust app's own identity:
//!
//! - the product is WSA-Rust and the executable WSA-Rust.exe: every "WSA-Next" of the C++ rows
//!   reads "WSA-Rust" (same length, so the layout is unchanged), also the folder
//!   `LocalCache\WSA-Rust data before restore` (`wsa_core::backup::previous_folder_name`) and the
//!   local source `http://localhost/wsa-rust`;
//! - `--dir` names the Rust app's default folder (`%ProgramFiles%\WSA`, [`crate::INSTALL_FOLDER`]);
//! - the title carries this build's version.
//!
//! The golden tests in `tests/help.rs` read the C++ table from `legacy/src/app/Cli.cpp`, apply
//! exactly these substitutions and compare.

use crate::{APP_TITLE, APP_VERSION, EXE_NAME};

/// The kind of a help row (`HelpRow::Kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelpKind {
    /// The first line, bold.
    Title,
    /// A topic, bold, after an empty line, with a colon.
    Heading,
    /// A command and its description beside it (or below it).
    Command,
    /// A paragraph after an empty line.
    Text,
}

/// One row of the help (`WN::Cli::HelpRow`), for the console and the GUI's Help > Command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpRow {
    /// What the row is.
    pub kind: HelpKind,
    /// [`HelpKind::Command`]: the command with its arguments; empty otherwise.
    pub command: String,
    /// The description of a command, or the line itself.
    pub text: String,
}

fn title(text: String) -> HelpRow {
    HelpRow {
        kind: HelpKind::Title,
        command: String::new(),
        text,
    }
}

fn heading(text: &str) -> HelpRow {
    HelpRow {
        kind: HelpKind::Heading,
        command: String::new(),
        text: text.to_owned(),
    }
}

fn line(text: String) -> HelpRow {
    HelpRow {
        kind: HelpKind::Text,
        command: String::new(),
        text,
    }
}

fn command(name: &str, text: impl Into<String>) -> HelpRow {
    HelpRow {
        kind: HelpKind::Command,
        command: name.to_owned(),
        text: text.into(),
    }
}

/// `HelpRows`: the help as rows; `default_folder` is the default install folder the `--dir` row
/// names (`Core::DefaultFolder()`).
#[must_use]
pub fn help_rows(default_folder: &str) -> Vec<HelpRow> {
    vec![
        title(format!(
            "{APP_TITLE} {APP_VERSION} - Windows Subsystem for Android with Android 15"
        )),
        line(format!(
            "Usage: {EXE_NAME} <command> [options]   (no command: graphical interface)"
        )),
        heading("Installation"),
        command(
            "status",
            "Windows, Virtual Machine Platform, developer mode, installed WSA",
        ),
        command("check", "read the release manifest and show what would be downloaded"),
        command(
            "install",
            "download, verify, unpack and register WSA-Rust (administrator)",
        ),
        command(
            "verify [folder]",
            "check that the installed Android is an official release, unchanged",
        ),
        command(
            "uninstall",
            "remove WSA-Rust; Android apps and data stay for the next installation",
        ),
        command(
            "uninstall --all",
            concat!(
                "remove everything: also Android apps and data, their Start menu entries and associations, WSA-Rust's ",
                "settings; developer mode and Virtual Machine Platform are turned off again if WSA-Rust turned them on ",
                "(administrator). Installed with WSA-Rust Setup (WSA-Rust.msi): Windows Installer removes it",
            ),
        ),
        command("version", "print the version"),
        heading("Android"),
        command(
            "launch",
            "start Android with the app chosen for it (launch-app), else the Play Store or Android's Settings",
        ),
        command(
            "launch-app [<package>|default]",
            concat!(
                "the app that launch and the Launch button open: any app WSA can open (see the apps panel), a launcher ",
                "such as Lawnchair too (its home screen opens in a window, the apps started from it in windows of their ",
                "own; leave Microsoft's home app Android's default). default: the Play Store, or Android's Settings. ",
                "In the window: right-click an app in the apps panel > Use for the Launch button",
            ),
        ),
        command(
            "settings",
            "open Android's own settings (networks, the SIM, apps, storage)",
        ),
        command(
            "files",
            "open Android's own file manager (Downloads, shared storage, the PC's drives and folders in /sdcard/PC)",
        ),
        command(
            "stop",
            "stop WSA and free its memory, nothing is removed; it starts again with the next Android app (administrator)",
        ),
        command(
            "keep-running [on|off]",
            concat!(
                "keep Android running in the background (off by default): apps without a window go on working until WSA ",
                "is stopped, and WSA starts with Windows (WSA's \"Continuous\" subsystem resources; turns auto-stop off)",
            ),
        ),
        command(
            "auto-stop [on|off]",
            concat!(
                "stop WSA as soon as the last Android window closes (off by default: WSA stops on its own after a while; ",
                "music and Bluetooth audio from apps without a window would end too)",
            ),
        ),
        command(
            "memory [default|<GB>]",
            "the memory of WSA's VM (WSA's own setting), from Android's next start",
        ),
        command(
            "developer-mode [on|off|settings]",
            concat!(
                "WSA's developer mode (adb at 127.0.0.1:58526): on/off from Android's next start; settings opens WSA ",
                "Settings' page, which switches it at once",
            ),
        ),
        command(
            "proxy [on|off]",
            concat!(
                "Android follows the proxy Windows uses (off by default): while Windows uses an HTTP proxy (set by hand, ",
                "by a script or detected), Android's connections go through it; the status shows the proxy found now",
            ),
        ),
        command(
            "register",
            concat!(
                "register this PC with Google Play: the background host copies the device ID and opens Google's page ",
                "(Android is started first when it has not handed the ID over yet)",
            ),
        ),
        command(
            "refresh-google-play",
            concat!(
                "have Android check in with Google at once, say until when Google allows the device ID, and clear the ",
                "cached verdict (exit code 1: not allowed)",
            ),
        ),
        heading("Android apps"),
        command("apps", "the apps installed by the user: name, package, version code"),
        command(
            "install-apk <file>",
            concat!(
                "install or update an Android app from an .apk, .apks or .apkm (split APKs) or .xapk file (with its OBB ",
                "game data) through the background host: no developer mode, no adb; Android is started when it is not running",
            ),
        ),
        command(
            "apk-info <file>",
            "what install-apk would install from that file: the app, its APKs and OBBs",
        ),
        command("uninstall-apk <package> --yes", "remove such an app (with its data)"),
        command(
            "clear-data <package> --yes",
            "clear an app's data, as Android's Settings > Apps > Storage does",
        ),
        command(
            "share [--package <package>] <file>...",
            concat!(
                "hand files to an Android app as Android shares files (a menu of the apps without --package; Explorer: ",
                "Send to > Android app)",
            ),
        ),
        command(
            "apps-in-windows [on|off]",
            concat!(
                "Android apps in the Start menu and in Settings > Apps (on by default; off: they stay installed in Android ",
                "and in WSA-Rust's apps panel)",
            ),
        ),
        command(
            "apps-folder [<name>|off]",
            concat!(
                "keep the Start menu entries of Android apps in one Start menu folder (none by default; off: back in the ",
                "Start menu itself)",
            ),
        ),
        heading("Files, drives and backups"),
        command(
            "share-folders [on|off]",
            concat!(
                "WSA's Share user folders: Android shows your Windows user folder as /sdcard/Windows (off by default; ",
                "from Android's next start)",
            ),
        ),
        command(
            "windows-folders [drives on|off | add <folder> | remove <folder>]",
            concat!(
                "Windows drives and folders in Android while WSA runs: every local drive (off by default) at /sdcard/PC/C, ",
                "/sdcard/PC/D..., and the folders added at /sdcard/PC/<name>, with your rights but not an administrator's",
            ),
        ),
        command(
            "android-drive [on|off]",
            "Android's storage (/sdcard) as a drive in Windows while WSA runs (off by default; Windows 11 24H2 or later)",
        ),
        command(
            "backup <folder>",
            concat!(
                "copy Android's data (apps, accounts, files) into a new folder there; WSA stops while its disks are copied ",
                "(administrator)",
            ),
        ),
        command(
            "restore <folder> --yes",
            concat!(
                "put such a backup in place of Android's data; the replaced data stays in LocalCache\\WSA-Rust data before ",
                "restore until the next restore (administrator)",
            ),
        ),
        command(
            "discard-previous --yes",
            "delete that replaced data once the restored Android works",
        ),
        heading("Devices"),
        command(
            "bluetooth",
            "give Android the PC's Bluetooth adapter until Ctrl+C (administrator)",
        ),
        command(
            "bluetooth --list-vms",
            "what the Host Compute Service reports (diagnostics)",
        ),
        command(
            "nfc [on|off|--list-readers]",
            "give Android the PC's NFC reader (off by default)",
        ),
        command("nfc reader <auto|name>", "select a PC/SC reader by its full name"),
        command(
            "usb --list [--all]",
            "the PC's USB devices and their ids (--all: also the blocked ones)",
        ),
        command("usb --status", "whether a USB device is in Android now"),
        command("usb --attach <id>", "give Android that USB device (administrator)"),
        command("usb --detach", "give it back to Windows (administrator)"),
        command(
            "usb --switch-driver <id>",
            "change a compatible USB driver explicitly; --restore-driver <id> puts the previous one back (administrator)",
        ),
        command(
            "hello",
            "bridge Windows Hello (fingerprint/PIN) to Android until Ctrl+C (administrator)",
        ),
        command(
            "hello --check",
            "check whether Windows Hello is configured for this Windows account",
        ),
        command(
            "hello --test",
            "prompt Windows Hello right now to verify the reader/PIN",
        ),
        command(
            "hello remember [off|5|30|lock] [--yes]",
            concat!(
                "let Android apps that ask for a fingerprint in without asking again for 5 or 30 minutes, or until Windows ",
                "is locked, after one Windows Hello confirmation (off by default; locking Windows always ends it; root ",
                "still asks every time)",
            ),
        ),
        command(
            "modem",
            "the PC's modem as Android sees it: SIM, network, signal, SMS centre (diagnostics)",
        ),
        command(
            "keymapper [on|off]",
            concat!(
                "keys and the mouse as fingers for games that have a key map (on by default; F12 in the game turns its key ",
                "map on and off)",
            ),
        ),
        heading("Root"),
        command(
            "elevation [on|off]",
            concat!(
                "root for Android apps: an app runs \"0 [command]\" (root is uid 0) and Windows Hello confirms every ",
                "request on this PC (off by default)",
            ),
        ),
        command(
            "elevation su on|off",
            "also offer root apps the name they look for, su (a link to 0)",
        ),
        command(
            "elevation magisk on|off",
            concat!(
                "root through the official Magisk instead (downloaded from topjohnwu's GitHub releases and checked): su ",
                "for the apps granted in Magisk, Zygisk, modules",
            ),
        ),
        command(
            "elevation kernelsu on|off",
            concat!(
                "root through KernelSU-Next instead of Magisk (releases that list it): its kernel module is in the signed ",
                "images, its official manager comes from its GitHub release, checked; su for the apps granted in the ",
                "manager, modules",
            ),
        ),
        heading("Graphics"),
        command(
            "gles31 [on|off]",
            concat!(
                "OpenGL ES 3.1 for Android apps (experimental, off by default; from Android's next start): OpenGL ES on ",
                "ANGLE's Vulkan backend",
            ),
        ),
        command(
            "vulkan-apps [on|off]",
            concat!(
                "Vulkan for Android apps (experimental, off by default; from Android's next start), on WSA's own D3D12 path ",
                "(WSA's Vulkan driver option); for games and benchmarks: Chrome then draws through it too, and on ",
                "non-Intel GPUs its videos stay black",
            ),
        ),
        heading("Translations and Setup"),
        command(
            "lng-export <file>",
            "write the English strings (start of a translation)",
        ),
        command("lng-check [file]", "coverage and placeholder check of language files"),
        command(
            "msi stop-hosts | msi uninstall <SID> [--all]",
            concat!(
                "used by WSA-Rust Setup (LocalSystem): stop the background host in every session; remove WSA-Rust as the ",
                "user who removes Setup, without a second UAC prompt",
            ),
        ),
        heading("Options"),
        command(
            "--source <s>",
            "local (http://localhost/wsa-rust), mirror (kvc.pl), github, or the URL of a manifest.json",
        ),
        command("--dir <folder>", format!("install folder (default {default_folder})")),
        command(
            "--files-only",
            "install: files only, do not touch the Windows registration",
        ),
        command("--keep-downloads", "install: keep the compressed downloads"),
        command(
            "--older",
            concat!(
                "install: go back to the source's release when it is older than the installed one (without it, an older ",
                "release is not installed)",
            ),
        ),
        command(
            "--yes",
            concat!(
                "install: accept the questions (developer mode, Virtual Machine Platform, replacing WSA from the Microsoft ",
                "Store); uninstall: confirm",
            ),
        ),
        command("--no-progress", "no progress bar"),
        line("Exit codes: 0 ok, 1 failed, 2 usage, 3 unavailable, 4 canceled, 5 restart Windows to finish".to_owned()),
    ]
}

/// `WrapWords`: greedy word wrap into lines of at most `width` characters; a longer word gets a
/// line of its own. Lines are character ranges of `text`.
fn wrap_words(text: &[char], width: usize) -> Vec<&[char]> {
    let find_space = |from: usize| {
        text[from.min(text.len())..]
            .iter()
            .position(|&c| c == ' ')
            .map(|p| p + from)
    };
    let mut lines = Vec::new();
    let mut start = 0;
    loop {
        while start < text.len() && text[start] == ' ' {
            start += 1;
        }
        if start >= text.len() {
            break;
        }
        let mut end = start;
        let mut next = start;
        loop {
            let space = find_space(next);
            let word_end = space.unwrap_or(text.len());
            if word_end - start > width && end > start {
                break; // the word goes to the next line
            }
            end = word_end;
            match space {
                Some(s) if word_end - start <= width => next = s + 1,
                _ => break,
            }
        }
        lines.push(&text[start..end]);
        start = end;
    }
    lines
}

/// `Justify`: a wrapped line justified to `width`, its spaces spread out, the left gaps taking the
/// extra ones. A line of one word, or one that already fills the width, stays as it is.
fn justify(line: &[char], width: usize) -> String {
    let words: Vec<&[char]> = line.split(|&c| c == ' ').filter(|w| !w.is_empty()).collect();
    let letters: usize = words.iter().map(|w| w.len()).sum();
    if words.len() < 2 || letters + words.len() > width {
        return line.iter().collect();
    }
    let gaps = words.len() - 1;
    let spaces = width - letters;
    let mut out = String::new();
    for (i, word) in words.iter().enumerate() {
        out.extend(word.iter());
        if i < gaps {
            let n = spaces / gaps + usize::from(i < spaces % gaps);
            out.extend(std::iter::repeat_n(' ', n));
        }
    }
    out
}

/// `HelpText`: `rows` laid out for `width` columns (clamped to 40-120; the last column stays empty
/// so a console never wraps on its own). With `color`, VT colours: commands in Android green, their
/// arguments dimmer, headings bold. Descriptions start at column 28 (below their command, indented
/// by 6, when fewer than 72 columns are usable) and are justified except for their last line.
#[must_use]
pub fn help_text_of(rows: &[HelpRow], width: usize, color: bool) -> String {
    const INDENT: usize = 2;
    const COLUMN: usize = 28;
    let columns = width.clamp(40, 120) - 1;
    let narrow = columns < 72; // descriptions always below their command
    let at = if narrow { INDENT + 4 } else { COLUMN };
    let (reset, bold) = if color { ("\x1b[0m", "\x1b[1m") } else { ("", "") };
    let name = if color { "\x1b[38;2;61;220;132m" } else { "" }; // Android green, as in the GUI
    let args = if color { "\x1b[38;2;150;205;170m" } else { "" }; // the arguments, dimmer
    let spaces = |n: usize| " ".repeat(n);
    let mut out = String::new();
    for row in rows {
        match row.kind {
            HelpKind::Title => {
                out.push_str(bold);
                out.push_str(&row.text);
                out.push_str(reset);
                out.push('\n');
            }
            HelpKind::Heading => {
                out.push('\n');
                out.push_str(bold);
                out.push_str(&row.text);
                out.push(':');
                out.push_str(reset);
                out.push('\n');
            }
            HelpKind::Text => {
                out.push('\n');
                let text: Vec<char> = row.text.chars().collect();
                for part in wrap_words(&text, columns) {
                    out.extend(part.iter());
                    out.push('\n');
                }
            }
            HelpKind::Command => {
                let command: Vec<char> = row.command.chars().collect();
                let split = command.iter().position(|&c| c == ' ').unwrap_or(command.len());
                out.push_str(&spaces(INDENT));
                out.push_str(name);
                out.extend(command[..split].iter());
                out.push_str(args);
                out.extend(command[split..].iter());
                out.push_str(reset);
                let text: Vec<char> = row.text.chars().collect();
                let lines = wrap_words(&text, columns - at);
                let shown = |i: usize| -> String {
                    if i + 1 < lines.len() {
                        justify(lines[i], columns - at)
                    } else {
                        lines[i].iter().collect()
                    }
                };
                let mut i = 0;
                let used = INDENT + command.len();
                if !narrow && used + 2 <= at && !lines.is_empty() {
                    // room beside the command
                    out.push_str(&spaces(at - used));
                    out.push_str(&shown(0));
                    i = 1;
                }
                out.push('\n');
                while i < lines.len() {
                    out.push_str(&spaces(at));
                    out.push_str(&shown(i));
                    out.push('\n');
                    i += 1;
                }
            }
        }
    }
    out
}

/// `HelpText` of this build's rows.
#[must_use]
pub fn help_text(width: usize, color: bool, default_folder: &str) -> String {
    help_text_of(&help_rows(default_folder), width, color)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    fn wrap(s: &str, width: usize) -> Vec<String> {
        let c = chars(s);
        wrap_words(&c, width).into_iter().map(|l| l.iter().collect()).collect()
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("aa bb cc", 5), ["aa bb", "cc"]);
        assert_eq!(wrap("  aa   bb  ", 20), ["aa   bb  "]); // trailing spaces stay, as in the C++
        assert_eq!(wrap("aaaaaaaa bb", 5), ["aaaaaaaa", "bb"]);
        assert_eq!(wrap("bb aaaaaaaa", 5), ["bb", "aaaaaaaa"]);
        assert_eq!(wrap("", 5), Vec::<String>::new());
        assert_eq!(wrap("   ", 5), Vec::<String>::new());
        assert_eq!(wrap("abcde", 5), ["abcde"]);
        assert_eq!(wrap("ab cd", 5), ["ab cd"]);
    }

    #[test]
    fn justification() {
        assert_eq!(justify(&chars("a b c"), 9), "a   b   c");
        assert_eq!(justify(&chars("a b c"), 8), "a   b  c");
        assert_eq!(justify(&chars("word"), 10), "word");
        assert_eq!(justify(&chars("ab cd"), 5), "ab cd");
    }

    #[test]
    fn colour_marks_command_and_arguments() {
        let rows = [command("usb --list [--all]", "x")];
        let text = help_text_of(&rows, 100, true);
        assert_eq!(
            text,
            "  \x1b[38;2;61;220;132musb\x1b[38;2;150;205;170m --list [--all]\x1b[0m        x\n"
        );
    }

    #[test]
    fn long_command_gets_its_description_below() {
        let rows = [command("windows-folders [drives on|off]", "short")];
        assert_eq!(
            help_text_of(&rows, 100, false),
            format!("  windows-folders [drives on|off]\n{}short\n", " ".repeat(28))
        );
    }

    #[test]
    fn narrow_puts_every_description_below() {
        let rows = [command("status", "the state")];
        assert_eq!(help_text_of(&rows, 50, false), "  status\n      the state\n");
    }
}
