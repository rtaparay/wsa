// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Signatures: `cargo xtask sign-test`, and the publisher's own program for `msi --sign-script`.
//!
//! `sign-test` signs a test build (an .exe, the .msi or a .cat) with the project's test certificate. The
//! key is `%USERPROFILE%\.wsa-firma\leaf.pfx` and its password `leaf.pass.dpapi`, which only the Windows
//! user who made them can read (`docs\firma-codigo.md`, section 4). Nothing is added to the certificate
//! stores. Windows does not trust the test root, so the signature reads as UnknownError; WSA-Rust.exe
//! accepts it only when it was built with `build --test-publisher`. Never sign a release with it.
//!
//! The password is never read here, shown, stored or put on a command line, where every program of the
//! user could read it: that rules signtool.exe out, which takes a password only as `/p <password>`. Windows'
//! own `Set-AuthenticodeSignature` signs instead, in one PowerShell process that keeps it in a
//! SecureString.

use crate::args::Args;
use crate::error::{At, Result, fail};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The paths come through the environment, where PowerShell does not read them as code. Only the status, or
/// the message of an error, comes back.
const SIGN: &str = "\
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
trap { [Console]::Error.Write($_.Exception.Message); exit 1 }
$password = (Get-Content -LiteralPath $env:XTASK_SIGN_PASSWORD -Raw).Trim() | ConvertTo-SecureString
$certificate = [Security.Cryptography.X509Certificates.X509Certificate2]::new($env:XTASK_SIGN_KEY, $password)
try {
    # The root goes into the signature: WSA-Rust.exe recognizes it there by its key.
    $result = Set-AuthenticodeSignature -LiteralPath $env:XTASK_SIGN_FILE -Certificate $certificate `
        -HashAlgorithm SHA256 -IncludeChain All
    if ($result.SignerCertificate.Thumbprint -ne $certificate.Thumbprint) { throw $result.StatusMessage }
    [Console]::Out.Write($result.Status)
}
finally { $certificate.Dispose() }";

pub fn command(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &["--file"], &[])?;
    let file = PathBuf::from(args.require("--file")?);
    let file = std::path::absolute(&file).at(&file)?;
    std::fs::metadata(&file).at(&file)?;
    let home = std::env::var_os("USERPROFILE").ok_or_else(|| fail("USERPROFILE is not set"))?;
    let keys = Keys::of(&Path::new(&home).join(".wsa-firma"))?;
    let status = with_powershell(|shell| keys.signer(shell, &file))?;
    println!("{} signed with the test certificate ({status}).", file.display());
    Ok(())
}

/// The test certificate's files.
#[derive(Debug)]
pub struct Keys {
    certificate: PathBuf,
    password: PathBuf,
}

impl Keys {
    pub fn of(folder: &Path) -> Result<Self> {
        let keys = Self {
            certificate: folder.join("leaf.pfx"),
            password: folder.join("leaf.pass.dpapi"),
        };
        for file in [&keys.certificate, &keys.password] {
            if !file.is_file() {
                return Err(fail(format!(
                    "{} is missing: the test certificate is made as docs\\firma-codigo.md, section 4, says.",
                    file.display()
                )));
            }
        }
        Ok(keys)
    }

    /// The process that signs `file`.
    pub fn signer(&self, shell: &str, file: &Path) -> Command {
        let mut command = Command::new(shell);
        command
            .args(["-NoProfile", "-NonInteractive", "-Command", SIGN])
            .env("XTASK_SIGN_KEY", &self.certificate)
            .env("XTASK_SIGN_PASSWORD", &self.password)
            .env("XTASK_SIGN_FILE", file)
            .stdin(Stdio::null());
        // A module path of the other PowerShell makes this one load modules it cannot use.
        command.env_remove("PSModulePath");
        command
    }
}

/// Runs a process of PowerShell 7, or of Windows' own when that is not installed; what it answers.
fn with_powershell(command: impl Fn(&str) -> Command) -> Result<String> {
    let output = command("pwsh.exe")
        .output()
        .or_else(|_| command("powershell.exe").output())
        .map_err(|e| fail(format!("PowerShell: {e}")))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        return Err(fail(format!("The file was not signed: {}", why.trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// How a signing program is started: a PowerShell script as `-File <msi>` (what the publisher's private
/// script takes), any other program with the file as its only argument.
pub fn script_command(shell: &str, script: &Path, file: &Path) -> Command {
    let is_script = script.extension().is_some_and(|e| e.eq_ignore_ascii_case("ps1"));
    let mut command = Command::new(if is_script { Path::new(shell) } else { script });
    if is_script {
        command.args(["-NoProfile", "-File"]).arg(script).arg("-File");
        command.env_remove("PSModulePath");
    }
    command.arg(file);
    command
}

/// Signs `file` with the publisher's program, which may ask for a PIN: it has this console.
pub fn run_script(script: &Path, file: &Path) -> Result<()> {
    let run = |shell: &str| script_command(shell, script, file).status();
    let status = run("pwsh.exe")
        .or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                run("powershell.exe")
            } else {
                Err(e)
            }
        })
        .at(script)?;
    if !status.success() {
        return Err(fail(format!(
            "{} failed ({status}): {} is not signed.",
            script.display(),
            file.display()
        )));
    }
    Ok(())
}
