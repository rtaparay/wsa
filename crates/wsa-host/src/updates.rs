// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The host's look for updates (port of `legacy/src/host/Updates.{h,cpp}`, on
//! [`wsa_core::update`]): no timer, no polling. It waits for Windows to report the network (once at
//! the start, then on every change of connectivity) and reads the release manifest only when the
//! last check is old enough and the PC has Internet access (any network, the mobile modem too). A
//! failure is silent; the next change of the network, or the next logon, tries again.
#![allow(unsafe_code)]

use crate::events;
use crate::log::log;
use crate::sys::{self, Event};
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{HANDLE, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, GetNetworkConnectivityHint, NotifyNetworkConnectivityHintChange,
};
use windows_sys::Win32::Networking::WinSock::{
    NL_NETWORK_CONNECTIVITY_HINT, NetworkConnectivityLevelHintInternetAccess,
};
use wsa_core::config::PRODUCT;
use wsa_core::{release, update};
use wsa_hyperv::StopToken;

/// The background check gives a server less time than the window does: a weak link costs a few
/// seconds, never a stuck host when it is told to stop.
const CONNECT_MS: u32 = 5000;
const IO_MS: u32 = 8000;

/// Windows' reports of the network, each setting the event given; ends when dropped.
struct Connectivity<'e> {
    notification: HANDLE,
    _wake: &'e Event,
}

unsafe extern "system" fn on_connectivity(context: *const c_void, _: NL_NETWORK_CONNECTIVITY_HINT) {
    // SAFETY: the context of `Connectivity::watch`, whose event outlives the notification.
    unsafe { sys::set_event_of(context) };
}

impl<'e> Connectivity<'e> {
    /// `wake` is set at once (the initial report), then at every change; `None` when Windows does
    /// not report.
    fn watch(wake: &'e Event) -> Option<Self> {
        let mut notification: HANDLE = std::ptr::null_mut();
        // SAFETY: the callback only sets the event of its context, which `Self` borrows until the
        // notification is cancelled; `notification` receives the registration.
        let status = unsafe {
            NotifyNetworkConnectivityHintChange(
                Some(on_connectivity),
                sys::event_context(wake),
                1,
                &raw mut notification,
            )
        };
        (status == NO_ERROR).then_some(Self {
            notification,
            _wake: wake,
        })
    }
}

impl Drop for Connectivity<'_> {
    fn drop(&mut self) {
        // SAFETY: the registration made in `watch`, cancelled once; this waits for a report in
        // progress (and runs on no callback's thread).
        unsafe { CancelMibChangeNotify2(self.notification) };
    }
}

/// Internet access: not the local network alone, not a captive portal. The PC's mobile modem counts
/// like any other network (no metered-connection exceptions).
fn online() -> bool {
    let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
    // SAFETY: `hint` is a valid out-parameter.
    let status = unsafe { GetNetworkConnectivityHint(&raw mut hint) };
    status == NO_ERROR && hint.ConnectivityLevel == NetworkConnectivityLevelHintInternetAccess
}

/// Looks for updates at every report of the network until `stop` (`RunUpdateCheck`).
pub fn run(stop: &StopToken) {
    run_with(stop, &mut || check(stop));
}

fn run_with(stop: &StopToken, check: &mut dyn FnMut()) {
    let (Some(wake), Some(stopped)) = (Event::create(false, None), Event::create(true, None)) else {
        return;
    };
    let stopped = std::sync::Arc::new(stopped);
    let on_stop = std::sync::Arc::clone(&stopped);
    let _on_stop = stop.on_stop(move || on_stop.set());
    // The first report comes at once (initial notification): the check at logon.
    let connectivity = Connectivity::watch(&wake);
    if connectivity.is_none() {
        wake.set(); // no reports: one check now
    }
    while sys::wait_any(&[&stopped, &wake]) == Some(1) {
        check();
    }
}

/// One look at the release source, when it is due.
fn check(stop: &StopToken) {
    if !update::automatic_check() || !update::check_due() || !online() {
        return;
    }
    let url = update::saved_source_url();
    if url.is_empty() {
        return;
    }
    let Ok(manifest) = release::load_manifest(&url, stop, CONNECT_MS, IO_MS) else {
        return; // tried again at the next change of the network
    };
    if !manifest.official || !update::record(&manifest, &update::saved_folder()) {
        return;
    }
    let pending = update::available(&update::saved_folder());
    if !pending.app.is_empty() {
        log!("host: {PRODUCT} {} is available", pending.app);
    }
    if !pending.release.is_empty() {
        log!("host: Android release {} is available", pending.release);
    }
    events::notify_host_changed(); // the icon's dot, the window
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_hyperv::StopSource;

    #[test]
    fn checks_at_the_start_and_ends_on_stop() {
        // The check is a fake: no network, no settings.
        let source = StopSource::new();
        let mut checks = 0;
        let token = source.token();
        run_with(&token, &mut || {
            checks += 1;
            source.request_stop();
        });
        assert_eq!(checks, 1);
        run_with(&token, &mut || checks += 1);
        assert_eq!(checks, 1);
    }
}
