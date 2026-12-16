// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Keeps WsaClient waiting while Android is locked: `HeartbeatHold` of
//! `legacy/src/host/AndroidLock.cpp`.
//!
//! WsaClient ends a session whose Android sends no heartbeat for two minutes, and the heartbeat comes
//! from Microsoft's SystemApp, which starts only once the user is unlocked. WsaClient's switch for a
//! kernel debugger, `HKCU\Software\Microsoft\WSA` `KGDBEnabled`, makes it wait instead. It is set
//! from Android's locked start until SystemApp is initialized or the session ends, and only when
//! nobody had set it. A marker in the app's own key lets the next host take it away after a crash.
//!
//! Differences: without the marker nothing is held (the C++ went on, and a crash would have left the
//! switch for ever), and a value that somebody else changed meanwhile is theirs and stays.
use std::sync::atomic::{AtomicBool, Ordering};

use wsa_win::handle::RegRoot;
use wsa_win::settings::Store;

use crate::log;

const WSA_CLIENT_KEY: &str = r"Software\Microsoft\WSA";
const KGDB_ENABLED: &str = "KGDBEnabled";
const MARKER: &str = "HeartbeatHold";

/// Where the switch and the marker live.
#[derive(Debug, Clone)]
pub struct HoldKeys {
    client: Store,
    own: Store,
}

impl HoldKeys {
    /// WsaClient's key and the app's.
    #[must_use]
    pub fn user() -> Self {
        Self::new(Store::new(RegRoot::CurrentUser, WSA_CLIENT_KEY), Store::user())
    }

    /// Other keys (tests).
    #[must_use]
    pub fn new(client: Store, own: Store) -> Self {
        Self { client, own }
    }

    fn remove(&self) {
        if self.client.read_dword(KGDB_ENABLED, 0) == 1 {
            let _ = self.client.delete_value(KGDB_ENABLED);
        }
        let _ = self.own.delete_value(MARKER);
    }

    /// Takes away what a host that ended while holding it left behind (`Recover`).
    pub fn recover(&self) {
        if self.own.exists(MARKER) {
            self.remove();
        }
    }
}

/// WsaClient's heartbeat check, held until [`HeartbeatHold::release`] or the drop.
#[derive(Debug)]
pub struct HeartbeatHold {
    keys: HoldKeys,
    held: AtomicBool,
}

impl HeartbeatHold {
    /// Holds the check, unless somebody debugs Android's kernel already.
    #[must_use]
    pub fn new(keys: HoldKeys) -> Self {
        let held = !keys.client.exists(KGDB_ENABLED) && Self::hold(&keys);
        Self {
            keys,
            held: AtomicBool::new(held),
        }
    }

    fn hold(keys: &HoldKeys) -> bool {
        // The marker first, so that a crash in between is recovered.
        let result = keys
            .own
            .write_dword(MARKER, 1)
            .and_then(|()| keys.client.write_dword(KGDB_ENABLED, 1));
        if let Err(e) = &result {
            log!(
                "android lock: WsaClient's heartbeat check could not be held ({})",
                e.code()
            );
            keys.remove();
        }
        result.is_ok()
    }

    /// Gives WsaClient its check again.
    pub fn release(&self) {
        if self.held.swap(false, Ordering::SeqCst) {
            self.keys.remove();
        }
    }
}

impl Drop for HeartbeatHold {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Keys(HoldKeys);
    impl Keys {
        fn new(name: &str) -> Self {
            let store = |part: &str| {
                let path = format!(r"Software\KVC\WSA-Test-Hold-{name}-{part}-{}", std::process::id());
                Store::new(RegRoot::CurrentUser, &path)
            };
            Self(HoldKeys::new(store("client"), store("own")))
        }
        fn state(&self) -> (bool, bool) {
            (self.0.client.exists(KGDB_ENABLED), self.0.own.exists(MARKER))
        }
    }
    impl Drop for Keys {
        fn drop(&mut self) {
            self.0.client.remove_key();
            self.0.own.remove_key();
        }
    }

    #[test]
    fn held_until_released_or_dropped() {
        let keys = Keys::new("held");
        let hold = HeartbeatHold::new(keys.0.clone());
        assert_eq!(keys.state(), (true, true));
        hold.release();
        assert_eq!(keys.state(), (false, false));
        drop(hold);
        let hold = HeartbeatHold::new(keys.0.clone());
        drop(hold);
        assert_eq!(keys.state(), (false, false));
    }

    #[test]
    fn somebody_elses_switch_stays() {
        let keys = Keys::new("theirs");
        keys.0.client.write_dword(KGDB_ENABLED, 1).unwrap();
        drop(HeartbeatHold::new(keys.0.clone()));
        assert_eq!(keys.state(), (true, false));
        keys.0.recover(); // no marker: not ours
        assert_eq!(keys.state(), (true, false));
    }

    #[test]
    fn a_crash_is_recovered() {
        let keys = Keys::new("crash");
        std::mem::forget(HeartbeatHold::new(keys.0.clone()));
        assert_eq!(keys.state(), (true, true));
        keys.0.recover();
        assert_eq!(keys.state(), (false, false));
    }
}
