// WSA-Next © 2026 Marek Wesołowski - wesmar
//! One connection of Android's HCI HAL: `RunSession` of `legacy/src/bluetooth/Bridge.cpp` and the
//! threads of `Controller.cpp` (connection attempts, inquiry length, name requests, retiring
//! links), which `wsa_bt_stack::Controller` leaves to the platform.
//!
//! The controller sits behind one mutex ([`Shared::with`]); whatever it has for Android is handed
//! to the [`Outbox`] before the mutex is released, so packets keep their order. [`LinkBackend`] is
//! its `Backend`: it only queues work (for the radio thread or a link's worker) and never blocks.
//!
//! A link is known by its handle and a number of its own ([`LinkId`]): handles are used again, and
//! nothing of a link the controller has closed may reach Android ([`Shared::with_link`]).

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use wsa_bridges::io::Duplex;
use wsa_bt_stack::crypto::RngUnavailable;
use wsa_bt_stack::h4::H4Reader;
use wsa_bt_stack::hci::PacketType;
use wsa_bt_stack::le_link::LinkAddresses;
use wsa_bt_stack::{
    Backend, ClassicBackend, Clock, ConnectResult, Controller, LeBackend, Logger, Rng, SecurityCommand, Transport,
};
use wsa_core::hooks::log;
use wsa_hyperv::StopSource;

use crate::classic_link::{self, ClassicItem};
use crate::le_link::{self, LeItem};
use crate::mailbox::Mailbox;
use crate::outbox::{Abort, Outbox};
use crate::platform::{Platform, RadioEvents};
use crate::threads::Threads;

/// "Connection failed to be established": the HCI status of a failed LE connection.
pub(crate) const LE_FAILED: u8 = 0x3E;
/// "Page timeout": the HCI status of a classic device that cannot be reached.
pub(crate) const CLASSIC_FAILED: u8 = 0x04;

/// A link the controller knows or is waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LinkId {
    pub(crate) handle: u16,
    number: u64,
}

/// The session's end of a link: its worker's queue and stop. Dropping it ends the worker, which
/// releases the device on its own time (`Controller::DestroyLater`).
struct Link<T> {
    mailbox: Arc<Mailbox<T>>,
    stop: StopSource,
}

impl<T> Link<T> {
    fn new() -> Self {
        Self {
            mailbox: Arc::new(Mailbox::new()),
            stop: StopSource::new(),
        }
    }
}

impl<T> Drop for Link<T> {
    fn drop(&mut self) {
        // Runs under the controller's mutex: both only flag and wake.
        self.mailbox.close();
        self.stop.request_stop();
    }
}

enum AnyLink {
    Le(Link<LeItem>),
    Classic(Link<ClassicItem>),
}

/// Work for the radio thread.
enum RadioItem {
    StartScan(bool),
    StopScan,
    StartInquiry,
    StopInquiry,
    /// No thread for a link: its connection fails (the backend may not say so itself).
    NoThread(LinkId, Transport),
}

/// The system's random source (`RandomBytes` of `Crypto.cpp`).
#[derive(Debug, Default)]
pub(crate) struct SystemRng;

impl Rng for SystemRng {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), RngUnavailable> {
        if crate::sys::random(out) {
            Ok(())
        } else {
            Err(RngUnavailable)
        }
    }
}

/// The controller's platform. See the module documentation.
pub(crate) struct LinkBackend {
    shared: Weak<Shared>,
    radio: Arc<Mailbox<RadioItem>>,
    links: HashMap<u16, (u64, AnyLink)>,
    next_number: u64,
    audio: Vec<u64>,
    origin: Instant,
}

impl LinkBackend {
    fn add(&mut self, handle: u16, link: AnyLink) -> LinkId {
        let number = self.next_number;
        self.next_number += 1;
        self.links.insert(handle, (number, link));
        LinkId { handle, number }
    }

