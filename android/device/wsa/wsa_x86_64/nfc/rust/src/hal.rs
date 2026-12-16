// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The HAL without binder: [`Nfc`] takes the calls of the NFC stack, [`Worker`] does them.
//!
//! The stack's callbacks are synchronous binder calls. Only the worker makes them, and it holds no
//! lock meanwhile, so even a write or close from inside a callback is queued rather than
//! deadlocking the NFC stack.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use wsa_guest::errno;
use wsa_guest::poll::{entry, poll, POLLIN, POLLOUT};
use wsa_guest::socket::Socket;
use wsa_nci::controller::{MAX_PACKET, MT_CMD, MT_MASK};
use wsa_nci::framing::{valid_packet, MAX_QUEUE};
use wsa_nci::{Controller, PacketReader, SyncReplay};

/// `NfcEvent`, always with the status OK.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// `OPEN_CPLT`
    Opened,
    /// `CLOSE_CPLT`
    Closed,
    /// `POST_INIT_CPLT`
    PostInit,
    /// `PRE_DISCOVER_CPLT`
    PreDiscover,
}

/// The NFC stack (`INfcClientCallback`). Held until it closes the HAL, opens it again or dies.
pub trait Callbacks: Send {
    /// Calls `died` if the stack dies while this is held.
    fn watch(&self, died: Box<dyn Fn() + Send + Sync>);
    /// False when the stack could not be told.
    fn send_data(&self, packet: &[u8]) -> bool;
    /// False when the stack could not be told.
    fn send_event(&self, event: Event) -> bool;
}

/// The call is refused (`NfcStatus::FAILED`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failed;

enum Op {
    Open(Box<dyn Callbacks>),
    Close,
    CoreInitialized,
    PreDiscover,
    PowerCycle,
    Write(Vec<u8>),
    ClientDied,
}

#[derive(Default)]
struct Queue {
    requests: VecDeque<(Op, u64)>,
    open: bool,
    /// Counts the opens: a death of the client before does not close the one after.
    generation: u64,
}

/// The calls of the NFC stack: checked and queued here, done by the worker.
pub struct Nfc {
    queue: Mutex<Queue>,
    wake: UnixStream,
}

impl Nfc {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn kick(&self) {
        let _ = (&self.wake).write(&[1]); // full: the worker is awake already
    }

    fn queue(&self, op: Op) -> Result<(), Failed> {
        {
            let mut queue = self.lock();
            let opening = matches!(op, Op::Open(_));
            if queue.requests.len() >= MAX_QUEUE || (!opening && !queue.open) {
                return Err(Failed);
            }
            if opening {
                queue.open = true;
                queue.generation += 1;
            }
            if matches!(op, Op::Close) {
                queue.open = false;
            }
            let generation = queue.generation;
            queue.requests.push_back((op, generation));
        }
        self.kick();
        Ok(())
    }

    fn client_died(&self, generation: u64) {
        {
            let mut queue = self.lock();
            if queue.generation == generation {
                queue.open = false;
            }
            queue.requests.push_back((Op::ClientDied, generation));
        }
        self.kick();
    }

    /// `INfc.open`
    pub fn open(&self, client: Box<dyn Callbacks>) -> Result<(), Failed> {
        self.queue(Op::Open(client))
    }

    /// `INfc.close`
    pub fn close(&self) -> Result<(), Failed> {
        self.queue(Op::Close)
    }

    /// `INfc.coreInitialized`
    pub fn core_initialized(&self) -> Result<(), Failed> {
        self.queue(Op::CoreInitialized)
    }

    /// `INfc.preDiscover`
    pub fn pre_discover(&self) -> Result<(), Failed> {
        self.queue(Op::PreDiscover)
    }

    /// `INfc.powerCycle`
    pub fn power_cycle(&self) -> Result<(), Failed> {
        self.queue(Op::PowerCycle)
    }

    /// `INfc.write`: one whole NCI packet; the bytes written.
    pub fn write(&self, packet: &[u8]) -> Result<usize, Failed> {
        if !valid_packet(packet) {
            return Err(Failed);
        }
        self.queue(Op::Write(packet.to_vec()))?;
        Ok(packet.len())
    }
}

