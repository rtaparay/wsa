// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the host and its bridges tell the window and the notification icon, instead of polling
//! (the event half of `legacy/src/support/HostEvents.h`): "something changed"
//! ([`notify_host_changed`]), a notification of the icon ([`host_notice`], a root grant), the offer
//! to register with Google Play ([`registration_notice`]), and the request for that registration
//! from the window or the command line ([`request_registration`]). The Google Play settings of the
//! same header are `wsa_bridges::registration`'s.
use crate::names::Names;
use crate::{sys, tray};

/// The state changed: the window's event is set (a no-op without a window) and this process's
/// icon reads the state again (`NotifyHostChanged`).
pub fn notify_host_changed() {
    sys::signal(&Names::local().changed);
    tray::post_refresh();
}

/// A notification from the host's icon (`HostNotice`); dropped without the icon.
pub fn host_notice(title: &str, text: &str) {
    tray::post_notice(title, text);
}

/// "Register this PC with Google Play" from the host's icon; false without it
/// (`HostRegistrationNotice`, the `notice` of `wsa_bridges::registration::WindowsRegistration`).
#[must_use]
pub fn registration_notice() -> bool {
    tray::post_registration()
}

/// Has the running host copy the Google Play device ID and open Google's registration page - at
/// once when Android has handed the ID over, otherwise as soon as it does. False: no host runs
/// (`RequestHostRegistration`).
#[must_use]
pub fn request_registration() -> bool {
    sys::allow_set_foreground(); // the browser window the host opens may come to the front
    sys::signal(&Names::local().register)
}

/// The window's end of [`notify_host_changed`]: its event `Local\WSA-Rust.Host.Changed`.
#[derive(Debug)]
pub struct HostChanged(sys::Event);

impl HostChanged {
    /// Creates the event; `None` when Windows refuses it.
    #[must_use]
    pub fn create() -> Option<Self> {
        Self::create_named(&Names::local())
    }

    fn create_named(names: &Names) -> Option<Self> {
        sys::Event::create(false, Some(&names.changed)).map(Self)
    }

    /// Waits up to `ms` milliseconds (`u32::MAX`: without end) for a change; true when there was one.
    #[must_use]
    pub fn wait(&self, ms: u32) -> bool {
        self.0.wait(ms)
    }

    /// Ends a [`Self::wait`] on another thread (the window closes).
    pub fn wake(&self) {
        self.0.set();
    }

    /// The event handle, for `MsgWaitForMultipleObjects` and thread pool waits; valid while `self` is.
    #[must_use]
    pub fn raw(&self) -> std::os::windows::io::RawHandle {
        self.0.raw()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::tests::unique;

    #[test]
    fn a_change_wakes_the_window_once() {
        let names = unique();
        assert!(!sys::signal(&names.changed)); // no window
        let window = HostChanged::create_named(&names).unwrap();
        assert!(!window.wait(0));
        assert!(sys::signal(&names.changed));
        assert!(window.wait(0) && !window.wait(0));
        window.wake();
        assert!(window.wait(0));
    }

    #[test]
    fn without_an_icon_nothing_is_shown() {
        host_notice("title", "text");
        assert!(!registration_notice());
    }
}
