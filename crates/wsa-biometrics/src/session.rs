// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Windows session as the bridges see it: locked or not, and the locking period.
//!
//! Port of the session state of `legacy/src/biometrics/HelloBridge.cpp` (`g_lockEpoch`,
//! `g_lockWatched`, `g_sessionLocked`, `SetSessionLocked`, the `SessionWaiter` list), without the
//! Windows part (`SessionLockWatch`, in [`crate::watch`]): the watch feeds a [`SessionState`],
//! the bridges read it and subscribe to it, and the tests drive one by hand. Also [`Signal`], the
//! auto-reset event a session waits on (`CreateEventW(nullptr, FALSE, ...)` with a stop token).
//!
//! Added here: [`SessionEvent::Left`] tells every subscriber that Windows locked, signed out or
//! disconnected. The root bridge closes an open Windows Hello dialog then and refuses the request:
//! whoever answered it after the next unlock would no longer see what asked for it. The fingerprint
//! bridge leaves its dialog open, as the C++ (Android's lock screen may be what waits for it), but
//! such an answer is never remembered (see [`crate::remember`]).
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use wsa_hyperv::StopToken;

/// What changed in a [`SessionState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionEvent {
    /// Locked, unlocked or unknown now ([`SessionState::locked`]).
    Changed,
    /// Windows locked, signed out or disconnected: the locking period ended.
    Left,
}

type Listener = Arc<dyn Fn(SessionEvent) + Send + Sync>;

#[derive(Default)]
struct Listeners {
    next: u64,
    list: Vec<(u64, Listener)>,
}

/// The lock state of this Windows session and its locking period.
pub struct SessionState {
    lock_epoch: AtomicU64,
    lock_watched: AtomicBool,
    locked: AtomicI32,
    listeners: Mutex<Listeners>,
}

impl std::fmt::Debug for SessionState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionState")
            .field("lock_epoch", &self.lock_epoch())
            .field("lock_watched", &self.lock_watched())
            .field("locked", &self.locked())
            .finish_non_exhaustive()
    }
}

impl Default for SessionState {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionState {
    /// Unknown, not watched, epoch 0.
    #[must_use]
    pub fn new() -> Self {
        Self {
            lock_epoch: AtomicU64::new(0),
            lock_watched: AtomicBool::new(false),
            locked: AtomicI32::new(-1),
            listeners: Mutex::new(Listeners::default()),
        }
    }

    /// The process's session state, fed by [`crate::watch::SessionLockWatch`].
    #[must_use]
    pub fn global() -> &'static Arc<Self> {
        static GLOBAL: OnceLock<Arc<SessionState>> = OnceLock::new();
        GLOBAL.get_or_init(|| Arc::new(Self::new()))
    }

    fn listeners(&self) -> MutexGuard<'_, Listeners> {
        self.listeners.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The current locking period (`g_lockEpoch`).
    #[must_use]
    pub fn lock_epoch(&self) -> u64 {
        self.lock_epoch.load(Ordering::SeqCst)
    }

    /// Whether session notifications arrive (`g_lockWatched`).
    #[must_use]
    pub fn lock_watched(&self) -> bool {
        self.lock_watched.load(Ordering::SeqCst)
    }

    /// Locked (`Some(true)`), unlocked or unknown (`g_sessionLocked`: 1, 0, -1).
    #[must_use]
    pub fn locked(&self) -> Option<bool> {
        match self.locked.load(Ordering::SeqCst) {
            1 => Some(true),
            0 => Some(false),
            _ => None,
        }
    }

    fn notify(&self, event: SessionEvent) {
        let list: Vec<Listener> = self.listeners().list.iter().map(|(_, l)| Arc::clone(l)).collect();
        for listener in list {
            listener(event);
        }
    }

    /// `SetSessionLocked`: subscribers hear of a change only.
    pub fn set_locked(&self, locked: Option<bool>) {
        let value = match locked {
            Some(true) => 1,
            Some(false) => 0,
            None => -1,
        };
        if self.locked.swap(value, Ordering::SeqCst) != value {
            self.notify(SessionEvent::Changed);
        }
    }

    /// Windows locked, signed out or disconnected: the period ends (`++g_lockEpoch`), then locked.
    pub fn left(&self) {
        self.lock_epoch.fetch_add(1, Ordering::SeqCst);
        self.notify(SessionEvent::Left);
        self.set_locked(Some(true));
    }

