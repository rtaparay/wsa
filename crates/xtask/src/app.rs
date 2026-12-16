// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask app`: the Windows program's Setup in a release's manifest, from where installed
//! copies of WSA-Rust offer it as their update.

use crate::args::Args;
use crate::component::replace;
use crate::error::{At, Result, fail, usage};
use crate::manifest_text::with_app;
use std::cmp::Ordering;
use std::fs;
use std::path::Path;
use wsa_manifest::{AppRelease, CATALOG_ASSET, Manifest, ParseOptions, compare_versions, json, parse_with};

pub fn command(args: &[String]) -> Result<()> {
    let options = ["--manifest", "--msi", "--version", "--minimum", "--url"];
    let args = Args::parse(args, &options, &["--allow-unsigned"])?;
    let (path, msi) = (
        Path::new(args.require("--manifest")?),
        Path::new(args.require("--msi")?),
    );
    let version = checked(args.require("--version")?, "--version")?;
    let minimum = args.get("--minimum").map(|m| checked(m, "--minimum")).transpose()?;
    if minimum
        .as_ref()
        .is_some_and(|m| compare_versions(m, &version) == Ordering::Greater)
    {
        return Err(usage(
            "--minimum is newer than --version: the Setup would not be new enough for its own release",
        ));
    }
    let name = msi.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let url = args.get("--url").unwrap_or(name).to_owned();
    for part in [name, &url] {
        if !own_setup(part) {
            return Err(usage(format!(
                "{part}: the Setup must be named WSA-Rust*.msi, or WSA-Rust ignores it"
            )));
        }
    }
    signed(msi, args.has("--allow-unsigned"))?;
    let (size, sha256) = crate::hash::file(msi)?;
    let app = AppRelease {
        version,
        url: url.clone(),
        size,
        sha256,
        minimum,
    };

    let text = fs::read_to_string(path).at(path)?;
    read(text.as_bytes())?;
    let new = with_app(&text, &app)?;
    if read(new.as_bytes())?.app.as_ref() != Some(&app) {
        return Err(fail("the manifest does not read back with the Setup as written"));
    }
    replace(path, new.as_bytes())?;
    eprintln!("[app] {}: {name} {} ({size} bytes)", path.display(), app.version);
    if !url.contains("://") && !path.with_file_name(&url).is_file() {
        eprintln!("[app] {url} is not next to the manifest yet: it belongs there in the release");
    }
    if path.with_file_name(CATALOG_ASSET).exists() {
        eprintln!("[app] {CATALOG_ASSET} is of the manifest before: make it again (cargo xtask catalog) and sign it");
    }
    Ok(())
}

/// Parses a manifest of either processor family.
pub fn read(bytes: &[u8]) -> Result<Manifest> {
    let arch = json::parse(bytes)
        .map_err(|e| fail(e.to_string()))?
        .string_or("arch", "x64");
    let options = ParseOptions {
        source_url: String::new(),
        arch,
    };
    parse_with(bytes, &options).map_err(|e| fail(e.to_string()))
}

/// `0.5.0`: numbers and dots, as the versions are compared.
fn checked(version: &str, option: &str) -> Result<String> {
    let valid = version
        .split('.')
        .all(|field| (1..=9).contains(&field.len()) && field.bytes().all(|b| b.is_ascii_digit()));
    if !valid {
        return Err(usage(format!("{option} must be a version like 0.5.0")));
    }
    Ok(version.to_owned())
}

/// Whether WSA-Rust takes a Setup of this URL for its own (`wsa_core::update::own_setup`).
pub fn own_setup(url: &str) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    name.starts_with("wsa-rust") && name.ends_with(".msi")
}

/// Whether the publisher signed the Setup; WSA-Rust starts no other (`wsa_core::update`).
pub fn signed(msi: &Path, allow_unsigned: bool) -> Result<()> {
    fs::metadata(msi).at(msi)?;
    let Some(problem) = signature_problem(msi) else {
        return Ok(());
    };
    let text = format!("{}: {problem}", msi.display());
    if !allow_unsigned {
        return Err(fail(format!(
            "{text}: WSA-Rust will not install it (--allow-unsigned, for a test)"
        )));
    }
    eprintln!("[app] {text}: accepted for a test, not for a release");
    Ok(())
}

#[cfg(windows)]
fn signature_problem(file: &Path) -> Option<&'static str> {
    use wsa_win::signature::{Origin, check_file};
    match check_file(file, None) {
        Origin::Official => None,
        Origin::Unsigned => Some("not signed"),
        Origin::OtherSigner => Some("signed, but not by the publisher in wsa-win's signature.rs"),
        Origin::Invalid => Some("its signature is not valid, or its root certificate is not trusted"),
    }
}

#[cfg(not(windows))]
fn signature_problem(_: &Path) -> Option<&'static str> {
    Some("signatures can only be checked on Windows")
}
