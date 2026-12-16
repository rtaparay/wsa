// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The bridges the host runs, as a list the app fills (`StartBridge` and `follow` of
//! `legacy/src/host/Host.cpp`, which named every bridge).
//!
//! A [`Bridge`] is a name, whether it is wanted now, and a function that serves it on a thread of
//! its own until its [`StopToken`] is stopped. The host asks every bridge again each time it reads
//! its settings ([`crate::Control::reload`]): one that is wanted and does not run is started, one
//! that is not wanted any more is stopped and waited for, one whose configuration changed (the NFC
//! reader, the root modes) is stopped and started with the new one.
//!
//! As in the C++, a bridge that returns on its own (a PC without a modem, no Bluetooth adapter) is
//! not started again until its setting is turned off and on; [`Bridge::retry_on_reload`] (the adb
//! relay) makes the next reload try again. Waiting for WSA and connecting again is the bridge's
//! own job (`wsa_hyperv::serve`).
use crate::log::log;
use std::fmt;
use std::sync::Arc;
use std::thread::JoinHandle;
use wsa_hyperv::{StopSource, StopToken};
use wsa_win::com::ComApartment;

/// One start of a bridge.
type Start = Box<dyn FnOnce(&StopToken) + Send>;

/// What a bridge wants now.
enum Want {
    Off,
    On {
        /// Its configuration is another one than at the question before.
        changed: bool,
        start: Start,
    },
}

/// A service of the host, on a thread of its own while it is wanted.
pub struct Bridge {
    name: &'static str,
    poll: Box<dyn FnMut() -> Want + Send>,
    retry_on_reload: bool,
    on_reload: Option<Box<dyn Fn() + Send>>,
    when_off: Option<Box<dyn Fn() + Send>>,
}

impl Bridge {
    /// Runs from the host's start to its end.
    pub fn always(name: &'static str, run: impl Fn(&StopToken) + Send + Sync + 'static) -> Self {
        Self::when(name, || true, run)
    }

    /// Runs while `enabled` says so (a setting).
    pub fn when(
        name: &'static str,
        enabled: impl Fn() -> bool + Send + 'static,
        run: impl Fn(&StopToken) + Send + Sync + 'static,
    ) -> Self {
        Self::with_config(name, move || enabled().then_some(()), move |stop, ()| run(stop))
    }

    /// Runs while `config` gives a configuration, and again with the new one when it changes.
    pub fn with_config<C: Clone + PartialEq + Send + 'static>(
        name: &'static str,
        config: impl Fn() -> Option<C> + Send + 'static,
        run: impl Fn(&StopToken, &C) + Send + Sync + 'static,
    ) -> Self {
        let run = Arc::new(run);
        let mut last: Option<C> = None;
        let poll = move || {
            let now = config();
            let changed = now != last;
            last.clone_from(&now);
            match now {
                None => Want::Off,
                Some(config) => {
                    let run = Arc::clone(&run);
                    Want::On {
                        changed,
                        start: Box::new(move |stop| run(stop, &config)),
                    }
                }
            }
        };
        Self {
            name,
            poll: Box::new(poll),
            retry_on_reload: false,
            on_reload: None,
            when_off: None,
        }
    }

    /// Started again at the next reload after it ended on its own.
    #[must_use]
    pub fn retry_on_reload(mut self) -> Self {
        self.retry_on_reload = true;
        self
    }

    /// `tell` runs after every reading of the settings (a running bridge looks at its list again).
    #[must_use]
    pub fn on_reload(mut self, tell: impl Fn() + Send + 'static) -> Self {
        self.on_reload = Some(Box::new(tell));
        self
    }

    /// `undo` runs on the host's thread when the bridge has been turned off, and at the host's
    /// start when it is off (what an earlier host left behind).
    #[must_use]
    pub fn when_off(mut self, undo: impl Fn() + Send + 'static) -> Self {
        self.when_off = Some(Box::new(undo));
        self
    }

    /// The name, for the log and the thread.
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }
}

impl fmt::Debug for Bridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bridge")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

struct Running {
    stop: StopSource,
    thread: JoinHandle<()>,
}

struct Slot {
    bridge: Bridge,
    running: Option<Running>,
    /// `when_off` has run since the bridge was on (or the host started).
    undone: bool,
}

impl Slot {
    fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            running.stop.request_stop();
            if running.thread.join().is_err() {
                log!("host: {} ended with a panic", self.bridge.name);
            }
        }
    }

    fn follow(&mut self) {
        if self.bridge.retry_on_reload && self.running.as_ref().is_some_and(|r| r.thread.is_finished()) {
            self.stop();
        }
        match (self.bridge.poll)() {
            Want::Off => {
                self.stop();
                if !self.undone {
                    self.undone = true;
                    if let Some(undo) = &self.bridge.when_off {
                        undo();
                    }
                }
            }
            Want::On { changed, start } => {
                self.undone = false;
                if changed {
                    self.stop();
                }
                if self.running.is_none() {
                    self.running = spawn(self.bridge.name, start);
                }
            }
        }
        if let Some(tell) = &self.bridge.on_reload {
            tell();
        }
    }
}

