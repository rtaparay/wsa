// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask check`: a release folder, read with the code WSA-Rust installs it with.
//!
//! Everything is looked at and every problem reported; nothing is written.

use crate::app;
use crate::args::Args;
use crate::error::{At, Result, fail};
use crate::hash::{self, iec};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use wsa_manifest::{AppRelease, CATALOG_ASSET, Component, ComponentKind, MAX_MANIFEST_BYTES, PACKAGE_MANIFEST};
use wsa_unpack::zstd::ZstdDecoder;
use wsa_unpack::{FileExpectation, SafeRelPath, Sink, SwitchPlan, UnpackError, unpack_file, unpack_tar};

pub fn command(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &["--dir"], &["--allow-unsigned"])?;
    let dir = Path::new(args.require("--dir")?);
    let problems = check(dir, args.has("--allow-unsigned"), &|line| eprintln!("[check] {line}"))?;
    if problems.is_empty() {
        eprintln!("[check] the release is good");
        return Ok(());
    }
    Err(fail(format!(
        "{} problem(s) in the release:\n- {}",
        problems.len(),
        problems.join("\n- ")
    )))
}

/// The problems of the release in `dir`; an error when there is no manifest to check against.
pub fn check(dir: &Path, allow_unsigned: bool, log: &dyn Fn(&str)) -> Result<Vec<String>> {
    let path = dir.join("manifest.json");
    let bytes = fs::read(&path).at(&path)?;
    let mut problems = Vec::new();
    if bytes.len() > MAX_MANIFEST_BYTES {
        problems.push(format!(
            "manifest.json is larger than WSA-Rust reads ({MAX_MANIFEST_BYTES} bytes)"
        ));
    }
    let manifest = app::read(&bytes)?;
    log(&format!(
        "manifest.json: release {} ({})",
        manifest.version, manifest.arch
    ));
    let mut files = BTreeSet::new();
    // What the release installs, as one set: two components may not write the same file.
    let mut installed = SwitchPlan::new();
    for c in &manifest.components {
        let file = local(dir, &c.url);
        if !files.insert(file.clone()) {
            problems.push(format!("{}: its file is another component's too", c.id));
        }
        match component(c, &file, &mut installed) {
            Ok(()) => log(&format!("{}: {} -> {}, good", c.id, iec(c.packed_size), iec(c.size))),
            Err(e) => problems.push(format!("{}: {e}", c.id)),
        }
    }
    for id in [
        "system",
        "system_ext",
        "product",
        "vendor",
        "kernel",
        "initrd",
        "windows",
    ] {
        if manifest.find(id).is_none() {
            problems.push(format!("there is no component \"{id}\""));
        }
    }
    let listed = wsa_manifest::json::parse(&bytes).is_ok_and(|json| json.get("app").is_object());
    match &manifest.app {
        Some(setup) => match check_app(setup, &local(dir, &setup.url), allow_unsigned) {
            Ok(()) => log(&format!("app: {} {}, good", setup.url, setup.version)),
            Err(e) => problems.push(format!("app: {e}")),
        },
        None if listed => problems.push("app: the entry is incomplete, WSA-Rust ignores it".to_owned()),
        None => log("app: the release lists no Setup"),
    }
    let catalog = dir.join(CATALOG_ASSET);
    if !catalog.exists() {
        log("manifest.cat: none; only signed releases are official");
    } else if let Some(problem) = catalog_problem(&catalog, &bytes, allow_unsigned, log)? {
        problems.push(format!("manifest.cat: {problem}"));
    }
    Ok(problems)
}

/// The file of a URL in the release folder: releases are flat, whatever the base URL.
fn local(dir: &Path, url: &str) -> PathBuf {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    dir.join(path.rsplit(['/', '\\']).next().unwrap_or_default())
}

