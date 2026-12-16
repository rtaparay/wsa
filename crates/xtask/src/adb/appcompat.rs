// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `appcompat`: starts installed Android apps on WSA one by one and reports how each one runs (port
//! of `scripts/android/appcompat-test.ps1`).
//!
//! Every package (all third-party ones, or `--packages`) is force-stopped, started through its
//! launcher activity and, after a wait, looked at:
//! - whether the process is still alive and a Windows window for it is visible;
//! - Java crashes (FATAL EXCEPTION) and native crashes (Fatal signal) during the run;
//! - the app's primary ABI and how its native code runs (native x86, Google's ndk_translation,
//!   Houdini).
//!
//! The result is a Markdown table next to the logs. Needs adb with root (userdebug build) to read
//! `/proc/<pid>/maps`.

use super::host::{Android, Host, Machine};
use super::{NEWLINE, SERIAL, is_package_name, number, write};
use crate::args::Args;
use crate::error::{At, Result, fail, usage};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Options {
    /// None: all third-party packages.
    pub packages: Vec<String>,
    pub wait: u64,
    pub serial: String,
    pub out: PathBuf,
}

pub fn command(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &["--packages", "--wait", "--serial", "--out"], &[])?;
    let packages: Vec<String> = args
        .get("--packages")
        .unwrap_or_default()
        .split(',')
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect();
    if let Some(name) = packages.iter().find(|name| !is_package_name(name)) {
        return Err(usage(format!("{name} is not a package name")));
    }
    let options = Options {
        packages,
        wait: number("--wait", args.get("--wait"), 15)?,
        serial: args.get("--serial").unwrap_or(SERIAL).to_owned(),
        out: args.path("--out").unwrap_or_else(|| r"C:\backup\wsa-appcompat".into()),
    };
    appcompat(&Machine::new()?, &options)
}

/// How an app ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    pub package: String,
    pub version: String,
    pub abi: String,
    pub runs: &'static str,
    pub state: &'static str,
    pub java_crashes: String,
    pub native_crashes: String,
}

pub fn appcompat(host: &dyn Host, options: &Options) -> Result<()> {
    let android = Android {
        host,
        serial: &options.serial,
    };
    android.connect()?;
    android.ask(&["root"])?;
    host.sleep(Duration::from_secs(2));
    android.connect()?;

    let mut packages = options.packages.clone();
    if packages.is_empty() {
        let list = android.try_shell("pm list packages -3")?;
        packages = list
            .lines()
            .map(|line| line.trim())
            .map(|line| line.strip_prefix("package:").unwrap_or(line).to_owned())
            .filter(|name| is_package_name(name))
            .collect();
        if packages.is_empty() {
            return Err(fail(format!(
                "Android at {} lists no third-party apps (is WSA running, with its developer mode on?)",
                options.serial
            )));
        }
    }
    let logs = options.out.join(host.local_time()?.stamp());
    fs::create_dir_all(&logs).at(&logs)?;

    let mut rows = Vec::new();
    for package in packages {
        let (row, log) = test(&android, package, options.wait)?;
        write(&logs.join(format!("{}.log", row.package)), &format!("{log}{NEWLINE}"))?;
        android.try_shell(&format!("am force-stop {}", row.package))?;
        rows.push(row);
    }
    let report = logs.join("appcompat.md");
    write(&report, &markdown(&rows))?;
    println!("{}", table(&rows));
    println!("Report: {}", report.display());
    Ok(())
}

/// Starts one app; how it ran, and the log of the run.
fn test(android: &Android<'_>, package: String, wait: u64) -> Result<(Row, String)> {
    let shell = |command: &str| android.try_shell(command);
    let field = |name: &str| -> Result<String> {
        let line = shell(&format!("dumpsys package {package} | grep -m1 {name}"))?;
        Ok(line
            .split_once('=')
            .map_or(line.as_str(), |(_, value)| value)
            .to_owned())
    };
    let abi = field("primaryCpuAbi")?;
    let version = field("versionName")?;
    shell(&format!("am force-stop {package}; logcat -c; logcat -b crash -c"))?;
    shell(&format!(
        "monkey -p {package} -c android.intent.category.LAUNCHER 1 >/dev/null 2>&1"
    ))?;
    android.host.sleep(Duration::from_secs(wait));
    let pid = shell(&format!("pidof {package}"))?;
    let pid = pid.split_whitespace().next();
    let maps = match pid {
        Some(pid) => shell(&format!("cat /proc/{pid}/maps"))?,
        None => String::new(),
    };
    let java_crashes = shell("logcat -d -b crash | grep -c 'FATAL EXCEPTION'")?
        .trim()
        .to_owned();
    let native_crashes = shell("logcat -d | grep -c 'Fatal signal'")?.trim().to_owned();
    let window = android.host.window_shown(&package)?;
    let log = shell("logcat -d")?;
    let state = match (pid, java_crashes.as_str(), native_crashes.as_str()) {
        (Some(_), "0", "0") if window => "works",
        (Some(_), "0", "0") => "runs, no window",
        _ => "crashes",
    };
    let row = Row {
        runs: runs(&abi, &maps, pid.is_some()),
        package,
        version,
        abi,
        state,
        java_crashes,
        native_crashes,
    };
    Ok((row, log))
}

/// What runs the app's native code. Every app process maps the native bridge library at fork time,
/// so the ABI decides first; for ARM apps the guest linker (arm64 or Houdini's arm) shows which one
/// runs.
pub fn runs(abi: &str, maps: &str, running: bool) -> &'static str {
    let maps_has = |names: &[&str]| names.iter().any(|name| maps.contains(name));
    if abi.contains("x86") {
        "native"
    } else if abi.is_empty() || abi.contains("null") {
        "Java only"
    } else if maps_has(&["/system/bin/arm64/linker64", "/system/lib64/arm64/"]) {
        "ndk_translation"
    } else if maps_has(&["houdini", "/arm/"]) {
        "Houdini"
    } else if !running {
        "not running"
    } else {
        "?"
    }
}

fn markdown(rows: &[Row]) -> String {
    let mut out = format!("| Package | Version | ABI | Native code | State |{NEWLINE}|---|---|---|---|---|{NEWLINE}");
    for r in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |{NEWLINE}",
            r.package, r.version, r.abi, r.runs, r.state
        ));
    }
    out
}

/// The same for the console, with the crash counts.
pub fn table(rows: &[Row]) -> String {
    let header = [
        "Package",
        "Version",
        "ABI",
        "Runs",
        "State",
        "JavaCrashes",
        "NativeCrashes",
    ];
    let mut lines = vec![header.map(str::to_owned), header.map(|name| "-".repeat(name.len()))];
    lines.extend(rows.iter().cloned().map(|r| {
        [
            r.package,
            r.version,
            r.abi,
            r.runs.to_owned(),
            r.state.to_owned(),
            r.java_crashes,
            r.native_crashes,
        ]
    }));
    let width = |column: usize| lines.iter().map(|l| l[column].chars().count()).max().unwrap_or(0);
    let widths: [usize; 7] = std::array::from_fn(width);
    let mut out = String::from("\n");
    for line in &lines {
        let cells: Vec<String> = line.iter().zip(widths).map(|(c, w)| format!("{c:<w$}")).collect();
        out.push_str(cells.join(" ").trim_end());
        out.push('\n');
    }
    out
}
