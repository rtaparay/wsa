// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `deploy`: freshly built system images into an installed (registered) WSA 2407 package for a test
//! boot, keeping every replaced file (port of `scripts/android/deploy-test.ps1`).
//!
//! 1. Checks every input; nothing is touched when one is missing.
//! 2. Stops WSA.
//! 3. Moves the current system/system_ext/product/vendor disks, kernel and initrd of the package
//!    into a time-stamped backup folder (nothing is deleted) and copies the new ones in.
//! 4. With `--fresh-data`, renames the per-user data disks in LocalCache so Android starts with
//!    empty userdata (the renamed files stay next to the originals).
//! 5. Starts WSA through the `wsa://` protocol and waits for adb to report boot completed.

use super::host::{Android, Host, Machine};
use super::{SERIAL, file_lines, number, write};
use crate::args::Args;
use crate::error::{At, Result, fail};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

const PACKAGE_FAMILY: &str = "MicrosoftCorporationII.WindowsSubsystemForAndroid_8wekyb3d8bbwe";

#[derive(Debug, Clone)]
pub struct Options {
    pub images: PathBuf,
    pub wsa: PathBuf,
    pub backup: PathBuf,
    pub vendor: Option<PathBuf>,
    pub kernel: Option<PathBuf>,
    pub initrd: Option<PathBuf>,
    pub fresh_data: bool,
    pub boot_timeout: u64,
    /// The package's folder in `%LOCALAPPDATA%\Packages`.
    pub data: PathBuf,
}

pub fn command(args: &[String]) -> Result<()> {
    let args = Args::parse(
        args,
        &[
            "--images",
            "--wsa",
            "--backup",
            "--vendor",
            "--kernel",
            "--initrd",
            "--boot-timeout",
        ],
        &["--fresh-data"],
    )?;
    let options = Options {
        images: args.require("--images")?.into(),
        wsa: args.path("--wsa").unwrap_or_else(|| r"C:\wsa".into()),
        backup: args.path("--backup").unwrap_or_else(|| r"C:\backup\wsa-deploy".into()),
        vendor: args.path("--vendor"),
        kernel: args.path("--kernel"),
        initrd: args.path("--initrd"),
        fresh_data: args.has("--fresh-data"),
        boot_timeout: number("--boot-timeout", args.get("--boot-timeout"), 180)?,
        data: local_packages()?.join(PACKAGE_FAMILY),
    };
    deploy(&Machine::new()?, &options)
}

fn local_packages() -> Result<PathBuf> {
    if !cfg!(windows) {
        return Err(fail("deploy works on the Windows machine WSA is installed on"));
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|local| PathBuf::from(local).join("Packages"))
        .ok_or_else(|| fail("LOCALAPPDATA is not set"))
}

/// A file to put in: where from, where to, and its name.
struct Item {
    from: PathBuf,
    to: PathBuf,
    name: &'static str,
}

/// What to replace. Everything that can be wrong is looked at here, before WSA is stopped.
fn plan(options: &Options) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let mut add = |from: PathBuf, folder: PathBuf, name| {
        items.push(Item {
            from,
            to: folder.join(name),
            name,
        });
    };
    for name in ["system.vhdx", "system_ext.vhdx", "product.vhdx"] {
        add(options.images.join(name), options.wsa.clone(), name);
    }
    if let Some(vendor) = &options.vendor {
        add(vendor.clone(), options.wsa.clone(), "vendor.vhdx");
    }
    for (file, name) in [(&options.kernel, "kernel"), (&options.initrd, "initrd.img")] {
        if let Some(file) = file {
            add(file.clone(), options.wsa.join("Tools"), name);
        }
    }
    for item in &items {
        if !item.from.is_file() {
            return Err(fail(format!("Missing input: {}", item.from.display())));
        }
        let folder = item.to.parent().filter(|f| f.is_dir());
        if folder.is_none() {
            return Err(fail(format!("No WSA package here: {}", options.wsa.display())));
        }
        // Moved to the backup, it could not be copied any more.
        if fs::canonicalize(&item.to).is_ok_and(|to| fs::canonicalize(&item.from).is_ok_and(|from| from == to)) {
            return Err(fail(format!("{} is already the file in use", item.from.display())));
        }
    }
    Ok(items)
}

/// Moves a file, also to another disk, and never over another one.
fn move_file(from: &Path, to: &Path) -> Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(fail(format!("{} exists already", to.display())));
    }
    match fs::rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            fs::copy(from, to).at(to)?;
            fs::remove_file(from).at(from)
        }
        result => result.at(from),
    }
}

