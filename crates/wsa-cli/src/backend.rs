// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The seam between the command line and the crates that do the work.
//!
//! [`crate::commands`] keeps everything of `legacy/src/app/Cli.cpp` that needs no system call:
//! parsing, the usage messages, the `--yes` checks that come first in the C++, and the commands
//! with a finished backend (`version`, `lng-*`, `apk-info`). Every other command calls one method
//! of [`Backend`] with the arguments already checked and typed, in the C++ order: what the C++
//! asks the system before a check (elevation, the state of a backup ...) stays in the method.
//!
//! Each method has a default body that answers "not available in the Rust preview yet" with
//! [`exit::NOT_IN_PREVIEW`]; [`PreviewBackend`] keeps all defaults. Wiring a command later means
//! overriding its one method in the real backend (in `wsa-core`, `wsa-bridges` ... or the app),
//! writing its output to `con` with the C++ texts (see the C++ function named in each method's
//! docs).

use crate::args::Args;
use crate::exit;
use crate::output::{Level, Output};

/// `Host::kHelloUntilLocked` (`legacy/src/host/Host.h`): Windows Hello is remembered until
/// Windows is locked.
pub const HELLO_UNTIL_LOCKED: u32 = 0xFFFF_FFFF;

/// `HelloRememberText` (`Cli.cpp`): how `status` and `hello remember` describe the setting.
#[must_use]
pub fn hello_remember_text(minutes: u32) -> String {
    match minutes {
        0 => "off (Windows Hello asks every time)".to_owned(),
        HELLO_UNTIL_LOCKED => "until Windows is locked".to_owned(),
        m => format!("for {m} minutes"),
    }
}

/// What the placeholder writes: `"[FAIL] <command>: not available in the Rust preview yet ..."`
/// on stderr. Returns [`exit::NOT_IN_PREVIEW`].
pub fn not_available(con: &mut dyn Output, command: &str) -> i32 {
    con.status(
        Level::Error,
        &format!("{command}: not available in the Rust preview yet (the C++ WSA-Next.exe still does it)"),
    );
    exit::NOT_IN_PREVIEW
}

/// `launch-app [<package>|default]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchApp {
    /// No argument: show what the Launch button opens.
    Show,
    /// `default`: the Play Store, or Android's Settings.
    Default,
    /// A syntactically valid package name (`Install::AndroidPackageName`); whether WSA lists it
    /// is the backend's check.
    Set(String),
}

/// `developer-mode [on|off|settings]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeveloperMode {
    /// No argument: show it.
    Show,
    /// `settings`: open WSA Settings' developer page.
    Settings,
    /// `on` / `off`.
    Set(bool),
}

/// `windows-folders [drives on|off | add <folder> | remove <folder>]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowsFolders {
    /// No argument: the drives setting and the folders added.
    Show,
    /// `drives on|off`.
    Drives(bool),
    /// `add <folder>`, as typed.
    Add(String),
    /// `remove <folder>`, as typed.
    Remove(String),
}

/// `nfc [on|off|--list-readers|reader auto|"reader name"]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Nfc {
    /// `--list-readers`.
    ListReaders,
    /// No argument: show the state.
    Show,
    /// `on` / `off`, then the state.
    Enable(bool),
    /// `reader auto` (`None`) or `reader <full name>`, then the state.
    Reader(Option<String>),
}

/// `usb --list [--all] | --status | --attach <id> | --detach | --switch-driver <id> |
/// --restore-driver <id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Usb {
    /// `--list`, `--all`: also the blocked devices.
    List {
        /// `--all`.
        all: bool,
    },
    /// `--status`.
    Status,
    /// `--attach <id>`.
    Attach(String),
    /// `--detach`.
    Detach,
    /// `--switch-driver <id>`.
    SwitchDriver(String),
    /// `--restore-driver <id>`.
    RestoreDriver(String),
}

/// `hello [--check | --test]`: the bridge, or a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hello {
    /// `--check`: is Windows Hello set up.
    Check,
    /// `--test`: ask Windows Hello now.
    Test,
    /// No option: the Windows Hello bridge until Ctrl+C.
    Bridge,
}

/// `elevation [on|off]`, `elevation su|magisk|kernelsu on|off`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    /// No argument: show every root setting.
    Show,
    /// `on` / `off`: root for Android apps.
    Root(bool),
    /// `su on|off`.
    Su(bool),
    /// `magisk on|off`.
    Magisk(bool),
    /// `kernelsu on|off`.
    KernelSu(bool),
}