/// A bridge on its own thread, in the multithreaded apartment its WinRT calls need.
fn spawn(name: &'static str, start: Start) -> Option<Running> {
    let stop = StopSource::new();
    let token = stop.token();
    let thread = std::thread::Builder::new()
        .name(format!("host: {name}"))
        .spawn(move || {
            let _com = ComApartment::mta();
            start(&token);
        });
    match thread {
        Ok(thread) => Some(Running { stop, thread }),
        Err(e) => {
            log!("host: {name} cannot start: {e}");
            None
        }
    }
}

/// The host's bridges with their threads. Dropping it stops them.
pub(crate) struct Supervisor {
    slots: Vec<Slot>,
}

impl Supervisor {
    pub(crate) fn new(bridges: Vec<Bridge>) -> Self {
        Self {
            slots: bridges
                .into_iter()
                .map(|bridge| Slot {
                    bridge,
                    running: None,
                    undone: false,
                })
                .collect(),
        }
    }

    /// Starts, stops and restarts the bridges as their settings say now, in the list's order.
    pub(crate) fn follow(&mut self) {
        for slot in &mut self.slots {
            slot.follow();
        }
    }

    /// Stops every bridge and waits for all of them. All are asked first (the C++ asked one after
    /// the other's end, which could take longer than [`crate::control::STOP_LIMIT_MS`] together).
    pub(crate) fn stop(&mut self) {
        for running in self.slots.iter().filter_map(|s| s.running.as_ref()) {
            running.stop.request_stop();
        }
        for slot in &mut self.slots {
            slot.stop();
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    /// Waits for `done`, 10 s at most.
    fn until(done: impl Fn() -> bool) {
        let limit = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < limit, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_stopped(stop: &StopToken) {
        while !stop.wait_timeout(Duration::from_secs(60)) {}
    }

    #[test]
    fn follows_its_setting() {
        let on = Arc::new(AtomicBool::new(false));
        let (starts, ends, undone) = (
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicU32::new(0)),
            Arc::new(AtomicU32::new(0)),
        );
        let bridge = {
            let (on, starts, ends, undone) = (on.clone(), starts.clone(), ends.clone(), undone.clone());
            Bridge::when(
                "fake",
                move || on.load(Ordering::SeqCst),
                move |stop| {
                    starts.fetch_add(1, Ordering::SeqCst);
                    wait_stopped(stop);
                    ends.fetch_add(1, Ordering::SeqCst);
                },
            )
            .when_off(move || {
                undone.fetch_add(1, Ordering::SeqCst);
            })
        };
        let mut host = Supervisor::new(vec![bridge]);
        host.follow();
        host.follow();
        assert_eq!((starts.load(Ordering::SeqCst), undone.load(Ordering::SeqCst)), (0, 1));
        on.store(true, Ordering::SeqCst);
        host.follow();
        host.follow();
        until(|| starts.load(Ordering::SeqCst) == 1);
        on.store(false, Ordering::SeqCst);
        host.follow();
        assert_eq!((ends.load(Ordering::SeqCst), undone.load(Ordering::SeqCst)), (1, 2));
        on.store(true, Ordering::SeqCst);
        host.follow();
        until(|| starts.load(Ordering::SeqCst) == 2);
        drop(host);
        assert_eq!(ends.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn restarts_with_a_changed_configuration() {
        let config = Arc::new(Mutex::new(Some("a".to_owned())));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let bridge = {
            let (config, seen) = (config.clone(), seen.clone());
            Bridge::with_config(
                "fake",
                move || config.lock().unwrap().clone(),
                move |stop, c: &String| {
                    seen.lock().unwrap().push(c.clone());
                    wait_stopped(stop);
                },
            )
        };
        let mut host = Supervisor::new(vec![bridge]);
        host.follow();
        host.follow();
        until(|| seen.lock().unwrap().len() == 1);
        *config.lock().unwrap() = Some("b".into());
        host.follow();
        until(|| seen.lock().unwrap().len() == 2);
        host.stop();
        assert_eq!(*seen.lock().unwrap(), ["a", "b"]);
    }

    #[test]
    fn an_ended_bridge_is_retried_only_when_asked() {
        let runs = [Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0))];
        let told = Arc::new(AtomicU32::new(0));
        let make = |i: usize| {
            let runs = runs[i].clone();
            Bridge::always("fake", move |_| {
                runs.fetch_add(1, Ordering::SeqCst);
            })
        };
        let tell = told.clone();
        let mut host = Supervisor::new(vec![
            make(0),
            make(1).retry_on_reload().on_reload(move || {
                tell.fetch_add(1, Ordering::SeqCst);
            }),
        ]);
        host.follow();
        until(|| {
            host.slots
                .iter()
                .all(|s| s.running.as_ref().is_some_and(|r| r.thread.is_finished()))
        });
        host.follow();
        host.stop();
        assert_eq!(runs[0].load(Ordering::SeqCst), 1);
        assert_eq!(runs[1].load(Ordering::SeqCst), 2);
        assert_eq!(told.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn all_are_asked_to_stop_before_any_is_waited_for() {
        // The first bridge ends only once the second one has been asked too.
        let second_asked = StopSource::new();
        let (first, second) = (second_asked.token(), second_asked.clone());
        let mut host = Supervisor::new(vec![
            Bridge::always("first", move |stop| {
                wait_stopped(stop);
                wait_stopped(&first);
            }),
            Bridge::always("second", move |stop| {
                wait_stopped(stop);
                second.request_stop();
            }),
        ]);
        host.follow();
        host.stop();
    }
}
