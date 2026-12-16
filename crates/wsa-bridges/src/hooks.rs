// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the bridges called in the rest of the C++ app: `Bt::Log` (`legacy/src/bluetooth/Log.h`, the
//! host's log file) and `NotifyHostChanged` (`legacy/src/support/HostEvents.h`). The log file and
//! the window's event belong to later crates, so the background host installs them here once at
//! start-up, as it does for `wsa_hyperv::set_log_sink`; until then logging and notifying do nothing.
use std::sync::{PoisonError, RwLock};

static LOG: RwLock<Option<fn(&str)>> = RwLock::new(None);
static HOST_CHANGED: RwLock<Option<fn()>> = RwLock::new(None);

/// Where the bridges write their log lines (`Bt::Log`): "proxy: Windows uses ...", "adb: ...",
/// "windows folders: ...". `None` drops them.
pub fn set_log_sink(sink: Option<fn(&str)>) {
    *LOG.write().unwrap_or_else(PoisonError::into_inner) = sink;
}

/// Called when something the window shows changed (`NotifyHostChanged`: the Android drive came or
/// went, Android handed over the Google Play ID, ...). `None` notifies nobody.
pub fn set_host_changed(notify: Option<fn()>) {
    *HOST_CHANGED.write().unwrap_or_else(PoisonError::into_inner) = notify;
}

pub(crate) fn write_line(line: &str) {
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

/// `Bt::Log` with `format!` arguments.
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::hooks::write_line(&format!($($arg)*))
    };
}
pub(crate) use log;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_sinks_nothing_happens() {
        write_line("dropped");
        log!("dropped {}", 1);
        host_changed();
    }
}
