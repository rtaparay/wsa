// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `elevation` (`Elevation` of `legacy/src/app/Cli.cpp`): root for Android apps and its modes.
use super::{done, fail, fraction, of_total, on_off};
use crate::host::{self, KERNELSU, MAGISK, RootMode};
use crate::system::{RootApk, System};
use std::cell::RefCell;
use wsa_biometrics::verify::HelloStatus;
use wsa_cli::backend::Elevation;
use wsa_cli::{Args, Level, Output, exit};
use wsa_core::apk_store::ApkSource;
use wsa_core::config::PRODUCT;

pub(super) fn elevation(con: &mut dyn Output, sys: &dyn System, request: Elevation, args: &Args) -> i32 {
    match request {
        Elevation::Show => show(con, sys),
        Elevation::KernelSu(true) => kernelsu_on(con, sys, args),
        Elevation::KernelSu(false) => switch(
            con,
            sys,
            KERNELSU,
            false,
            "KernelSU-Next mode is off: Android drops it at its next start (\"stop\" restarts it now)",
        ),
        Elevation::Magisk(true) => magisk_on(con, sys, args),
        Elevation::Magisk(false) => switch(
            con,
            sys,
            MAGISK,
            false,
            "Magisk mode is off: Android drops Magisk at its next start (\"stop\" restarts it now)",
        ),
        Elevation::Su(on) => {
            let success = if on {
                "su for root apps is on (while root for Android apps is on)"
            } else {
                "su for root apps is off"
            };
            done(con, host::set_elevation_su_enabled(sys, on), success)
        }
        Elevation::Root(true) => {
            if !sys.official_features() {
                return unofficial(con, "root for Android apps");
            }
            if sys.hello_status() != HelloStatus::Available {
                let line = "Windows Hello is not set up for this account: requests will be refused until it is";
                con.status(Level::Warning, line);
            }
            done(
                con,
                host::set_elevation_enabled(sys, true),
                "root for Android apps is on: apps ask with the command 0, Windows Hello decides",
            )
        }
        Elevation::Root(false) => done(
            con,
            host::set_elevation_enabled(sys, false),
            "root for Android apps is off",
        ),
    }
}

fn unofficial(con: &mut dyn Output, what: &str) -> i32 {
    let text = format!("{what} is only in the official (signed) {PRODUCT}");
    fail(con, text, exit::UNAVAILABLE)
}

fn in_android(sys: &dyn System, mode: RootMode) -> &'static str {
    match host::mode_in_android(sys.store(), mode) {
        None => "waiting for Android to confirm the change",
        Some(true) => "on from its next start",
        Some(false) => "off",
    }
}

fn show(con: &mut dyn Output, sys: &dyn System) -> i32 {
    let store = sys.store();
    let root = if host::elevation_enabled(store) {
        "on (every request is confirmed with Windows Hello)"
    } else {
        "off"
    };
    con.line(&format!("Root for Android apps  {root}"));
    let su = if host::elevation_su_enabled(store) {
        "on (apps see su, a link to 0)"
    } else {
        "off"
    };
    con.line(&format!("su for root apps       {su}"));

    let mode = on_off(host::mode_enabled(store, MAGISK));
    let kept = match sys.root_apk(RootApk::Magisk) {
        Some(apk) => format!(" (Magisk {} kept for Android)", apk.version),
        None => String::new(),
    };
    con.line(&format!("Magisk mode            {mode}{kept}"));
    con.line(&format!("Magisk in Android      {}", in_android(sys, MAGISK)));

    let mode = on_off(host::mode_enabled(store, KERNELSU));
    let kept = match (sys.kernelsu_release(), sys.root_apk(RootApk::KernelSu)) {
        (None, _) => " (the installed release does not have it)".to_owned(),
        (Some(_), Some(apk)) => format!(" (manager {} kept for Android)", apk.version),
        (Some(_), None) => String::new(),
    };
    con.line(&format!("KernelSU-Next mode     {mode}{kept}"));
    con.line(&format!("KernelSU-Next in Android {}", in_android(sys, KERNELSU)));
    exit::OK
}

