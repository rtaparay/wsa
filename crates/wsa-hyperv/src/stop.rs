// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Cooperative cancellation: the Rust stand-in for C++20's `std::stop_source` / `std::stop_token` /
//! `std::stop_callback`, which `legacy/src/host/Guest.cpp`, `legacy/src/net/Downloader.cpp` and
//! every bridge take.
//!
//! - [`StopSource`] requests the stop ([`StopSource::request_stop`]); it hands out tokens.
//! - [`StopToken`] (cheap to clone, `Send + Sync`) tells whether a stop was requested
//!   ([`StopToken::is_stopped`]), waits for it with a time-out ([`StopToken::wait_timeout`]) and
//!   registers callbacks ([`StopToken::on_stop`]).
//! - [`StopCallback`] is the registration: the callback runs once, on the thread that requests the
//!   stop, or at once on the registering thread if the stop came first. Dropping the guard
//!   deregisters it; if the callback is running on another thread at that moment, the drop waits for
//!   it to finish (as `~stop_callback` does), so whatever the callback touches (a socket to shut
//!   down, a request handle to close) may be released right after the guard.
//!
//! A [`StopToken::default`] token has no source and never stops (the C++ `std::stop_token{}`).
//! Dropping a source does not request the stop.
//!
//! Typical use, ending blocking I/O when stopping (what `Guest::Serve` does):
//!
//! ```no_run
//! # fn demo(socket: &wsa_hyperv::HvSocket, stop: &wsa_hyperv::StopToken) {
//! let _guard = socket.shutdown_on_stop(stop); // shuts the socket down and cancels its I/O
//! // ... blocking reads and writes ...
//! # }
//! ```
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

type Callback = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct State {
    callbacks: Vec<(u64, Callback)>,
    next_id: u64,
    /// The callback running now, and on which thread.
    running: Option<(u64, ThreadId)>,
}

#[derive(Default)]
struct Inner {
    stopped: AtomicBool,
    state: Mutex<State>,
    /// Signalled when the stop is requested and after each callback has run.
    changed: Condvar,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panicking callback must not make every later stop request panic too.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Requests a stop that every [`StopToken`] made from it sees.
#[derive(Clone, Default)]
pub struct StopSource {
    inner: Arc<Inner>,
}

impl StopSource {
    /// A source whose stop has not been requested.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A token of this source.
    #[must_use]
    pub fn token(&self) -> StopToken {
        StopToken {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Requests the stop and runs the registered callbacks on this thread, in registration order.
    /// True for the call that made the request; later calls change nothing and return false.
    pub fn request_stop(&self) -> bool {
        let inner = &*self.inner;
        let mut state = inner.lock();
        if inner.stopped.swap(true, Ordering::SeqCst) {
            return false;
        }
        let me = thread::current().id();
        while !state.callbacks.is_empty() {
            let (id, callback) = state.callbacks.remove(0);
            state.running = Some((id, me));
            drop(state);
            callback();
            state = inner.lock();
            state.running = None;
            inner.changed.notify_all();
        }
        drop(state);
        inner.changed.notify_all();
        true
    }

    /// True once the stop has been requested.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.inner.stopped.load(Ordering::SeqCst)
    }
}

impl fmt::Debug for StopSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StopSource")
            .field("stopped", &self.is_stopped())
            .finish()
    }
}

/// Whether a stop was requested; see the [module docs](self).
#[derive(Clone, Default)]
pub struct StopToken {
    inner: Arc<Inner>,
}

impl StopToken {
    /// A token that never stops (no source can reach it).
    #[must_use]
    pub fn never() -> Self {
        Self::default()
    }

    /// True once the stop has been requested.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        self.inner.stopped.load(Ordering::SeqCst)
    }

    /// Waits up to `timeout` for the stop; true when it was requested (at once if it already was).
    #[must_use]
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now().checked_add(timeout);
        let mut state = self.inner.lock();
        loop {
            if self.is_stopped() {
                return true;
            }
            let left = match deadline {
                Some(deadline) => match deadline.checked_duration_since(Instant::now()) {
                    Some(left) if !left.is_zero() => left,
                    _ => return false,
                },
                None => Duration::from_secs(3600),
            };
            state = self
                .inner
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Registers `callback` to run once when the stop is requested: on the requesting thread, or at
    /// once on this thread if it was requested already. Dropping the returned guard before then
    /// deregisters it.
    #[must_use = "dropping the guard deregisters the callback"]
    pub fn on_stop(&self, callback: impl FnOnce() + Send + 'static) -> StopCallback {
        let mut state = self.inner.lock();
        if self.is_stopped() {
            drop(state);
            callback();
            return StopCallback { inner: None, id: 0 };
        }
        let id = state.next_id;
        state.next_id += 1;
        state.callbacks.push((id, Box::new(callback)));
        StopCallback {
            inner: Some(Arc::clone(&self.inner)),
            id,
        }
    }
}

