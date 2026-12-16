// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Android's start and its apps: `InstallApk` and the bodies of `launch`, `launch-app`,
//! `settings`, `files`, `apps`, `uninstall-apk`, `clear-data`, `refresh-google-play` and
//! `register` in `WN::Cli::Run` (`legacy/src/app/Cli.cpp`).
use super::status::launch_button_text;
use super::{fail, format, fraction, of_total, text};
use crate::google_play::{self, GooglePlay};
use crate::system::System;
use wsa_apk::format_bytes;
use wsa_bridges::apk::{ApkError, Stage};
use wsa_bridges::registration::ID_KNOWN_SETTING;
use wsa_cli::backend::LaunchApp;
use wsa_cli::{Args, EXE_NAME, Level, Output, exit};
use wsa_lang::ids::{
    IDS_APK_CONNECTING, IDS_APK_DONE, IDS_APK_INSTALLED_VERSION, IDS_APK_NO_HOST, IDS_APK_OLDER_TEXT, IDS_APK_PM,
    IDS_APK_STARTING, IDS_STATUS_GOOGLE_ALLOWED, IDS_STATUS_GOOGLE_PLAY_REFRESHED, IDS_STATUS_GOOGLE_REFUSED,
    IDS_STATUS_GOOGLE_SHORT, IDS_STATUS_REGISTER, IDS_STATUS_REGISTER_NOHOST, IDS_STATUS_REGISTER_WAIT,
};

/// A window opens: nothing to say, unless it does not.
pub(super) fn started(con: &mut dyn Output, result: wsa_core::Result<()>) -> i32 {
    match result {
        Ok(()) => exit::OK,
        Err(e) => fail(con, e, exit::FAILED),
    }
}

pub(super) fn launch_app(con: &mut dyn Output, sys: &dyn System, request: &LaunchApp) -> i32 {
    match request {
        LaunchApp::Show => con.line(&format!("Launch button             {}", launch_button_text(sys))),
        LaunchApp::Default => {
            sys.set_launch_button_app("");
            con.status(
                Level::Success,
                "launch and the Launch button start Android as before (the Play Store, or Android's Settings)",
            );
        }
        LaunchApp::Set(package) => {
            if !sys.android_app_listed(package) {
                let text =
                    format!("WSA has no app {package} to open (not installed, or an app without a launcher entry)");
                return fail(con, text, exit::FAILED);
            }
            sys.set_launch_button_app(package);
            let line = format!("launch and the Launch button open {package} now");
            con.status(Level::Success, &line);
        }
    }
    exit::OK
}

/// Android is reached through the background host, or straight by an elevated process.
fn reachable(con: &mut dyn Output, sys: &dyn System) -> Result<(), i32> {
    if sys.is_elevated() || sys.host_listening() {
        Ok(())
    } else {
        Err(fail(con, text(IDS_APK_NO_HOST), exit::UNAVAILABLE))
    }
}

