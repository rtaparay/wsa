// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Packets on their way to Android: `Outbox` of `legacy/src/bluetooth/Bridge.cpp`.
//!
//! Everything for Android goes out through one writer thread, so nothing that hands a packet over
//! waits for Android to read. Advertising reports are lossy in Bluetooth anyway: while Android is
//! behind, at most [`MAX_QUEUED_REPORTS`] wait and the oldest are dropped. Events, command answers
//! and ACL data are never dropped and never wait behind reports; reports from before the answer to
//! a scan (en|dis)able are dropped with it, as a controller sends none after.
//!
//! [`Queue`] is that policy alone; [`Outbox`] adds the lock, the writer and the log lines.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use wsa_bridges::io::Duplex;
use wsa_bt_stack::h4;
use wsa_bt_stack::hci::{self, PacketType};
use wsa_core::hooks::log;

const LE_DIRECTED_ADVERTISING_REPORT: u8 = 0x0B;
const LE_EXTENDED_ADVERTISING_REPORT: u8 = 0x0D;
const LE_SET_SCAN_ENABLE: u16 = 0x200C;
const LE_SET_EXTENDED_SCAN_ENABLE: u16 = 0x2042;

/// Advertising reports that wait at most while Android is behind.
pub(crate) const MAX_QUEUED_REPORTS: usize = 128;
/// Events and ACL data Android has not read yet, at most.
pub(crate) const MAX_QUEUED_BYTES: usize = 16 << 20;

/// LE Advertising Report, plain, directed or extended.
fn is_advertising_report(kind: PacketType, packet: &[u8]) -> bool {
    kind == PacketType::Event
        && packet.len() >= 3
        && packet[0] == hci::EVT_LE_META
        && matches!(
            packet[2],
            hci::LE_ADVERTISING_REPORT | LE_DIRECTED_ADVERTISING_REPORT | LE_EXTENDED_ADVERTISING_REPORT
        )
}

/// Command Complete of LE Set (Extended) Scan Enable: event, length, credits, opcode.
fn ends_scan_command(kind: PacketType, packet: &[u8]) -> bool {
    kind == PacketType::Event
        && packet.len() >= 5
        && packet[0] == hci::EVT_COMMAND_COMPLETE
        && matches!(
            u16::from_le_bytes([packet[3], packet[4]]),
            LE_SET_SCAN_ENABLE | LE_SET_EXTENDED_SCAN_ENABLE
        )
}

/// What [`Queue::push`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pushed {
    Queued,
    /// Queued; the first report since the queue was last empty was dropped for it.
    FirstDrop,
    /// Android stopped reading altogether: the connection has to go.
    Overflow,
}

/// The order and the limits of the packets that wait. See the module documentation.
#[derive(Debug, Default)]
pub(crate) struct Queue {
    /// Events, command answers, ACL data (H4 frames).
    urgent: VecDeque<Vec<u8>>,
    /// Advertising reports.
    reports: VecDeque<Vec<u8>>,
    /// In `urgent`.
    bytes: usize,
    /// Reports dropped since the queue was last empty.
    dropped: usize,
}

impl Queue {
    pub(crate) fn push(&mut self, kind: PacketType, packet: &[u8]) -> Pushed {
        let frame = h4::frame(kind, packet);
        if is_advertising_report(kind, packet) {
            let mut pushed = Pushed::Queued;
            if self.reports.len() >= MAX_QUEUED_REPORTS {
                self.reports.pop_front();
                if self.dropped == 0 {
                    pushed = Pushed::FirstDrop;
                }
                self.dropped += 1;
            }
            self.reports.push_back(frame);
            return pushed;
        }
        if ends_scan_command(kind, packet) {
            self.dropped += self.reports.len();
            self.reports.clear();
        }
        if self.bytes + frame.len() > MAX_QUEUED_BYTES {
            *self = Self::default();
            return Pushed::Overflow;
        }
        self.bytes += frame.len();
        self.urgent.push_back(frame);
        Pushed::Queued
    }

