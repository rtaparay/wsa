// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The worker of one classic link and its RFCOMM sockets: the threads, queue and lifetime of
//! `ClassicLink::Impl` (`legacy/src/bluetooth/ClassicLink.cpp`: `Connect`, `Post`/`Run`,
//! `Connection`, `ReadFromDevice`, `WriteToDevice`, `Shutdown`) around `wsa_bt_stack`'s
//! [`ClassicLinkCore`]. The device itself is `platform::ClassicPeer`.
//!
//! Everything of the link runs in order on its worker. Each RFCOMM data link connection has two
//! threads: the reader connects the socket and reads it, and takes the next bytes only once
//! Android's credits have let the previous ones go; the writer writes what Android sent.
//!
//! Unlike the C++, which threw away what the device had not been sent yet when Android closed a
//! DLC, the writer gets [`DRAIN`] to finish: an app may well write and close at once.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use wsa_bt_stack::classic::{ClassicDevice, ClassicLinkCore, ClassicOutput, RfcommService, WindowsAnswer};
use wsa_bt_stack::{ConnectResult, SecurityCommand, Transport};
use wsa_core::hooks::log;
use wsa_hyperv::{StopSource, StopToken};

use crate::mailbox::Mailbox;
use crate::platform::{ClassicPeer, DlcSocket, PairingEvent, Question};
use crate::session::{LinkId, Shared, SystemRng};
use crate::threads::Threads;

/// How long the rest of Android's data may take once a DLC is closed.
const DRAIN: Duration = Duration::from_secs(2);

/// Work for the link's thread.
pub(crate) enum ClassicItem {
    /// An L2CAP frame from Android.
    Frame(u16, Vec<u8>),
    /// A security command of Android's.
    Security(SecurityCommand),
    Pairing(PairingEvent),
    /// What a socket reports.
    Dlc(DlcId, DlcEvent),
}

/// One socket: its L2CAP channel, DLCI and a number of its own (DLCIs are used again).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DlcId {
    cid: u16,
    dlci: u8,
    number: u64,
}

pub(crate) enum DlcEvent {
    Connected(bool),
    Data(Vec<u8>),
    Written(usize),
    Closed,
}

#[derive(Default)]
struct DlcState {
    /// Android's data the writer has not taken yet.
    outgoing: VecDeque<Vec<u8>>,
    /// The DLC is closed: the writer ends once `outgoing` is empty.
    closing: bool,
    writer_done: bool,
    /// The reader's last chunk has not all been sent to Android (the worker has not seen it yet,
    /// or it waits for Android's credits).
    waiting: bool,
}

struct Dlc {
    id: DlcId,
    address: u64,
    socket: Arc<dyn DlcSocket>,
    state: Mutex<DlcState>,
    changed: Condvar,
    stop_reading: StopSource,
    stop_writing: StopSource,
}

impl Dlc {
    fn lock(&self) -> MutexGuard<'_, DlcState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, state: MutexGuard<'a, DlcState>) -> MutexGuard<'a, DlcState> {
        self.changed.wait(state).unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the threads; never blocks. What Android has sent already still goes to the device.
    fn close(&self) {
        self.lock().closing = true;
        self.changed.notify_all();
        self.stop_reading.request_stop();
    }

    fn log(&self, line: &str) {
        log(&format!(
            "rfcomm {:012X}: channel {}{line}",
            self.address,
            self.id.dlci >> 1
        ));
    }

    /// The reader thread: device to Android; it also connects the socket and closes it.
    fn read(&self, mailbox: &Mailbox<ClassicItem>) {
        let stop = self.stop_reading.token();
        match self.socket.connect(&stop) {
            Ok(()) => {
                mailbox.push(ClassicItem::Dlc(self.id, DlcEvent::Connected(true)));
                self.read_connected(&stop, mailbox);
                mailbox.push(ClassicItem::Dlc(self.id, DlcEvent::Closed));
            }
            Err(error) => {
                if !stop.is_stopped() {
                    self.log(&format!(" not connected: {error}"));
                }
                mailbox.push(ClassicItem::Dlc(self.id, DlcEvent::Connected(false)));
            }
        }
        // The worker closes the DLC now (or has), at the latest at the end of the link.
        let mut state = self.lock();
        while !state.closing {
            state = self.wait(state);
        }
        let drained = self.changed.wait_timeout_while(state, DRAIN, |s| !s.writer_done);
        drop(drained.unwrap_or_else(PoisonError::into_inner));
        self.stop_writing.request_stop();
        self.socket.close();
    }

    /// Until the device or Android closes; everything read has been sent to Android by then.
    fn read_connected(&self, stop: &StopToken, mailbox: &Mailbox<ClassicItem>) {
        while !stop.is_stopped() {
            let data = match self.socket.read(stop) {
                Ok(data) if !data.is_empty() => data,
                Ok(_) => return,
                Err(error) => {
                    if !stop.is_stopped() {
                        self.log(&format!(": {error}"));
                    }
                    return;
                }
            };
            self.lock().waiting = true;
            mailbox.push(ClassicItem::Dlc(self.id, DlcEvent::Data(data)));
            let mut state = self.lock();
            while state.waiting && !state.closing {
                state = self.wait(state);
            }
        }
    }

    /// The writer thread: Android to the device.
    fn write(&self, mailbox: &Mailbox<ClassicItem>) {
        let stop = self.stop_writing.token();
        while let Some(data) = self.next_outgoing() {
            if let Err(error) = self.socket.write(&data, &stop) {
                if !stop.is_stopped() {
                    self.log(&format!(", writing: {error}"));
                }
                break; // the reader sees the socket fail as well and closes the DLC
            }
            mailbox.push(ClassicItem::Dlc(self.id, DlcEvent::Written(data.len())));
        }
        self.lock().writer_done = true;
        self.changed.notify_all();
    }

    /// Android's next data; `None` once the DLC is closed and all of it is gone.
    fn next_outgoing(&self) -> Option<Vec<u8>> {
        let mut state = self.lock();
        loop {
            let data = state.outgoing.pop_front();
            if data.is_some() || state.closing {
                return data;
            }
            state = self.wait(state);
        }
    }
}

