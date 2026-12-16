// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WSA-Rust's command line: the same syntax, help and output as the C++ WSA-Next's.
//!
//! Port of `legacy/src/app/Cli.{h,cpp}` (commands, parsing, help, exit codes),
//! `legacy/src/app/Console.{h,cpp}` (the console of a GUI-subsystem executable) and
//! `legacy/src/app/SetupActions.{h,cpp}` (WSA-Next Setup's custom actions). The entry point
//! (`legacy/src/app/main.cpp`) is `apps/wsa-platform/src/main.rs`; it uses [`sys`] for the
//! process hardening and the command line.
//!
//! The command line is always English (users' scripts parse it). The layout:
//!
//! - [`args`]: the argument parser ([`Args`], [`parse`], [`is_help`]).
//! - [`help`]: the `--help` rows and their layout, byte for byte as the C++.
//! - [`output`]: [`Output`], what commands write to; [`Capture`] records it (tests).
//! - [`console`]: [`Console`], the real console (attach / allocate, VT colour, CRLF in files).
//! - [`backend`]: [`Backend`], the seam to the crates that do the work (`wsa-core`,
//!   `wsa-bridges`, ...). [`PreviewBackend`] answers every command it does not have yet with
//!   "not available in the Rust preview yet" and [`exit::NOT_IN_PREVIEW`].
//! - [`commands`]: the dispatch ([`run_with`]), argument checks that come before any system
//!   call, and the commands that need no backend: `version`, `lng-export`, `lng-check`,
//!   `apk-info`, `share` (its usage line).
//! - [`setup`]: `msi stop-hosts` and `msi uninstall <SID> [--all]`.
//!
//! Identity: the Rust app is its own product, WSA-Rust (`WSA-Rust.exe`, [`APP_TITLE`],
//! [`EXE_NAME`]), with its own settings key (`HKCU\Software\KVC\WSA`,
//! `wsa_win::settings::REG_KEY`) and default install folder (`%ProgramFiles%\WSA`,
//! [`INSTALL_FOLDER`]). The product name and the folder are the intended differences from the
//! C++ output; everything else is byte for byte.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod args;
pub mod backend;
pub mod commands;
pub mod console;
pub mod exit;
pub mod help;
pub mod output;
pub mod setup;
pub mod source;
pub mod sys;

pub use args::{Args, is_help, parse};
pub use backend::{Backend, PreviewBackend};
pub use commands::{Context, open_app_file, run_with};
pub use console::Console;
pub use output::{Capture, Level, Output};
pub use source::source_url;

/// The product's name (`Config::kAppTitle`, `WSA-Next` in the C++).
pub const APP_TITLE: &str = "WSA-Rust";
/// This build's version (`Config::kAppVersion`): the workspace version.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The executable's name (`Config::kExeName`, `WSA-Next.exe` in the C++).
pub const EXE_NAME: &str = "WSA-Rust.exe";
/// The default install folder under `%ProgramFiles%` (`Config::kInstallFolder`, `WSA-Rust` in the
/// C++): the Rust app has its own identity.
pub const INSTALL_FOLDER: &str = "WSA";

/// `WN::Cli::Run`: the command line with the real console, `argv` without the program name.
/// Returns the process exit code.
pub fn run(argv: &[String], backend: &dyn Backend) -> i32 {
    let mut con = Console::new();
    let ctx = Context::system();
    run_with(&mut con, backend, argv, &ctx)
}
