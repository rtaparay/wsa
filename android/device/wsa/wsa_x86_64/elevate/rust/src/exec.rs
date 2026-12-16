// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `wsa-elevate-exec`: started by `wsa-elevated` only. Its executable's label makes the exec enter
//! the elevated domain (sepolicy `wsa_elevate.te`).
//!
//! ```text
//!   wsa-elevate-exec <pidfd> <fd0> <fd1> <fd2> <terminal 0|1> <cwd> <program> [arguments...]
//! ```
//!
//! runs a command Windows Hello said yes to: `<pidfd>` (inherited) refers to the client process,
//! whose descriptors `<fd0..2>` become 0, 1 and 2 ([`run_command`]).
//!
//! - `--gsf-id` prints the Google Services Framework ID ([`play::print_gsf_id`]).
//! - `--install` installs the apps the host on Windows sends on descriptor 0 ([`install`]).
//! - `--lock` tells the host, on descriptor 0, whether Android started locked, and checks the
//!   credential the user types there ([`unlock`]).

pub mod install;
pub mod play;
pub mod unlock;

use std::io::{self, Read};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::time::Duration;

use wsa_guest::errno;

use crate::property;
use crate::request::{self, Launch};
use crate::sys::{self, Program};
use crate::text::{self, GoogleAnswer};

/// What the output of a command is cut to, unless a caller wants more.
pub const OUTPUT_LIMIT: usize = 64 * 1024;

/// Android, as the launcher uses it; the tests have one of their own.
pub trait System: Sync {
    /// Runs a program (its path first), its output (stdout and stderr) appended to `output` until
    /// that has `limit` bytes (the rest is read and dropped); the exit code, -1 when it did not
    /// run or was killed.
    fn run(&self, args: &[&[u8]], output: &mut Vec<u8>, limit: usize) -> i32;
    /// Waits until a system property has a value; false when `timeout` passed first.
    fn wait_for_property(&self, name: &str, value: &str, timeout: Option<Duration>) -> bool;
    /// The value of a system property.
    fn property(&self, name: &str) -> String;
    /// Waits until Microsoft's SystemApp is initialized.
    fn wait_for_system_app(&self);
    /// Google's answer at the last check-in; `None` when the database could not be read.
    fn google_answer(&self) -> Option<GoogleAnswer>;
}

/// Whether Android finished starting, waiting for it up to `timeout`. A property wait, no polling.
fn booted(system: &dyn System, timeout: Duration) -> bool {
    system.wait_for_property("sys.boot_completed", "1", Some(timeout))
}

/// The real Android. Two of its parts need libraries of the platform, which only the launcher links:
/// not the daemon, nor `0` in an app's process.
pub struct Android {
    /// [`System::wait_for_system_app`].
    pub wait_for_system_app: fn(),
    /// [`System::google_answer`].
    pub google_answer: fn() -> Option<GoogleAnswer>,
}

impl System for Android {
    fn run(&self, args: &[&[u8]], output: &mut Vec<u8>, limit: usize) -> i32 {
        run(args, output, limit).unwrap_or(-1)
    }

    fn wait_for_property(&self, name: &str, value: &str, timeout: Option<Duration>) -> bool {
        property::wait_for(name, value, timeout)
    }

    fn property(&self, name: &str) -> String {
        property::get(name).unwrap_or_default()
    }

    fn wait_for_system_app(&self) {
        (self.wait_for_system_app)();
    }

    fn google_answer(&self) -> Option<GoogleAnswer> {
        (self.google_answer)()
    }
}

fn run(args: &[&[u8]], output: &mut Vec<u8>, limit: usize) -> io::Result<i32> {
    let (mut reading, writing) = sys::pipe().map(|(reading, writing)| (std::fs::File::from(reading), writing))?;
    let null = std::fs::File::open("/dev/null")?;
    let path = args.first().copied().unwrap_or_default();
    let owned = args.iter().map(|arg| arg.to_vec()).collect();
    let mut program = Program::new(path, owned, vec![b"PATH=/system/bin:/system/xbin".to_vec()])?;
    let child = program.spawn(&[(null.as_fd(), 0), (writing.as_fd(), 1), (writing.as_fd(), 2)]);
    drop(writing);
    (0..args.len()).for_each(|at| program.wipe_arg(at)); // one may be the user's PIN
    let child = child?;
    let mut buffer = [0u8; 1024];
    loop {
        match reading.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) if output.len() < limit => output.extend_from_slice(&buffer[..n]),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    sys::wipe(&mut buffer);
    Ok(sys::exit_code(child.wait()?))
}

/// The whole program; its exit code. `args` starts with its name.
pub fn main(args: &[Vec<u8>], android: &Android) -> i32 {
    if !sys::is_root() {
        return 126;
    }
    let option = match args {
        [_, option] => std::str::from_utf8(option).unwrap_or_default(),
        _ => return request::parse_launch(args).map_or(126, |launch| run_command(&launch)),
    };
    match option {
        wsa_proto::elevation::local::GSF_ID_OPTION => play::print_gsf_id(&play::Paths::default()),
        wsa_proto::apk::OPTION => {
            sys::only_root_group();
            sys::set_umask(0o077);
            serve(|from, to| install::serve(from, to, android, &install::Paths::default()))
        }
        wsa_proto::lock::OPTION => {
            sys::only_root_group();
            serve(|from, to| unlock::serve(from, to, android))
        }
        _ => 126,
    }
}

/// Serves the host's connection, the descriptors 0 and 1, from the root folder.
fn serve(run: impl FnOnce(&mut std::fs::File, std::fs::File) -> i32) -> i32 {
    if std::env::set_current_dir("/").is_err() {
        return 126;
    }
    match (sys::file(io::stdin()), sys::file(io::stdout())) {
        (Ok(mut from), Ok(to)) => run(&mut from, to),
        _ => 126,
    }
}

/// Becomes the command of a granted request; returns the exit code when it could not.
fn run_command(launch: &Launch<'_>) -> i32 {
    let Ok(client) = sys::inherited(launch.pidfd) else {
        return 125;
    };
    let take = |fd: i32| sys::pidfd_getfd(&client, fd);
    let [first, second, third] = launch.fds;
    let (Ok(first), Ok(second), Ok(third)) = (take(first), take(second), take(third)) else {
        return 125; // the client went away
    };
    if sys::become_stdio([first, second, third]).is_err() {
        return 125;
    }
    drop(client);

    // Root as root logs in: none of the daemon's supplementary groups.
    sys::only_root_group();
    sys::new_session(launch.terminal);
    let enter = |folder: &[u8]| std::env::set_current_dir(std::ffi::OsStr::from_bytes(folder));
    if enter(launch.cwd).is_err() && enter(b"/").is_err() {
        return 126;
    }
    let path = launch.program.first().cloned().unwrap_or_default();
    let error = match Program::new(path.as_slice(), launch.program.to_vec(), Vec::new()) {
        Ok(program) => {
            sys::default_sigpipe();
            program.replace_process()
        }
        Err(e) => e,
    };
    eprintln!("0: {}: {}", String::from_utf8_lossy(&path), errno::text(&error));
    127
}

/// The message of a failed command: what it printed, or `otherwise` when that was nothing.
fn said<'a>(output: &'a [u8], otherwise: &'a str) -> &'a [u8] {
    match text::trimmed(output) {
        [] => otherwise.as_bytes(),
        output => output,
    }
}

#[cfg(test)]
pub(crate) mod tests;