/// Listens for Windows; `None` (and a log line) when that does not work.
pub type Listen = Box<dyn Fn() -> Option<Socket> + Send>;
/// Takes a connection from the listener, `None` for one that is refused.
pub type Accept = fn(&Socket) -> io::Result<Option<Socket>>;

/// Owns the client, the local controller and the connection to the one on Windows.
pub struct Worker {
    nfc: Arc<Nfc>,
    woken: UnixStream,
    listen: Listen,
    accept: Accept,
    listener: Option<Socket>,
    client: Option<Box<dyn Callbacks>>,
    generation: u64,
    /// Answers while Windows is not connected, and shadows the one there while it is.
    local: Controller,
    peer: Option<Socket>,
    input: PacketReader,
    /// What Windows answers to the commands that brought it to the local controller's state.
    replay: SyncReplay,
    output: VecDeque<Vec<u8>>,
    /// Bytes of the first packet of `output` that are sent.
    sent: usize,
    /// The local controller's replies to commands that Windows has not answered yet.
    pending: VecDeque<Vec<u8>>,
}

impl Worker {
    /// A closed HAL. `listen` is called when the worker runs, and again whenever the stack opens
    /// the HAL without a listener: a port that could not be bound, or that failed later, is not
    /// dead until a reboot.
    pub fn new(listen: Listen, accept: Accept) -> io::Result<(Arc<Nfc>, Self)> {
        let (wake, woken) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        let nfc = Arc::new(Nfc {
            queue: Mutex::default(),
            wake,
        });
        let worker = Self {
            nfc: nfc.clone(),
            woken,
            listen,
            accept,
            listener: None,
            client: None,
            generation: 0,
            local: Controller::default(),
            peer: None,
            input: PacketReader::new(),
            replay: SyncReplay::default(),
            output: VecDeque::new(),
            sent: 0,
            pending: VecDeque::new(),
        };
        Ok((nfc, worker))
    }

    fn deliver(&self, packet: &[u8]) {
        if self.client.as_ref().is_some_and(|client| !client.send_data(packet)) {
            self.nfc.client_died(self.generation);
        }
    }

    fn event(&self, event: Event) {
        if self.client.as_ref().is_some_and(|client| !client.send_event(event)) {
            self.nfc.client_died(self.generation);
        }
    }

    /// Gives the stack what the local controller answered.
    fn local_replies(&mut self) {
        for packet in self.local.take_packets() {
            self.deliver(&packet);
        }
    }

    /// Windows is gone. With `finish`, the local controller goes on where it was: it answers what
    /// Windows did not, and reports the RF link lost if Android had an active tag.
    fn drop_peer(&mut self, finish: bool) {
        self.peer = None;
        self.replay = SyncReplay::default();
        self.input = PacketReader::new();
        self.output.clear();
        self.sent = 0;
        let pending = std::mem::take(&mut self.pending);
        if !finish {
            return;
        }
        for reply in pending {
            self.deliver(&reply);
        }
        self.local.card(None);
        self.local_replies();
    }

    fn connected(&mut self, peer: Socket) {
        if self.peer.is_some() {
            return; // one at a time: the new one is closed
        }
        if let Err(e) = peer.set_nonblocking() {
            log::error!("The connection of the NFC bridge: {}", errno::text(&e));
            return;
        }
        self.peer = Some(peer);
        let commands = self.local.sync_packets();
        if commands.len() > MAX_QUEUE {
            self.drop_peer(true);
            return;
        }
        self.replay = SyncReplay::new(&commands);
        self.output.extend(commands);
    }

    fn process(&mut self, op: Op, generation: u64) {
        match op {
            Op::Open(client) => {
                if self.listener.is_none() {
                    self.listener = (self.listen)();
                }
                if self.client.is_some() {
                    self.drop_peer(false);
                }
                self.local = Controller::default();
                self.generation = generation;
                let nfc = Arc::downgrade(&self.nfc);
                client.watch(Box::new(move || {
                    if let Some(nfc) = nfc.upgrade() {
                        nfc.client_died(generation);
                    }
                }));
                self.client = Some(client);
                self.event(Event::Opened);
            }
            Op::Close => {
                self.drop_peer(false);
                self.local = Controller::default();
                self.event(Event::Closed);
                self.client = None;
            }
            Op::PowerCycle => {
                self.drop_peer(false);
                self.local = Controller::default();
                self.event(Event::Opened);
            }
            Op::CoreInitialized => self.event(Event::PostInit),
            Op::PreDiscover => self.event(Event::PreDiscover),
            Op::ClientDied => {
                if self.client.is_some() && generation == self.generation {
                    self.drop_peer(false);
                    self.local = Controller::default();
                    self.client = None;
                }
            }
            Op::Write(packet) => self.write(packet),
        }
    }

