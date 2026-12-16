// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A running WSA over adb: `deploy`, `appcompat` and `collect-play` (ports of `deploy-test.ps1`,
//! `appcompat-test.ps1` and `collect-play-apps.ps1` of `android/tools`).
//!
//! The commands only know WSA, Windows and the clock as [`host::Host`], so the tests run them
//! against a fake and never against the installation of the machine.

mod appcompat;
mod collect_play;
mod deploy;
mod host;
mod json;
mod privapp;
#[cfg(test)]
mod tests;
mod time;

use crate::error::{Result, usage};
use std::path::Path;

/// The commands of this group, for `cargo xtask help`.
pub const HELP: &str = "\
cargo xtask deploy --images <dir> [--wsa <dir>] [--backup <dir>] [--vendor <vhdx>] [--kernel <file>]
                   [--initrd <file>] [--fresh-data] [--boot-timeout <seconds>]
    Puts freshly built images into a registered WSA 2407 for a test boot: stops WSA, moves the disks,
    kernel and initrd it replaces to a dated folder of --backup (C:\\backup\\wsa-deploy), copies the
    new ones to --wsa (C:\\wsa), starts WSA, waits for the boot (180 s) and saves logs and a health
    summary. --fresh-data also renames the user's data disks. Nothing is deleted. Administrator.

cargo xtask appcompat [--packages <a,b>] [--wait <seconds>] [--serial <address>] [--out <dir>]
    Starts the installed apps (all third-party ones, or --packages) one by one and reports how each
    runs: version, ABI, native code (native, ndk_translation, Houdini), window, crashes. A Markdown
    table and the logs go to a dated folder of --out (C:\\backup\\wsa-appcompat). Needs adb root.

cargo xtask collect-play [--serial <address>] [--out <dir>] [--dry-run] [--min-languages <n>]
    Takes the Google apps Google Play has updated on a running WSA, bit for bit, with play-apps.json,
    for the next image. Run it after \"Update all\" on a clean, signed-in installation that lists
    every language (--min-languages, 70). --dry-run only lists them.";

/// Where WSA's adb answers.
const SERIAL: &str = "127.0.0.1:58526";
/// What ends a line of the files written here, as in PowerShell's.
const NEWLINE: &str = if cfg!(windows) { "\r\n" } else { "\n" };

/// Runs `command` if it is one of this group.
pub fn command(command: &str, args: &[String]) -> Option<Result<()>> {
    match command {
        "deploy" => Some(deploy::command(args)),
        "appcompat" => Some(appcompat::command(args)),
        "collect-play" => Some(collect_play::command(args)),
        _ => None,
    }
}

/// A whole number given as an option.
fn number<T: std::str::FromStr>(name: &str, value: Option<&str>, default: T) -> Result<T> {
    match value {
        None => Ok(default),
        Some(text) => text
            .parse()
            .map_err(|_| usage(format!("{name} needs a whole number, not {text}"))),
    }
}

/// A package name may go into a command line of Android's shell: nothing in it needs quoting.
fn is_package_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'.')
}

/// `text` as lines that end as the files of this platform do; empty text stays an empty file.
fn file_lines(text: &str) -> String {
    text.lines().fold(String::with_capacity(text.len()), |mut out, line| {
        out.push_str(line);
        out.push_str(NEWLINE);
        out
    })
}

fn write(path: &Path, text: &str) -> Result<()> {
    use crate::error::At;
    std::fs::write(path, text).at(path)
}