    fn is_current(&self, link: LinkId) -> bool {
        self.links.get(&link.handle).is_some_and(|l| l.0 == link.number)
    }

    fn spawn(&self, name: &str, work: impl FnOnce(&Arc<Shared>) + Send + 'static) -> bool {
        let Some(shared) = self.shared.upgrade() else {
            return false;
        };
        let owner = Arc::clone(&shared);
        owner.threads.spawn(name, move || work(&shared))
    }
}

impl LeBackend for LinkBackend {
    fn start_scan(&mut self, active: bool) {
        self.radio.push(RadioItem::StartScan(active));
    }
    fn stop_scan(&mut self) {
        self.radio.push(RadioItem::StopScan);
    }
    fn le_connect(&mut self, handle: u16, addresses: LinkAddresses) {
        let link = Link::new();
        let (mailbox, stop) = (Arc::clone(&link.mailbox), link.stop.token());
        let id = self.add(handle, AnyLink::Le(link));
        if !self.spawn("LE link", move |shared| {
            le_link::run(shared, id, addresses, &mailbox, &stop);
        }) {
            self.radio.push(RadioItem::NoThread(id, Transport::Le));
        }
    }
    fn le_frame(&mut self, handle: u16, cid: u16, payload: Vec<u8>) {
        if let Some((_, AnyLink::Le(link))) = self.links.get(&handle) {
            link.mailbox.push(LeItem::Frame(cid, payload));
        }
    }
    fn le_encrypted(&mut self, handle: u16) {
        if let Some((_, AnyLink::Le(link))) = self.links.get(&handle) {
            link.mailbox.push(LeItem::Encrypted);
        }
    }
}

impl ClassicBackend for LinkBackend {
    fn start_inquiry(&mut self) {
        self.radio.push(RadioItem::StartInquiry);
    }
    fn stop_inquiry(&mut self) {
        self.radio.push(RadioItem::StopInquiry);
    }
    fn classic_connect(&mut self, handle: u16, address: u64) {
        let link = Link::new();
        let (mailbox, stop) = (Arc::clone(&link.mailbox), link.stop.token());
        let id = self.add(handle, AnyLink::Classic(link));
        if !self.spawn("classic link", move |shared| {
            classic_link::run(shared, id, address, &mailbox, &stop);
        }) {
            self.radio.push(RadioItem::NoThread(id, Transport::BrEdr));
        }
    }
    fn classic_frame(&mut self, handle: u16, cid: u16, payload: Vec<u8>) {
        if let Some((_, AnyLink::Classic(link))) = self.links.get(&handle) {
            link.mailbox.push(ClassicItem::Frame(cid, payload));
        }
    }
    fn classic_security(&mut self, handle: u16, command: SecurityCommand) {
        if let Some((_, AnyLink::Classic(link))) = self.links.get(&handle) {
            link.mailbox.push(ClassicItem::Security(command));
        }
    }
    fn request_name(&mut self, address: u64) {
        // Without a thread the request stays unanswered: Android's own time-out ends it.
        self.spawn("name", move |shared| {
            let name = shared.platform.windows_name(address, &shared.stop.token());
            shared.with(|c| c.on_windows_name(address, name.as_bytes()));
        });
    }
    fn connected_audio_devices(&self) -> Vec<u64> {
        self.audio.clone()
    }
}

impl Clock for LinkBackend {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

impl Rng for LinkBackend {
    fn fill(&mut self, out: &mut [u8]) -> Result<(), RngUnavailable> {
        SystemRng.fill(out)
    }
}

impl Logger for LinkBackend {
    fn log(&mut self, line: &str) {
        log(line);
    }
}

impl Backend for LinkBackend {
    fn close_link(&mut self, handle: u16) {
        self.links.remove(&handle);
    }
}

#[derive(Debug, Default)]
struct TimerState {
    /// Clock time.
    deadline: Option<u64>,
    closed: bool,
}

/// The controller's only timer, the end of an inquiry.
#[derive(Debug, Default)]
struct Timer {
    state: Mutex<TimerState>,
    changed: Condvar,
}

impl Timer {
    fn lock(&self) -> MutexGuard<'_, TimerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, deadline: Option<u64>) {
        let mut state = self.lock();
        if state.deadline != deadline {
            state.deadline = deadline;
            self.changed.notify_all();
        }
    }