    fn write(&mut self, packet: Vec<u8>) {
        if self.client.is_none() {
            return;
        }
        let command = packet[0] & MT_MASK == MT_CMD;
        if self.output.len() >= MAX_QUEUE || (command && self.pending.len() >= MAX_QUEUE) {
            self.drop_peer(true);
        }
        if self.peer.is_none() {
            self.local.packet(&packet);
            self.local_replies();
            return;
        }
        // NCI serializes control messages. Keep the shadow replies to its outstanding command in
        // case the socket breaks mid-command. APDUs are never replayed.
        if command {
            self.local.packet(&packet);
            self.pending.extend(self.local.take_packets());
        }
        self.output.push_back(packet);
    }

    /// False when the connection is to be dropped.
    fn receive(&mut self) -> bool {
        let mut buffer = [0; MAX_PACKET];
        let received = match self.peer.as_ref().map(|peer| peer.recv(&mut buffer, true)) {
            Some(Ok(n)) if n > 0 => n,
            Some(Err(e)) if e.kind() == ErrorKind::WouldBlock => return true,
            _ => return false,
        };
        for packet in self.input.push(&buffer[..received]) {
            match self.replay.accept(&packet) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => {
                    log::error!("The NFC bridge: {e}");
                    return false;
                }
            }
            if self.pending.front().is_some_and(|reply| reply[..2] == packet[..2]) {
                self.pending.pop_front();
            }
            self.local.observe_rf(&packet);
            self.deliver(&packet);
        }
        true
    }

    /// False when the connection is to be dropped.
    fn flush(&mut self) -> bool {
        let Some(peer) = &self.peer else { return true };
        while let Some(packet) = self.output.front() {
            match peer.send(&packet[self.sent..], true) {
                Ok(n) if n > 0 => self.sent += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                _ => return false,
            }
            if self.sent == packet.len() {
                self.output.pop_front();
                self.sent = 0;
            }
        }
        true
    }

    /// Never returns while the kernel can poll.
    pub fn run(mut self) {
        self.listener = (self.listen)();
        loop {
            let fd = |socket: &Option<Socket>| socket.as_ref().map_or(-1, AsRawFd::as_raw_fd);
            let mut fds = [
                entry(self.woken.as_raw_fd(), POLLIN),
                entry(fd(&self.listener), POLLIN),
                entry(
                    fd(&self.peer),
                    if self.output.is_empty() {
                        POLLIN
                    } else {
                        POLLIN | POLLOUT
                    },
                ),
            ];
            if let Err(e) = poll(&mut fds, -1) {
                log::error!("poll: {}", errno::text(&e));
                return;
            }
            let [woken, listener, peer] = fds.map(|fd| fd.revents);
            // Any other event (POLLERR, POLLHUP, POLLNVAL) is the end of that descriptor. Read the
            // socket before its HUP: Hyper-V can deliver a final response with the close.
            if peer & POLLIN != 0 {
                if !self.receive() {
                    self.drop_peer(true);
                }
            } else if peer & !POLLOUT != 0 {
                self.drop_peer(true);
            }
            if peer & POLLOUT != 0 && !self.flush() {
                self.drop_peer(true);
            }
            if listener & !POLLIN != 0 {
                self.listener = None;
            }
            if listener & POLLIN != 0 {
                let accepted = self.listener.as_ref().map(|listener| (self.accept)(listener));
                if let Some(Ok(Some(peer))) = accepted {
                    self.connected(peer);
                }
            }
            if woken & POLLIN != 0 {
                let _ = (&self.woken).read(&mut [0; 256]);
                let requests = std::mem::take(&mut self.nfc.lock().requests);
                for (op, generation) in requests {
                    self.process(op, generation);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