fn component(c: &Component, file: &Path, installed: &mut SwitchPlan) -> Result<()> {
    let (size, digest) = hash::file(file)?;
    if size != c.packed_size {
        return Err(fail(format!("{size} bytes packed instead of {}", c.packed_size)));
    }
    if digest != c.packed_sha256 {
        return Err(fail("the packed file has another SHA-256"));
    }
    if c.size == 0 {
        return Err(fail("the manifest does not say its size"));
    }
    let unpacked = |e: UnpackError| fail(e.to_string());
    let target = SafeRelPath::from_target(&c.target).ok_or_else(|| fail("unsafe target"))?;
    let input = File::open(file).at(file)?;
    let mut sink = Nowhere { installed };
    match c.kind {
        ComponentKind::Disk | ComponentKind::File => {
            let sha256 = c.sha256.ok_or_else(|| fail("the manifest does not list its sha256"))?;
            let expect = FileExpectation {
                size: Some(c.size),
                sha256: Some(sha256),
            };
            unpack_file(input, &mut sink, &target, &expect).map_err(unpacked)?;
        }
        ComponentKind::Archive => {
            let mut stream = Counted {
                input: ZstdDecoder::new(input),
                bytes: 0,
            };
            let report = unpack_tar(&mut stream, &mut sink, &target, Some(c.size)).map_err(unpacked)?;
            if stream.bytes != c.size {
                return Err(fail(format!(
                    "{} bytes after unpacking instead of {}",
                    stream.bytes, c.size
                )));
            }
            if c.id == "windows" && !report.top_level.contains(PACKAGE_MANIFEST) {
                return Err(fail(format!("there is no {PACKAGE_MANIFEST} in it")));
            }
        }
    }
    Ok(())
}

fn check_app(setup: &AppRelease, file: &Path, allow_unsigned: bool) -> Result<()> {
    if !app::own_setup(&setup.url) {
        return Err(fail(format!(
            "{} is not a WSA-Rust*.msi, WSA-Rust ignores it",
            setup.url
        )));
    }
    let (size, digest) = hash::file(file)?;
    if (size, digest) != (setup.size, setup.sha256) {
        return Err(fail("the Setup is not the one the manifest lists"));
    }
    app::signed(file, allow_unsigned)
}

#[cfg(windows)]
fn catalog_problem(
    catalog: &Path,
    manifest: &[u8],
    allow_unsigned: bool,
    log: &dyn Fn(&str),
) -> Result<Option<&'static str>> {
    if wsa_win::release::vouches(&fs::read(catalog).at(catalog)?, manifest) {
        log("manifest.cat: signed by the publisher for this manifest");
        return Ok(None);
    }
    Ok(if !crate::catalog::lists(catalog, manifest) {
        Some("it does not list this manifest (changed after the catalog was made?)")
    } else if !allow_unsigned {
        Some("not signed by the publisher")
    } else {
        log("manifest.cat: lists this manifest, but is not signed by the publisher");
        None
    })
}

#[cfg(not(windows))]
fn catalog_problem(_: &Path, _: &[u8], _: bool, _: &dyn Fn(&str)) -> Result<Option<&'static str>> {
    Ok(Some("it can only be checked on Windows"))
}

/// Takes the files of a release without writing them, and refuses what could not be installed
/// (a file written twice).
struct Nowhere<'a> {
    installed: &'a mut SwitchPlan,
}

impl Sink for Nowhere<'_> {
    type File = io::Sink;

    fn create_dir(&mut self, _: &SafeRelPath) -> io::Result<()> {
        Ok(())
    }
    fn create_file(&mut self, path: &SafeRelPath) -> io::Result<io::Sink> {
        self.installed.add(path.clone())?;
        Ok(io::sink())
    }
    fn finish_file(&mut self, _: &SafeRelPath, _: io::Sink) -> io::Result<()> {
        Ok(())
    }
    fn abandon_file(&mut self, _: &SafeRelPath, _: io::Sink) {}
}

struct Counted<R> {
    input: R,
    bytes: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        self.bytes += n as u64;
        Ok(n)
    }
}