    fn close(&self) {
        self.lock().closed = true;
        self.changed.notify_all();
    }

    /// Waits until the deadline has come; false at the end of the session.
    fn wait(&self, origin: Instant) -> bool {
        let mut state = self.lock();
        while !state.closed {
            let Some(deadline) = state.deadline else {
                state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let left = Duration::from_millis(deadline).saturating_sub(origin.elapsed());
            if left.is_zero() {
                return true;
            }
            let waited = self.changed.wait_timeout(state, left);
            state = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
        false
    }
}

/// What the threads of a session share.
pub(crate) struct Shared {
    pub(crate) platform: Arc<dyn Platform>,
    controller: Mutex<Controller<LinkBackend>>,
    outbox: Outbox,
    timer: Timer,
    radio: Arc<Mailbox<RadioItem>>,
    threads: Threads,
    /// Ends name requests with the session (links have a stop each).
    stop: StopSource,
    origin: Instant,
}

impl Shared {
    fn new(platform: Arc<dyn Platform>, address: u64, abort: Abort) -> Arc<Self> {
        let origin = Instant::now();
        let radio = Arc::new(Mailbox::new());
        Arc::new_cyclic(|shared| {
            let backend = LinkBackend {
                shared: Weak::clone(shared),
                radio: Arc::clone(&radio),
                links: HashMap::new(),
                next_number: 0,
                audio: Vec::new(),
                origin,
            };
            Self {
                platform,
                controller: Mutex::new(Controller::new(backend, address)),
                outbox: Outbox::new(abort),
                timer: Timer::default(),
                radio,
                threads: Threads::default(),
                stop: StopSource::new(),
                origin,
            }
        })
    }

    /// Runs `f` on the controller and hands what it has for Android to the writer.
    pub(crate) fn with<R>(&self, f: impl FnOnce(&mut Controller<LinkBackend>) -> R) -> R {
        let mut controller = self.controller.lock().unwrap_or_else(PoisonError::into_inner);
        let result = f(&mut controller);
        for (kind, packet) in controller.take_output() {
            self.outbox.send(kind, &packet);
        }
        self.timer.set(controller.next_deadline());
        result
    }

    /// [`with`](Self::with) for a link; nothing is done once the controller has closed it.
    pub(crate) fn with_link(&self, link: LinkId, f: impl FnOnce(&mut Controller<LinkBackend>)) {
        self.with(|c| {
            if c.backend().is_current(link) {
                f(c);
            }
        });
    }

    /// The session's threads (its end waits for them).
    pub(crate) fn threads(&self) -> &Threads {
        &self.threads
    }

    /// The connection attempt `link` failed with an HCI status.
    pub(crate) fn connect_failed(&self, link: LinkId, transport: Transport, status: u8) {
        self.with_link(link, |c| {
            c.backend_mut().close_link(link.handle);
            match transport {
                Transport::Le => c.on_le_connect_result(link.handle, ConnectResult::Failed(status)),
                Transport::BrEdr => c.on_classic_connect_result(link.handle, ConnectResult::Failed(status)),
            }
        });
    }

    /// The radio thread: the watchers, and what the controller asks of them.
    fn run_radio(self: &Arc<Self>) {
        let mut radio = self.platform.radio(self.radio_events());
        while let Some(item) = self.radio.pop() {
            match item {
                RadioItem::StartScan(active) => radio.start_scan(active),
                RadioItem::StopScan => radio.stop_scan(),
                RadioItem::StartInquiry => radio.start_inquiry(),
                RadioItem::StopInquiry => radio.stop_inquiry(),
                RadioItem::NoThread(link, transport) => {
                    log("hci: no thread for a new link");
                    let status = match transport {
                        Transport::Le => LE_FAILED,
                        Transport::BrEdr => CLASSIC_FAILED,
                    };
                    self.connect_failed(link, transport, status);
                }
            }
        }
    }

    /// The watchers' callbacks; they hold the session weakly, as one may run a moment longer than
    /// the watcher.
    fn radio_events(self: &Arc<Self>) -> RadioEvents {
        let (scan, inquiry, presence) = (Arc::downgrade(self), Arc::downgrade(self), Arc::downgrade(self));
        RadioEvents {
            advertisement: Arc::new(move |report| {
                if let Some(shared) = scan.upgrade() {
                    shared.with(|c| c.on_advertisement(&report));
                }
            }),
            device: Arc::new(move |device| {
                if let Some(shared) = inquiry.upgrade() {
                    shared.with(|c| c.on_inquiry_device(&device));
                }
            }),
            audio: Arc::new(move |connected| {
                if let Some(shared) = presence.upgrade() {
                    shared.with(|c| {
                        c.on_presence_changed(&connected);
                        c.backend_mut().audio = connected;
                    });
                }
            }),
        }
    }

    /// Starts the radio and timer threads; false when Windows gives none.
    fn start(self: &Arc<Self>) -> bool {
        let (radio, timer) = (Arc::clone(self), Arc::clone(self));
        self.threads.spawn("radio", move || radio.run_radio())
            && self.threads.spawn("timer", move || {
                while timer.timer.wait(timer.origin) {
                    timer.with(Controller::on_timer);
                }
            })
    }

    /// Android is gone: the links are released, the watchers stop. Returns once no thread of the
    /// session is left. (Called on the thread that fed the controller Android's packets, so no new
    /// link is made meanwhile.)
    fn close(&self) {
        self.outbox.close();
        self.stop.request_stop();
        self.with(|c| c.backend_mut().links.clear());
        self.radio.close();
        self.timer.close();
        self.threads.wait();
    }

    /// One HCI packet from Android.
    fn on_packet(&self, kind: PacketType, packet: &[u8]) {
        match kind {
            PacketType::Command => {
                // Android's stack gives a command 2 s (some 10 s) before it aborts: a slow one is
                // worth a line, with the opcode, when looking for the next timeout.
                let started = Instant::now();
                self.with(|c| c.on_command(packet));
                let took = started.elapsed().as_millis();
                if took >= 200 && packet.len() >= 2 {
                    let opcode = u16::from_le_bytes([packet[0], packet[1]]);
                    log(&format!("hci: command 0x{opcode:04X} took {took} ms"));
                }
            }
            PacketType::Acl => self.with(|c| c.on_acl(packet)),
            _ => log(&format!(
                "hci: packet type {} ignored ({} bytes)",
                kind as u8,
                packet.len()
            )),
        }
    }
}

/// Serves one connection of the Android HAL: H4 in, H4 out, until either side closes. Blocking;
/// `abort` (from any thread) ends the calls blocked on `stream`.
pub(crate) fn run(stream: &dyn Duplex, abort: Abort, address: u64, platform: Arc<dyn Platform>) {
    let shared = Shared::new(platform, address, abort);
    std::thread::scope(|scope| {
        scope.spawn(|| shared.outbox.run(stream));
        if shared.start() {
            let mut reader = H4Reader::new();
            let mut buffer = vec![0u8; 64 * 1024];
            while let Ok(n @ 1..) = stream.recv(&mut buffer) {
                let fed = reader.feed(&buffer[..n], |kind, packet| shared.on_packet(kind, packet));
                if fed.is_err() {
                    log("hci: broken H4 framing, dropping the connection");
                    break;
                }
            }
        } else {
            log("hci: no thread for the session");
        }
        shared.close();
    });
}
