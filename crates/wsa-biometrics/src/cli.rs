// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The commands `hello` and `elevation`: `Hello`, `HelloRemember` and `Elevation` of
//! `legacy/src/app/Cli.cpp`, with their exact output (English: scripts parse it) except the product's
//! name.
//!
//! `wsa-cli` parses the arguments and asks for `--yes`; its `Backend` calls these functions with an
//! adapter from its `Output` to [`Console`]. Each returns the exit code ([`exit`]).
use std::cell::RefCell;

use wsa_core::apk_store::ApkSource;
use wsa_core::config::PRODUCT;
use wsa_core::{Level, Message};
use wsa_hyperv::StopToken;
use wsa_net::format_bytes;
use wsa_win::signature::official_features;

use crate::hello::{WindowsHello, verifies_through_helper};
use crate::hello_bridge::{self, BridgeResult};
use crate::remember;
use crate::root::{self, RootMode, RootSettings};
use crate::verify::{HelloStatus, Verifier, VerifyResult, status_text};

/// The exit codes used here (`wsa_cli::exit` has the same values).
pub mod exit {
    /// Done.
    pub const OK: i32 = 0;
    /// The operation failed.
    pub const FAILED: i32 = 1;
    /// Not possible here.
    pub const UNAVAILABLE: i32 = 3;
    /// Canceled.
    pub const CANCELED: i32 = 4;
}

/// Where the commands write (`wsa_cli::output::Output`).
pub trait Console {
    /// A line on stdout.
    fn line(&mut self, text: &str);
    /// A status line: `[ OK ] text`.
    fn status(&mut self, level: Level, text: &str);
    /// The progress bar.
    fn progress(&mut self, label: &str, fraction: f64, detail: &str);
    /// Keeps the last bar.
    fn end_progress(&mut self);
}

const NOT_ELEVATED: &str = "run this from an elevated (administrator) prompt";

/// `hello --check`: whether Windows Hello is set up.
pub fn hello_check(con: &mut dyn Console) -> i32 {
    check(con, &WindowsHello)
}

fn check(con: &mut dyn Console, verifier: &dyn Verifier) -> i32 {
    let status = verifier.availability();
    con.line(&format!("Windows Hello  {}", status_text(status)));
    if status == HelloStatus::Available {
        exit::OK
    } else {
        exit::UNAVAILABLE
    }
}

/// `hello --test`: asks Windows Hello now.
pub fn hello_test(con: &mut dyn Console) -> i32 {
    test(con, &WindowsHello, &verifies_through_helper)
}

fn test(con: &mut dyn Console, verifier: &dyn Verifier, through_helper: &dyn Fn() -> bool) -> i32 {
    let code = check(con, verifier);
    if code != exit::OK {
        return code;
    }
    con.line(if through_helper() {
        "Asked by       a helper with your own token (this prompt is elevated)"
    } else {
        "Asked by       this process"
    });
    let result = verifier.verify(&format!("{PRODUCT} Windows Hello test"), &StopToken::never());
    let (level, code) = match result {
        VerifyResult::Verified => (Level::Success, exit::OK),
        VerifyResult::Canceled => (Level::Warning, exit::CANCELED),
        _ => (Level::Warning, exit::FAILED),
    };
    con.status(level, &format!("Result: {}", result.cli_text()));
    code
}

/// `hello`: the Windows Hello bridge until `stop` (Ctrl+C). `host_running`: the background host serves
/// it already. The log goes where [`wsa_core::hooks::set_log_sink`] says: the caller points it (and
/// [`wsa_hyperv::set_log_sink`]) at the console meanwhile.
pub fn hello_bridge(con: &mut dyn Console, host_running: bool, stop: &StopToken) -> i32 {
    if !wsa_win::system::is_elevated() {
        con.status(Level::Error, NOT_ELEVATED);
        return exit::UNAVAILABLE;
    }
    if !official_features() {
        con.status(
            Level::Error,
            &format!("Windows Hello for Android is only in the official (signed) {PRODUCT}"),
        );
        return exit::UNAVAILABLE;
    }
    if host_running {
        con.status(
            Level::Warning,
            &format!(
                r"the {PRODUCT} background host already serves Windows Hello (see the log in %LOCALAPPDATA%\{PRODUCT})"
            ),
        );
        return exit::UNAVAILABLE;
    }
    match hello_bridge::run(std::sync::Arc::new(WindowsHello), stop) {
        BridgeResult::Stopped => exit::OK,
        BridgeResult::NotElevated => exit::UNAVAILABLE,
    }
}

