// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Progress of a long job for the GUI and the command line: `Progress` of
//! `legacy/src/core/Install.h` and the `Meter` of `legacy/src/core/Install.cpp` (speed, time left,
//! the whole job in permille, at most ten updates a second).
use crate::text::Message;
use std::time::Instant;

/// Where a job is.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    /// "Downloading system.vhdx".
    pub phase: Message,
    /// The whole job in permille; -1 = indeterminate (-2: a new phase that must show at once).
    pub permille: i32,
    /// Component `step` of `steps`.
    pub step: i32,
    pub steps: i32,
    /// Bytes of the current step.
    pub done: u64,
    pub total: u64,
    /// Bytes per second (downloads).
    pub speed: u64,
    /// Seconds left in the current step.
    pub eta: f64,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            phase: Message::Plain(String::new()),
            permille: -1,
            step: 0,
            steps: 0,
            done: 0,
            total: 0,
            speed: 0,
            eta: 0.0,
        }
    }
}

/// `base + share * done / total` (0 when the total is unknown), as the C++ computed it.
#[must_use]
pub fn permille_of(done: u64, total: u64, base: i32, share: i32) -> i32 {
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let part = if total != 0 {
        (f64::from(share) * done as f64 / total as f64) as i32
    } else {
        0
    };
    base + part
}

/// The clock of a [`Meter`]: seconds since some start (monotonic).
pub type Clock = Box<dyn Fn() -> f64 + Send>;

/// Turns byte counts into [`Progress`] updates (`Meter`).
pub struct Meter<'a> {
    sink: &'a (dyn Fn(&Progress) + Sync),
    clock: Clock,
    p: Progress,
    start: f64,
    start_bytes: u64,
    first: bool,
    /// Milliseconds of the last update sent; `None` before the first one of a step.
    last_sent: Option<u64>,
}

impl std::fmt::Debug for Meter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Meter")
            .field("progress", &self.p)
            .finish_non_exhaustive()
    }
}

impl<'a> Meter<'a> {
    /// A meter on the steady clock.
    pub fn new(sink: &'a (dyn Fn(&Progress) + Sync)) -> Self {
        let origin = Instant::now();
        Self::with_clock(sink, Box::new(move || origin.elapsed().as_secs_f64()))
    }

    /// A meter on a given clock (tests).
    pub fn with_clock(sink: &'a (dyn Fn(&Progress) + Sync), clock: Clock) -> Self {
        Self {
            sink,
            clock,
            p: Progress::default(),
            start: 0.0,
            start_bytes: 0,
            first: true,
            last_sent: None,
        }
    }

    /// A new step: component `step` of `steps`.
    pub fn step(&mut self, phase: Message, step: i32, steps: i32) {
        self.p.phase = phase;
        self.p.step = step;
        self.p.steps = steps;
        self.p.done = 0;
        self.p.total = 0;
        self.p.speed = 0;
        self.p.eta = 0.0;
        self.start = (self.clock)();
        self.start_bytes = 0;
        self.first = true;
        self.last_sent = None;
    }

    /// Bytes of the current step: `base + share * done / total` permille of the whole job.
    /// Resumed bytes (the first count of a step) do not count for the speed.
    pub fn bytes(&mut self, done: u64, total: u64, base: i32, share: i32) {
        if self.first {
            self.start_bytes = done;
            self.first = false;
        }
        self.p.done = done;
        self.p.total = total;
        let now = (self.clock)();
        let elapsed = now - self.start;
        if elapsed > 0.5 && done > self.start_bytes {
            #[allow(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss
            )]
            {
                self.p.speed = ((done - self.start_bytes) as f64 / elapsed) as u64;
                self.p.eta = if self.p.speed != 0 {
                    (total - done.min(total)) as f64 / self.p.speed as f64
                } else {
                    0.0
                };
            }
        }
        self.p.permille = permille_of(done, total, base, share);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let ms = (now * 1000.0) as u64;
        // At most ten updates a second, and always the last one.
        if self.last_sent.is_none_or(|last| ms.saturating_sub(last) >= 100) || done == total {
            self.last_sent = Some(ms);
            (self.sink)(&self.p);
        }
    }

    /// A phase without steps.
    pub fn phase(&mut self, phase: Message, permille: i32) {
        self.p.phase = phase;
        self.p.permille = permille;
        self.p.done = 0;
        self.p.total = 0;
        self.p.speed = 0;
        self.p.eta = 0.0;
        self.p.step = 0;
        self.p.steps = 0;
        (self.sink)(&self.p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn meter_throttles_and_measures() {
        let seen = Mutex::new(Vec::<Progress>::new());
        let sink = |p: &Progress| seen.lock().unwrap().push(p.clone());
        let time = Arc::new(AtomicU64::new(0)); // milliseconds
        let t = Arc::clone(&time);
        let mut meter = Meter::with_clock(&sink, Box::new(move || t.load(Ordering::SeqCst) as f64 / 1000.0));
        meter.step(Message::from("Downloading x"), 1, 2);
        meter.bytes(100, 1000, 0, 800); // resumed bytes: no speed yet, first update sent
        time.store(50, Ordering::SeqCst);
        meter.bytes(200, 1000, 0, 800); // throttled
        time.store(1000, Ordering::SeqCst);
        meter.bytes(600, 1000, 0, 800);
        time.store(1010, Ordering::SeqCst);
        meter.bytes(1000, 1000, 0, 800); // the last one always goes
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].speed, 0);
        assert_eq!(seen[0].permille, 80);
        assert_eq!(seen[1].speed, 500); // (600 - 100) bytes in 1 s
        assert!((seen[1].eta - 0.8).abs() < 1e-9);
        assert_eq!(seen[2].permille, 800);
        assert_eq!(seen[2].step, 1);
    }

    #[test]
    fn phases_reset_the_step() {
        let seen = Mutex::new(Vec::<Progress>::new());
        let sink = |p: &Progress| seen.lock().unwrap().push(p.clone());
        let mut meter = Meter::new(&sink);
        meter.step(Message::from("a"), 2, 3);
        meter.phase(Message::from("b"), 970);
        let seen = seen.lock().unwrap();
        assert_eq!((seen[0].step, seen[0].steps, seen[0].permille), (0, 0, 970));
        assert_eq!(permille_of(1, 0, 5, 100), 5);
        assert_eq!(permille_of(1, 3, 0, 100), 33);
    }
}