    /// The next frame to send and, when it is the last one waiting, how many reports were dropped.
    pub(crate) fn pop(&mut self) -> Option<(Vec<u8>, usize)> {
        let frame = match self.urgent.pop_front() {
            Some(frame) => {
                self.bytes -= frame.len();
                frame
            }
            None => self.reports.pop_front()?,
        };
        let empty = self.urgent.is_empty() && self.reports.is_empty();
        Some((frame, if empty { std::mem::take(&mut self.dropped) } else { 0 }))
    }
}

#[derive(Debug, Default)]
struct State {
    queue: Queue,
    /// Closed, or the connection failed: nothing more goes out.
    ended: bool,
}

/// Ends the connection: every blocked call on it returns.
pub(crate) type Abort = Box<dyn Fn() + Send + Sync>;

/// The queue with its writer. [`Outbox::send`] never waits for Android.
pub(crate) struct Outbox {
    state: Mutex<State>,
    ready: Condvar,
    abort: Abort,
}

impl Outbox {
    pub(crate) fn new(abort: Abort) -> Self {
        Self {
            state: Mutex::default(),
            ready: Condvar::new(),
            abort,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hands a packet over; dropped once the connection has ended.
    pub(crate) fn send(&self, kind: PacketType, packet: &[u8]) {
        let pushed = {
            let mut state = self.lock();
            if state.ended {
                return;
            }
            let pushed = state.queue.push(kind, packet);
            state.ended = pushed == Pushed::Overflow;
            pushed
        };
        self.ready.notify_one();
        match pushed {
            Pushed::Queued => {}
            Pushed::FirstDrop => {
                log("hci: Android reads slower than advertising reports come, the oldest are dropped");
            }
            Pushed::Overflow => {
                // A new connection is better than memory growing without end.
                log(&format!(
                    "hci: Android has not read {} MB, dropping the connection",
                    MAX_QUEUED_BYTES >> 20
                ));
                (self.abort)();
            }
        }
    }

    /// Ends the writer and the connection; a packet handed over later is dropped.
    pub(crate) fn close(&self) {
        self.lock().ended = true;
        self.ready.notify_all();
        (self.abort)();
    }

    /// The writer: sends what is handed over until the connection ends.
    pub(crate) fn run(&self, stream: &dyn Duplex) {
        let mut state = self.lock();
        loop {
            if state.ended {
                return;
            }
            let Some((frame, dropped)) = state.queue.pop() else {
                state = self.ready.wait(state).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            drop(state);
            if dropped > 0 {
                log(&format!(
                    "hci: {dropped} advertising reports dropped while Android was behind"
                ));
            }
            let started = Instant::now();
            let written = wsa_bridges::io::write_all(stream, &frame);
            let took = started.elapsed().as_millis();
            if took >= 1000 {
                log(&format!("hci: Android read nothing for {took} ms"));
            }
            state = self.lock();
            if !written {
                state.ended = true;
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(n: u16) -> Vec<u8> {
        let [lo, hi] = n.to_le_bytes();
        vec![hci::EVT_LE_META, 3, hci::LE_ADVERTISING_REPORT, lo, hi]
    }

    fn complete(opcode: u16) -> Vec<u8> {
        let [lo, hi] = opcode.to_le_bytes();
        vec![hci::EVT_COMMAND_COMPLETE, 4, 1, lo, hi, 0]
    }

    fn drain(queue: &mut Queue) -> (Vec<Vec<u8>>, usize) {
        let mut frames = Vec::new();
        let mut dropped = 0;
        while let Some((frame, d)) = queue.pop() {
            frames.push(frame);
            dropped += d;
        }
        (frames, dropped)
    }

    #[test]
    fn events_and_data_go_before_reports() {
        let mut q = Queue::default();
        q.push(PacketType::Event, &report(1));
        q.push(PacketType::Acl, &[0x40, 0x20, 1, 0, 9]);
        q.push(PacketType::Event, &report(2));
        q.push(PacketType::Event, &complete(0x0C03));
        let (frames, dropped) = drain(&mut q);
        let kinds: Vec<(u8, u8)> = frames.iter().map(|f| (f[0], f[1])).collect();
        assert_eq!(
            kinds,
            [(2, 0x40), (4, 0x0E), (4, 0x3E), (4, 0x3E)],
            "urgent first, then reports in order"
        );
        assert_eq!((frames[2][4], frames[3][4], dropped), (1, 2, 0));
        assert_eq!(q.bytes, 0);
    }

    #[test]
    fn the_oldest_reports_are_dropped() {
        let mut q = Queue::default();
        for n in 0..MAX_QUEUED_REPORTS as u16 {
            assert_eq!(q.push(PacketType::Event, &report(n)), Pushed::Queued);
        }
        assert_eq!(q.push(PacketType::Event, &report(500)), Pushed::FirstDrop);
        assert_eq!(q.push(PacketType::Event, &report(501)), Pushed::Queued);
        let (frames, dropped) = drain(&mut q);
        assert_eq!((frames.len(), dropped), (MAX_QUEUED_REPORTS, 2));
        assert_eq!(frames[0][4], 2);
        // Counted from zero again once the queue was empty.
        q.push(PacketType::Event, &report(1));
        assert_eq!(drain(&mut q).1, 0);
    }

    #[test]
    fn no_report_follows_the_answer_to_a_scan_command() {
        for (opcode, kept) in [(0x200Cu16, 0), (0x2042, 0), (0x200B, 2)] {
            let mut q = Queue::default();
            q.push(PacketType::Event, &report(1));
            q.push(PacketType::Event, &report(2));
            q.push(PacketType::Event, &complete(opcode));
            let (frames, dropped) = drain(&mut q);
            assert_eq!((frames.len(), dropped), (1 + kept, 2 - kept), "0x{opcode:04X}");
            assert_eq!(frames[0][1], hci::EVT_COMMAND_COMPLETE);
        }
        // Only a Command Complete event counts, and every kind of report.
        assert!(!ends_scan_command(PacketType::Acl, &complete(0x200C)));
        assert!(is_advertising_report(PacketType::Event, &[0x3E, 1, 0x0D]));
        assert!(is_advertising_report(PacketType::Event, &[0x3E, 1, 0x0B]));
        assert!(!is_advertising_report(PacketType::Event, &[0x3E, 1, 0x01]));
        assert!(!is_advertising_report(PacketType::Event, &[0x3E, 1]));
    }

    #[test]
    fn unread_data_is_limited() {
        let mut q = Queue::default();
        let packet = vec![0u8; (1 << 20) - 1]; // 1 MB with its indicator
        for _ in 0..16 {
            assert_eq!(q.push(PacketType::Acl, &packet), Pushed::Queued);
        }
        assert_eq!(q.push(PacketType::Event, &[0x05, 0]), Pushed::Overflow);
        assert!(q.pop().is_none());
    }

    #[test]
    fn the_writer_sends_and_ends() {
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (theirs, _) = listener.accept().unwrap();
        let aborted = std::sync::Arc::new(AtomicBool::new(false));
        let outbox = {
            let aborted = std::sync::Arc::clone(&aborted);
            let ours = ours.try_clone().unwrap();
            Outbox::new(Box::new(move || {
                aborted.store(true, Ordering::SeqCst);
                ours.abort();
            }))
        };
        std::thread::scope(|s| {
            s.spawn(|| outbox.run(&ours));
            outbox.send(PacketType::Event, &[0x0E, 1, 7]);
            let mut got = [0u8; 4];
            assert!(wsa_bridges::io::read_exact(&theirs, &mut got));
            assert_eq!(got, [4, 0x0E, 1, 7]);
            // Android reads nothing more: the limit ends the connection, also a blocked send.
            let packet = vec![0u8; 1 << 20];
            for _ in 0..64 {
                outbox.send(PacketType::Acl, &packet);
            }
            assert!(aborted.load(Ordering::SeqCst));
        });
        outbox.close();
    }
}