/// `hello remember`: shows the setting.
pub fn hello_remember_show(con: &mut dyn Console) -> i32 {
    con.line(&format!(
        "Remember Windows Hello  {}",
        remember::text(remember::minutes())
    ));
    exit::OK
}

/// `hello remember off|5|30|lock`, accepted by the user (`--yes`, or off): `minutes` is one of
/// [`remember::CHOICES`].
pub fn hello_remember_set(con: &mut dyn Console, minutes: u32) -> i32 {
    if let Err(e) = remember::set_minutes(minutes) {
        con.status(Level::Error, &e.to_string());
        return exit::FAILED;
    }
    con.status(
        Level::Success,
        &format!("Remember Windows Hello: {}", remember::text(minutes)),
    );
    exit::OK
}

/// `elevation`: shows every root setting.
pub fn elevation_show(con: &mut dyn Console) -> i32 {
    let kernel_su = wsa_core::kernelsu::installed().is_some();
    show(
        con,
        &RootSettings::user(),
        wsa_core::magisk::verified().map(|a| a.version).as_deref(),
        kernel_su,
        wsa_core::kernelsu::verified().map(|a| a.version).as_deref(),
    );
    exit::OK
}

fn show(con: &mut dyn Console, s: &RootSettings, magisk: Option<&str>, kernel_su: bool, manager: Option<&str>) {
    let on = |on: bool| if on { "on" } else { "off" };
    let in_android = |mode: RootMode| match s.in_android(mode) {
        None => "waiting for Android to confirm the change",
        Some(true) => "on from its next start",
        Some(false) => "off",
    };
    con.line(&format!(
        "Root for Android apps  {}",
        if s.elevation() {
            "on (every request is confirmed with Windows Hello)"
        } else {
            "off"
        }
    ));
    con.line(&format!(
        "su for root apps       {}",
        if s.su() { "on (apps see su, a link to 0)" } else { "off" }
    ));
    let kept = magisk.map_or_else(String::new, |v| format!(" (Magisk {v} kept for Android)"));
    con.line(&format!(
        "Magisk mode            {}{kept}",
        on(s.mode(RootMode::Magisk))
    ));
    con.line(&format!("Magisk in Android      {}", in_android(RootMode::Magisk)));
    let note = if kernel_su {
        manager.map_or_else(String::new, |v| format!(" (manager {v} kept for Android)"))
    } else {
        " (the installed release does not have it)".to_owned()
    };
    con.line(&format!(
        "KernelSU-Next mode     {}{note}",
        on(s.mode(RootMode::KernelSu))
    ));
    con.line(&format!("KernelSU-Next in Android {}", in_android(RootMode::KernelSu)));
}

/// `elevation on|off`: root for Android apps.
pub fn elevation_root(con: &mut dyn Console, enable: bool) -> i32 {
    if enable && !official_features() {
        con.status(
            Level::Error,
            &format!("root for Android apps is only in the official (signed) {PRODUCT}"),
        );
        return exit::UNAVAILABLE;
    }
    if enable && WindowsHello.availability() != HelloStatus::Available {
        con.status(
            Level::Warning,
            "Windows Hello is not set up for this account: requests will be refused until it is",
        );
    }
    if let Err(e) = root::set_elevation(enable) {
        con.status(Level::Error, &e.to_string());
        return exit::FAILED;
    }
    con.status(
        Level::Success,
        if enable {
            "root for Android apps is on: apps ask with the command 0, Windows Hello decides"
        } else {
            "root for Android apps is off"
        },
    );
    exit::OK
}

