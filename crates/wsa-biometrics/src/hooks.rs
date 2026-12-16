// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What this crate calls in the background host, which is ported later: `HostNotice` of
//! `legacy/src/support/HostEvents.h` (a notification from the host's icon), and waking or starting
//! the host after a root setting changed (`Signal(kReloadEvent)` and `ApplyRootModes` of
//! `legacy/src/host/Host.cpp`). The app installs them once at start-up; until then they do nothing.
//! The log and "something changed" are [`wsa_core::hooks`]'.
use std::sync::{PoisonError, RwLock};

/// `HostNotice`: the title and the text of a notification.
pub type Notice = fn(&str, &str);
/// `ApplyRootModes`: wakes the running host, or starts it.
pub type Apply = fn() -> wsa_core::Result<()>;

static NOTICE: RwLock<Option<Notice>> = RwLock::new(None);
static RELOAD: RwLock<Option<fn()>> = RwLock::new(None);
static APPLY: RwLock<Option<Apply>> = RwLock::new(None);

fn get<T: Copy>(hook: &RwLock<Option<T>>) -> Option<T> {
    *hook.read().unwrap_or_else(PoisonError::into_inner)
}

/// Shows a notification from the host's icon (a root grant).
pub fn set_notice(notice: Option<Notice>) {
    *NOTICE.write().unwrap_or_else(PoisonError::into_inner) = notice;
}

/// Wakes a running host so that it reads its settings again; nothing without one.
pub fn set_reload(reload: Option<fn()>) {
    *RELOAD.write().unwrap_or_else(PoisonError::into_inner) = reload;
}

/// Wakes a running host, or starts it when none runs.
pub fn set_apply(apply: Option<Apply>) {
    *APPLY.write().unwrap_or_else(PoisonError::into_inner) = apply;
}

pub(crate) fn notice(title: &str, text: &str) {
    if let Some(notice) = get(&NOTICE) {
        notice(title, text);
    }
}

pub(crate) fn reload() {
    if let Some(reload) = get(&RELOAD) {
        reload();
    }
}

pub(crate) fn apply() -> wsa_core::Result<()> {
    get(&APPLY).map_or(Ok(()), |apply| apply())
}
