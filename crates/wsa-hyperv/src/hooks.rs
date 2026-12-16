// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the C++ called from `Guest.cpp` into the rest of the app: `Bt::Log`
//! (`legacy/src/bluetooth/Log.h`, the host's log file) and `NotifyHostChanged`
//! (`legacy/src/support/HostEvents.h`, the named event the window waits for). Those live in later
//! crates, so the app installs them here once at start-up; until then logging and notifying do
//! nothing.
use std::sync::{PoisonError, RwLock};

static LOG: RwLock<Option<fn(&str)>> = RwLock::new(None);
static HOST_CHANGED: RwLock<Option<fn()>> = RwLock::new(None);

/// Where [`crate::serve`] writes its log lines (`Bt::Log`): "host: WSA VM {...} (...),
/// connecting to vsock port 0x...", "host: <peer> connected", and so on. `None` drops them.
pub fn set_log_sink(sink: Option<fn(&str)>) {
    *LOG.write().unwrap_or_else(PoisonError::into_inner) = sink;
}

/// Called when Android comes up or goes (`NotifyHostChanged`: the window and the notification
/// icon read the state again). `None` notifies nobody.
pub fn set_host_changed(notify: Option<fn()>) {
    *HOST_CHANGED.write().unwrap_or_else(PoisonError::into_inner) = notify;
}

pub(crate) fn log(line: &str) {
    let sink = *LOG.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(sink) = sink {
        sink(line);
    }
}

pub(crate) fn host_changed() {
    let notify = *HOST_CHANGED.read().unwrap_or_else(PoisonError::into_inner);
    if let Some(notify) = notify {
        notify();
    }
}
