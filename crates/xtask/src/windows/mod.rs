// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Windows app: `build`, `msi` and `sign-test` (ports of `scripts/build.ps1`,
//! `scripts/build_msi.ps1` and `scripts/sign-test.ps1`).
//!
//! They need Windows itself - the MSVC linker, makecab.exe, the Windows Installer - so elsewhere the
//! commands only say so.

#[cfg(windows)]
mod build;
#[cfg(windows)]
mod guid;
#[cfg(windows)]
mod languages;
#[cfg(windows)]
mod msi;
#[cfg(windows)]
mod pe;
#[cfg(windows)]
mod pictures;
#[cfg(windows)]
mod receipt;
#[cfg(windows)]
mod setup;
#[cfg(windows)]
mod sign;
#[cfg(all(test, windows))]
mod tests;
#[cfg(windows)]
mod wizard;
#[cfg(windows)]
mod zip;

use crate::error::Result;

/// The commands of this group, for `cargo xtask help`.
pub const HELP: &str = "\
cargo xtask build [--configuration Release|Debug] [--platform x64|ARM64] [--test-publisher]
                  [--rebuild] [--clean] [--out <dir>]
    WSA-Rust.exe (Debug: WSA-Rust_debug.exe and its .pdb), language\\ and build-receipt.json, in bin\\
    (ARM64: bin\\arm64\\) or --out. The executable's hardening is checked, and the build is thrown away
    when a source changes while it runs. --test-publisher also trusts the test certificate (never for
    other people); --rebuild compiles the app again from nothing; --clean removes what was built.

cargo xtask msi [--platform x64|ARM64] [--allow-unsigned] [--sign-script <program or .ps1>] [--bin <dir>]
    The Setup and the portable zip of the WSA-Rust.exe in bin\\ (ARM64: bin\\arm64\\) or --bin:
    WSA-Rust.msi and .zip, WSA-Rust-arm64.msi and .zip. The .exe must be signed, unless
    --allow-unsigned (a test). --sign-script signs the .msi: a PowerShell script gets it as
    -File <msi>, any other program as its only argument.

cargo xtask sign-test --file <exe, msi or cat>
    Signs a test build with the project's test certificate (%USERPROFILE%\\.wsa-firma). Never a release.";

/// Runs `command` if it is one of this group.
#[cfg(windows)]
pub fn command(command: &str, args: &[String]) -> Option<Result<()>> {
    match command {
        "build" => Some(build::command(args)),
        "msi" => Some(msi::command(args)),
        "sign-test" => Some(sign::command(args)),
        _ => None,
    }
}

/// Runs `command` if it is one of this group: not on this system.
#[cfg(not(windows))]
pub fn command(command: &str, _args: &[String]) -> Option<Result<()>> {
    matches!(command, "build" | "msi" | "sign-test").then(|| {
        Err(crate::error::fail(format!(
            "{command}: the Windows app is built on Windows (the MSVC linker, makecab.exe, the Windows Installer)"
        )))
    })
}

#[cfg(windows)]
pub use here::*;

/// What the three commands share.
#[cfg(windows)]
mod here {
    use crate::error::{Result, fail, usage};
    use std::path::{Path, PathBuf};

    /// The processor family of a build.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Platform {
        X64,
        Arm64,
    }

    impl Platform {
        /// `--platform`: x64 unless given, in any case.
        pub fn of(option: Option<&str>) -> Result<Self> {
            match option.map(str::to_ascii_lowercase).as_deref() {
                None | Some("x64") => Ok(Self::X64),
                Some("arm64") => Ok(Self::Arm64),
                Some(_) => Err(usage("--platform is x64 or ARM64")),
            }
        }

        pub fn name(self) -> &'static str {
            match self {
                Self::X64 => "x64",
                Self::Arm64 => "ARM64",
            }
        }

        /// The target triple.
        pub fn target(self) -> &'static str {
            match self {
                Self::X64 => "x86_64-pc-windows-msvc",
                Self::Arm64 => "aarch64-pc-windows-msvc",
            }
        }

        /// The processor of a PE file (`IMAGE_FILE_MACHINE_*`).
        pub fn machine(self) -> u16 {
            match self {
                Self::X64 => 0x8664,
                Self::Arm64 => 0xAA64,
            }
        }

        /// The folder of the results: the one given, or `bin\` (ARM64: `bin\arm64\`).
        pub fn bin(self, root: &Path, given: Option<PathBuf>) -> Result<PathBuf> {
            match given {
                Some(dir) => std::path::absolute(&dir).map_err(|e| fail(format!("{}: {e}", dir.display()))),
                None if self == Self::Arm64 => Ok(root.join("bin").join("arm64")),
                None => Ok(root.join("bin")),
            }
        }
    }

    /// The repository: `cargo xtask` only works inside it, so the folder above that holds the app.
    pub fn repository() -> Result<PathBuf> {
        let start = std::env::current_dir().map_err(|e| fail(format!("the current folder: {e}")))?;
        start
            .ancestors()
            .find(|dir| dir.join("apps").join("wsa-platform").join("Cargo.toml").is_file())
            .map(Path::to_path_buf)
            .ok_or_else(|| fail(format!("{}: not inside the WSA-Rust repository", start.display())))
    }

    /// A path as the person knows it: under the repository when it is there.
    pub fn shown(root: &Path, path: &Path) -> String {
        path.strip_prefix(root).unwrap_or(path).display().to_string()
    }

    /// The files of a folder with this extension (lower case), by name.
    pub fn files_with_extension(dir: &Path, extension: &str) -> std::io::Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let found = path
                .extension()
                .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(extension));
            if found && path.is_file() {
                files.push(path);
            }
        }
        files.sort_by_key(|f| f.to_string_lossy().to_lowercase());
        Ok(files)
    }

    /// SHA-256 as `Get-FileHash` writes it.
    pub fn sha256(path: &Path) -> Result<(u64, String)> {
        let (size, digest) = crate::hash::file(path)?;
        Ok((size, digest.to_hex().to_ascii_uppercase()))
    }
}
