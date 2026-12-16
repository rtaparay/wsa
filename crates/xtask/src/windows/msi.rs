// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `cargo xtask msi`: WSA-Rust Setup (`WSA-Rust.msi`), and `WSA-Rust.zip` with the same files for those who
//! prefer no installer.
//!
//! Windows' own tools only - makecab.exe and the Windows Installer - so that anyone with Windows can
//! rebuild the package from these sources and compare it with a release
//! (`msiexec /a WSA-Rust.msi TARGETDIR=<folder> /qn` unpacks one without installing it).
//!
//! What the package does is in [`super::setup`], its dialogs in [`super::wizard`], its translations in
//! [`super::languages`].

use super::languages::{self, Manufacturer, Texts};
use super::pe::Pe;
use super::setup::{self, Contents, InstalledFile, UPGRADE_CODE};
use super::wizard::Wizard;
use super::{Platform, files_with_extension, pictures, repository, sha256, sign, zip};
use crate::args::Args;
use crate::error::{At, Result, fail};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows_status::Status;

pub fn command(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &["--platform", "--sign-script", "--bin"], &["--allow-unsigned"])?;
    let platform = Platform::of(args.get("--platform"))?;
    let root = repository()?;
    let script = args
        .path("--sign-script")
        .map(|p| std::path::absolute(&p).at(&p))
        .transpose()?;
    if let Some(script) = script.as_deref().filter(|s| !s.is_file()) {
        return Err(fail(format!("--sign-script was not found: {}", script.display())));
    }
    let bin = platform.bin(&root, args.path("--bin"))?;
    make(&root, &bin, platform, args.has("--allow-unsigned"), script.as_deref())
}

/// Makes the Setup and the zip of the executable in `bin`, there.
fn make(root: &Path, bin: &Path, platform: Platform, allow_unsigned: bool, script: Option<&Path>) -> Result<()> {
    let name = match platform {
        Platform::X64 => "WSA-Rust",
        Platform::Arm64 => "WSA-Rust-arm64",
    };
    let (msi, portable) = (bin.join(format!("{name}.msi")), bin.join(format!("{name}.zip")));
    let exe = bin.join("WSA-Rust.exe");
    let icon = root.join("resources\\icon.ico");
    let license = root.join("LICENSE.md");
    let strings = root.join("installer\\msi-strings.json");
    for input in [&exe, &icon, &license, &strings] {
        if !input.is_file() {
            return Err(fail(format!(
                "Missing: {} (run cargo xtask build first for bin\\).",
                input.display()
            )));
        }
    }
    check_upgrade_code(root)?;
    let info = Executable::read(&exe, platform, allow_unsigned)?;
    let language = bin.join("language");
    let translations = files_with_extension(&language, "lng").unwrap_or_default();
    if translations.is_empty() {
        return Err(fail(format!(
            "No language files in {} (run cargo xtask build).",
            language.display()
        )));
    }
    let texts = Texts::read(&strings)?;
    println!(
        "WSA-Rust Setup  |  v{}  |  WSA-Rust.exe {} ({})  |  {} language files  |  {} setup languages",
        info.product_version,
        info.file_version,
        info.signature.name(),
        translations.len(),
        texts.languages.len() + 1
    );

    let stage = Stage::new()?;
    // Files: WSA-Rust.exe and every language file, one component each (its key path).
    let mut files = vec![installed(
        &exe,
        "WsaRustExe",
        "CompExe",
        "AppFolder",
        Some(info.file_version.clone()),
    )?];
    for file in &translations {
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        let id: String = stem
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        files.push(installed(
            file,
            &format!("Lng_{id}"),
            &format!("CompLng_{id}"),
            "LanguageFolder",
            None,
        )?);
    }
    let cabinet = cabinet(&stage.0, &files)?;
    let icon_bytes = fs::read(&icon).at(&icon)?;
    let (dialog_picture, banner_picture) = (stage.0.join("dialog.bmp"), stage.0.join("banner.bmp"));
    fs::write(&dialog_picture, pictures::dialog(&icon_bytes)?).at(&dialog_picture)?;
    fs::write(&banner_picture, pictures::banner(&icon_bytes)?).at(&banner_picture)?;

    let license_text = fs::read_to_string(&license).at(&license)?;
    let wizard = Wizard::new(platform, setup::license_rtf(&license_text));
    let manufacturer = Manufacturer::new(info.company)?;
    let contents = Contents {
        platform,
        files: &files,
        product_version: &info.product_version,
        texts: &texts,
        wizard: &wizard,
        manufacturer: &manufacturer,
        icon: &icon,
        dialog_picture: &dialog_picture,
        banner_picture: &banner_picture,
        cabinet: &cabinet,
    };
    remove(&msi)?;
    let written = setup::write(&msi, &contents)
        .and_then(|()| languages::embed(&msi, &stage.0, &texts, &wizard, &manufacturer))
        .and_then(|languages| setup::set_languages(&msi, platform, &languages));
    if let Err(e) = written {
        let _ = fs::remove_file(&msi); // half a package must not look like one
        return Err(e);
    }
    if let Some(script) = script {
        sign::run_script(script, &msi)?;
    }

    remove(&portable)?;
    let mut packed: Vec<(String, PathBuf)> = files[1..]
        .iter()
        .map(|f| (format!("language/{}", f.name), f.source.clone()))
        .collect();
    packed.push(("LICENSE.md".to_owned(), license));
    packed.push(("WSA-Rust.exe".to_owned(), exe));
    zip::write(&portable, &packed)?;

    for file in [&msi, &portable] {
        let (size, sha256) = sha256(file)?;
        let signature = if file == &msi { Status::of(file).name() } else { "-" };
        println!(
            "{:<14} {:>8.2} MB  SHA-256 {sha256}  signature {signature}",
            file.file_name().unwrap_or_default().to_string_lossy(),
            size as f64 / 1_048_576.0,
        );
    }
    Ok(())
}

