// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The connection from the Windows Hello bridge (`HelloLink` in `WsaFingerprint.cpp`).
//!
//! One thread accepts it and reads what the bridge sends (availability pushes, verification
//! answers); requests are written from the sessions' threads. All waits are on file descriptors or
//! a condition variable, without timeouts.

use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use wsa_guest::errno;
use wsa_guest::poll::{entry, poll, POLLIN, POLLRDHUP};
use wsa_guest::socket::Socket;
use wsa_guest::stream::Accumulator;
use wsa_proto::hello::{FrameHeader, Op, Status, MAGIC, MAX_PAYLOAD};

/// Whether Windows Hello is available: "1" or "0".
const AVAILABLE_PROPERTY: &str = "sys.wsa.fingerprint.hello";
/// Whether the Windows session is locked: "locked", "unlocked", or "unknown" while no bridge (or an
/// older one, which does not send it) is connected. Android's lock screen follows it (WSA-Rust's
/// services in system_server and SystemUI).
const SESSION_PROPERTY: &str = "sys.wsa.fingerprint.session";

/// Sets a system property; false when that failed.
pub type SetProperty = fn(&str, &str) -> bool;
/// Takes a connection from the listener, `None` for one that is refused.
pub type Accept = fn(&Socket) -> io::Result<Option<Socket>>;

/// What became of a verification. Only [`Answer::Verified`] lets anyone in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Windows Hello verified the user.
    Verified,
    /// The user or Android closed the dialog.
    Canceled,
    /// No bridge, no Windows Hello, or it is in use.
    Unavailable,
    /// Anything else.
    Failed,
}

#[derive(Default)]
struct State {
    connection: Option<Arc<Socket>>,
    /// Advanced whenever the connection ends.
    generation: u64,
    available: bool,
    waiting: bool,
    answer: Option<u8>,
}

/// The connection, shared by the sessions and the thread that serves it.
pub struct HelloLink {
    state: Mutex<State>,
    changed: Condvar,
    set_property: SetProperty,
}

