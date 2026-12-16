// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The HAL without binder.
//!
//! Everything is event driven: one thread waits (poll, no timeout) for the bridge to connect, for
//! an idle connection to end and for state changes; while the Bluetooth stack uses the HAL, a
//! reader thread waits on the connection.
//!
//! Where the C++ ended the process, this does not: a bridge that goes away while the stack sends,
//! or one that sends something that is not H4, is a lost bridge like any other.

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use wsa_guest::errno;
use wsa_guest::poll::{entry, poll, POLLERR, POLLHUP, POLLIN, POLLRDHUP};
use wsa_guest::socket::Socket;
use wsa_proto::bluetooth::PacketType;

use crate::packets::{connected_devices, Reader};

/// Read by the WSA services in system_server (Bluetooth is offered only while it is "1").
const BRIDGE_PROPERTY: &str = "sys.wsa.bluetooth.bridge";
/// The audio devices Windows has connected, read by Android's A2DP service, which counts the ones
/// bonded with Android as connected (#12, packages/modules/Bluetooth 0001).
const CONNECTED_PROPERTY: &str = "sys.wsa.bluetooth.connected";
/// ACL data has a 16-bit length (the buffer of AOSP's H4Protocol).
const READ_SIZE: usize = 64 * 1024;
/// HCI_Reset: ends the bridge's scanning and connections.
const RESET: [u8; 4] = [1, 0x03, 0x0c, 0x00];

/// What `initializationComplete` says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// `SUCCESS`
    Success,
    /// `ALREADY_INITIALIZED`
    AlreadyInitialized,
    /// `UNABLE_TO_OPEN_INTERFACE`
    UnableToOpenInterface,
}

/// Why a call is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// An empty packet (`EX_ILLEGAL_ARGUMENT`).
    Empty,
    /// The HAL is not in use or the bridge is gone (`EX_ILLEGAL_STATE`).
    NotOpen,
    /// The stack is gone already (service specific, `STATUS_FAILED_TRANSACTION`).
    ClientGone,
}

/// The Bluetooth stack (`IBluetoothHciCallbacks`). Held until another one initializes the HAL.
pub trait Callbacks: Send + Sync {
    /// Calls `died` if the stack dies; false when it is dead already.
    fn watch(&self, died: Box<dyn Fn() + Send + Sync>) -> bool;
    /// False when it could not be told.
    fn initialization_complete(&self, status: Status) -> bool;
    /// An event, or ACL, SCO or ISO data.
    fn received(&self, kind: PacketType, packet: &[u8]);
}

/// Sets a system property.
pub type SetProperty = fn(&str, &str);
/// Takes a connection from the listener, `None` for one that is refused.
pub type Accept = fn(&Socket) -> io::Result<Option<Socket>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Ready,
    Initializing,
    OneClient,
    Closing,
}

struct ReaderThread {
    thread: JoinHandle<()>,
    /// Closed to end the thread.
    stop: UnixStream,
}

struct State {
    phase: Phase,
    bridge: Option<Arc<Socket>>,
    /// A new connection that arrived while the stack still used the old one.
    pending: Option<Socket>,
    /// The reader saw the bridge go; the connection is closed when the stack lets go.
    lost: bool,
    reader: Option<ReaderThread>,
    /// Not let go when the HAL closes: that may be happening in its own notification of death.
    client: Option<Arc<dyn Callbacks>>,
}

/// The HAL. Its calls come from one binder thread.
pub struct Hal {
    state: Mutex<State>,
    /// Makes `serve` look at the state again.
    wake: UnixStream,
    woken: UnixStream,
    set_property: SetProperty,
}

