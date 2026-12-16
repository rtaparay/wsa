// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The PC's PC/SC reader for Android's NFC HAL. Port of `legacy/src/nfc/NfcBridge.cpp` and
//! `legacy/src/nfc/Bridge.h` (namespace `WN::Nfc`); the NCI controller and the card logic are
//! [`wsa_nci`], the port is [`wsa_proto::nfc::PORT`] (raw NCI packets, no extra framing).
//!
//! PC/SC delivers card and reader changes on one thread (the reader watch). The session thread owns
//! the card handle and the NCI state: card removal cannot race a transmit or reorder NCI
//! notifications. Card changes are handled before the guest's packets, so an active guest cannot
//! starve the watch or a stop. At most [`MAX_QUEUE`] packets wait to be sent: a guest that stops
//! reading is dropped.
//!
//! | C++ | Rust |
//! |---|---|
//! | `Reader`, `ReaderKind`, `Kind` | [`Reader`], [`ReaderKind`], [`wsa_nci::reader_kind`] |
//! | `ListReaders`, `Enumerate` | [`list_readers`] |
//! | `ReaderWatch` (`Watch`, `Run`: PnP arrival, service restart) | [`ReaderWatch`]; pure parts [`watched_readers`], [`observe`] |
//! | `Card` (winscard) | [`WinCard`], a [`wsa_nci::CardReader`] |
//! | `Session` | [`session`] |
//! | `RunBridge` | [`run`] |
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use wsa_hyperv::StopToken;
use wsa_nci::{Card, CardReader, Controller, PacketReader};

use crate::io::{Duplex, Signals, write_all};

mod win;

pub use win::{ReaderWatch, WinCard, list_readers};
pub use wsa_nci::ReaderKind;
pub use wsa_nci::framing::MAX_QUEUE;

/// A PC/SC reader and how it is treated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reader {
    /// Its PC/SC name.
    pub name: String,
    /// Contactless, manual or excluded ([`wsa_nci::reader_kind`]).
    pub kind: ReaderKind,
}

/// The readers the watch follows: never an excluded one; without a `selection` the contactless
/// ones, with one only the reader of that name (a contact slot is shared only when picked by name).
#[must_use]
pub fn watched_readers<'a>(readers: &'a [Reader], selection: &str) -> Vec<&'a str> {
    readers
        .iter()
        .filter(|r| r.kind != ReaderKind::Excluded)
        .filter(|r| {
            if selection.is_empty() {
                r.kind == ReaderKind::Contactless
            } else {
                r.name == selection
            }
        })
        .map(|r| r.name.as_str())
        .collect()
}

/// The card the watch sees: the reader holding it and its insertion count (the high word of
/// PC/SC's event state), empty when there is none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Observation {
    /// The reader with a card; empty: none.
    pub reader: String,
    /// The reader's insertion count.
    pub insertions: u32,
}

/// `SCARD_STATE_PRESENT`.
pub const STATE_PRESENT: u32 = 0x20;
/// The states that say the card cannot be used (`kAbsent`: empty, unknown, unavailable, mute,
/// exclusive).
pub const STATE_ABSENT: u32 = 0x10 | 0x04 | 0x08 | 0x200 | 0x80;

/// The card now present among `states` (reader name, PC/SC event state): the reader that had the
/// card before keeps it, else the first one with a usable card.
#[must_use]
pub fn observe<'a>(states: impl IntoIterator<Item = (&'a str, u32)>, previous: &Observation) -> Observation {
    let mut now = Observation::default();
    for (reader, event) in states {
        if event & (STATE_PRESENT | STATE_ABSENT) != STATE_PRESENT {
            continue;
        }
        if now.reader.is_empty() || reader == previous.reader {
            now = Observation {
                reader: reader.to_owned(),
                insertions: event >> 16,
            };
        }
    }
    now
}

/// The stop was requested (manual reset).
const STOP: u32 = 0;
/// The watch saw another card.
const CARD: u32 = 1;
/// Packets from the guest are queued.
const INPUT: u32 = 2;
/// The guest went or a send failed (manual reset).
const CLOSED: u32 = 3;

/// What the reader watch and the stream's threads hand the session.
#[derive(Debug)]
pub struct SessionShared {
    signals: Signals,
    observation: Mutex<Observation>,
    input: Mutex<VecDeque<Vec<u8>>>,
}

