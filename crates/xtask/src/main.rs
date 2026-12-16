// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask`: the release tooling of WSA-Rust.
//!
//! - `package`: the components of a release and its `manifest.json` (port of
//!   `scripts/android/package-release.sh`, which stays the reference);
//! - `app`: the Windows program's Setup in the manifest;
//! - `catalog`: `manifest.cat`, ready to be signed;
//! - `check`: a finished release folder, read with the code the product reads it with.
//!
//! Nothing here signs, uploads or writes outside the release folder it is given.
#![forbid(unsafe_code)]

mod adb;
mod app;
mod args;
mod catalog;
mod check;
mod component;
mod device_host;
mod dex;
mod error;
mod google;
mod hash;
mod image;
mod manifest_text;
mod package;
mod tar;
#[cfg(test)]
mod tests;
mod tools;
mod vendor;
mod windows;

use crate::error::{Result, usage};
use std::process::ExitCode;

const HELP: &str = "\
Release tooling of WSA-Rust. Nothing is signed or uploaded.

cargo xtask package --images <dir> --wsa <dir> --initrd <file> --out <dir> --version <v>
                    [--kernel <file>] [--android <text>] [--variant <text>] [--base-url <url>]
                    [--wsapatch <file>] [--overlay <dir>] [--arch x64|arm64] [--vendor-audio <file>]
                    [--kernelsu \"<tag> <version>\"] [--wsl <distribution>] [--vendor-as-is]
    The components (.zst) and manifest.json, as scripts/android/package-release.sh writes them (its
    header explains the options). The vendor image is cleaned with qemu-img and e2fsprogs: from the
    PATH, or on Windows those of a WSL distribution with --wsl. Without them x64 stops, unless
    --vendor-as-is packs the image as unpacked.

cargo xtask app --manifest <manifest.json> --msi <WSA-Rust.msi> --version <v> [--minimum <v>]
                [--url <url>] [--allow-unsigned]
    Writes the \"app\" entry of the manifest for a Setup signed by the publisher.

cargo xtask catalog --manifest <manifest.json>
    Writes manifest.cat next to the manifest (version 2.0, SHA-256) and says how to sign it. Windows.

cargo xtask check --dir <release> [--allow-unsigned]
    Reads every file of a release as WSA-Rust does: sizes, SHA-256, streams, archive paths, Setup,
    catalog.";

/// A group of commands: its help, and what runs one of them.
type Group = (&'static str, fn(&str, &[String]) -> Option<Result<()>>);

const GROUPS: [Group; 5] = [
    (windows::HELP, windows::command),
    (image::HELP, image::command),
    (google::HELP, google::command),
    (dex::HELP, dex::command),
    (adb::HELP, adb::command),
];

fn help() -> String {
    let groups = GROUPS.iter().map(|(help, _)| *help).filter(|h| !h.is_empty());
    std::iter::once(HELP).chain(groups).collect::<Vec<_>>().join("\n\n")
}

fn run(args: &[String]) -> Result<()> {
    let Some((command, rest)) = args.split_first() else {
        return Err(usage(format!("a command is required\n\n{}", help())));
    };
    match command.as_str() {
        "package" => package::command(rest),
        "app" => app::command(rest),
        "catalog" => catalog::command(rest),
        "check" => check::command(rest),
        "help" | "--help" | "-h" => {
            println!("{}", help());
            Ok(())
        }
        other => GROUPS
            .iter()
            .find_map(|(_, command)| command(other, rest))
            .unwrap_or_else(|| Err(usage(format!("unknown command {other}\n\n{}", help())))),
    }
}

fn main() -> ExitCode {
    let mut args = Vec::new();
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(arg) => args.push(arg),
            Err(arg) => {
                eprintln!("argument is not Unicode: {}", arg.display());
                return ExitCode::from(2);
            }
        }
    }
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(e.code)
        }
    }
}