/// [`ClassicDevice`] for the core: the device and the threads of its sockets.
struct Device<'a> {
    address: u64,
    peer: Box<dyn ClassicPeer>,
    question: Option<Box<dyn Question>>,
    dlcs: HashMap<(u16, u8), Arc<Dlc>>,
    /// Sockets whose reader waits until Android has been sent its last chunk.
    blocked: HashMap<(u16, u8), DlcId>,
    next_number: u64,
    mailbox: &'a Arc<Mailbox<ClassicItem>>,
    threads: &'a Threads,
}

impl Device<'_> {
    fn is_current(&self, id: DlcId) -> bool {
        self.dlcs.get(&(id.cid, id.dlci)).is_some_and(|dlc| dlc.id == id)
    }
}

impl ClassicDevice for Device<'_> {
    fn rfcomm_services(&mut self) -> Vec<RfcommService> {
        self.peer.services()
    }

    fn open_rfcomm(&mut self, cid: u16, dlci: u8, service: usize) {
        self.close_rfcomm(cid, dlci);
        let id = DlcId {
            cid,
            dlci,
            number: self.next_number,
        };
        self.next_number += 1;
        let dlc = Arc::new(Dlc {
            id,
            address: self.address,
            socket: self.peer.socket(service),
            state: Mutex::default(),
            changed: Condvar::new(),
            stop_reading: StopSource::new(),
            stop_writing: StopSource::new(),
        });
        self.dlcs.insert((cid, dlci), Arc::clone(&dlc));
        let (writer, writers_mailbox) = (Arc::clone(&dlc), Arc::clone(self.mailbox));
        let (reader, readers_mailbox) = (dlc, Arc::clone(self.mailbox));
        let started = self
            .threads
            .spawn("RFCOMM writer", move || writer.write(&writers_mailbox))
            && self
                .threads
                .spawn("RFCOMM reader", move || reader.read(&readers_mailbox));
        if !started {
            log(&format!(
                "rfcomm {:012X}: no thread for channel {}",
                self.address,
                dlci >> 1
            ));
            self.mailbox.push(ClassicItem::Dlc(id, DlcEvent::Connected(false)));
        }
    }

    fn write_rfcomm(&mut self, cid: u16, dlci: u8, data: Vec<u8>) {
        if let Some(dlc) = self.dlcs.get(&(cid, dlci)) {
            dlc.lock().outgoing.push_back(data);
            dlc.changed.notify_all();
        }
    }

    fn close_rfcomm(&mut self, cid: u16, dlci: u8) {
        if let Some(dlc) = self.dlcs.remove(&(cid, dlci)) {
            dlc.close();
        }
    }

    fn windows_paired(&mut self) -> bool {
        self.peer.paired()
    }

    fn windows_can_pair(&mut self) -> bool {
        self.peer.can_pair()
    }

    fn start_windows_pairing(&mut self) {
        self.peer.start_pairing();
    }

    fn answer_windows_request(&mut self, answer: WindowsAnswer) {
        if let Some(question) = self.question.take() {
            question.answer(answer);
        }
    }

    fn end_windows_pairing(&mut self, cancel: bool) {
        self.peer.end_pairing(cancel);
    }

    fn log(&mut self, line: &str) {
        log(line);
    }
}