pub fn deploy(host: &dyn Host, options: &Options) -> Result<()> {
    let items = plan(options)?;
    let stamp = host.local_time()?.stamp();
    let backup = options.backup.join(&stamp);
    fs::create_dir_all(&backup).at(&backup)?;

    println!("Stopping WSA");
    host.stop_wsa()?;
    for item in &items {
        if fs::symlink_metadata(&item.to).is_ok() {
            move_file(&item.to, &backup.join(item.name))?;
        }
        fs::copy(&item.from, &item.to).map_err(|e| {
            fail(format!(
                "{}: {e}\nWSA is incomplete now; its previous files are in {}",
                item.to.display(),
                backup.display()
            ))
        })?;
        println!("  {:<16} <- {}", item.name, item.from.display());
    }
    println!("Previous files saved in {}", backup.display());

    if options.fresh_data {
        for name in ["userdata.2.vhdx", "metadata.2.vhdx"] {
            let path = options.data.join("LocalCache").join(name);
            if path.is_file() {
                let kept = format!("{name}.before-{stamp}");
                move_file(&path, &path.with_file_name(&kept))?;
                println!("  LocalCache\\{name} -> {kept}");
            }
        }
    }

    println!("Starting WSA");
    host.open("wsa://com.android.settings")?;
    let android = Android { host, serial: SERIAL };
    let booted = wait_for_boot(&android, options.boot_timeout)?;

    let logs = backup.join("logs");
    fs::create_dir_all(&logs).at(&logs)?;
    if booted {
        println!("Boot completed");
        report(&android, &logs)?;
    } else {
        eprintln!("WARNING: No boot_completed within {} s", options.boot_timeout);
        let diagnostics = options.data.join("LocalState").join("diagnostics");
        if diagnostics.is_dir() {
            copy_folder(&diagnostics, &logs.join("diagnostics"))?;
        }
    }
    println!("Logs: {}", logs.display());
    if booted {
        Ok(())
    } else {
        Err(fail("Android did not start"))
    }
}

fn wait_for_boot(android: &Android<'_>, timeout: u64) -> Result<bool> {
    let deadline = android.host.clock() + Duration::from_secs(timeout);
    while android.host.clock() < deadline {
        android.connect()?;
        if android.try_shell("getprop sys.boot_completed")?.trim() == "1" {
            return Ok(true);
        }
        android.host.sleep(Duration::from_secs(3));
    }
    Ok(false)
}

/// Saves what Android says about itself and prints the health summary.
fn report(android: &Android<'_>, logs: &Path) -> Result<()> {
    let save = |args: &[&str], name: &str| -> Result<String> {
        let answer = android.ask(args)?;
        if !answer.ok {
            eprintln!("WARNING: {name} may be incomplete: {}", answer.err.trim());
        }
        write(&logs.join(name), &file_lines(&answer.out))?;
        Ok(answer.out)
    };
    save(&["shell", "getprop"], "getprop.txt")?;
    let logcat = save(&["logcat", "-d", "-b", "all"], "logcat.txt")?;
    let dmesg = save(&["shell", "dmesg"], "dmesg.txt")?;
    println!("{}", android.try_shell("getprop ro.build.fingerprint")?);
    let enforce = android.try_shell("getenforce")?;
    println!("\nHealth summary");
    for line in health(&logcat, &dmesg, enforce.trim()) {
        println!("{line}");
    }
    Ok(())
}

/// One line per WSA integration point, plus crash and SELinux counts. Upper and lower case are the
/// same, as in the script.
pub fn health(logcat: &str, dmesg: &str, enforce: &str) -> Vec<String> {
    // Every part must be in one line of the log, in this order.
    const CHECKS: [(&str, &[&str]); 8] = [
        ("fstab SCSI addresses resolved", &["Resolved SCSI address"]),
        ("WsaSystemService started", &["WSA System Service started"]),
        ("IWsaSystemServer registered", &["WsaSystemServerService service added"]),
        (
            "WsaLaunchParamsModifier active",
            &["Registering WsaLaunchParamsModifier"],
        ),
        ("WSA display area policy", &["Creating WsaDisplayArea"]),
        ("WSA SystemUI initializer", &["WsaSystemUIInitializer: Initializing"]),
        (
            "Notification redirection ready",
            &["WsaSystemUIInitializer", "Initialize complete"],
        ),
        (
            "WsaStatusBar registered",
            &["StartServices com.microsoft.windows.statusbar.WsaStatusBar"],
        ),
    ];
    let (logcat, dmesg) = (logcat.to_ascii_lowercase(), dmesg.to_ascii_lowercase());
    let has = |line: &str, parts: &[&str]| {
        parts
            .iter()
            .try_fold(line, |rest, part| {
                rest.split_once(&part.to_ascii_lowercase()).map(|(_, after)| after)
            })
            .is_some()
    };
    let all = || logcat.lines().chain(dmesg.lines());
    let mut out: Vec<String> = CHECKS
        .iter()
        .map(|(name, parts)| {
            let state = if all().any(|line| has(line, parts)) { "ok" } else { "--" };
            format!("  [{state}] {name}")
        })
        .collect();
    let fatal = logcat.lines().filter(|l| l.contains("fatal exception")).count();
    let denied = all().filter(|l| l.contains("avc:  denied")).count();
    out.push(format!(
        "  FATAL EXCEPTION: {fatal}   avc denied: {denied}   SELinux: {enforce}"
    ));
    out
}

fn copy_folder(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).at(to)?;
    for entry in fs::read_dir(from).at(from)? {
        let entry = entry.at(from)?;
        let (path, target) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type().at(&path)?.is_dir() {
            copy_folder(&path, &target)?;
        } else {
            fs::copy(&path, &target).at(&path)?;
        }
    }
    Ok(())
}