impl Default for SessionShared {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionShared {
    /// Nothing seen yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            signals: Signals::new((1 << STOP) | (1 << CLOSED), 0),
            observation: Mutex::new(Observation::default()),
            input: Mutex::new(VecDeque::new()),
        }
    }

    /// The watch's `Publish`: a changed observation wakes the session.
    pub fn publish(&self, now: Observation) {
        let mut current = self.observation.lock().unwrap_or_else(PoisonError::into_inner);
        if *current == now {
            return;
        }
        *current = now;
        drop(current);
        self.signals.set(CARD);
    }

    /// The observation now (`ReaderWatch::Current`).
    #[must_use]
    pub fn current(&self) -> Observation {
        self.observation.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// Packets waiting to be sent, oldest first; the writer thread takes them.
#[derive(Default)]
struct Output {
    queue: Mutex<(VecDeque<Vec<u8>>, bool)>, // the packets, and "the session ended"
    ready: Condvar,
}

fn writer<D: Duplex + ?Sized>(socket: &D, output: &Output, shared: &SessionShared) {
    loop {
        let frame = {
            let mut q = output.queue.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if q.1 {
                    return;
                }
                if let Some(f) = q.0.front() {
                    break f.clone();
                }
                q = output.ready.wait(q).unwrap_or_else(PoisonError::into_inner);
            }
        };
        if !write_all(socket, &frame) {
            shared.signals.set(CLOSED);
            return;
        }
        // Popped once sent: a frame being sent still counts toward the cap, as in the C++.
        output
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .pop_front();
    }
}

fn reader<D: Duplex + ?Sized>(socket: &D, shared: &SessionShared) {
    let mut packets = PacketReader::new();
    let mut bytes = [0u8; wsa_nci::controller::MAX_PACKET];
    loop {
        match socket.recv(&mut bytes) {
            Ok(n) if n > 0 => {
                let complete = packets.push(&bytes[..n]);
                if !complete.is_empty() {
                    shared
                        .input
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend(complete);
                    shared.signals.set(INPUT);
                }
            }
            _ => {
                shared.signals.set(CLOSED);
                return;
            }
        }
    }
}

/// One connection of Android's NFC HAL (`Session`): the guest's NCI packets drive the controller,
/// card changes the watch publishes in `shared` are opened through `card_reader` and reported to
/// the controller; its packets go back to the guest. Ends on `stop`, when the guest goes or a send
/// fails, or when [`MAX_QUEUE`] packets wait to be sent.
pub fn session<D: Duplex + ?Sized, R: CardReader>(
    socket: &D,
    card_reader: R,
    shared: &Arc<SessionShared>,
    stop: &StopToken,
) {
    let _wake = {
        let shared = Arc::clone(shared);
        stop.on_stop(move || shared.signals.set(STOP))
    };
    let output = Output::default();
    let mut controller = Controller::new(Card::new(card_reader));
    let mut last = Observation::default();
    std::thread::scope(|s| {
        s.spawn(|| reader(socket, shared));
        s.spawn(|| writer(socket, &output, shared));
        'session: loop {
            if stop.is_stopped() {
                break;
            }
            match shared.signals.wait(u32::MAX) {
                CARD => {
                    let now = shared.current();
                    if now != last {
                        let tag = controller.transmitter_mut().open(&now.reader);
                        last = now;
                        controller.card(tag);
                    }
                }
                INPUT => {
                    let packets: Vec<Vec<u8>> = shared
                        .input
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .drain(..)
                        .collect();
                    for p in packets {
                        controller.packet(&p);
                        if !queue(&mut controller, &output) {
                            break 'session; // overflow
                        }
                    }
                }
                _ => break, // STOP or CLOSED
            }
            if !queue(&mut controller, &output) {
                break;
            }
        }
        output.queue.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
        output.ready.notify_all();
        socket.abort(); // ends the reader (and a writer blocked in send)
    });
}

/// Moves the controller's packets to the output; false on overflow ([`MAX_QUEUE`] waiting).
fn queue<T: wsa_nci::Transmit>(controller: &mut Controller<T>, output: &Output) -> bool {
    let mut q = output.queue.lock().unwrap_or_else(PoisonError::into_inner);
    while let Some(frame) = controller.pop_packet() {
        if q.0.len() >= MAX_QUEUE {
            return false;
        }
        q.0.push_back(frame);
    }
    drop(q);
    output.ready.notify_all();
    true
}

/// Serves Android's NFC HAL until `stop`, sharing `reader` (empty: the contactless readers) when
/// WSA runs (`RunBridge`). Administrator (the Host Compute Service): returns at once otherwise.
pub fn run(stop: &StopToken, reader: &str) {
    if !wsa_win::system::is_elevated() {
        return;
    }
    wsa_hyperv::serve(
        wsa_proto::nfc::PORT,
        "Android NFC HAL",
        |socket, token| {
            let shared = Arc::new(SessionShared::new());
            let _watch = ReaderWatch::start(reader.to_owned(), Arc::clone(&shared));
            session(socket, WinCard::new(), &shared, token);
        },
        stop,
    );
}

#[cfg(test)]
mod tests;