fn handle(core: &mut ClassicLinkCore, device: &mut Device<'_>, item: ClassicItem) {
    let rng = &mut SystemRng;
    match item {
        ClassicItem::Frame(cid, payload) => core.on_frame(cid, &payload, device),
        ClassicItem::Security(command) => match command {
            SecurityCommand::Authenticate => core.on_authenticate(),
            SecurityCommand::LinkKeyReply(known) => core.on_link_key(known, device),
            SecurityCommand::IoCapabilityReply(accepted) => core.on_io_capability(accepted, device, rng),
            SecurityCommand::UserConfirmation(accepted) => core.on_user_confirmation(accepted, device, rng),
            SecurityCommand::PinCode(pin) => core.on_pin_code(pin.as_deref(), device, rng),
        },
        ClassicItem::Pairing(PairingEvent::Request { kind, pin, question }) => {
            // Not taken: the pairing is over, the question is dropped (and declined).
            if core.on_windows_request(kind, &pin, device) {
                device.question = Some(question);
            }
        }
        ClassicItem::Pairing(PairingEvent::Done(paired)) => core.on_windows_done(paired, device, rng),
        ClassicItem::Dlc(id, event) if device.is_current(id) => match event {
            DlcEvent::Connected(connected) => core.on_rfcomm_connected(id.cid, id.dlci, connected, device),
            DlcEvent::Data(data) => {
                core.on_rfcomm_data(id.cid, id.dlci, &data, device);
            }
            DlcEvent::Written(length) => core.on_rfcomm_written(id.cid, id.dlci, length, device),
            DlcEvent::Closed => core.on_rfcomm_closed(id.cid, id.dlci, device),
        },
        ClassicItem::Dlc(..) => {} // a socket the core has closed
    }
}

/// Connects to the device, reports the outcome and serves the link until the controller closes it.
pub(crate) fn run(
    shared: &Arc<Shared>,
    link: LinkId,
    address: u64,
    mailbox: &Arc<Mailbox<ClassicItem>>,
    stop: &StopToken,
) {
    let pairing = {
        let mailbox = Arc::clone(mailbox);
        Arc::new(move |event| {
            // Dropped once the link is closing, which declines a question.
            mailbox.push(ClassicItem::Pairing(event));
        })
    };
    let peer = match shared.platform.connect_classic(address, pairing, stop) {
        Ok(peer) => peer,
        Err(status) => return shared.connect_failed(link, Transport::BrEdr, status),
    };
    let mut core = ClassicLinkCore::new(address, link.handle);
    let mut device = Device {
        address,
        peer,
        question: None,
        dlcs: HashMap::new(),
        blocked: HashMap::new(),
        next_number: 0,
        mailbox,
        threads: shared.threads(),
    };
    shared.with_link(link, |c| {
        c.on_classic_connect_result(link.handle, ConnectResult::Connected);
    });
    while let Some(item) = mailbox.pop() {
        // The socket whose data this is: its reader goes on once Android has been sent all of it.
        let read = match &item {
            ClassicItem::Dlc(id, DlcEvent::Data(_)) => Some(*id),
            _ => None,
        };
        handle(&mut core, &mut device, item);
        let output = core.take_output();
        if !output.is_empty() {
            shared.with_link(link, |c| {
                for item in &output {
                    match item {
                        ClassicOutput::L2cap { cid, payload } => {
                            c.send_l2cap(Transport::BrEdr, link.handle, *cid, payload);
                        }
                        ClassicOutput::Event { code, params } => c.send_event(*code, params),
                    }
                }
            });
        }
        release_readers(&core, &mut device, read);
    }
    core.close(&mut device);
    for dlc in device.dlcs.values() {
        dlc.close();
    }
    mailbox.clear(); // a question of Windows' that nobody will answer
}

/// Lets the readers go on whose data has all been sent to Android: `read` is the socket whose
/// chunk the worker has just handled; the others are those that waited for credits.
fn release_readers(core: &ClassicLinkCore, device: &mut Device<'_>, read: Option<DlcId>) {
    if let Some(id) = read {
        device.blocked.insert((id.cid, id.dlci), id);
    }
    let dlcs = &device.dlcs;
    device.blocked.retain(|key, id| {
        let Some(dlc) = dlcs.get(key).filter(|dlc| dlc.id == *id) else {
            return false;
        };
        if core.rfcomm_pending(key.0, key.1) > 0 {
            return true;
        }
        dlc.lock().waiting = false;
        dlc.changed.notify_all();
        false
    });
}
