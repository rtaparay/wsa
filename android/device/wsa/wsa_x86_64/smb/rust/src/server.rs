// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The connections of the host on Windows, and the kernel's server behind them.

use std::io;
use std::net::{Ipv6Addr, TcpStream};
use std::os::fd::OwnedFd;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

use log::{error, info, warn};
use wsa_guest::socket::Socket;
use wsa_guest::{control, errno, logger, vsock};
use wsa_proto::smb::{self, ConnectionKind, Reply, PASSWORD_HASH_SIZE, SERVER_SID_SIZE};

use crate::ksmbd;
use crate::media::Media;
use crate::netlink::{self, Message, Request};
use crate::sys::{self, Netlink};

/// What one read takes, of netlink messages and of relayed data.
const BUFFER: usize = 256 * 1024;

/// A guarded value, also after another thread ended while it held the lock: the state behind
/// every lock here is valid at any point.
pub fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts a thread; false, logged, when there is none to have (`thread::spawn` would panic, which
/// ends the daemon and turns the drive off).
fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> bool {
    let started = thread::Builder::new().name(name.to_owned()).spawn(run);
    if let Err(e) = &started {
        error!("No thread for {name}: {}", errno::text(e));
    }
    started.is_ok()
}

/// The drive as the host turned it on.
#[derive(Default)]
struct Drive {
    /// The account's NT hash while a control connection is open.
    password: Option<[u8; PASSWORD_HASH_SIZE]>,
    /// Of the newest control connection.
    generation: u64,
    /// The server SID's sub-authorities. Used by the first start only: the server keeps its SID
    /// until Android restarts.
    sid: [u8; SERVER_SID_SIZE],
}

/// The daemon.
struct Daemon {
    drive: Mutex<Drive>,
    /// Whether the kernel's server started; set by the first attempt.
    started: OnceLock<bool>,
    media: Media,
}

/// Runs the daemon; it returns only when it could not start.
pub fn run() -> ExitCode {
    const MEDIA_SOCKET: &str = "wsa_smbd";
    logger::init("wsa-smbd");
    let daemon = Daemon::new();
    let media = control::control_socket(MEDIA_SOCKET).and_then(|socket| socket.listen(4).map(|()| socket));
    if let Ok(listener) = media {
        let daemon = Arc::clone(&daemon);
        spawn("media clients", move || daemon.media.serve_clients(&listener));
    } else {
        warn!("No {MEDIA_SOCKET} socket from init: MediaStore notifications disabled");
    }
    let watcher = Arc::clone(&daemon);
    spawn("media", move || {
        watcher.media.watch(ksmbd::SHARE_PATH.as_bytes(), &|| watcher.is_on())
    });

    let port = smb::PORT;
    let listener = match vsock::listen(port, 16) {
        Ok(listener) => listener,
        Err(e) => {
            error!("Cannot listen on vsock port 0x{port:08x}: {}", errno::text(&e));
            return ExitCode::FAILURE;
        }
    };
    loop {
        // None: not from the host on Windows, which is refused and logged.
        if let Ok(Some(connection)) = vsock::accept_host(&listener) {
            let daemon = Arc::clone(&daemon);
            spawn("connection", move || daemon.serve(&connection));
        }
    }
}

impl Daemon {
    /// The daemon, its drive off.
    fn new() -> Arc<Self> {
        Arc::new(Self {
            drive: Mutex::default(),
            started: OnceLock::new(),
            media: Media::new(),
        })
    }

    fn is_on(&self) -> bool {
        held(&self.drive).password.is_some()
    }

    /// Serves one connection of the host.
    fn serve(self: &Arc<Self>, connection: &Socket) {
        let mut magic = [0u8; 4];
        if connection.recv_exact(&mut magic).is_err() {
            return;
        }
        match ConnectionKind::decode(&magic) {
            Ok(ConnectionKind::Control) => self.serve_control(connection, || self.start_server()),
            Ok(ConnectionKind::Data) => self.serve_data(connection),
            Err(_) => warn!("Unknown connection 0x{:08x} refused", u32::from_le_bytes(magic)),
        }
    }

    /// The drive is on while this connection is open; a newer one replaces an older one.
    fn serve_control(&self, connection: &Socket, start: impl FnOnce() -> bool) {
        let mut password = [0u8; PASSWORD_HASH_SIZE];
        let mut sid = [0u8; SERVER_SID_SIZE];
        if connection.recv_exact(&mut password).is_err() || connection.recv_exact(&mut sid).is_err() {
            return;
        }
        let generation = {
            let mut drive = held(&self.drive);
            drive.password = Some(password);
            drive.sid = sid;
            drive.generation += 1;
            drive.generation
        };
        self.media.wake();
        let reply = if start() { Reply::Started } else { Reply::NotStarted };
        if reply == Reply::Started {
            info!("Drive in Windows turned on");
        }
        if connection.send_all(&[reply.raw()]).is_ok() {
            // Until the host ends it.
            let mut rest = [0u8; 1];
            while matches!(connection.recv(&mut rest, false), Ok(1..)) {}
        }
        {
            let mut drive = held(&self.drive);
            if drive.generation == generation {
                drive.password = None;
                info!("Drive in Windows turned off");
            }
        }
        self.media.wake();
    }

    /// One SMB connection of Windows, relayed both ways until either side ends. `[::1]`, not
    /// 127.0.0.1: with WSA's mirrored networking, connections from 127.0.0.1 to 127.0.0.1 are routed
    /// to Windows (ip rule "from 127.0.0.1 iif lo lookup 127"), to Windows' own SMB server.
    fn serve_data(&self, connection: &Socket) {
        if !self.is_on() {
            return;
        }
        match TcpStream::connect((Ipv6Addr::LOCALHOST, 445)) {
            Ok(server) => self.relay(connection, &Socket::from(OwnedFd::from(server))),
            Err(e) => error!("Cannot reach the SMB server on [::1]:445: {}", errno::text(&e)),
        }
    }

    fn relay(&self, windows: &Socket, server: &Socket) {
        thread::scope(
            |threads| match thread::Builder::new().spawn_scoped(threads, || pump(server, windows, &|| {})) {
                Ok(_) => pump(windows, server, &|| self.media.note_traffic()),
                Err(e) => error!("No thread for a connection: {}", errno::text(&e)),
            },
        );
    }

    /// Starts the kernel's server once; later calls report how that went.
    fn start_server(self: &Arc<Self>) -> bool {
        *self.started.get_or_init(|| {
            let Some(server) = Server::open() else { return false };
            let settings = ksmbd::startup(&held(&self.drive).sid);
            let Some(sequence) = server.send(ksmbd::STARTING_UP, &settings, netlink::ACK) else {
                return false;
            };
            if let Err(e) = server.wait_ack(sequence) {
                error!("The SMB server refused to start: {}", errno::text(&e));
                return false;
            }
            info!(
                "SMB server started on lo:445 (share {} = {})",
                smb::SHARE,
                ksmbd::SHARE_PATH
            );
            let daemon = Arc::clone(self);
            spawn("ksmbd", move || daemon.answer_server(&server))
        })
    }

    /// Answers the kernel server's questions until the socket fails.
    fn answer_server(&self, server: &Server) {
        let mut buffer = vec![0u8; BUFFER];
        loop {
            let received = match server.socket.recv(&mut buffer) {
                Ok(received) => received,
                Err(e) if e.raw_os_error() == Some(libc::ENOBUFS) => {
                    warn!("Netlink receive buffer overrun: requests of the SMB server were lost");
                    continue;
                }
                Err(e) => return error!("Netlink receive failed: {}", errno::text(&e)),
            };
            for (event, question) in questions(received, server.family) {
                let password = held(&self.drive).password;
                let Some(answer) = ksmbd::answer(event, question, password.as_ref()) else {
                    continue;
                };
                if let Some(account) = &answer.refused {
                    warn!("Sign-in as \"{account}\" refused");
                }
                server.send(answer.event, &answer.data, 0);
            }
        }
    }
}

/// The server's questions in what one read gave: the attribute's type is the event.
fn questions(received: &[u8], family: u16) -> impl Iterator<Item = (u8, &[u8])> {
    Message::all(received)
        .filter(move |message| message.family == family)
        .flat_map(|message| {
            let event = message.command();
            message
                .attributes()
                .filter_map(move |(kind, data)| Some((event.filter(|&e| u16::from(e) == kind)?, data)))
        })
}

/// Copies `from` to `to` until `from` ends, then ends the sending direction of `to`.
fn pump(from: &Socket, to: &Socket, note: &dyn Fn()) {
    let mut buffer = vec![0u8; BUFFER];
    while let Ok(n @ 1..) = from.recv(&mut buffer, false) {
        note();
        if to.send_all(&buffer[..n]).is_err() {
            break;
        }
    }
    to.shutdown_write();
    sys::shutdown_read(from);
}

/// The kernel's SMB server, over generic netlink.
struct Server {
    socket: Netlink,
    family: u16,
    sequence: AtomicU32,
}

impl Server {
    /// Opens the socket and finds the ksmbd family; `None`, logged, on a kernel without the server.
    fn open() -> Option<Self> {
        let socket = match Netlink::open() {
            Ok(socket) => socket,
            Err(e) => {
                error!("No generic netlink socket: {}", errno::text(&e));
                return None;
            }
        };
        let mut server = Self {
            socket,
            family: 0,
            sequence: AtomicU32::new(0),
        };
        let name = [ksmbd::FAMILY.as_bytes(), b"\0"].concat();
        server.send_to(&Request {
            family: netlink::CONTROL,
            command: netlink::GET_FAMILY,
            attribute: netlink::FAMILY_NAME,
            data: &name,
            flags: netlink::ACK,
        })?;
        let mut buffer = vec![0u8; BUFFER];
        loop {
            for message in Message::all(server.socket.recv(&mut buffer).ok()?) {
                if message.family == netlink::CONTROL {
                    let id = message.attributes().find(|(kind, _)| *kind == netlink::FAMILY_ID);
                    if let Some((_, &[low, high, ..])) = id {
                        server.family = u16::from_ne_bytes([low, high]);
                    }
                } else if message.family == netlink::ERROR {
                    if let Some(e) = failure(&message) {
                        let (family, why) = (ksmbd::FAMILY, errno::text(&e));
                        error!("No {family} family in the kernel ({why}): no SMB server");
                        return None;
                    }
                    return (server.family != 0).then_some(server);
                }
            }
        }
    }

    /// One ksmbd message: the attribute's type is the event, as the kernel's handlers expect. Its
    /// sequence number; `None`, logged, when it could not be sent.
    fn send(&self, event: u8, data: &[u8], flags: u16) -> Option<u32> {
        let attribute = u16::from(event);
        self.send_to(&Request {
            family: self.family,
            command: event,
            attribute,
            data,
            flags,
        })
    }

    fn send_to(&self, request: &Request<'_>) -> Option<u32> {
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let message = request.encode(sequence)?;
        match self.socket.send(&message) {
            Ok(()) => Some(sequence),
            Err(e) => {
                error!("Netlink send of event {} failed: {}", request.command, errno::text(&e));
                None
            }
        }
    }

    /// Waits for the kernel's answer to a request sent with [`netlink::ACK`].
    fn wait_ack(&self, sequence: u32) -> io::Result<()> {
        let mut buffer = vec![0u8; BUFFER];
        loop {
            let mut messages = Message::all(self.socket.recv(&mut buffer)?);
            if let Some(answer) = messages.find(|m| m.family == netlink::ERROR && m.sequence == sequence) {
                return failure(&answer).map_or(Ok(()), Err);
            }
        }
    }
}

/// The error in an answer of the kernel; `None` for 0. An answer cut short is an error too.
fn failure(message: &Message<'_>) -> Option<io::Error> {
    match message.error() {
        Some(0) => None,
        Some(number) => Some(io::Error::from_raw_os_error(number.wrapping_neg())),
        None => Some(io::ErrorKind::InvalidData.into()),
    }
}

#[cfg(test)]
mod tests;
