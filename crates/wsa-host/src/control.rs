// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Starting, stopping and telling the background host, from the window, the command line, the
//! installer and the host itself (`Running`, `Start`, `Stop`, `Restart`, `Reload`, `Executable` of
//! `legacy/src/host/Host.cpp`), and [`wsa_core::hooks::HostControl`] on top of it.
//!
//! Differences from the C++ (faults fixed):
//! - A host that was told to stop but has not ended counted as running: [`Control::start`] and every
//!   setting turned on in those seconds (it may take some: a bridge ends its session first) did
//!   nothing, and no host was left. Now they wait for its end and start a new one.
//! - [`Control::restart`] reported success when the host did not end in time (the start found it
//!   "running"); now that is an error.
//! - A stop asked for while the host was starting (its mutex made, its event not yet, or not yet
//!   reset) was lost: the request is repeated while waiting.
use crate::names::Names;
use crate::sys;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use wsa_core::config::EXE_NAME;
use wsa_core::{Message, Result};
use wsa_lang::ids::IDS_CTX_BT_START;
use wsa_win::release::ReleaseState;

/// How long [`Control::stop`] waits for the host's end.
pub const STOP_LIMIT_MS: u32 = 10_000;
/// How often the stop request is repeated meanwhile.
const STOP_REPEAT_MS: u32 = 500;
const ERROR_TIMEOUT: u32 = 1460;
/// The host's command line after the executable.
pub const BACKGROUND_ARGUMENTS: &str = "host --background";

/// This process is the background host.
static IN_HOST: AtomicBool = AtomicBool::new(false);

pub(crate) fn set_in_host(value: bool) {
    IN_HOST.store(value, Ordering::SeqCst);
}

/// The host as other code sees it.
#[derive(Debug, Clone)]
pub struct Control {
    names: Names,
    /// Starts a host process (the tests' do not).
    launch: fn() -> Result<()>,
    /// The caller is that host: told by events, never started or waited for.
    in_host: bool,
}

/// What `status` and the window show of the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    /// A host process serves this session.
    pub running: bool,
    /// It was told to stop and has not ended yet.
    pub stopping: bool,
    /// The logon task starts it with Windows.
    pub autostart: bool,
    /// What the host found the installed release to be.
    pub verdict: ReleaseState,
}

impl Default for Control {
    fn default() -> Self {
        Self::user()
    }
}

