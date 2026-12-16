// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The repository's portable crates for Soong, and the check of the Rust daemons without an AOSP tree
//! (ports of `sync-crates.sh` and `check-daemons.sh` of `scripts/android`).

use super::files::{self, make_dir, make_parent, set_mode};
use super::process;
use crate::error::{At, Result, fail};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

/// The `*.rs` files of a folder, in name order.
fn sources(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).at(folder)? {
        let path = entry.at(folder)?.path();
        let name = path.file_name().map(OsStr::to_string_lossy).unwrap_or_default();
        if name.ends_with(".rs") && !name.starts_with('.') {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// Copies the sources of a portable crate of this repository for Soong: `crates/wsa-proto` (its Android.bp
/// is in `common/rust/wsa-proto`) and `crates/wsa-nci` (`wsa_x86_64/nfc/rust/wsa-nci`).
///
/// The copies have LF line endings. A file that did not change is left alone, so Soong does not build it
/// again.
pub fn sync(krate: &Path, to: &Path) -> Result<()> {
    let from = krate.join("src");
    if !from.join("lib.rs").is_file() {
        return Err(fail(format!("{} is missing", from.join("lib.rs").display())));
    }
    // Soong runs no build scripts, and the crate must build without any other one.
    if krate.join("build.rs").exists() {
        return Err(fail(format!("{} has a build.rs: Soong cannot run it", krate.display())));
    }
    make_dir(to)?;
    for file in sources(to)? {
        // Modules the crate no longer has.
        if !file.file_name().is_some_and(|name| from.join(name).is_file()) {
            files::remove(&file)?;
        }
    }
    for file in sources(&from)? {
        let Some(name) = file.file_name() else { continue };
        let to = to.join(name);
        let mut data = fs::read(&file).at(&file)?;
        data.retain(|b| *b != b'\r');
        if fs::read(&to).ok().as_ref() != Some(&data) {
            fs::write(&to, data).at(&to)?;
            set_mode(&to, 0o644)?;
        }
    }
    Ok(())
}

/// The regular files under `folder`, relative to it, in name order. Build output (`target`) is left out.
fn walk(folder: &Path, relative: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
    let here = folder.join(relative);
    let mut entries = Vec::new();
    for entry in fs::read_dir(&here).at(&here)? {
        let entry = entry.at(&here)?;
        entries.push((relative.join(entry.file_name()), entry.file_type().at(&here)?));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, kind) in entries {
        if kind.is_dir() && path.file_name() != Some(OsStr::new("target")) {
            walk(folder, &path, found)?;
        } else if kind.is_file() {
            found.push(path);
        }
    }
    Ok(())
}

/// What the check takes from `android/device/wsa`: the files under a `rust` folder, without lock files.
fn daemon_files(device: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    walk(device, Path::new(""), &mut found)?;
    found.retain(|path| {
        path.file_name() != Some(OsStr::new("Cargo.lock"))
            && path
                .parent()
                .is_some_and(|p| p.components().any(|c| c.as_os_str() == "rust"))
    });
    Ok(found)
}

/// Checks the Rust daemons without an AOSP tree (`android/device/wsa/common/rust/README.md`): what Soong
/// would compile, with the same rustc version, edition and lints. Soong does not use it.
pub fn check(work: &Path, crates: &[String]) -> Result<()> {
    let repository = files::repository()?;
    let device = repository.join("android/device/wsa");
    let variable = |name: &str, default: &str| match std::env::var(name) {
        Ok(value) if !value.is_empty() => value,
        _ => default.to_owned(),
    };
    let toolchain = variable("TOOLCHAIN", "1.81.0");
    let targets = variable("TARGETS", "x86_64-linux-android aarch64-linux-android");

    make_dir(work)?;
    let work = std::path::absolute(work).at(work)?;
    for old in ["android", "crates"] {
        files::remove(&work.join(old))?;
    }
    let copy = work.join("android/device/wsa");
    let files = daemon_files(&device)?;
    for file in &files {
        let (from, to) = (device.join(file), copy.join(file));
        make_parent(&to)?;
        files::copy(&from, &to)?;
        // With the date of the source, cargo checks again only what changed.
        let date = fs::metadata(&from).and_then(|m| m.modified()).at(&from)?;
        File::options()
            .write(true)
            .open(&to)
            .and_then(|f| f.set_modified(date))
            .at(&to)?;
    }
    for name in ["wsa-proto", "wsa-nci"] {
        let to = work.join("crates").join(name);
        sync(&repository.join("crates").join(name), &to.join("src"))?;
        // The repository's manifest inherits from its workspace, which rustc 1.81 does not know.
        let manifest = to.join("Cargo.toml");
        let text = format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[workspace]\n");
        fs::write(&manifest, text).at(&manifest)?;
    }

    let crates = if crates.is_empty() {
        files
            .iter()
            .filter(|f| f.file_name() == Some(OsStr::new("Cargo.toml")))
            .filter_map(|f| f.parent())
            .map(|f| f.to_string_lossy().replace('\\', "/"))
            .collect()
    } else {
        crates.to_vec()
    };
    for name in &crates {
        for target in targets.split_whitespace() {
            println!("== {name} ({target})");
            process::run(
                process::command("cargo")
                    .arg(format!("+{toolchain}"))
                    .args(["check", "--quiet", "--target", target, "--target-dir"])
                    .arg(work.join("target"))
                    .arg("--manifest-path")
                    .arg(format!("android/device/wsa/{name}/Cargo.toml"))
                    // rust/config/lints.go
                    .env("RUSTFLAGS", "-D warnings -D missing-docs -D unsafe_op_in_unsafe_fn")
                    // Outside the repository's rust-toolchain.toml.
                    .current_dir(&work),
            )?;
        }
    }
    println!("all checked");
    Ok(())
}
