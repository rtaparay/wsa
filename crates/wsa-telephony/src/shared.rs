// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the modem's notification sink and the [`crate::Modem`] share (`struct Shared` of
//! `legacy/src/telephony/Modem.cpp`), without COM: the session's event callbacks, the SMS sends
//! and store reads waiting for their completion, the store indexes given to Android and the MMS
//! notices kept from Windows' SMS router.
//!
//! Fixes against the C++:
//!
//! - **Stop waits for running callbacks.** The C++ `Modem::Stop` cleared the callbacks, but a
//!   notification that had already copied one went on calling it after `Stop` returned, into the
//!   objects of a session that had ended (use after free). [`Shared::stop`] waits for them.
//! - A send or store read that timed out is no longer kept in its table forever; a store read's
//!   late answer is still recognised (and dropped), never given to Android.
//! - A wait for an SMS's answer ends when the host stops ([`Shared::wait_send`]), not only after
//!   its two minutes.
//! - A class 0 message has no index in the store (0, `MBN_MESSAGE_INDEX_NONE`). The C++ tracked
//!   it like a stored one: a second class 0 message was lost until Android acknowledged the first,
//!   and a refused one was lost for good. Here they are kept like the MMS notices.

use crate::pdu::ROUTED_BASE;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use wsa_hyperv::StopToken;

/// A message's status in the modem's store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoredStatus {
    /// Received, not read (`MBN_MSG_STATUS_NEW`).
    Unread,
    /// Received, read (`MBN_MSG_STATUS_OLD`).
    Read,
    /// A draft (`MBN_MSG_STATUS_DRAFT`).
    Draft,
    /// Sent, or any other status (`MBN_MSG_STATUS_SENT`).
    Sent,
}

impl StoredStatus {
    /// How `WSA-Rust.exe modem` shows it.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Unread => "unread",
            Self::Read => "read",
            Self::Draft => "draft",
            Self::Sent => "sent",
        }
    }
}

/// A message in the modem's store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMessage {
    /// Its index in the store.
    pub index: u32,
    /// Its status.
    pub status: StoredStatus,
    /// The PDU, hex, with the service centre address.
    pub pdu: String,
}

type MessageFn = dyn Fn(&str, u32) + Send + Sync;
type ChangedFn = dyn Fn() + Send + Sync;

/// What a session wants to hear from the modem (`Modem::Events`). The callbacks run on COM's
/// threads (and on the thread that calls [`crate::Phone::read_received`]) until
/// [`crate::Phone::stop`] returns.
#[derive(Default)]
pub struct ModemEvents {
    message: Option<Box<MessageFn>>,
    changed: Option<Box<ChangedFn>>,
}

impl fmt::Debug for ModemEvents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModemEvents")
            .field("message", &self.message.is_some())
            .field("changed", &self.changed.is_some())
            .finish()
    }
}

impl ModemEvents {
    /// No callbacks (what `WSA-Rust.exe modem` starts the modem with).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// An incoming SMS-DELIVER PDU (hex, with the service centre address) and its index in the
    /// modem's message store.
    #[must_use]
    pub fn on_message(mut self, f: impl Fn(&str, u32) + Send + Sync + 'static) -> Self {
        self.message = Some(Box::new(f));
        self
    }

    /// The network or the signal changed.
    #[must_use]
    pub fn on_changed(mut self, f: impl Fn() + Send + Sync + 'static) -> Self {
        self.changed = Some(Box::new(f));
        self
    }

    /// Whether a message callback is set.
    #[must_use]
    pub fn has_message(&self) -> bool {
        self.message.is_some()
    }
}

/// One callback being called: [`Shared::stop`] waits until every `Call` is dropped.
pub(crate) struct Call<'a> {
    shared: &'a Shared,
    events: Arc<ModemEvents>,
}

impl Call<'_> {
    pub(crate) fn message(&self, pdu: &str, index: u32) {
        if let Some(f) = &self.events.message {
            f(pdu, index);
        }
    }

    fn changed(&self) {
        if let Some(f) = &self.events.changed {
            f();
        }
    }
}

impl Drop for Call<'_> {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.running -= 1;
        if state.running == 0 {
            self.shared.cond.notify_all();
        }
    }
}

/// MMS notices to give to a session, in order. Given by [`Due::deliver`].
pub(crate) struct Due<'a> {
    call: Option<Call<'a>>,
    items: Vec<(u32, String)>,
}

