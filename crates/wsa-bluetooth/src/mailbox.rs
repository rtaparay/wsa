// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The queue of a worker thread: the `queue` / `queueLock` / `queueReady` members that
//! `LeLink::Impl` and `ClassicLink::Impl` (`legacy/src/bluetooth/{LeLink,ClassicLink}.cpp`) each
//! had, with their rule that nothing is queued any more once the worker is ending.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

#[derive(Debug)]
struct State<T> {
    items: VecDeque<T>,
    closed: bool,
}

/// Items in order for one consuming thread, from any thread.
#[derive(Debug)]
pub(crate) struct Mailbox<T> {
    state: Mutex<State<T>>,
    ready: Condvar,
}

impl<T> Mailbox<T> {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(State {
                items: VecDeque::new(),
                closed: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues an item; false (and the item is dropped) once the mailbox is closed.
    pub(crate) fn push(&self, item: T) -> bool {
        {
            let mut state = self.lock();
            if state.closed {
                drop(state); // dropping the item may do anything: not under the lock
                drop(item);
                return false;
            }
            state.items.push_back(item);
        }
        self.ready.notify_one();
        true
    }

    /// The next item, waiting for one; `None` once the mailbox is closed.
    pub(crate) fn pop(&self) -> Option<T> {
        let mut state = self.lock();
        loop {
            if state.closed {
                return None;
            }
            if let Some(item) = state.items.pop_front() {
                return Some(item);
            }
            state = self.ready.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Ends the consumer at its next [`pop`](Self::pop); it never blocks. What waits is dropped by
    /// [`clear`](Self::clear), on a thread that may (dropping can call WinRT).
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }

    /// Drops what waits in a closed mailbox.
    pub(crate) fn clear(&self) {
        let dropped = std::mem::take(&mut self.lock().items);
        drop(dropped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn items_come_in_order_until_closed() {
        let mailbox = Arc::new(Mailbox::new());
        assert!(mailbox.push(1) && mailbox.push(2));
        assert_eq!((mailbox.pop(), mailbox.pop()), (Some(1), Some(2)));
        let waiting = {
            let mailbox = Arc::clone(&mailbox);
            std::thread::spawn(move || (mailbox.pop(), mailbox.pop()))
        };
        assert!(mailbox.push(3));
        while !mailbox.lock().items.is_empty() {
            std::thread::yield_now();
        }
        mailbox.close();
        assert_eq!(waiting.join().unwrap(), (Some(3), None));
        assert!(!mailbox.push(4));
        assert_eq!(mailbox.pop(), None);
    }

    #[test]
    fn a_closed_mailbox_keeps_nothing() {
        let item = Arc::new(());
        let mailbox = Mailbox::new();
        mailbox.push(Arc::clone(&item));
        mailbox.close();
        assert!(mailbox.pop().is_none());
        mailbox.push(Arc::clone(&item));
        mailbox.clear();
        assert_eq!(Arc::strong_count(&item), 1);
    }
}
