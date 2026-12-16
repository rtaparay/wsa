// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The threads of one session, counted: `Controller::Background` and `m_retiring` of
//! `legacy/src/bluetooth/Controller.cpp`. The end of the session waits for all of them.

use std::sync::{Arc, Condvar, Mutex, PoisonError};

use wsa_win::com::ComApartment;

#[derive(Debug, Default)]
struct Count {
    running: Mutex<usize>,
    changed: Condvar,
}

/// Starts detached threads and waits until they have all ended.
#[derive(Debug, Default)]
pub(crate) struct Threads(Arc<Count>);

struct Running(Arc<Count>);

impl Drop for Running {
    fn drop(&mut self) {
        *self.0.running.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.changed.notify_all();
    }
}

impl Threads {
    /// Runs `work` on a thread of its own in the multithreaded apartment (WinRT); false when
    /// Windows gives no thread.
    pub(crate) fn spawn(&self, name: &str, work: impl FnOnce() + Send + 'static) -> bool {
        *self.0.running.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        let running = Running(Arc::clone(&self.0));
        std::thread::Builder::new()
            .name(format!("bluetooth {name}"))
            .spawn(move || {
                let _running = running; // dropped last: after `work` and everything it owned
                let _com = ComApartment::mta();
                work();
            })
            .is_ok()
    }

    /// Waits until every thread has ended.
    pub(crate) fn wait(&self) {
        let mut running = self.0.running.lock().unwrap_or_else(PoisonError::into_inner);
        while *running > 0 {
            running = self.0.changed.wait(running).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn wait_sees_every_thread_end() {
        let threads = Threads::default();
        let done = Arc::new(AtomicU32::new(0));
        for _ in 0..8 {
            let done = Arc::clone(&done);
            assert!(threads.spawn("test", move || {
                std::thread::sleep(std::time::Duration::from_millis(10));
                done.fetch_add(1, Ordering::SeqCst);
            }));
        }
        threads.wait();
        assert_eq!(done.load(Ordering::SeqCst), 8);
    }
}
