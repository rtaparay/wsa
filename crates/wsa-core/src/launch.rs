// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Starting Android and its apps through WsaClient's execution alias, opening URIs, and handing
//! Windows files to an Android app (the launch part of `legacy/src/install/Package.{h,cpp}`).
#![allow(unsafe_code)]

use crate::package::find_wsa;
use crate::processes::{smart_app_control_on, virtualization_off_in_firmware, wsa_client_alias, x64_build_on_arm64};
use crate::text::{Message, Result, msg, path_arg};
use crate::traces::{ANDROID_FILES_PACKAGE, ANDROID_SETTINGS_PACKAGE, android_app_listed, android_package_name};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows_sys::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use wsa_lang::ids::{IDS_APK_NO_WSA, IDS_CTX_OPEN, IDS_SAC_BLOCKED, IDS_UNKNOWN_ERROR, IDS_VIRT_OFF, IDS_X64_ON_ARM64};
use wsa_win::settings::Store;
use wsa_win::wide::to_wide_z;

const ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION: i32 = 4551;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;
/// The setting of the app chosen for the Launch button (#150).
const LAUNCH_BUTTON_APP: &str = "LaunchApp";

/// `ShellExecuteExW(open)` without UI (`OpenUri`): also an Android app, `wsa://<package>`.
pub fn open_uri(uri: &str) -> Result<()> {
    let file = to_wide_z(uri);
    let verb = to_wide_z("open");
    // SAFETY: SHELLEXECUTEINFOW is plain data; zeroed is valid before the fields are set.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = 1; // SW_SHOWNORMAL
    // SAFETY: `info` is initialized and its strings outlive the call.
    if unsafe { ShellExecuteExW(&raw mut info) } == 0 {
        return Err(Message::error(msg!(IDS_CTX_OPEN, uri), wsa_win::error::last_error()));
    }
    Ok(())
}

/// The checks before anything is started: an x64 build on ARM64 (#183), virtualization off.
fn can_start() -> Result<()> {
    if x64_build_on_arm64() {
        return Err(Message::Id(IDS_X64_ON_ARM64));
    }
    if virtualization_off_in_firmware() {
        return Err(Message::Id(IDS_VIRT_OFF)); // WsaClient would only spin
    }
    Ok(())
}

/// An Android app through WsaClient's alias (`/launch wsa://<package>`, started in the package
/// folder); the shell's URI handler is the fallback. A code integrity policy that refuses
/// WsaClient.exe is said as such (#30). (`LaunchAndroidApp`)
fn launch_android_app(folder: &Path, package: &str) -> Result<()> {
    can_start()?;
    let uri = format!("wsa://{package}");
    if let Some(client) = wsa_client_alias() {
        let mut command = Command::new(&client);
        command.raw_arg(format!("/launch {uri}"));
        if !folder.as_os_str().is_empty() && folder.is_dir() {
            command.current_dir(folder);
        }
        match command.spawn() {
            Ok(_) => return Ok(()),
            Err(e) if e.raw_os_error() == Some(ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION) => {
                return Err(Message::Id(IDS_SAC_BLOCKED));
            }
            Err(_) => {}
        }
    }
    let opened = open_uri(&uri);
    if opened.is_err() && smart_app_control_on() {
        return Err(Message::Id(IDS_SAC_BLOCKED));
    }
    opened
}

fn package_folder() -> PathBuf {
    find_wsa().map(|p| p.location).unwrap_or_default()
}

/// The app chosen for the Launch button; empty when none (or not a package name) (`LaunchButtonApp`).
#[must_use]
pub fn launch_button_app() -> String {
    let package = Store::user().read(LAUNCH_BUTTON_APP, "");
    if android_package_name(&package) {
        package
    } else {
        String::new()
    }
}

/// Chooses it; empty: none. False for a name that is no package name (`SetLaunchButtonApp`).
pub fn set_launch_button_app(package: &str) -> bool {
    if !package.is_empty() && !android_package_name(package) {
        return false;
    }
    let _ = Store::user().write(LAUNCH_BUTTON_APP, package);
    true
}

/// Whether release.json names the Google Play variant (the C++ regex
/// `"variant"\s*:\s*"([^"]*)"` and "Google" in the value).
#[must_use]
pub fn google_play_variant(raw: &str) -> bool {
    let mut rest = raw;
    while let Some(at) = rest.find("\"variant\"") {
        rest = &rest[at + 9..];
        let after = rest.trim_start();
        let Some(after) = after.strip_prefix(':') else { continue };
        let Some(value) = after.trim_start().strip_prefix('"') else {
            continue;
        };
        let Some(end) = value.find('"') else { return false };
        return value[..end].contains("Google");
    }
    false
}