impl Due<'_> {
    fn nothing() -> Self {
        Self {
            call: None,
            items: Vec::new(),
        }
    }

    /// Calls the session's message callback for each notice.
    pub(crate) fn deliver(self) {
        if let Some(call) = &self.call {
            for (index, pdu) in &self.items {
                call.message(pdu, *index);
            }
        }
    }
}

/// An MMS notice from the SMS router, as an SMS-DELIVER PDU, until Android acknowledges it.
#[derive(Debug, Clone)]
struct Routed {
    index: u32,
    pdu: String,
    sent: bool, // given to the current session
}

#[derive(Debug, Default)]
struct Read {
    done: bool,
    abandoned: bool, // the reader stopped waiting
    status: i32,
    messages: Vec<StoredMessage>,
}

#[derive(Default)]
struct State {
    events: Option<Arc<ModemEvents>>,
    running: usize,                   // callbacks being called
    sends: HashMap<u32, Option<i32>>, // SMS send requests by request ID: their status when done
    reads: HashMap<u32, Read>,        // ReadStore requests by request ID
    // Store indexes given to Android and not acknowledged yet: Windows reports one new message
    // with more than one status change (seen twice within 6 ms), and each one reads it again.
    delivered: BTreeSet<u32>,
    routed: Vec<Routed>,
    next_routed: u32,
    reference: u8, // concatenation reference of the next notice
}

/// How a wait for a completion ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Wait<T> {
    Done(T),
    TimedOut,
    Stopped,
}

/// The state shared by the modem, its notification sink and the SMS router's handler.
#[derive(Default)]
pub(crate) struct Shared {
    state: Mutex<State>,
    cond: Condvar,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

fn failed(status: i32) -> bool {
    status < 0
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn call(&self, state: &mut State) -> Option<Call<'_>> {
        let events = Arc::clone(state.events.as_ref()?);
        state.running += 1;
        Some(Call { shared: self, events })
    }

    /// `Modem::Start`: the session's callbacks; what an earlier session did not acknowledge is
    /// due again.
    pub(crate) fn start(&self, events: ModemEvents) {
        let mut state = self.lock();
        state.events = Some(Arc::new(events));
        state.delivered.clear();
        for notice in &mut state.routed {
            notice.sent = false;
        }
    }

    /// `Modem::Stop`: no callback is called after this returns (one running is waited for).
    /// Never call it from a callback.
    pub(crate) fn stop(&self) {
        let mut state = self.lock();
        state.events = None;
        while state.running > 0 {
            state = self.cond.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Wakes every wait (the host stops).
    pub(crate) fn wake(&self) {
        let _state = self.lock();
        self.cond.notify_all();
    }

    /// `Sink::Deliver` for one message read from the store: given once per session, received
    /// messages only, and only while a session listens.
    pub(crate) fn deliver(&self, index: u32, status: StoredStatus, pdu: &str) {
        if matches!(status, StoredStatus::Draft | StoredStatus::Sent) {
            return; // Android gets received messages only
        }
        let call = {
            let mut state = self.lock();
            if !state.events.as_ref().is_some_and(|e| e.has_message()) || !state.delivered.insert(index) {
                return; // once per message, and only to a session
            }
            self.call(&mut state)
        };
        if let Some(call) = call {
            call.message(pdu, index);
        }
    }

    /// `Sink::Changed`: the network or the signal changed.
    pub(crate) fn changed(&self) {
        let call = self.call(&mut self.lock());
        if let Some(call) = call {
            call.changed();
        }
    }

    /// `OnRouted`: an MMS notice from the SMS router, made into PDUs by `make` (given the
    /// notice's concatenation reference), kept until Android acknowledges them and given at once
    /// to a session that runs. Returns the parts and whether a session took them, for the log,
    /// and what to give it.
    pub(crate) fn add_routed(&self, make: impl FnOnce(u8) -> Vec<String>) -> (usize, bool, Due<'_>) {
        let mut state = self.lock();
        let reference = state.reference;
        state.reference = state.reference.wrapping_add(1);
        let pdus = make(reference);
        let (listening, due) = self.keep(&mut state, &pdus);
        (pdus.len(), listening, due)
    }

    /// A message with no place in the modem's store (class 0, index `MBN_MESSAGE_INDEX_NONE`):
    /// kept like an MMS notice until Android acknowledges it. One already kept is not kept again.
    pub(crate) fn add_unstored(&self, pdu: &str) -> Due<'_> {
        let mut state = self.lock();
        if state.routed.iter().any(|kept| kept.pdu == pdu) {
            return Due::nothing();
        }
        self.keep(&mut state, &[pdu.to_owned()]).1
    }

    /// Keeps `pdus` until Android acknowledges them: whether a session listens, and what to give
    /// it now.
    fn keep(&self, state: &mut State, pdus: &[String]) -> (bool, Due<'_>) {
        let listening = state.events.as_ref().is_some_and(|e| e.has_message());
        let mut items = Vec::new();
        for pdu in pdus {
            let index = ROUTED_BASE + state.next_routed % ROUTED_BASE;
            state.next_routed = state.next_routed.wrapping_add(1);
            state.routed.push(Routed {
                index,
                pdu: pdu.clone(),
                sent: listening,
            });
            if listening {
                items.push((index, pdu.clone()));
            }
        }
        let call = if listening { self.call(state) } else { None };
        (listening, Due { call, items })
    }

    /// The kept MMS notices not yet given to this session (`Modem::ReadReceived`); nothing
    /// without a session.
    pub(crate) fn take_due_routed(&self) -> Due<'_> {
        let mut state = self.lock();
        if !state.events.as_ref().is_some_and(|e| e.has_message()) {
            return Due::nothing();
        }
        let mut items = Vec::new();
        for notice in &mut state.routed {
            if !notice.sent {
                notice.sent = true;
                items.push((notice.index, notice.pdu.clone()));
            }
        }
        let call = self.call(&mut state);
        Due { call, items }
    }

