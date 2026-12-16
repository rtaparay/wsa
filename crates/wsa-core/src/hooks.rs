// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the C++ called from `core/` and `install/` into parts of the app that are ported later:
//! the background host (`legacy/src/host/Host.h`: `Running`, `Start`, `Stop`, `Restart`,
//! `AutostartEnabled`, `SetAutostart`), `Adb::ForgetInAdbServer` (`host/AdbRelay.h`, called by
//! `Install::Stop`), `Bt::Log` (the host's log, `RunAppsPlacing`) and `NotifyHostChanged`
//! (`WatchDeviceAccess`). The app installs them once at start-up, as with `wsa_hyperv`'s hooks;
//! until then there is no host (not running, no logon task) and the other hooks do nothing.
use crate::text::Result;
use std::sync::{PoisonError, RwLock};

/// The background host as the installer and the removal see it.
pub trait HostControl: Send + Sync {
    /// `Host::Running`.
    fn running(&self) -> bool;
    /// `Host::Start`: starts it unless it runs.
    fn start(&self) -> Result<()>;
    /// `Host::Stop`: asks it to stop and waits until it has.
    fn stop(&self);
    /// `Host::Restart`: from the installed WSA-Rust.exe (after an update of it).
    fn restart(&self) -> Result<()>;
    /// `Host::AutostartEnabled`: its logon task exists and is enabled.
    fn autostart_enabled(&self) -> bool;
    /// `Host::SetAutostart`.
    fn set_autostart(&self, enable: bool) -> Result<()>;
}

static HOST: RwLock<Option<&'static dyn HostControl>> = RwLock::new(None);
static ADB_FORGET: RwLock<Option<fn()>> = RwLock::new(None);
static LOG: RwLock<Option<fn(&str)>> = RwLock::new(None);
static HOST_CHANGED: RwLock<Option<fn()>> = RwLock::new(None);

/// Installs the background host's control (`None`: no host).
pub fn set_host(host: Option<&'static dyn HostControl>) {
    *HOST.write().unwrap_or_else(PoisonError::into_inner) = host;
}

/// Installs `Adb::ForgetInAdbServer`: called before WSA is asked to shut down, so that the adb
/// server's reconnection does not start Android again at once.
pub fn set_adb_forget(forget: Option<fn()>) {
    *ADB_FORGET.write().unwrap_or_else(PoisonError::into_inner) = forget;
}

/// Installs `Bt::Log` (the host's log file).
pub fn set_log_sink(sink: Option<fn(&str)>) {
    *LOG.write().unwrap_or_else(PoisonError::into_inner) = sink;
}

/// Installs `NotifyHostChanged` (the window and the notification icon read the state again).
pub fn set_host_changed(notify: Option<fn()>) {
    *HOST_CHANGED.write().unwrap_or_else(PoisonError::into_inner) = notify;
}

fn host() -> Option<&'static dyn HostControl> {
    *HOST.read().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn host_running() -> bool {
    host().is_some_and(HostControl::running)
}

pub(crate) fn host_start() -> Result<()> {
    host().map_or(Ok(()), HostControl::start)
}

pub(crate) fn host_stop() {
    if let Some(host) = host() {
        host.stop();
    }
}

pub(crate) fn host_restart() -> Result<()> {
    host().map_or(Ok(()), HostControl::restart)
}

pub(crate) fn host_autostart_enabled() -> bool {
    host().is_some_and(HostControl::autostart_enabled)
}

pub(crate) fn host_set_autostart(enable: bool) -> Result<()> {
    host().map_or(Ok(()), |h| h.set_autostart(enable))
}

pub(crate) fn adb_forget() {
    if let Some(forget) = *ADB_FORGET.read().unwrap_or_else(PoisonError::into_inner) {
        forget();
    }
}

/// Writes one line to the app's log sink (`Bt::Log` in the C++), when the app installed one with
/// [`set_log_sink`]. Shared by every crate of the app, so there is one log.
pub fn log(line: &str) {
    if let Some(sink) = *LOG.read().unwrap_or_else(PoisonError::into_inner) {
        sink(line);
    }
}

/// Tells the GUI that the host's state changed (`NotifyHostChanged`), when the app installed a
/// callback with [`set_host_changed`].
pub fn host_changed() {
    if let Some(notify) = *HOST_CHANGED.read().unwrap_or_else(PoisonError::into_inner) {
        notify();
    }
}