/// WSA-Rust.exe finds its Setup by the same upgrade code.
fn check_upgrade_code(root: &Path) -> Result<()> {
    let path = root.join("crates\\wsa-core\\src\\config.rs");
    let text = fs::read_to_string(&path).at(&path)?;
    if !text.contains(&format!("SETUP_UPGRADE_CODE: &str = \"{UPGRADE_CODE}\"")) {
        return Err(fail(
            "SETUP_UPGRADE_CODE in crates\\wsa-core\\src\\config.rs is not the upgrade code of this Setup.",
        ));
    }
    Ok(())
}

/// What the package says about WSA-Rust.exe.
struct Executable {
    signature: Status,
    file_version: String,
    /// The first three fields: Windows Installer compares no more.
    product_version: String,
    company: String,
}

impl Executable {
    fn read(exe: &Path, platform: Platform, allow_unsigned: bool) -> Result<Self> {
        let bytes = fs::read(exe).at(exe)?;
        let about = |e: crate::error::Error| fail(format!("{}: {e}", exe.display()));
        let pe = Pe::new(&bytes).map_err(about)?;
        if pe.machine()? != platform.machine() {
            return Err(fail(format!(
                "{} is not an {} executable.",
                exe.display(),
                platform.name()
            )));
        }
        let signature = Status::of(exe);
        if signature != Status::Valid && !allow_unsigned {
            return Err(fail(format!(
                "{} is not signed ({}). Sign it first, or pass --allow-unsigned for a test build.",
                exe.display(),
                signature.name()
            )));
        }
        // A PC that trusts the test root finds the test certificate valid: still not an official package.
        if !allow_unsigned && windows_status::signer(exe).is_some_and(|name| name.contains("Test Signing")) {
            return Err(fail(format!(
                "{} is signed with the test certificate. Pass --allow-unsigned for a test build.",
                exe.display()
            )));
        }
        let (file_version, product_version) = versions(&pe.version_text("FileVersion").map_err(about)?)?;
        Ok(Self {
            signature,
            file_version,
            product_version,
            company: pe.version_text("CompanyName").map_err(about)?,
        })
    }
}

/// A file version as numbers without leading zeros, and its first three fields.
pub fn versions(text: &str) -> Result<(String, String)> {
    let fields: Option<Vec<u32>> = text.split('.').map(|field| field.trim().parse().ok()).collect();
    match fields {
        Some(f) if matches!(f.len(), 3 | 4) => {
            let join = |f: &[u32]| f.iter().map(u32::to_string).collect::<Vec<_>>().join(".");
            Ok((join(&f), join(&f[..3])))
        }
        _ => Err(fail(format!("WSA-Rust.exe has no file version like 0.5.0.0: {text}"))),
    }
}

