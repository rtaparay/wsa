// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask catalog`: `manifest.cat`, whose signature makes a release official. Made with
//! PowerShell's `New-FileCatalog`, so only on Windows; signing it is left to the publisher.

use crate::args::Args;
use crate::error::{At, Result, fail};
use std::fs;
use std::path::{Path, PathBuf};

pub fn command(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &["--manifest"], &[])?;
    let manifest = Path::new(args.require("--manifest")?);
    crate::app::read(&fs::read(manifest).at(manifest)?)?;
    let catalog = make(manifest)?;
    println!(
        "{} lists the manifest and is not signed yet. Sign it now, and do not change the manifest after:\n\n  \
         signtool sign /fd SHA256 /sha1 <thumbprint> /tr <time server of your CA> /td SHA256 \"{0}\"\n\n\
         (docs/firma-codigo.md, section 5). Then: cargo xtask check --dir \"{}\"",
        catalog.display(),
        catalog.parent().unwrap_or(Path::new(".")).display(),
    );
    Ok(())
}

#[cfg(windows)]
pub fn make(manifest: &Path) -> Result<PathBuf> {
    use std::process::Command;
    // Version 2.0 is SHA-256, the only digest the product accepts. The paths go through the
    // environment, where PowerShell does not read them as code.
    const SCRIPT: &str = "$ErrorActionPreference = 'Stop'; $null = New-FileCatalog -Path $env:XTASK_MANIFEST \
                          -CatalogFilePath $env:XTASK_CATALOG -CatalogVersion 2.0";
    let manifest = std::path::absolute(manifest).at(manifest)?;
    let catalog = manifest.with_file_name(wsa_manifest::CATALOG_ASSET);
    match fs::remove_file(&catalog) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).at(&catalog),
        _ => {}
    }
    let run = |shell: &str| {
        Command::new(shell)
            .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .env("XTASK_MANIFEST", &manifest)
            .env("XTASK_CATALOG", &catalog)
            .output()
    };
    let output = run("pwsh.exe")
        .or_else(|_| run("powershell.exe"))
        .map_err(|e| fail(format!("PowerShell: {e}")))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        return Err(fail(format!("New-FileCatalog failed: {}", why.trim())));
    }
    if !lists(&catalog, &fs::read(&manifest).at(&manifest)?) {
        return Err(fail(format!("{} does not list the manifest", catalog.display())));
    }
    Ok(catalog)
}

#[cfg(not(windows))]
pub fn make(_: &Path) -> Result<PathBuf> {
    Err(fail("catalogs are made on Windows (New-FileCatalog)"))
}

/// Whether the catalog lists the manifest by its SHA-256, whoever signed it.
#[cfg(windows)]
pub fn lists(catalog: &Path, manifest: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    let digest = wsa_manifest::Sha256Digest(Sha256::digest(manifest).into()).to_hex();
    wsa_win::release::catalog_member(catalog, &digest.to_ascii_uppercase())
        .is_some_and(|member| wsa_win::release::member_vouches(&member, &digest))
}