impl Hal {
    /// A HAL without a bridge; [`Hal::serve`] waits for one.
    pub fn new(set_property: SetProperty) -> io::Result<Arc<Self>> {
        let (wake, woken) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        woken.set_nonblocking(true)?;
        let state = State {
            phase: Phase::Ready,
            bridge: None,
            pending: None,
            lost: false,
            reader: None,
            client: None,
        };
        let hal = Self {
            state: Mutex::new(state),
            wake,
            woken,
            set_property,
        };
        hal.publish_bridge(false);
        Ok(Arc::new(hal))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish_bridge(&self, present: bool) {
        (self.set_property)(BRIDGE_PROPERTY, if present { "1" } else { "0" });
        if !present {
            (self.set_property)(CONNECTED_PROPERTY, "");
        }
    }

    fn wake(&self) {
        let _ = (&self.wake).write(&[1]); // full: it is awake already
    }

    fn drop_bridge(&self, state: &mut State) {
        if state.bridge.take().is_some() {
            log::info!("The Windows Bluetooth bridge disconnected");
        }
        self.publish_bridge(false);
    }

    /// Accepts bridge connections and watches an idle one; never returns while that works.
    pub fn serve(&self, listener: &Socket, accept: Accept) {
        loop {
            // While the stack uses the connection, its reader watches it; idle, this thread does.
            let idle = {
                let state = self.lock();
                state.bridge.clone().filter(|_| state.phase == Phase::Ready)
            };
            let mut fds = [
                entry(listener.as_raw_fd(), POLLIN),
                entry(self.woken.as_raw_fd(), POLLIN),
                entry(
                    idle.as_ref().map_or(-1, |bridge| bridge.as_raw_fd()),
                    POLLIN | POLLRDHUP,
                ),
            ];
            if let Err(e) = poll(&mut fds, -1) {
                log::error!("poll: {}", errno::text(&e));
                return;
            }
            if fds[1].revents & POLLIN != 0 {
                let _ = (&self.woken).read(&mut [0; 64]);
            }
            if fds[0].revents & POLLIN != 0 {
                if let Ok(Some(bridge)) = accept(listener) {
                    self.connected(bridge);
                }
            }
            if let Some(bridge) = idle.filter(|_| fds[2].revents != 0) {
                self.idle_event(&bridge, fds[2].revents);
            }
        }
    }

    fn connected(&self, bridge: Socket) {
        let mut state = self.lock();
        if state.phase == Phase::Ready {
            state.bridge = Some(Arc::new(bridge)); // a new bridge replaces a stale connection
            state.lost = false;
            log::info!("The Windows Bluetooth bridge connected");
            self.publish_bridge(true);
        } else {
            // The stack still talks to the previous connection: switch when it lets go.
            state.pending = Some(bridge);
        }
    }

    /// Idle: the bridge went away, or sent a leftover (the answer to the reset of `close`).
    fn idle_event(&self, bridge: &Arc<Socket>, events: i16) {
        let mut state = self.lock();
        let current = state.bridge.as_ref().is_some_and(|b| Arc::ptr_eq(b, bridge));
        if !current || state.phase != Phase::Ready {
            return;
        }
        let ended = events & (POLLHUP | POLLRDHUP | POLLERR) != 0;
        if ended || !bridge.recv(&mut [0; 512], false).is_ok_and(|n| n > 0) {
            self.drop_bridge(&mut state);
        }
    }

    /// Gives what the bridge sends to the stack, until `stop` closes or the bridge is lost.
    fn read_bridge(&self, bridge: &Socket, stop: &UnixStream, client: &dyn Callbacks) {
        let mut reader = Reader::default();
        let mut buffer = vec![0; READ_SIZE];
        loop {
            let mut fds = [entry(bridge.as_raw_fd(), POLLIN), entry(stop.as_raw_fd(), POLLIN)];
            if poll(&mut fds, -1).is_err() || fds[1].revents != 0 {
                return;
            }
            match bridge.recv(&mut buffer, false) {
                Ok(0) => break,
                Ok(n) => {
                    if !reader.feed(&buffer[..n], |kind, packet| self.received(client, kind, packet)) {
                        log::error!("The bridge sent something that is not an HCI packet");
                        break;
                    }
                }
                Err(e) => {
                    log::warn!("error reading from the bridge: {}", errno::text(&e));
                    if fds[0].revents & (POLLHUP | POLLERR) != 0 {
                        break;
                    }
                }
            }
        }
        // The stack notices the missing controller through its command timeout; the published
        // absence makes system_server turn Bluetooth off, and close() releases the connection.
        log::error!("The Windows Bluetooth bridge disconnected");
        let mut state = self.lock();
        state.lost = true;
        self.publish_bridge(false);
    }

    fn received(&self, client: &dyn Callbacks, kind: PacketType, packet: &[u8]) {
        if kind == PacketType::Command {
            log::error!("The bridge sent a command packet; dropped");
            return;
        }
        if kind == PacketType::Event {
            if let Some(list) = connected_devices(packet) {
                (self.set_property)(CONNECTED_PROPERTY, &list);
                log::info!("Connected in Windows: {}", if list.is_empty() { "none" } else { &list });
                return;
            }
        }
        client.received(kind, packet);
    }

    /// `IBluetoothHci.initialize`
    pub fn initialize(self: &Arc<Self>, client: Arc<dyn Callbacks>) -> Result<(), Refused> {
        log::info!("initialize");
        let mut state = self.lock();
        if state.phase != Phase::Ready {
            log::error!("initialize: Unexpected State {:?}", state.phase);
            drop(state);
            self.close();
            client.initialization_complete(Status::AlreadyInitialized);
            return Ok(());
        }
        // system_server offers Bluetooth only while a bridge is connected; this is the race of a
        // bridge that left just now.
        let Some(bridge) = state.bridge.clone() else {
            drop(state);
            log::error!("No Windows Bluetooth bridge is connected");
            client.initialization_complete(Status::UnableToOpenInterface);
            return Ok(());
        };
        state.phase = Phase::Initializing;
        drop(state);

        let started = self.start(&client, bridge);
        let mut state = self.lock();
        let before = state.client.take();
        let Some(reader) = started else {
            state.phase = Phase::Ready;
            drop(state);
            self.wake();
            return Err(Refused::ClientGone);
        };
        state.reader = Some(reader);
        state.client = Some(client.clone());
        state.phase = Phase::OneClient;
        drop(state);
        drop(before); // the stack before, with its notification of death
        self.wake(); // the connection is the reader's now
        log::info!("initialization complete");
        if !client.initialization_complete(Status::Success) {
            log::error!("Error sending init callback");
            self.close();
            return Err(Refused::ClientGone);
        }
        Ok(())
    }

    /// Watches the stack and starts the reader for it; `None` when the stack is dead already.
    fn start(self: &Arc<Self>, client: &Arc<dyn Callbacks>, bridge: Arc<Socket>) -> Option<ReaderThread> {
        // Closes the HAL when the Bluetooth stack (the only client) dies, so that its restart can
        // initialize again.
        let hal = Arc::downgrade(self);
        let died = move || {
            log::error!("Bluetooth remote service has died");
            if let Some(hal) = hal.upgrade() {
                hal.close();
            }
        };
        if !client.watch(Box::new(died)) {
            log::error!("The Bluetooth stack died while it initialized the HAL");
            return None;
        }
        let (hal, client) = (self.clone(), client.clone());
        let (stop, stopped) = UnixStream::pair().expect("a socket pair");
        let thread = thread::spawn(move || hal.read_bridge(&bridge, &stopped, &*client));
        Some(ReaderThread { thread, stop })
    }

    /// `IBluetoothHci.close`
    pub fn close(&self) {
        log::info!("close");
        let reader = {
            let mut state = self.lock();
            if state.phase != Phase::OneClient {
                assert_ne!(state.phase, Phase::Initializing, "closed while it is initialized");
                log::info!("Already closed");
                return;
            }
            state.phase = Phase::Closing;
            state.reader.take()
        };
        if let Some(ReaderThread { thread, stop }) = reader {
            drop(stop);
            let _ = thread.join();
        }
        {
            let mut state = self.lock();
            if state.lost {
                self.drop_bridge(&mut state);
                state.lost = false;
            } else if state.bridge.as_ref().is_some_and(|b| b.send_all(&RESET).is_err()) {
                self.drop_bridge(&mut state);
            }
            if let Some(bridge) = state.pending.take() {
                // A bridge connected again while the stack used the old connection: take the new one.
                state.bridge = Some(Arc::new(bridge));
                self.publish_bridge(true);
            }
            state.phase = Phase::Ready;
        }
        (self.set_property)(CONNECTED_PROPERTY, ""); // Bluetooth is off: nothing is connected
        self.wake(); // idle again: serve() watches the connection
    }

    /// `IBluetoothHci.sendHciCommand`, `sendAclData`, `sendScoData` and `sendIsoData`
    pub fn send(&self, kind: PacketType, packet: &[u8]) -> Result<(), Refused> {
        if packet.is_empty() {
            log::error!("Packet is empty, no data was found to be sent");
            return Err(Refused::Empty);
        }
        let mut frame = Vec::with_capacity(1 + packet.len());
        frame.push(kind as u8);
        frame.extend_from_slice(packet);
        // Sent with the lock, as close() sends its reset; the reader drains the connection without it.
        let state = self.lock();
        let Some(bridge) = state.bridge.as_ref().filter(|_| state.phase == Phase::OneClient) else {
            return Err(Refused::NotOpen);
        };
        if let Err(e) = bridge.send_all(&frame) {
            log::error!("error writing to the bridge: {}", errno::text(&e)); // the reader sees it go, too
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