fn installed(
    source: &Path,
    key: &str,
    component: &str,
    directory: &'static str,
    version: Option<String>,
) -> Result<InstalledFile> {
    Ok(InstalledFile {
        key: key.to_owned(),
        component: component.to_owned(),
        directory,
        name: source.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        source: source.to_path_buf(),
        size: fs::metadata(source).at(source)?.len(),
        version,
    })
}

/// Packs the files into `data.cab` with Windows' makecab.exe, each under its key in the File table.
fn cabinet(stage: &Path, files: &[InstalledFile]) -> Result<PathBuf> {
    let folder = stage.join("cab");
    fs::create_dir_all(&folder).at(&folder)?;
    let mut directives: Vec<String> = [
        ".OPTION EXPLICIT",
        ".Set CabinetNameTemplate=data.cab",
        ".Set DiskDirectoryTemplate=.",
        ".Set Cabinet=on",
        ".Set Compress=on",
        ".Set CompressionType=LZX",
        ".Set CompressionMemory=21",
        ".Set MaxDiskSize=0",
        ".Set InfFileName=NUL",
        ".Set RptFileName=NUL",
    ]
    .map(str::to_owned)
    .to_vec();
    for file in files {
        // The copy keeps the time, which goes into the cabinet. Names relative to the staging folder: the
        // directives are ASCII, a user's folder may not be.
        let staged = folder.join(&file.key);
        fs::copy(&file.source, &staged).at(&file.source)?;
        directives.push(format!("cab\\{0} {0}", file.key));
    }
    let list = stage.join("data.ddf");
    fs::write(&list, directives.join("\r\n") + "\r\n").at(&list)?;
    let windows = std::env::var_os("SystemRoot").ok_or_else(|| fail("SystemRoot is not set"))?;
    let makecab = Path::new(&windows).join("System32\\makecab.exe");
    let output = Command::new(&makecab)
        .args(["/F", "data.ddf"])
        .current_dir(stage)
        .output()
        .at(&makecab)?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stdout);
        return Err(fail(format!(
            "makecab.exe failed ({}).\n{}",
            output.status,
            said.trim()
        )));
    }
    Ok(stage.join("data.cab"))
}

fn remove(file: &Path) -> Result<()> {
    if file.exists() {
        fs::remove_file(file).at(file)?;
    }
    Ok(())
}

/// A folder for what the package is made of, removed at the end.
struct Stage(PathBuf);

impl Stage {
    fn new() -> Result<Self> {
        let folder = std::env::temp_dir().join(format!("wsa-rust-msi-{}", std::process::id()));
        fs::create_dir_all(&folder).at(&folder)?;
        Ok(Self(folder))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Signatures as Windows sees them (who the publisher is does not matter here: `cargo xtask app` and
/// WSA-Rust itself check that).
pub mod windows_status {
    use std::path::Path;
    use wsa_win::signature::verify_file;

    /// The names `Get-AuthenticodeSignature` uses.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Status {
        Valid,
        NotSigned,
        HashMismatch,
        NotTrusted,
        NotSupportedFileFormat,
        UnknownError,
    }

    impl Status {
        pub fn of(file: &Path) -> Self {
            Self::from_code(verify_file(file, None).status as u32)
        }

        pub fn from_code(code: u32) -> Self {
            match code {
                0 => Self::Valid,
                0x800B_0100 => Self::NotSigned,              // TRUST_E_NOSIGNATURE
                0x8009_6010 => Self::HashMismatch,           // TRUST_E_BAD_DIGEST
                0x800B_0111 => Self::NotTrusted,             // TRUST_E_EXPLICIT_DISTRUST
                0x800B_0001 => Self::NotSupportedFileFormat, // TRUST_E_PROVIDER_UNKNOWN
                _ => Self::UnknownError,
            }
        }

        pub fn name(self) -> &'static str {
            match self {
                Self::Valid => "Valid",
                Self::NotSigned => "NotSigned",
                Self::HashMismatch => "HashMismatch",
                Self::NotTrusted => "NotTrusted",
                Self::NotSupportedFileFormat => "NotSupportedFileFormat",
                Self::UnknownError => "UnknownError",
            }
        }
    }

    /// The name of the certificate of a valid signature.
    pub fn signer(file: &Path) -> Option<String> {
        verify_file(file, None).chain.map(|chain| chain.leaf_name)
    }
}