/// Starts Android and shows its first app: the Launch button's app while WSA still has it, else
/// the Play Store on the Google Play variant and Android's Settings otherwise (`LaunchAndroid`).
pub fn launch_android() -> Result<()> {
    let mut google_play = false;
    let mut folder = PathBuf::new();
    if let Some(package) = find_wsa() {
        folder = package.location;
        let raw = std::fs::read(folder.join(wsa_manifest::INSTALLED_MANIFEST)).unwrap_or_default();
        google_play = google_play_variant(&String::from_utf8_lossy(&raw));
    }
    let chosen = launch_button_app();
    if !chosen.is_empty() && android_app_listed(&chosen) {
        return launch_android_app(&folder, &chosen);
    }
    launch_android_app(
        &folder,
        if google_play {
            "com.android.vending"
        } else {
            "com.android.settings"
        },
    )
}

/// An Android app by its package name (`LaunchApp`).
pub fn launch_app(package: &str) -> Result<()> {
    launch_android_app(&package_folder(), package)
}

/// Android's own Settings (`LaunchAndroidSettings`).
pub fn launch_android_settings() -> Result<()> {
    launch_android_app(&package_folder(), ANDROID_SETTINGS_PACKAGE)
}

/// Android's own file manager (`LaunchAndroidFiles`).
pub fn launch_android_files() -> Result<()> {
    launch_android_app(&package_folder(), ANDROID_FILES_PACKAGE)
}

/// Opens WSA Settings' developer page (`OpenWsaDeveloperSettings`).
pub fn open_wsa_developer_settings() -> Result<()> {
    open_uri("wsa-settings:developers")
}

fn spawn_client(arguments: &str, what: &str) -> Result<()> {
    let client = wsa_client_alias().ok_or(Message::Id(IDS_APK_NO_WSA))?;
    match Command::new(&client).raw_arg(arguments).spawn() {
        Ok(_) => Ok(()),
        Err(e) if e.raw_os_error() == Some(ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION) => {
            Err(Message::Id(IDS_SAC_BLOCKED))
        }
        Err(e) => Err(Message::error(
            msg!(IDS_CTX_OPEN, what),
            e.raw_os_error().unwrap_or(0) as u32,
        )),
    }
}

/// Starts Android without showing an app (`wsa://system`, `StartAndroid`).
pub fn start_android() -> Result<()> {
    can_start()?;
    spawn_client("/launch wsa://system", "wsa://system")
}

/// A package name that may go on WsaClient's command line: letters, digits, '_' and single dots,
/// at most 255 characters (`ShareWithAndroidApp`'s check; one part is enough here).
#[must_use]
pub fn share_package_valid(package: &str) -> bool {
    !package.is_empty()
        && package.len() <= 255
        && !package.starts_with('.')
        && !package.ends_with('.')
        && !package.contains("..")
        && package
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// WsaClient's `/share <package> "<file>"...` command line (without the program); the files must
/// exist. Errors as the C++.
pub fn share_arguments(package: &str, files: &[PathBuf], client: &Path) -> Result<String> {
    let mut arguments = format!("/share {package}");
    for file in files {
        let full = std::path::absolute(file).ok().filter(|f| f.is_file());
        let Some(full) = full else {
            return Err(Message::error(path_arg(file), ERROR_FILE_NOT_FOUND));
        };
        arguments.push_str(&format!(" \"{}\"", full.display())); // file names hold no quotes
    }
    // The whole command line: "<client>" <arguments>.
    if client.as_os_str().len() + 3 + arguments.encode_utf16().count() >= 32767 {
        return Err(Message::error(msg!(IDS_CTX_OPEN, "/share"), ERROR_FILENAME_EXCED_RANGE));
    }
    Ok(arguments)
}

/// Hands Windows files to the Android app `package` as Android shares files (#93,
/// `ShareWithAndroidApp`).
pub fn share_with_android_app(package: &str, files: &[PathBuf]) -> Result<()> {
    if !share_package_valid(package) || files.is_empty() {
        return Err(Message::Id(IDS_UNKNOWN_ERROR));
    }
    can_start()?;
    let client = wsa_client_alias().ok_or(Message::Id(IDS_APK_NO_WSA))?;
    let arguments = share_arguments(package, files, &client)?;
    spawn_client(&arguments, "/share")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variant_detection() {
        assert!(google_play_variant(
            r#"{"name": "WSA-Rust", "variant" : "Google Play"}"#
        ));
        assert!(!google_play_variant(r#"{"variant": "AOSP"}"#));
        assert!(!google_play_variant(r#"{"name": "x"}"#));
        assert!(google_play_variant("{\"variant\":\n\"With Google apps\"}"));
    }

    #[test]
    fn share_checks() {
        assert!(share_package_valid("com.example.app"));
        assert!(share_package_valid("single"));
        assert!(!share_package_valid("com..x"));
        assert!(!share_package_valid(".x"));
        assert!(!share_package_valid("a b"));
        assert!(!share_package_valid(""));
        let dir = crate::unpack::tests::scratch("share");
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let client = Path::new(r"C:\x\WsaClient.exe");
        let args = share_arguments("com.a", &[dir.join("a.txt")], client).unwrap();
        assert_eq!(args, format!("/share com.a \"{}\"", dir.join("a.txt").display()));
        assert!(share_arguments("com.a", &[dir.join("missing.txt")], client).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
