// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Mount point only (port of `../houdini-mountpoint.sh`): WSA's vendor init bind-mounts
//! `/vendor/bin/houdini` (or `houdini64`) over this file when native bridge execution is enabled.
//! Running it means that did not happen.
#![forbid(unsafe_code)]

use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let name = std::env::args_os().next().unwrap_or_default();
    // Nobody may be listening: that is no reason to abort.
    let _ = writeln!(
        std::io::stderr(),
        "{}: Houdini is not mounted from /vendor/bin",
        name.to_string_lossy()
    );
    ExitCode::FAILURE
}
