// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Programs of this machine or of the AOSP tree, each with an explicit list of arguments.

use crate::error::{Result, fail};
use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn started(command: &Command, e: &std::io::Error) -> crate::error::Error {
    fail(format!("{}: {e}", command.get_program().display()))
}

/// Runs a program that must succeed. What it says goes to the console; its standard output only if
/// `show`.
pub fn run(command: &mut Command, show: bool) -> Result<()> {
    if !show {
        command.stdout(Stdio::null());
    }
    let status = command.status().map_err(|e| started(command, &e))?;
    if !status.success() {
        let name = command.get_program().display().to_string();
        return Err(fail(format!("{name} failed ({status})")));
    }
    Ok(())
}

/// Runs a program and takes what it writes, whether it succeeds or not.
pub fn output(command: &mut Command) -> Result<Output> {
    command.stdin(Stdio::null()).output().map_err(|e| started(command, &e))
}

/// A command from its words (a program may come with its first arguments, as `java -jar x.jar`).
pub fn command(words: &[impl AsRef<OsStr>]) -> Command {
    let mut command = Command::new(words.first().map_or(OsStr::new(""), AsRef::as_ref));
    command.args(words.iter().skip(1));
    command
}

/// What `aapt2 dump badging` says about an APK; empty when it cannot read it.
pub fn badging(aapt2: &Path, apk: &Path) -> Result<String> {
    let output = output(Command::new(aapt2).args(["dump", "badging"]).arg(apk))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