    /// Android has message `index`: true when it was a kept MMS notice (now forgotten); a store
    /// index is left to the caller ([`Shared::forget_delivered`] after the modem's delete).
    pub(crate) fn delete_routed(&self, index: u32) -> bool {
        if index < ROUTED_BASE {
            return false;
        }
        self.lock().routed.retain(|notice| notice.index != index);
        true
    }

    /// The store index is free for a later message.
    pub(crate) fn forget_delivered(&self, index: u32) {
        self.lock().delivered.remove(&index);
    }

    /// Android refused message `index`: it is given again by the next read.
    pub(crate) fn release(&self, index: u32) {
        let mut state = self.lock();
        state.delivered.remove(&index);
        for notice in &mut state.routed {
            if notice.index == index {
                notice.sent = false;
            }
        }
    }

    /// Starts an SMS send: `call` (the modem's `SmsSendPdu`) runs under the lock, so its
    /// completion (another thread) finds the request registered.
    pub(crate) fn register_send<E>(&self, call: impl FnOnce() -> Result<u32, E>) -> Result<u32, E> {
        let mut state = self.lock();
        let request = call()?;
        state.sends.insert(request, None);
        Ok(request)
    }

    /// `OnSmsSendComplete`.
    pub(crate) fn complete_send(&self, request: u32, status: i32) {
        let mut state = self.lock();
        if let Some(slot) = state.sends.get_mut(&request) {
            *slot = Some(status);
            self.cond.notify_all();
        }
    }

    /// Waits up to `timeout` for the send's completion status, or until `stop`.
    pub(crate) fn wait_send(self: &Arc<Self>, request: u32, timeout: Duration, stop: &StopToken) -> Wait<i32> {
        let shared = Arc::clone(self);
        let _wake = stop.on_stop(move || shared.wake());
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        let result = loop {
            if let Some(Some(status)) = state.sends.get(&request) {
                break Wait::Done(*status);
            }
            if stop.is_stopped() {
                break Wait::Stopped;
            }
            let now = Instant::now();
            if now >= deadline {
                break Wait::TimedOut;
            }
            state = self
                .cond
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        };
        state.sends.remove(&request);
        result
    }

    /// Starts a store read (`Modem::ReadStore`): `call` (the modem's `SmsRead`) runs under the
    /// lock.
    pub(crate) fn register_read<E>(&self, call: impl FnOnce() -> Result<u32, E>) -> Result<u32, E> {
        let mut state = self.lock();
        let request = call()?;
        state.reads.insert(request, Read::default());
        Ok(request)
    }

    /// `OnSmsReadComplete`: `Ok` when `request` is a store read (its messages collected, not
    /// given to Android); otherwise the messages back, for Android.
    pub(crate) fn read_complete(
        &self,
        request: u32,
        status: i32,
        more: bool,
        messages: Vec<StoredMessage>,
    ) -> Result<(), Vec<StoredMessage>> {
        let mut state = self.lock();
        let Some(read) = state.reads.get_mut(&request) else {
            return Err(messages);
        };
        if !read.abandoned && !failed(status) {
            read.messages.extend(messages);
        }
        if !more || failed(status) {
            if read.abandoned {
                state.reads.remove(&request);
            } else {
                read.done = true;
                read.status = status;
            }
            self.cond.notify_all();
        }
        Ok(())
    }