/// How many columns a character takes in `std::format`'s padding (the C++): two for East Asian
/// wide characters and emoji, none for what joins the character before it.
fn columns(c: char) -> usize {
    match u32::from(c) {
        0x0300..=0x036F | 0x200D | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F
        | 0x2329..=0x232A
        | 0x2E80..=0x303E
        | 0x3040..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE10..=0xFE19
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x2FFFD
        | 0x30000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// `{:<width}` of `std::format`.
fn left(text: &str, width: usize) -> String {
    let used: usize = text.chars().map(columns).sum();
    format!("{text}{}", " ".repeat(width.saturating_sub(used)))
}

pub(super) fn apps(con: &mut dyn Output, sys: &dyn System) -> i32 {
    if let Err(code) = reachable(con, sys) {
        return code;
    }
    let apps = match sys.list_apps() {
        Ok(apps) => apps,
        Err(e) => return fail(con, e, exit::FAILED),
    };
    for app in &apps {
        let label = if app.label.is_empty() { "-" } else { &app.label };
        let (label, package) = (left(label, 32), left(&app.package, 48));
        con.line(&format!("{label} {package} {}", app.version_code));
    }
    con.line(&format!("{} app(s) installed by the user", apps.len()));
    // Android runs now: the Start menu and "Installed apps" lose what WsaClient left (#40).
    sys.reconcile_launcher_apps();
    exit::OK
}

/// `uninstall-apk` and `clear-data`, confirmed.
pub(super) fn change(
    con: &mut dyn Output,
    sys: &dyn System,
    package: &str,
    request: fn(&dyn System, &str) -> Result<String, ApkError>,
) -> i32 {
    if let Err(code) = reachable(con, sys) {
        return code;
    }
    match request(sys, package) {
        Ok(answer) => {
            con.status(Level::Success, &format!("{package}: {answer}"));
            exit::OK
        }
        Err(e) => fail(con, e, exit::FAILED),
    }
}

pub(super) fn install_apk(con: &mut dyn Output, sys: &dyn System, file: &str, args: &Args) -> i32 {
    let mut bundle = match wsa_cli::open_app_file(file) {
        Ok(bundle) => bundle,
        Err(e) => return fail(con, e, exit::FAILED),
    };
    let info = bundle.info();
    let app = AppFile {
        label: info.label.clone(),
        package: info.package.clone(),
        version_name: info.version_name.clone(),
        version_code: info.version_code,
        apks: info.apk_count(),
        expansions: info.obb_count(),
        bytes: info.total_bytes(),
    };
    install_opened(con, sys, &app, args, &mut |progress| {
        sys.install_app(&mut bundle, progress)
    })
}

/// What `install-apk` says about an app file.
pub(super) struct AppFile {
    pub label: String,
    pub package: String,
    pub version_name: String,
    pub version_code: u64,
    pub apks: usize,
    pub expansions: usize,
    pub bytes: u64,
}

/// Where an installation's stages go: the stage, bytes done, bytes in all.
pub(super) type Stages<'a> = &'a mut dyn FnMut(Stage, u64, u64);

/// `InstallApk` once the file is open; `install` is the installation itself.
pub(super) fn install_opened(
    con: &mut dyn Output,
    sys: &dyn System,
    app: &AppFile,
    args: &Args,
    install: &mut dyn FnMut(Stages<'_>) -> Result<String, ApkError>,
) -> i32 {
    con.line(&format!(
        "{}  {}  {} ({})",
        app.label, app.package, app.version_name, app.version_code
    ));
    con.line(&format!(
        "{} APK file(s), {} expansion file(s), {}",
        app.apks,
        app.expansions,
        format_bytes(app.bytes)
    ));
    if let Err(code) = reachable(con, sys) {
        return code;
    }
    if let Some(installed) = sys.query_installed(&app.package) {
        let version = format!("{} ({})", installed.name, installed.code);
        con.line(&format(IDS_APK_INSTALLED_VERSION, &[&version]));
        if app.version_code < installed.code {
            return fail(con, text(IDS_APK_OLDER_TEXT), exit::FAILED);
        }
    }
    con.set_progress_enabled(!args.no_progress);
    let mut bar = false;
    let mut last = None;
    let result = install(&mut |stage, done, total| {
        if stage == Stage::Sending && total != 0 {
            con.progress("Sending", fraction(done, total), &of_total(done, total));
            bar = true;
        } else if last != Some(stage) {
            if bar {
                con.end_progress();
            }
            bar = false;
            let id = match stage {
                Stage::StartingAndroid => IDS_APK_STARTING,
                Stage::Installing => IDS_APK_PM,
                Stage::Connecting | Stage::Sending => IDS_APK_CONNECTING,
            };
            con.status(Level::Info, &text(id));
        }
        last = Some(stage);
    });
    if bar {
        con.end_progress();
    }
    match result {
        Ok(_) => {
            con.status(Level::Success, &format(IDS_APK_DONE, &[&app.label]));
            exit::OK
        }
        Err(e) => fail(con, e, exit::FAILED),
    }
}

pub(super) fn refresh_google_play(con: &mut dyn Output, sys: &dyn System) -> i32 {
    let answer = match sys.refresh_google_play() {
        Ok(answer) => answer,
        Err(e) => return fail(con, e, exit::FAILED),
    };
    // Google's answer at the check-in (#148): none from an older release.
    if answer.id.is_empty() || (answer.allowed && answer.until == 0) {
        con.status(Level::Success, &text(IDS_STATUS_GOOGLE_PLAY_REFRESHED));
        return exit::OK;
    }
    if !answer.allowed {
        con.status(Level::Warning, &text(IDS_STATUS_GOOGLE_REFUSED));
        con.line(&format!("Register the device ID with Google: {EXE_NAME} register"));
        return exit::FAILED;
    }
    let soon = google_play::ends_soon(GooglePlay::Allowed(answer.until), google_play::unix_ms_now());
    let (level, id) = if soon {
        (Level::Warning, IDS_STATUS_GOOGLE_SHORT)
    } else {
        (Level::Success, IDS_STATUS_GOOGLE_ALLOWED)
    };
    con.status(level, &format(id, &[&crate::sys::local_time_text(answer.until)]));
    exit::OK
}

pub(super) fn register(con: &mut dyn Output, sys: &dyn System) -> i32 {
    if !sys.host().request_registration() {
        return fail(con, text(IDS_STATUS_REGISTER_NOHOST), exit::FAILED);
    }
    if sys.store().read_dword(ID_KNOWN_SETTING, 0) != 0 {
        con.status(Level::Success, &text(IDS_STATUS_REGISTER));
        return exit::OK;
    }
    con.status(Level::Info, &text(IDS_STATUS_REGISTER_WAIT));
    started(con, sys.launch_android())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_counts_columns_as_the_cpp() {
        assert_eq!(left("ab", 4), "ab  ");
        assert_eq!(left("微信", 6), "微信  ");
        assert_eq!(left("e\u{301}", 3), "e\u{301}  ");
        assert_eq!(left("longer", 3), "longer");
    }
}