    /// Whether session notifications arrive; when they stop, the period ends too (nothing carries
    /// over to the next watch).
    pub fn set_watched(&self, watched: bool) {
        self.lock_watched.store(watched, Ordering::SeqCst);
        if !watched {
            self.lock_epoch.fetch_add(1, Ordering::SeqCst);
            self.notify(SessionEvent::Left);
            self.set_locked(None); // nobody would hear of the next change: unknown, not the last state
        }
    }

    /// Calls `listener` on every [`SessionEvent`] until the subscription is dropped
    /// (`SessionWaiter`). The listener runs on the thread that changed the state.
    pub fn subscribe(self: &Arc<Self>, listener: impl Fn(SessionEvent) + Send + Sync + 'static) -> Subscription {
        let mut listeners = self.listeners();
        let id = listeners.next;
        listeners.next += 1;
        listeners.list.push((id, Arc::new(listener)));
        Subscription {
            state: Arc::clone(self),
            id,
        }
    }
}

/// A [`SessionState::subscribe`] registration; dropping it unsubscribes.
pub struct Subscription {
    state: Arc<SessionState>,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let removed = {
            let mut listeners = self.state.listeners();
            let i = listeners.list.iter().position(|(id, _)| *id == self.id);
            i.map(|i| listeners.list.remove(i))
        };
        drop(removed); // outside the lock: the closure's captures may do anything when dropped
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription").field("id", &self.id).finish()
    }
}

/// An auto-reset event: [`Signal::set`] wakes one [`Signal::wait`], which clears it.
#[derive(Debug, Default)]
pub struct Signal {
    set: Mutex<bool>,
    changed: Condvar,
}

impl Signal {
    /// A signal, set at the start or not.
    #[must_use]
    pub fn new(initially_set: bool) -> Self {
        Self {
            set: Mutex::new(initially_set),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, bool> {
        self.set.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets it (`SetEvent`).
    pub fn set(&self) {
        *self.lock() = true;
        self.changed.notify_all();
    }

    /// Waits until it is set, and clears it: true; false once `stop` is requested (first).
    pub fn wait(self: &Arc<Self>, stop: &StopToken) -> bool {
        let me = Arc::clone(self);
        let _wake = stop.on_stop(move || {
            let _guard = me.lock();
            me.changed.notify_all();
        });
        let mut set = self.lock();
        loop {
            if stop.is_stopped() {
                return false;
            }
            if *set {
                *set = false;
                return true;
            }
            set = self.changed.wait(set).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::thread;
    use std::time::Duration;
    use wsa_hyperv::StopSource;

    #[test]
    fn changes_reach_subscribers_once() {
        let state = Arc::new(SessionState::new());
        let changed = Arc::new(AtomicUsize::new(0));
        let left = Arc::new(AtomicUsize::new(0));
        let sub = {
            let (changed, left) = (Arc::clone(&changed), Arc::clone(&left));
            state.subscribe(move |e| {
                let count = match e {
                    SessionEvent::Changed => &changed,
                    SessionEvent::Left => &left,
                };
                count.fetch_add(1, Ordering::SeqCst);
            })
        };
        state.set_locked(Some(false));
        state.set_locked(Some(false));
        assert_eq!(changed.load(Ordering::SeqCst), 1);
        state.left();
        assert_eq!(state.locked(), Some(true));
        assert_eq!(state.lock_epoch(), 1);
        assert_eq!((changed.load(Ordering::SeqCst), left.load(Ordering::SeqCst)), (2, 1));
        state.set_watched(true);
        state.set_watched(false);
        assert_eq!(state.lock_epoch(), 2);
        assert_eq!(state.locked(), None);
        assert_eq!(changed.load(Ordering::SeqCst), 3);
        drop(sub);
        state.set_locked(Some(false));
        assert_eq!(changed.load(Ordering::SeqCst), 3, "unsubscribed");
    }

    #[test]
    fn signal_waits_and_stops() {
        let s = Arc::new(Signal::new(true));
        let stop = StopSource::new();
        assert!(s.wait(&stop.token()));
        let setter = {
            let s = Arc::clone(&s);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                s.set();
            })
        };
        assert!(s.wait(&stop.token()));
        setter.join().unwrap();
        let stopper = {
            let stop = stop.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                stop.request_stop();
            })
        };
        assert!(!s.wait(&stop.token()));
        stopper.join().unwrap();
    }
}