    /// Waits up to `timeout` for the store read's messages, or its failure status.
    pub(crate) fn wait_read(&self, request: u32, timeout: Duration) -> Wait<Result<Vec<StoredMessage>, i32>> {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        loop {
            if state.reads.get(&request).is_some_and(|r| r.done) {
                let read = state.reads.remove(&request).unwrap_or_default();
                return Wait::Done(if failed(read.status) {
                    Err(read.status)
                } else {
                    Ok(read.messages)
                });
            }
            let now = Instant::now();
            if now >= deadline {
                // Its answer may still come: recognised as this read's, and dropped.
                if let Some(read) = state.reads.get_mut(&request) {
                    read.abandoned = true;
                    read.messages.clear();
                }
                return Wait::TimedOut;
            }
            state = self
                .cond
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    #[cfg(test)]
    fn counts(&self) -> (usize, usize, usize, usize) {
        let state = self.lock();
        (
            state.sends.len(),
            state.reads.len(),
            state.delivered.len(),
            state.routed.len(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use wsa_hyperv::StopSource;

    type Got = Arc<Mutex<Vec<(String, u32)>>>;

    fn collecting() -> (ModemEvents, Got) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&got);
        let events =
            ModemEvents::new().on_message(move |pdu, index| sink.lock().unwrap().push((pdu.to_owned(), index)));
        (events, got)
    }

    #[test]
    fn delivers_each_received_message_once_per_session() {
        let shared = Shared::default();
        shared.deliver(1, StoredStatus::Unread, "AA"); // no session: kept in the store
        let (events, got) = collecting();
        shared.start(events);
        shared.deliver(1, StoredStatus::Unread, "AA");
        shared.deliver(1, StoredStatus::Unread, "AA"); // a second status change
        shared.deliver(2, StoredStatus::Read, "BB");
        shared.deliver(3, StoredStatus::Draft, "CC");
        shared.deliver(4, StoredStatus::Sent, "DD");
        assert_eq!(*got.lock().unwrap(), [("AA".into(), 1), ("BB".into(), 2)]);
        // Refused: given again; deleted: the index is free.
        shared.release(1);
        shared.deliver(1, StoredStatus::Unread, "AA");
        shared.forget_delivered(2);
        shared.deliver(2, StoredStatus::Unread, "EE");
        assert_eq!(got.lock().unwrap().len(), 4);
        // A new session gets what the last one did not acknowledge.
        shared.stop();
        let (events, got) = collecting();
        shared.start(events);
        shared.deliver(1, StoredStatus::Unread, "AA");
        assert_eq!(got.lock().unwrap().len(), 1);
    }

    #[test]
    fn routed_notices_until_acknowledged() {
        let shared = Shared::default();
        let (parts, listening, due) = shared.add_routed(|reference| {
            assert_eq!(reference, 0);
            vec!["P1".into(), "P2".into()]
        });
        assert_eq!((parts, listening), (2, false));
        due.deliver();
        let (events, got) = collecting();
        shared.start(events);
        shared.take_due_routed().deliver();
        shared.take_due_routed().deliver(); // given once per session
        assert_eq!(
            *got.lock().unwrap(),
            [("P1".into(), ROUTED_BASE), ("P2".into(), ROUTED_BASE + 1)]
        );
        // While a session runs: at once, with the next reference.
        let (_, listening, due) = shared.add_routed(|reference| {
            assert_eq!(reference, 1);
            vec!["P3".into()]
        });
        assert!(listening);
        due.deliver();
        assert_eq!(got.lock().unwrap()[2], ("P3".into(), ROUTED_BASE + 2));
        // Refused: given at the next read; acknowledged: forgotten.
        shared.release(ROUTED_BASE);
        assert!(shared.delete_routed(ROUTED_BASE + 1));
        assert!(!shared.delete_routed(5));
        shared.take_due_routed().deliver();
        assert_eq!(got.lock().unwrap()[3], ("P1".into(), ROUTED_BASE));
        assert_eq!(shared.counts().3, 2);
    }

    #[test]
    fn class_0_messages_without_an_index_are_kept() {
        let shared = Shared::default();
        shared.add_unstored("AA").deliver(); // no session yet
        let (events, got) = collecting();
        shared.start(events);
        shared.take_due_routed().deliver();
        // Two unacknowledged ones, and one reported twice.
        shared.add_unstored("BB").deliver();
        shared.add_unstored("BB").deliver();
        assert_eq!(
            *got.lock().unwrap(),
            [("AA".into(), ROUTED_BASE), ("BB".into(), ROUTED_BASE + 1)]
        );
        assert!(shared.delete_routed(ROUTED_BASE + 1));
        shared.add_unstored("BB").deliver(); // sent again later
        assert_eq!(got.lock().unwrap().len(), 3);
    }

    #[test]
    fn stop_waits_for_a_running_callback() {
        let shared = Arc::new(Shared::default());
        let entered = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));
        let (e, f) = (Arc::clone(&entered), Arc::clone(&finished));
        shared.start(ModemEvents::new().on_changed(move || {
            e.fetch_add(1, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(200));
            f.fetch_add(1, Ordering::SeqCst);
        }));
        let notifier = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || shared.changed())
        };
        while entered.load(Ordering::SeqCst) == 0 {
            thread::yield_now();
        }
        shared.stop();
        assert_eq!(
            finished.load(Ordering::SeqCst),
            1,
            "stop returned while the callback ran"
        );
        shared.changed(); // nothing to call any more
        assert_eq!(entered.load(Ordering::SeqCst), 1);
        notifier.join().unwrap();
    }

    #[test]
    fn send_completion_and_timeout() {
        let shared = Arc::new(Shared::default());
        let request = shared.register_send(|| Ok::<_, ()>(7)).unwrap();
        let completer = {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(50));
                shared.complete_send(7, 0);
            })
        };
        assert_eq!(
            shared.wait_send(request, Duration::from_secs(10), &StopToken::never()),
            Wait::Done(0)
        );
        completer.join().unwrap();
        assert_eq!(shared.register_send(|| Err::<u32, _>(-5)), Err(-5));

        let request = shared.register_send(|| Ok::<_, ()>(8)).unwrap();
        assert_eq!(
            shared.wait_send(request, Duration::from_millis(30), &StopToken::never()),
            Wait::TimedOut
        );
        shared.complete_send(8, 0); // late: ignored
        assert_eq!(shared.counts().0, 0, "a timed-out send is not kept");

        // Completed before the wait starts.
        let request = shared.register_send(|| Ok::<_, ()>(9)).unwrap();
        assert_eq!(shared.counts().0, 1);
        shared.complete_send(request, -1);
        assert_eq!(
            shared.wait_send(request, Duration::from_secs(1), &StopToken::never()),
            Wait::Done(-1)
        );
    }

    #[test]
    fn a_stop_ends_the_wait_for_an_sms() {
        let shared = Arc::new(Shared::default());
        let source = StopSource::new();
        let token = source.token();
        let request = shared.register_send(|| Ok::<_, ()>(3)).unwrap();
        let stopper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            source.request_stop();
        });
        let started = Instant::now();
        assert_eq!(
            shared.wait_send(request, Duration::from_secs(60), &token),
            Wait::Stopped
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        stopper.join().unwrap();
        assert_eq!(shared.counts().0, 0);
    }

    #[test]
    fn store_reads() {
        let shared = Arc::new(Shared::default());
        let message = |index| StoredMessage {
            index,
            status: StoredStatus::Unread,
            pdu: "00".into(),
        };
        let request = shared.register_read(|| Ok::<_, ()>(1)).unwrap();
        assert!(shared.read_complete(1, 0, true, vec![message(1)]).is_ok());
        assert!(shared.read_complete(1, 0, false, vec![message(2)]).is_ok());
        match shared.wait_read(request, Duration::from_secs(1)) {
            Wait::Done(Ok(messages)) => assert_eq!(messages, [message(1), message(2)]),
            other => panic!("{other:?}"),
        }
        // Not a store read: the messages go back (to Android).
        assert_eq!(
            shared.read_complete(1, 0, false, vec![message(3)]),
            Err(vec![message(3)])
        );

        let request = shared.register_read(|| Ok::<_, ()>(2)).unwrap();
        assert!(shared.read_complete(2, -7, false, vec![]).is_ok());
        assert_eq!(shared.wait_read(request, Duration::from_secs(1)), Wait::Done(Err(-7)));

        // Timed out: the late answer is still this read's, dropped and then forgotten.
        let request = shared.register_read(|| Ok::<_, ()>(4)).unwrap();
        assert_eq!(shared.wait_read(request, Duration::from_millis(20)), Wait::TimedOut);
        assert!(shared.read_complete(4, 0, true, vec![message(9)]).is_ok());
        assert!(shared.read_complete(4, 0, false, vec![message(9)]).is_ok());
        assert_eq!(shared.counts().1, 0);
    }
}
