// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Exit codes of the command line (`WN::Cli::Exit` in `legacy/src/app/Cli.h`, documented in the
//! help's last line), plus the Rust preview's own code for what is not ported yet.

/// Done.
pub const OK: i32 = 0;
/// The operation failed.
pub const FAILED: i32 = 1;
/// Wrong arguments (the help follows on stdout for unknown commands and options).
pub const USAGE: i32 = 2;
/// Not possible here: not elevated, no host, not an official build, nothing installed ...
pub const UNAVAILABLE: i32 = 3;
/// Not confirmed (`--yes` missing) or canceled.
pub const CANCELED: i32 = 4;
/// Done; restart Windows to finish.
pub const RESTART: i32 = 5;
/// Rust preview only: the command (or the mode of the executable: window, background host,
/// folder server, app file dialog ...) is not ported yet. Not one of the C++ codes 0-5; Setup's
/// custom actions return Win32 error codes for their own failures, and 9
/// (`ERROR_INVALID_BLOCK`) is not one they produce.
pub const NOT_IN_PREVIEW: i32 = 9;