/// The commands whose work lives in other crates: one method each, in the order of the C++
/// dispatch in `WN::Cli::Run`. `args` carries the global options (`--source`, `--dir`, `--yes`,
/// `--no-progress`, `--all` ...).
#[allow(unused_variables)]
pub trait Backend {
    /// `status` (`Status` in Cli.cpp).
    fn status(&self, con: &mut dyn Output, args: &Args) -> i32 {
        not_available(con, "status")
    }
    /// `check` (`Check`).
    fn check(&self, con: &mut dyn Output, args: &Args) -> i32 {
        not_available(con, "check")
    }
    /// `install` (`Install`): elevation, manifest, plan, `--yes` for the questions.
    fn install(&self, con: &mut dyn Output, args: &Args) -> i32 {
        not_available(con, "install")
    }
    /// `uninstall [--all] [--yes] [--from-setup]` (`Uninstall`): elevation first, then `--yes`.
    fn uninstall(&self, con: &mut dyn Output, args: &Args) -> i32 {
        not_available(con, "uninstall")
    }
    /// `bluetooth [--list-vms]` (`Bluetooth`).
    fn bluetooth(&self, con: &mut dyn Output, args: &Args) -> i32 {
        not_available(con, "bluetooth")
    }
    /// `nfc ...` (`NfcCommand`), arguments checked.
    fn nfc(&self, con: &mut dyn Output, request: &Nfc) -> i32 {
        not_available(con, "nfc")
    }
    /// `usb ...` (`UsbCommand`), arguments checked.
    fn usb(&self, con: &mut dyn Output, request: &Usb) -> i32 {
        not_available(con, "usb")
    }
    /// `touch tap|watch|play` (`TouchTest`, debug builds only).
    fn touch(&self, con: &mut dyn Output, args: &Args) -> i32 {
        not_available(con, "touch")
    }
    /// `hello [--check|--test]` (`Hello`).
    fn hello(&self, con: &mut dyn Output, request: Hello) -> i32 {
        not_available(con, "hello")
    }
    /// `hello remember` without a value: show it (`HelloRemember`, [`hello_remember_text`]).
    fn hello_remember_show(&self, con: &mut dyn Output) -> i32 {
        not_available(con, "hello remember")
    }
    /// `hello remember <value>`, already accepted (`--yes` given, or off): set it and print
    /// `"[ OK ] Remember Windows Hello: <text>"`.
    fn hello_remember_set(&self, con: &mut dyn Output, minutes: u32) -> i32 {
        not_available(con, "hello remember")
    }
    /// `elevation ...` (`Elevation`), arguments checked; `args.no_progress` for the downloads.
    fn elevation(&self, con: &mut dyn Output, request: Elevation, args: &Args) -> i32 {
        not_available(con, "elevation")
    }
    /// `keep-running [on|off]`.
    fn keep_running(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        not_available(con, "keep-running")
    }
    /// `auto-stop [on|off]`.
    fn auto_stop(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        not_available(con, "auto-stop")
    }
    /// `keymapper [on|off]`.
    fn keymapper(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        not_available(con, "keymapper")
    }
    /// `proxy [on|off]`.
    fn proxy(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        not_available(con, "proxy")
    }
    /// `android-drive [on|off]` (the 24H2 check is the backend's).
    fn android_drive(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        not_available(con, "android-drive")
    }
    /// `windows-folders ...`, arguments checked.
    fn windows_folders(&self, con: &mut dyn Output, request: &WindowsFolders) -> i32 {
        not_available(con, "windows-folders")
    }
    /// `apps-in-windows [on|off]`.
    fn apps_in_windows(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        not_available(con, "apps-in-windows")
    }
    /// `apps-folder [<name>|off]`: `None` shows it, `Some("")` is off, else the folder name
    /// (the words joined with spaces).
    fn apps_folder(&self, con: &mut dyn Output, name: Option<&str>) -> i32 {
        not_available(con, "apps-folder")
    }
    /// `share-folders [on|off]`.
    fn share_folders(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        not_available(con, "share-folders")
    }
    /// `discard-previous [--yes]`: the size check comes before `--yes` in the C++.
    fn discard_previous(&self, con: &mut dyn Output, args: &Args) -> i32 {
        not_available(con, "discard-previous")
    }
    /// `backup <folder>` (one folder checked): elevation, then the copy.
    fn backup(&self, con: &mut dyn Output, folder: &str, args: &Args) -> i32 {
        not_available(con, "backup")
    }
    /// `restore <folder> [--yes]` (one folder checked): elevation, the backup's description,
    /// then `--yes`.
    fn restore(&self, con: &mut dyn Output, folder: &str, args: &Args) -> i32 {
        not_available(con, "restore")
    }
    /// `developer-mode [on|off|settings]`.
    fn developer_mode(&self, con: &mut dyn Output, request: DeveloperMode) -> i32 {
        not_available(con, "developer-mode")
    }
    /// `memory [default|<GB>]`: `None` shows it, `Some(bytes)` sets it (0: WSA's default),
    /// already checked against the PC's memory.
    fn memory(&self, con: &mut dyn Output, bytes: Option<u64>) -> i32 {
        not_available(con, "memory")
    }
    /// `gles31 [on|off]`.
    fn gles31(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        not_available(con, "gles31")
    }
    /// `vulkan-apps [on|off]`.
    fn vulkan_apps(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        not_available(con, "vulkan-apps")
    }
    /// `apps`.
    fn apps(&self, con: &mut dyn Output) -> i32 {
        not_available(con, "apps")
    }
    /// `uninstall-apk <package> --yes` (package and `--yes` checked).
    fn uninstall_apk(&self, con: &mut dyn Output, package: &str) -> i32 {
        not_available(con, "uninstall-apk")
    }
    /// `clear-data <package> --yes` (package and `--yes` checked).
    fn clear_data(&self, con: &mut dyn Output, package: &str) -> i32 {
        not_available(con, "clear-data")
    }
    /// `install-apk <file>` (`InstallApk`, one file checked).
    fn install_apk(&self, con: &mut dyn Output, file: &str, args: &Args) -> i32 {
        not_available(con, "install-apk")
    }
    /// `modem` (`ModemCheck`).
    fn modem(&self, con: &mut dyn Output) -> i32 {
        not_available(con, "modem")
    }
    /// `verify [folder]`.
    fn verify(&self, con: &mut dyn Output, folder: Option<&str>) -> i32 {
        not_available(con, "verify")
    }
    /// `stop`.
    fn stop(&self, con: &mut dyn Output) -> i32 {
        not_available(con, "stop")
    }
    /// `launch-app ...`, the package name checked.
    fn launch_app(&self, con: &mut dyn Output, request: &LaunchApp) -> i32 {
        not_available(con, "launch-app")
    }
    /// `launch`.
    fn launch(&self, con: &mut dyn Output) -> i32 {
        not_available(con, "launch")
    }
    /// `settings`: Android's own settings.
    fn android_settings(&self, con: &mut dyn Output) -> i32 {
        not_available(con, "settings")
    }
    /// `files`: Android's own file manager.
    fn files(&self, con: &mut dyn Output) -> i32 {
        not_available(con, "files")
    }
    /// `refresh-google-play` (no arguments, checked).
    fn refresh_google_play(&self, con: &mut dyn Output) -> i32 {
        not_available(con, "refresh-google-play")
    }
    /// `register`.
    fn register(&self, con: &mut dyn Output) -> i32 {
        not_available(con, "register")
    }
}

/// The Rust preview's backend: no command of [`Backend`] is wired yet.
#[derive(Debug, Clone, Copy, Default)]
pub struct PreviewBackend;

impl Backend for PreviewBackend {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::Capture;

    #[test]
    fn remember_texts() {
        assert_eq!(hello_remember_text(0), "off (Windows Hello asks every time)");
        assert_eq!(hello_remember_text(5), "for 5 minutes");
        assert_eq!(hello_remember_text(HELLO_UNTIL_LOCKED), "until Windows is locked");
    }

    #[test]
    fn placeholder() {
        let mut c = Capture::new();
        assert_eq!(PreviewBackend.stop(&mut c), exit::NOT_IN_PREVIEW);
        assert_eq!(
            c.err,
            "[FAIL] stop: not available in the Rust preview yet (the C++ WSA-Next.exe still does it)\n"
        );
        assert!(c.out.is_empty());
    }
}