/// Downloads the APK of a mode unless it is kept already, checks it, and says so. `phase` names
/// the bar ("Magisk v31.1"), `name` what was downloaded.
fn fetch(
    con: &mut dyn Output,
    sys: &dyn System,
    which: RootApk,
    source: &ApkSource,
    (phase, name): (&str, &str),
    args: &Args,
) -> Result<(), i32> {
    // The download skips an APK that is here already.
    let kept = sys.root_apk(which).is_some_and(|s| s.sha256 == source.sha256);
    con.set_progress_enabled(!args.no_progress);
    let shared = RefCell::new(&mut *con);
    let downloaded = sys.download_root_apk(
        which,
        source,
        &mut |done, total| {
            if total != 0 {
                let mut con = shared.borrow_mut();
                con.progress(phase, fraction(done, total), &of_total(done, total));
            }
        },
        &mut |line| shared.borrow_mut().status(Level::Info, &line.to_string()),
    );
    con.end_progress();
    downloaded.map_err(|e| fail(con, e, exit::FAILED))?;
    let how = if kept {
        "is already here, checked"
    } else {
        "downloaded from GitHub and checked"
    };
    con.status(Level::Success, &format!("{name} {how} (SHA-256 {})", source.sha256));
    Ok(())
}

/// The end of both modes: the setting, what it turned off, what it still needs.
fn switch(con: &mut dyn Output, sys: &dyn System, mode: RootMode, on: bool, success: &str) -> i32 {
    let (name, other, other_name) = if mode == MAGISK {
        ("Magisk", KERNELSU, "KernelSU-Next")
    } else {
        ("KernelSU-Next", MAGISK, "Magisk")
    };
    let other_was_on = host::mode_enabled(sys.store(), other);
    if let Err(e) = host::set_mode_enabled(sys, mode, on) {
        return fail(con, e, exit::FAILED);
    }
    if on && other_was_on {
        let line = format!("{other_name} mode is off now: one of Magisk and KernelSU-Next at a time");
        con.status(Level::Info, &line);
    }
    if on && !host::elevation_enabled(sys.store()) {
        let line = format!("root for Android apps is off: {name} mode starts once it is on");
        con.status(Level::Warning, &line);
    }
    con.status(Level::Success, success);
    exit::OK
}

fn magisk_on(con: &mut dyn Output, sys: &dyn System, args: &Args) -> i32 {
    if !sys.official_features() {
        return unofficial(con, "Magisk mode");
    }
    let source = match sys.find_magisk() {
        Ok(source) => source,
        Err(e) => return fail(con, e, exit::UNAVAILABLE),
    };
    let name = format!("Magisk {}", source.version);
    if let Err(code) = fetch(con, sys, RootApk::Magisk, &source, (&name, &name), args) {
        return code;
    }
    switch(
        con,
        sys,
        MAGISK,
        true,
        "Magisk mode is on: Android starts Magisk from its next start (\"stop\" restarts it now)",
    )
}

fn kernelsu_on(con: &mut dyn Output, sys: &dyn System, args: &Args) -> i32 {
    if !sys.official_features() {
        return unofficial(con, "KernelSU-Next mode");
    }
    let Some(release) = sys.kernelsu_release() else {
        let text =
            "the installed Android release does not have KernelSU-Next (an official release that lists it is needed)";
        return fail(con, text, exit::UNAVAILABLE);
    };
    let source = match sys.find_kernelsu(&release) {
        Ok(source) => source,
        Err(e) => return fail(con, e, exit::UNAVAILABLE),
    };
    let phase = format!("KernelSU-Next {}", source.version);
    let name = format!("KernelSU-Next manager {}", source.version);
    if let Err(code) = fetch(con, sys, RootApk::KernelSu, &source, (&phase, &name), args) {
        return code;
    }
    switch(
        con,
        sys,
        KERNELSU,
        true,
        "KernelSU-Next mode is on: Android loads it from its next start (\"stop\" restarts it now)",
    )
}