impl Control {
    /// The host of this session.
    #[must_use]
    pub fn user() -> Self {
        Self {
            names: Names::local(),
            launch,
            in_host: IN_HOST.load(Ordering::SeqCst),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(names: Names, launch: fn() -> Result<()>) -> Self {
        Self {
            names,
            launch,
            in_host: false,
        }
    }

    /// A host runs in this session (`Running`).
    #[must_use]
    pub fn running(&self) -> bool {
        sys::mutex_exists(&self.names.mutex)
    }

    /// It was told to stop and has not ended yet.
    #[must_use]
    pub fn stopping(&self) -> bool {
        self.running() && sys::event_is_set(&self.names.stop)
    }

    /// Starts the host unless it runs (`Start`); the caller is elevated, so is the child. From
    /// session 0 it starts as the Setup starts it: through the logon task, in the user's session.
    pub fn start(&self) -> Result<()> {
        if self.in_host {
            return Ok(());
        }
        if self.running() {
            if !self.stopping() {
                return Ok(());
            }
            if !sys::wait_mutex_free(&self.names.mutex, STOP_LIMIT_MS, STOP_LIMIT_MS, || {}) {
                return Err(timed_out());
            }
        }
        (self.launch)()
    }

    /// Asks the host to stop and waits until it has (`Stop`); false when it still runs after
    /// [`STOP_LIMIT_MS`]. Called inside the host, it only asks.
    pub fn stop(&self) -> bool {
        if self.in_host {
            return sys::signal(&self.names.stop);
        }
        sys::wait_mutex_free(&self.names.mutex, STOP_LIMIT_MS, STOP_REPEAT_MS, || {
            sys::signal(&self.names.stop);
        })
    }

    /// [`Self::stop`], then [`Self::start`] from the installed executable (`Restart`, after an
    /// update of it).
    pub fn restart(&self) -> Result<()> {
        if !self.stop() {
            return Err(timed_out());
        }
        self.start()
    }

    /// The running host reads its settings again and its icon redraws (`Reload`).
    pub fn reload(&self) {
        sys::signal(&self.names.reload);
    }

    /// A setting changed: a running host is told; otherwise one is started when `needed`.
    pub(crate) fn apply(&self, needed: bool) -> Result<()> {
        if self.in_host || (self.running() && !self.stopping()) {
            self.reload();
            return Ok(());
        }
        if needed { self.start() } else { Ok(()) }
    }
}

fn timed_out() -> Message {
    Message::error(Message::Id(IDS_CTX_BT_START), ERROR_TIMEOUT)
}

fn launch() -> Result<()> {
    if sys::in_session_zero() {
        // A task whose host already runs ignores the request. A user who is not logged on gets
        // the host at the next logon.
        return crate::task::run();
    }
    sys::start_detached(&executable(), BACKGROUND_ARGUMENTS)
        .map_err(|code| Message::error(Message::Id(IDS_CTX_BT_START), code))
}

/// The executable the host and its logon task run: the installed copy in `%ProgramFiles%\WSA`
/// (only administrators may change it) when there is one, otherwise this one (`Executable`).
#[must_use]
pub fn executable() -> PathBuf {
    let installed = wsa_core::paths::host_folder().join(EXE_NAME);
    if installed.exists() {
        installed
    } else {
        wsa_win::system::module_path()
    }
}

/// [`Control::running`] of this session's host.
#[must_use]
pub fn running() -> bool {
    Control::user().running()
}

/// [`Control::start`] of this session's host.
pub fn start() -> Result<()> {
    Control::user().start()
}

/// [`Control::stop`] of this session's host.
pub fn stop() -> bool {
    Control::user().stop()
}

/// [`Control::restart`] of this session's host.
pub fn restart() -> Result<()> {
    Control::user().restart()
}

/// [`Control::reload`] of this session's host.
pub fn reload() {
    Control::user().reload();
}

/// The state of this session's host.
#[must_use]
pub fn status() -> Status {
    let control = Control::user();
    Status {
        running: control.running(),
        stopping: control.stopping(),
        autostart: crate::task::enabled(),
        verdict: wsa_win::release::host_verdict(),
    }
}

/// [`wsa_core::hooks::HostControl`] of this session's host: `wsa_core::hooks::set_host(Some(&HOST))`.
#[derive(Debug, Clone, Copy)]
pub struct Host;

/// The instance for `wsa_core::hooks::set_host` ([`crate::install_hooks`] sets it).
pub static HOST: Host = Host;

impl wsa_core::hooks::HostControl for Host {
    fn running(&self) -> bool {
        running()
    }
    fn start(&self) -> Result<()> {
        start()
    }
    fn stop(&self) {
        stop();
    }
    fn restart(&self) -> Result<()> {
        restart()
    }
    fn autostart_enabled(&self) -> bool {
        crate::task::enabled()
    }
    fn set_autostart(&self, enable: bool) -> Result<()> {
        crate::task::set(enable)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::host::Instance;
    use crate::names::tests::unique;
    use std::cell::Cell;
    use std::time::Duration;

    thread_local!(static STARTED: Cell<u32> = const { Cell::new(0) });

    pub(crate) fn fake_launch() -> Result<()> {
        STARTED.set(STARTED.get() + 1);
        Ok(())
    }
    pub(crate) fn started() -> u32 {
        STARTED.get()
    }

    /// A thread that holds the host's objects and ends `delay_ms` after it was told to.
    fn fake_host(names: &Names, delay_ms: u64) -> std::thread::JoinHandle<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        let names = names.clone();
        let host = std::thread::spawn(move || {
            let instance = Instance::acquire(&names).unwrap();
            tx.send(()).unwrap();
            assert!(instance.stop.wait(u32::MAX));
            std::thread::sleep(Duration::from_millis(delay_ms));
        });
        rx.recv().unwrap();
        host
    }

    #[test]
    fn starts_only_without_a_host() {
        let names = unique();
        let control = Control::for_test(names.clone(), fake_launch);
        assert!(!control.running() && !control.stopping() && control.stop());
        control.start().unwrap();
        assert_eq!(started(), 1);
        let host = fake_host(&names, 0);
        assert!(control.running() && !control.stopping());
        control.start().unwrap();
        control.apply(true).unwrap();
        assert_eq!(started(), 1);
        control.restart().unwrap();
        assert_eq!(started(), 2);
        host.join().unwrap();
        control.apply(false).unwrap();
        assert_eq!(started(), 2);
        control.apply(true).unwrap();
        assert_eq!(started(), 3);
    }

    #[test]
    fn a_stopping_host_is_replaced() {
        let names = unique();
        let control = Control::for_test(names.clone(), fake_launch);
        let host = fake_host(&names, 400);
        assert!(sys::signal(&names.stop));
        assert!(control.stopping());
        control.apply(true).unwrap(); // the C++ only signaled the host that was going
        assert_eq!(started(), 1);
        assert!(!control.running());
        host.join().unwrap();
    }

    #[test]
    fn inside_the_host_nothing_is_started_or_waited_for() {
        let names = unique();
        let mut control = Control::for_test(names.clone(), fake_launch);
        control.in_host = true;
        let instance = Instance::acquire(&names).unwrap();
        control.start().unwrap();
        control.apply(true).unwrap();
        assert!(instance.reload.is_set());
        assert!(control.stop() && instance.stop.is_set());
        control.start().unwrap();
        assert_eq!(started(), 0);
    }
}