/// `elevation su on|off`.
pub fn elevation_su(con: &mut dyn Console, enable: bool) -> i32 {
    if let Err(e) = root::set_su(enable) {
        con.status(Level::Error, &e.to_string());
        return exit::FAILED;
    }
    con.status(
        Level::Success,
        if enable {
            "su for root apps is on (while root for Android apps is on)"
        } else {
            "su for root apps is off"
        },
    );
    exit::OK
}

/// `elevation magisk on|off` and `elevation kernelsu on|off`: downloads and checks the APK first. A
/// stop request on `stop` ends the download.
pub fn elevation_mode(con: &mut dyn Console, mode: RootMode, enable: bool, stop: &StopToken) -> i32 {
    let (name, short, other_name, other) = match mode {
        RootMode::Magisk => ("Magisk", "Magisk", "KernelSU-Next", RootMode::KernelSu),
        RootMode::KernelSu => ("KernelSU-Next", "KernelSU-Next manager", "Magisk", RootMode::Magisk),
    };
    if enable {
        if !official_features() {
            con.status(
                Level::Error,
                &format!("{name} mode is only in the official (signed) {PRODUCT}"),
            );
            return exit::UNAVAILABLE;
        }
        let source = match mode {
            RootMode::Magisk => wsa_core::magisk::latest(stop),
            RootMode::KernelSu => {
                let Some(release) = wsa_core::kernelsu::installed() else {
                    con.status(
                        Level::Error,
                        "the installed Android release does not have KernelSU-Next (an official release that lists it \
                         is needed)",
                    );
                    return exit::UNAVAILABLE;
                };
                wsa_core::kernelsu::find(&release, stop)
            }
        };
        let source = match source {
            Ok(source) => source,
            Err(e) => {
                con.status(Level::Error, &e.to_string());
                return exit::UNAVAILABLE;
            }
        };
        if let Err(e) = fetch(con, mode, &source, name, short, stop) {
            con.status(Level::Error, &e.to_string());
            return exit::FAILED;
        }
    }
    let settings = RootSettings::user();
    let other_was_on = settings.mode(other);
    if let Err(e) = root::set_mode(mode, enable) {
        con.status(Level::Error, &e.to_string());
        return exit::FAILED;
    }
    if enable && other_was_on {
        con.status(
            Level::Info,
            &format!("{other_name} mode is off now: one of Magisk and KernelSU-Next at a time"),
        );
    }
    if enable && !settings.elevation() {
        con.status(
            Level::Warning,
            &format!("root for Android apps is off: {name} mode starts once it is on"),
        );
    }
    con.status(Level::Success, mode_text(mode, enable));
    exit::OK
}

fn mode_text(mode: RootMode, enable: bool) -> &'static str {
    match (mode, enable) {
        (RootMode::Magisk, true) => {
            "Magisk mode is on: Android starts Magisk from its next start (\"stop\" restarts it now)"
        }
        (RootMode::Magisk, false) => {
            "Magisk mode is off: Android drops Magisk at its next start (\"stop\" restarts it now)"
        }
        (RootMode::KernelSu, true) => {
            "KernelSU-Next mode is on: Android loads it from its next start (\"stop\" restarts it now)"
        }
        (RootMode::KernelSu, false) => {
            "KernelSU-Next mode is off: Android drops it at its next start (\"stop\" restarts it now)"
        }
    }
}