impl HelloLink {
    /// No bridge yet; [`HelloLink::serve`] waits for one.
    pub fn new(set_property: SetProperty) -> Arc<Self> {
        set_property(AVAILABLE_PROPERTY, "0");
        set_property(SESSION_PROPERTY, "unknown");
        Arc::new(Self {
            state: Mutex::default(),
            changed: Condvar::new(),
            set_property,
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.changed.wait(state).unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether Windows Hello is there.
    pub fn available(&self) -> bool {
        self.lock().available
    }

    /// Asks Windows Hello, and waits for its answer. Once `canceled` is set (and
    /// [`HelloLink::notify`] called) Windows is asked to close the dialog, and the answer is
    /// [`Answer::Canceled`] whatever Windows says.
    pub fn authenticate(&self, prompt: &str, canceled: &AtomicBool) -> Answer {
        let mut state = self.lock();
        let Some(connection) = state.connection.clone() else {
            return Answer::Unavailable;
        };
        let length = prompt.len().min(usize::from(MAX_PAYLOAD));
        let mut request = FrameHeader::new(Op::Authenticate, 0, length as u16).encode().to_vec();
        request.extend_from_slice(&prompt.as_bytes()[..length]);
        if connection.send_all(&request).is_err() {
            return Answer::Unavailable;
        }
        let generation = state.generation;
        state.answer = None;
        state.waiting = true;
        let mut cancel_sent = false;
        let status = loop {
            if let Some(status) = state.answer {
                break status;
            }
            if state.generation != generation {
                state.waiting = false;
                return Answer::Unavailable;
            }
            if canceled.load(Ordering::SeqCst) && !cancel_sent {
                // Ask Windows to close the dialog; its answer ("canceled") ends the wait.
                cancel_sent = true;
                if connection
                    .send_all(&FrameHeader::new(Op::Cancel, 0, 0).encode())
                    .is_err()
                {
                    state.waiting = false;
                    return Answer::Canceled;
                }
            }
            state = self.wait(state);
        };
        state.waiting = false;
        if canceled.load(Ordering::SeqCst) {
            return Answer::Canceled;
        }
        match Status::try_from(status) {
            Ok(Status::Verified) => Answer::Verified,
            Ok(Status::Canceled) => Answer::Canceled,
            Ok(Status::NotAvailable | Status::Busy) => Answer::Unavailable,
            _ => Answer::Failed,
        }
    }

    /// Waits while `waiting` holds, without asking Windows. True when it stopped holding (ask now),
    /// false when the operation was canceled meanwhile.
    pub fn wait_while(&self, canceled: &AtomicBool, waiting: &AtomicBool) -> bool {
        let mut state = self.lock();
        while !canceled.load(Ordering::SeqCst) && waiting.load(Ordering::SeqCst) {
            state = self.wait(state);
        }
        !canceled.load(Ordering::SeqCst)
    }

    /// Wakes a waiting [`HelloLink::authenticate`] or [`HelloLink::wait_while`]: a flag they look at
    /// has changed. Taking the lock first orders this after the waiter's look: either it sees the
    /// change or it is already waiting.
    pub fn notify(&self) {
        drop(self.lock());
        self.changed.notify_all();
    }

    fn set_available(&self, state: &mut State, available: bool) {
        if available == state.available {
            return;
        }
        state.available = available;
        (self.set_property)(AVAILABLE_PROPERTY, if available { "1" } else { "0" });
        log::info!(
            "Windows Hello {}",
            if available { "available" } else { "not available" }
        );
    }

    /// Replaces the connection; a waiting request fails.
    fn replace(&self, connection: Option<Socket>) {
        let mut state = self.lock();
        state.connection = connection.map(Arc::new);
        state.generation += 1;
        self.set_available(&mut state, false);
        (self.set_property)(SESSION_PROPERTY, "unknown");
        self.changed.notify_all();
    }

    /// Accepts the bridge and reads what it sends; never returns while the kernel can poll.
    pub fn serve(&self, listener: &Socket, accept: Accept) {
        let mut input = Accumulator::new();
        loop {
            let connection = self.lock().connection.clone();
            let mut fds = [
                entry(listener.as_raw_fd(), POLLIN),
                entry(connection.as_ref().map_or(-1, |c| c.as_raw_fd()), POLLIN | POLLRDHUP),
            ];
            if let Err(e) = poll(&mut fds, -1) {
                log::error!("poll: {}", errno::text(&e));
                return;
            }
            if fds[0].revents & POLLIN != 0 {
                // Only Windows answers for Windows Hello: a process in Android could otherwise
                // approve its own fingerprint prompts (`accept` refuses it).
                if let Ok(Some(bridge)) = accept(listener) {
                    self.replace(Some(bridge)); // a new bridge replaces the previous connection
                    input = Accumulator::new();
                    log::info!("The Windows Hello bridge connected");
                }
                continue;
            }
            let Some(connection) = connection.filter(|_| fds[1].revents != 0) else {
                continue;
            };
            // Data first: a last frame may come with the hangup (read until recv says the end).
            if fds[1].revents & POLLIN == 0 || !self.receive(&connection, &mut input) {
                log::info!("The Windows Hello bridge disconnected");
                self.replace(None);
                input = Accumulator::new();
            }
        }
    }

    /// Reads what is there; false at the end of the connection or of sense.
    fn receive(&self, connection: &Socket, input: &mut Accumulator) -> bool {
        let mut buffer = [0; 512];
        match connection.recv(&mut buffer, true) {
            Ok(n) if n > 0 => input.extend(&buffer[..n]),
            Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
            _ => return false,
        }
        loop {
            // No payload is expected: it is passed over, whatever its size.
            let frame = input.take(FrameHeader::SIZE, |header| {
                let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
                let payload = u16::from_le_bytes([header[6], header[7]]);
                (magic == MAGIC)
                    .then_some(FrameHeader::SIZE + usize::from(payload))
                    .ok_or(())
            });
            match frame {
                Ok(Some(frame)) => self.frame(frame[4], frame[5]),
                Ok(None) => return true,
                Err(()) => return false,
            }
        }
    }

    fn frame(&self, op: u8, status: u8) {
        let mut state = self.lock();
        match Op::try_from(op) {
            Ok(Op::Availability) => self.set_available(&mut state, status == Status::Ok as u8),
            Ok(Op::Session) => {
                let session = if status != 0 { "locked" } else { "unlocked" };
                (self.set_property)(SESSION_PROPERTY, session);
                log::info!("Windows {session}");
            }
            Ok(Op::Authenticate) if state.waiting => {
                state.answer = Some(status);
                self.changed.notify_all();
            }
            _ => {}
        }
    }
}
