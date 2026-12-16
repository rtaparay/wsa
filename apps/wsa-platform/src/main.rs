// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Entry point of WSA-Rust.exe: port of `legacy/src/app/main.cpp`. The crate is `wsa-platform`;
//! the product is WSA-Rust, the Rust successor of WSA-Next with its own identity (settings key
//! `HKCU\Software\KVC\WSA`, default folder `%ProgramFiles%\WSA`).
//!
//! No arguments: the window. Any argument: the command line, except the shapes that select a mode
//! of their own (the background host, the folder server, the Setup actions, the app file dialog,
//! the share menu, the Windows Hello helper). The command line is `wsa-cli` on [`backend`] for what
//! asks the system, the Setup actions `wsa-cli`, the folder server `wsa-bridges`, the background host
//! [`background`], the Windows Hello helper `wsa-biometrics`, the window `wsa-window`, the app file
//! dialog and the share menu `wsa-dialogs`.

// A GUI-subsystem program like the C++ one (no console window for the GUI and the background
// host; the command line attaches the parent's console). Test builds keep the console subsystem
// so the test harness's output shows.
#![cfg_attr(not(test), windows_subsystem = "windows")]
// The binary is named WSA-Rust (WSA-Rust.exe), so rustc sees the crate name WSA_Rust.
#![allow(non_snake_case)]

#[cfg(windows)]
mod backend;
#[cfg(windows)]
mod background;

// Shared with the window.
#[cfg(windows)]
use wsa_app::{google_play, host, sys, system};

/// What `wWinMain` does with the command line (`argv[0]` is the program).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    /// `host --background` (or `bluetooth --background`, its name in the first test builds): the
    /// background host, no console, no window.
    BackgroundHost,
    /// `folders-server`: the Plan9 file server for Windows folders in Android, started by the host
    /// with the user's rights; its pipes are its input and output.
    FolderServer,
    /// `msi ...`: Setup's custom actions (LocalSystem, session 0), no console.
    Setup,
    /// `open-apk <file>`: a double click on an app file; a dialog in the user's language.
    OpenApk,
    /// `share <args>...`: "Send to > Android app"; a menu of the Android apps.
    Share,
    /// `hello-verify <a> <b>`: the Windows Hello helper of an elevated instance (#27).
    HelloVerify,
    /// Any other arguments.
    CommandLine,
    /// No arguments: the window (elevated).
    Window,
}

/// `_wcsicmp` in the "C" locale.
fn is(arg: &str, name: &str) -> bool {
    arg.eq_ignore_ascii_case(name)
}

/// The dispatch of `wWinMain`, in its order.
fn mode(argv: &[String]) -> Mode {
    let argc = argv.len();
    if argc == 3 && is(&argv[2], "--background") && (is(&argv[1], "host") || is(&argv[1], "bluetooth")) {
        Mode::BackgroundHost
    } else if argc == 2 && is(&argv[1], "folders-server") {
        Mode::FolderServer
    } else if argc > 2 && is(&argv[1], "msi") {
        Mode::Setup
    } else if argc == 3 && is(&argv[1], "open-apk") {
        Mode::OpenApk
    } else if argc > 2 && is(&argv[1], "share") {
        Mode::Share
    } else if argc == 4 && is(&argv[1], "hello-verify") {
        Mode::HelloVerify
    } else if argc > 1 {
        Mode::CommandLine
    } else {
        Mode::Window
    }
}

#[cfg(windows)]
mod platform {
    use super::{Mode, mode};

    /// `wWinMain` after the hardening: the exit code of the mode `argv` selects.
    pub fn run(argv: &[String]) -> i32 {
        let mode = mode(argv);
        match mode {
            Mode::BackgroundHost => {
                crate::background::install_hooks();
                crate::background::run()
            }
            // Its pipes are its input and output: nothing else may write to them.
            Mode::FolderServer => wsa_bridges::folders::run_folder_server(),
            Mode::Setup => wsa_cli::setup::run(argv),
            Mode::OpenApk => wsa_dialogs::apk_dialog::install_apk_dialog(&argv[2]),
            Mode::Share => wsa_dialogs::share_menu::share_with_android(&argv[2..]),
            // Its exit code is the answer of Windows Hello: passed on as it is.
            Mode::HelloVerify => wsa_biometrics::hello::run_verify_helper(&argv[2], &argv[3]),
            Mode::CommandLine => {
                crate::background::install_hooks();
                let system = crate::system::Windows::new();
                wsa_cli::run(&argv[1..], &crate::backend::AppBackend::new(&system))
            }
            Mode::Window if !wsa_win::system::is_elevated() => wsa_window::relaunch_elevated(),
            Mode::Window => {
                crate::background::install_hooks();
                wsa_window::run()
            }
        }
    }
}

#[cfg(windows)]
fn main() {
    wsa_cli::sys::harden_process();
    let argv = wsa_cli::sys::command_line();
    // `run` returns after every object with a destructor is gone (the console queues Enter or
    // waits for a key when it is dropped), so the process can exit at once with the code.
    let code = platform::run(&argv);
    std::process::exit(code);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("WSA-Rust runs on Windows only");
    std::process::exit(3);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(words: &[&str]) -> Mode {
        let argv: Vec<String> = std::iter::once("WSA-Rust.exe")
            .chain(words.iter().copied())
            .map(String::from)
            .collect();
        mode(&argv)
    }

    #[test]
    fn dispatch_like_wwinmain() {
        assert_eq!(m(&[]), Mode::Window);
        assert_eq!(m(&["host", "--background"]), Mode::BackgroundHost);
        assert_eq!(m(&["HOST", "--Background"]), Mode::BackgroundHost);
        assert_eq!(m(&["bluetooth", "--background"]), Mode::BackgroundHost);
        // Other shapes of the same words are commands.
        assert_eq!(m(&["host"]), Mode::CommandLine);
        assert_eq!(m(&["bluetooth"]), Mode::CommandLine);
        assert_eq!(m(&["host", "--background", "x"]), Mode::CommandLine);
        assert_eq!(m(&["status", "--background"]), Mode::CommandLine);
        assert_eq!(m(&["folders-server"]), Mode::FolderServer);
        assert_eq!(m(&["folders-server", "x"]), Mode::CommandLine);
        assert_eq!(m(&["msi", "stop-hosts"]), Mode::Setup);
        assert_eq!(m(&["MSI", "uninstall", "S-1-5", "--all"]), Mode::Setup);
        assert_eq!(m(&["msi"]), Mode::CommandLine);
        assert_eq!(m(&["open-apk", "a.apk"]), Mode::OpenApk);
        assert_eq!(m(&["open-apk"]), Mode::CommandLine);
        assert_eq!(m(&["open-apk", "a", "b"]), Mode::CommandLine);
        assert_eq!(m(&["share", "a.txt"]), Mode::Share);
        assert_eq!(m(&["share", "--package", "p", "a", "b"]), Mode::Share);
        // `share` alone reaches the command line, which prints its usage.
        assert_eq!(m(&["share"]), Mode::CommandLine);
        assert_eq!(m(&["hello-verify", "a", "b"]), Mode::HelloVerify);
        assert_eq!(m(&["hello-verify", "a"]), Mode::CommandLine);
        assert_eq!(m(&["help"]), Mode::CommandLine);
    }
}
