// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The programs these commands run, with the environment the person has, not the one cargo adds to it.

use crate::error::{Error, Result, fail};
use std::env;
use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

/// A program of the PATH. `cargo xtask` gives this process variables of its own (`CARGO_PKG_*`,
/// `RUSTUP_TOOLCHAIN`, folders in `LD_LIBRARY_PATH`): a build of AOSP or of the kernel must not see them.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    if env::var_os("CARGO_MANIFEST_DIR").is_none() {
        return command;
    }
    for (name, _) in env::vars_os() {
        if name.to_str().is_some_and(from_cargo) {
            command.env_remove(name);
        }
    }
    if let Some(paths) = env::var_os("LD_LIBRARY_PATH") {
        let built = env::current_exe().ok().and_then(|e| e.parent().map(Path::to_owned));
        let rustup = env::var_os("RUSTUP_HOME").map(|home| Path::new(&home).join("toolchains"));
        let added = |path: &Path| {
            built.as_deref().is_some_and(|b| path.starts_with(b))
                || rustup.as_deref().is_some_and(|r| path.starts_with(r))
                || path.to_string_lossy().contains("/.rustup/toolchains/")
        };
        let kept: Vec<_> = env::split_paths(&paths).filter(|p| !added(p)).collect();
        match env::join_paths(&kept) {
            Ok(paths) if !paths.is_empty() => command.env("LD_LIBRARY_PATH", paths),
            _ => command.env_remove("LD_LIBRARY_PATH"),
        };
    }
    command
}

fn from_cargo(name: &str) -> bool {
    const NAMES: [&str; 8] = [
        "CARGO",
        "CARGO_BIN_NAME",
        "CARGO_CRATE_NAME",
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_LINKS",
        "CARGO_MANIFEST_PATH",
        "RUSTUP_TOOLCHAIN",
        "RUST_RECURSION_COUNT",
    ];
    NAMES.contains(&name) || name.starts_with("CARGO_PKG_")
}

fn name(command: &Command) -> String {
    command.get_program().to_string_lossy().into_owned()
}

pub fn failed(program: &str, status: ExitStatus) -> Error {
    let mut error = fail(format!("{program} failed ({status})"));
    // The exit code of the program is the one of this command, as `set -e` made it.
    if let Some(code) = status.code().and_then(|c| u8::try_from(c).ok()).filter(|c| *c != 0) {
        error.code = code;
    }
    error
}

/// Runs a program that must succeed; its output goes to the console.
pub fn run(command: &mut Command) -> Result<()> {
    let program = name(command);
    let status = command.status().map_err(|e| fail(format!("{program}: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(failed(&program, status))
    }
}

/// Whether a program succeeds; nothing of it is shown.
pub fn succeeds(command: &mut Command) -> Result<bool> {
    let program = name(command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .map_err(|e| fail(format!("{program}: {e}")))
}

/// The standard output of a program that must succeed, without the line end; its errors are shown.
pub fn text(command: &mut Command) -> Result<String> {
    let program = name(command);
    let output = command
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| fail(format!("{program}: {e}")))?;
    if !output.status.success() {
        return Err(failed(&program, output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches('\n')
        .to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_variables_cargo_sets_are_taken_out() {
        for name in ["CARGO", "CARGO_PKG_NAME", "RUSTUP_TOOLCHAIN"] {
            assert!(from_cargo(name));
        }
        for name in ["CARGO_HOME", "CARGO_TARGET_DIR", "RUSTUP_HOME", "PATH"] {
            assert!(!from_cargo(name));
        }
    }
}