fn fetch(
    con: &mut dyn Console,
    mode: RootMode,
    source: &ApkSource,
    name: &str,
    short: &str,
    stop: &StopToken,
) -> wsa_core::Result<()> {
    let stored = match mode {
        RootMode::Magisk => wsa_core::magisk::verified(),
        RootMode::KernelSu => wsa_core::kernelsu::verified(),
    };
    let kept = stored.is_some_and(|s| s.sha256 == source.sha256); // the download skips it
    let phase = format!("{name} {}", source.version);
    let shared = RefCell::new(&mut *con);
    let result = {
        let mut progress = |done: u64, total: u64| {
            if total != 0 {
                let detail = format!("{} / {}", format_bytes(done), format_bytes(total));
                shared
                    .borrow_mut()
                    .progress(&phase, done as f64 / total as f64, &detail);
            }
        };
        let mut log = |m: Message| shared.borrow_mut().status(Level::Info, &m.to_string());
        match mode {
            RootMode::Magisk => wsa_core::magisk::download(source, &mut progress, &mut log, stop),
            RootMode::KernelSu => wsa_core::kernelsu::download(source, &mut progress, &mut log, stop),
        }
    };
    con.end_progress();
    result?;
    con.status(
        Level::Success,
        &format!(
            "{short} {} {} (SHA-256 {})",
            source.version,
            if kept {
                "is already here, checked"
            } else {
                "downloaded from GitHub and checked"
            },
            source.sha256
        ),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_win::handle::RegRoot;
    use wsa_win::settings::Store;

    #[derive(Default)]
    struct Capture(String);
    impl Console for Capture {
        fn line(&mut self, text: &str) {
            self.0 += &format!("{text}\n");
        }
        fn status(&mut self, level: Level, text: &str) {
            self.0 += &format!("{level:?}: {text}\n");
        }
        fn progress(&mut self, _: &str, _: f64, _: &str) {}
        fn end_progress(&mut self) {}
    }

    struct Fake(HelloStatus, VerifyResult);
    impl Verifier for Fake {
        fn availability(&self) -> HelloStatus {
            self.0
        }
        fn verify(&self, prompt: &str, _: &StopToken) -> VerifyResult {
            assert_eq!(prompt, "WSA-Rust Windows Hello test");
            self.1
        }
    }

    #[test]
    fn hello_check_and_test() {
        let mut con = Capture::default();
        let code = check(&mut con, &Fake(HelloStatus::DisabledByPolicy, VerifyResult::Verified));
        assert_eq!(code, exit::UNAVAILABLE);
        assert_eq!(con.0, "Windows Hello  disabled by Windows policy\n");

        for (result, code, last) in [
            (VerifyResult::Verified, exit::OK, "Success: Result: verified\n"),
            (VerifyResult::Canceled, exit::CANCELED, "Warning: Result: canceled\n"),
            (
                VerifyResult::NotAvailable,
                exit::FAILED,
                "Warning: Result: not available\n",
            ),
        ] {
            let mut con = Capture::default();
            assert_eq!(test(&mut con, &Fake(HelloStatus::Available, result), &|| false), code);
            assert_eq!(
                con.0,
                format!(
                    "Windows Hello  available (fingerprint / Windows Hello ready)\nAsked by       this process\n{last}"
                )
            );
        }
        let mut con = Capture::default();
        let fake = Fake(HelloStatus::NotConfigured, VerifyResult::Verified);
        assert_eq!(test(&mut con, &fake, &|| panic!("nothing is asked")), exit::UNAVAILABLE);
    }

    #[test]
    fn elevation_shows_every_setting() {
        let path = format!(r"Software\KVC\WSA-Test-Biometrics-Cli-{}", std::process::id());
        let store = Store::new(RegRoot::CurrentUser, &path);
        let settings = RootSettings::new(store.clone());
        settings.set_elevation(true).unwrap();
        settings.set_mode(RootMode::Magisk, true).unwrap();
        let mut con = Capture::default();
        show(&mut con, &settings, Some("v31.1"), false, None);
        store.remove_key();
        assert_eq!(
            con.0,
            "Root for Android apps  on (every request is confirmed with Windows Hello)\n\
             su for root apps       off\n\
             Magisk mode            on (Magisk v31.1 kept for Android)\n\
             Magisk in Android      waiting for Android to confirm the change\n\
             KernelSU-Next mode     off (the installed release does not have it)\n\
             KernelSU-Next in Android off\n"
        );
    }

    #[test]
    fn remember_takes_only_the_offered_values() {
        let mut con = Capture::default();
        assert_eq!(hello_remember_set(&mut con, 7), exit::FAILED);
        assert!(con.0.starts_with("Error: "));
    }
}
