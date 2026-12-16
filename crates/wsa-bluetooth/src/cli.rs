// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The `bluetooth` command: `Bluetooth` of `legacy/src/app/Cli.cpp`. The command line prints the
//! lines and the message of the [`Outcome`] and ends with [`Outcome::exit_code`].

use std::sync::mpsc;

use wsa_hyperv::StopSource;

use crate::bridge::{self, BridgeResult};
use crate::sys::CtrlHandler;

/// How the command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The command could not do its work; the lines say why.
    Failed,
    NotElevated,
    /// Bluetooth is for official (signed) builds.
    NotOfficial,
    /// The background host serves Bluetooth already.
    HostServes,
}

impl Outcome {
    /// What the command line writes as a status line: an error, but a warning for
    /// [`Outcome::HostServes`].
    #[must_use]
    pub fn message(self) -> Option<String> {
        let product = wsa_core::config::PRODUCT;
        match self {
            Self::Done | Self::Failed => None,
            Self::NotElevated => Some("run this from an elevated (administrator) prompt".to_owned()),
            Self::NotOfficial => Some(format!(
                "Bluetooth for Android is only in the official (signed) {product}"
            )),
            Self::HostServes => Some(format!(
                "the {product} background host already serves Bluetooth (turn it off in the window's Bluetooth menu \
                 first)"
            )),
        }
    }

    /// 0 (done) or 3 (not possible here), the codes of `wsa_cli::exit`.
    #[must_use]
    pub fn exit_code(self) -> i32 {
        if self == Self::Done { 0 } else { 3 }
    }
}

/// `bluetooth --list-vms`: the Host Compute Service's view (diagnostics). Administrator.
pub fn list_vms(line: &mut dyn FnMut(&str)) -> Outcome {
    if !wsa_win::system::is_elevated() {
        return Outcome::NotElevated;
    }
    match wsa_hyperv::compute_systems_json() {
        Ok(json) => {
            line(&json);
            Outcome::Done
        }
        Err(error) => {
            line(&error.to_string()); // the C++ printed an empty line
            Outcome::Failed
        }
    }
}

/// `bluetooth`: the bridge in the foreground, the PC's adapter for Android until Ctrl+C. The log's
/// lines go to `line`, on this thread. `host_serves`: whether the background host runs with
/// Bluetooth on (`Host::Running() && Host::BluetoothEnabled()`).
pub fn bluetooth(host_serves: impl FnOnce() -> bool, line: &mut dyn FnMut(&str)) -> Outcome {
    if !wsa_win::system::is_elevated() {
        return Outcome::NotElevated;
    }
    if !wsa_win::signature::official_features() {
        return Outcome::NotOfficial;
    }
    if host_serves() {
        return Outcome::HostServes;
    }
    let stop = StopSource::new();
    let token = stop.token();
    let _ctrl_c = CtrlHandler::install(stop);
    crate::log::install_hooks();
    match with_lines(|| bridge::run(&token), line) {
        BridgeResult::Stopped => Outcome::Done,
        BridgeResult::NotElevated | BridgeResult::NoAdapter => Outcome::Failed,
    }
}

/// Runs `work` on a thread of its own and hands the log's lines to `line` on this one.
fn with_lines<T: Send>(work: impl FnOnce() -> T + Send, line: &mut dyn FnMut(&str)) -> T {
    let (sender, lines) = mpsc::channel::<String>();
    crate::log::set_sink(Some(Box::new(move |text| {
        let _ = sender.send(text.to_owned());
    })));
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            /// Takes the sink away, which ends the loop below, also when `work` panics.
            struct Quiet;
            impl Drop for Quiet {
                fn drop(&mut self) {
                    crate::log::set_sink(None);
                }
            }
            let _quiet = Quiet;
            work()
        });
        for text in lines {
            line(&text);
        }
        match worker.join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_and_codes() {
        assert_eq!((Outcome::Done.message(), Outcome::Done.exit_code()), (None, 0));
        assert_eq!((Outcome::Failed.message(), Outcome::Failed.exit_code()), (None, 3));
        for outcome in [Outcome::NotElevated, Outcome::NotOfficial, Outcome::HostServes] {
            assert_eq!(outcome.exit_code(), 3);
        }
        assert_eq!(
            Outcome::HostServes.message().unwrap(),
            "the WSA-Rust background host already serves Bluetooth (turn it off in the window's Bluetooth menu first)"
        );
    }

    #[test]
    #[ignore = "asks the Host Compute Service (administrator)"]
    fn lists_the_compute_systems() {
        let mut lines = Vec::new();
        assert_eq!(list_vms(&mut |l| lines.push(l.to_owned())), Outcome::Done);
        assert!(lines[0].starts_with('['));
    }
}