impl fmt::Debug for StopToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StopToken")
            .field("stopped", &self.is_stopped())
            .finish()
    }
}

/// A callback registered with [`StopToken::on_stop`]; dropping it deregisters the callback, waiting
/// for it if it is running on another thread.
pub struct StopCallback {
    inner: Option<Arc<Inner>>,
    id: u64,
}

impl Drop for StopCallback {
    fn drop(&mut self) {
        let Some(inner) = self.inner.take() else { return };
        let mut state = inner.lock();
        if let Some(i) = state.callbacks.iter().position(|(id, _)| *id == self.id) {
            let (_, callback) = state.callbacks.remove(i);
            drop(state);
            drop(callback); // outside the lock: the closure's captures may do anything when dropped
            return;
        }
        let me = thread::current().id();
        while matches!(state.running, Some((id, thread)) if id == self.id && thread != me) {
            state = inner.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl fmt::Debug for StopCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StopCallback")
            .field("registered", &self.inner.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn request_once_and_tokens_see_it() {
        let source = StopSource::new();
        let token = source.token();
        let clone = token.clone();
        assert!(!token.is_stopped() && !source.is_stopped());
        assert!(source.request_stop());
        assert!(!source.request_stop());
        assert!(token.is_stopped() && clone.is_stopped() && source.is_stopped());
    }

    #[test]
    fn never_token_and_dropped_source() {
        let never = StopToken::never();
        assert!(!never.is_stopped());
        assert!(!never.wait_timeout(Duration::from_millis(10)));
        let token = StopSource::new().token(); // the source is gone: no stop
        assert!(!token.is_stopped());
    }

    #[test]
    fn callbacks_run_once_in_order() {
        let source = StopSource::new();
        let token = source.token();
        let log = Arc::new(Mutex::new(Vec::new()));
        let (a, b) = (Arc::clone(&log), Arc::clone(&log));
        let _ga = token.on_stop(move || a.lock().unwrap().push(1));
        let _gb = token.on_stop(move || b.lock().unwrap().push(2));
        source.request_stop();
        source.request_stop();
        assert_eq!(*log.lock().unwrap(), [1, 2]);
    }

    #[test]
    fn registering_after_stop_runs_at_once() {
        let source = StopSource::new();
        source.request_stop();
        let ran = Arc::new(AtomicBool::new(false));
        let r = Arc::clone(&ran);
        let _g = source.token().on_stop(move || r.store(true, Ordering::SeqCst));
        assert!(ran.load(Ordering::SeqCst));
    }

    #[test]
    fn dropped_guard_deregisters() {
        let source = StopSource::new();
        let count = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&count);
        drop(source.token().on_stop(move || {
            c.fetch_add(1, Ordering::SeqCst);
        }));
        source.request_stop();
        assert_eq!(count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn wait_timeout_wakes_on_stop() {
        let source = StopSource::new();
        let token = source.token();
        let started = Instant::now();
        let waiter = thread::spawn(move || token.wait_timeout(Duration::from_secs(30)));
        thread::sleep(Duration::from_millis(50));
        source.request_stop();
        assert!(waiter.join().unwrap());
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(!StopSource::new().token().wait_timeout(Duration::from_millis(20)));
    }

    #[test]
    fn drop_waits_for_a_running_callback() {
        let source = StopSource::new();
        let token = source.token();
        let finished = Arc::new(AtomicBool::new(false));
        let entered = Arc::new(AtomicBool::new(false));
        let (f, e) = (Arc::clone(&finished), Arc::clone(&entered));
        let guard = token.on_stop(move || {
            e.store(true, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(200));
            f.store(true, Ordering::SeqCst);
        });
        let stopper = thread::spawn(move || source.request_stop());
        while !entered.load(Ordering::SeqCst) {
            thread::yield_now();
        }
        drop(guard); // must wait for the callback running on the other thread
        assert!(finished.load(Ordering::SeqCst));
        assert!(stopper.join().unwrap());
    }

    #[test]
    fn a_callback_may_drop_its_own_guard_without_deadlock() {
        let source = StopSource::new();
        let token = source.token();
        let slot: Arc<Mutex<Option<StopCallback>>> = Arc::default();
        let s = Arc::clone(&slot);
        let guard = token.on_stop(move || drop(s.lock().unwrap().take()));
        *slot.lock().unwrap() = Some(guard);
        assert!(source.request_stop());
    }
}
