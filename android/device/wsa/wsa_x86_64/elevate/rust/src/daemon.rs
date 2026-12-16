// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `wsa-elevated`: decides nothing itself. It asks the elevation bridge on Windows (vsock port
//! `WSEV`), which shows Windows Hello with the app and the command, and starts the command as root
//! only on a verified answer. Without the bridge (root for Android apps turned off on Windows)
//! every request is refused. All waits are on file descriptors, without timeouts.
//!
//! Where a request can be refused, and what happens then (the only way to a grant is the last line
//! of [`Daemon::serve`]):
//!
//! | Check | Failing it |
//! |---|---|
//! | the peer of a vsock port is `VMADDR_CID_HOST` | closed, logged |
//! | `SO_PEERCRED` names the client, `pidfd_open` holds it | closed without an answer |
//! | the request is whole and within its limits | `Invalid` |
//! | the client is still there before Windows is asked | closed |
//! | a bridge is connected, the request could be sent | `Unavailable` |
//! | the answer is for this request (its ID) | not an answer: the wait goes on |
//! | the answer is "granted" | `Denied`, `NoHello`, `Busy`, `Unavailable` |
//! | the client did not go away meanwhile | `Denied`, whatever the answer |

use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use log::{error, info, warn};
use wsa_guest::errno;
use wsa_guest::poll::{entry, poll, POLLIN, POLLRDHUP};
use wsa_guest::socket::Socket;
use wsa_guest::vsock;
use wsa_proto::elevation::{self as proto, local, local::Reply, FrameHeader};
use wsa_proto::{apk, identity, lock, registration};

use crate::bridge::{self, FromHost, Manager, Verdict};
use crate::property;
use crate::request::{self, ClientRequest};
use crate::sys::{self, Event, Program};

/// The signals a client may send to its command.
const ALLOWED_SIGNALS: [i32; 10] = [
    libc::SIGHUP,
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGTERM,
    libc::SIGKILL,
    libc::SIGCONT,
    libc::SIGTSTP,
    libc::SIGWINCH,
    libc::SIGUSR1,
    libc::SIGUSR2,
];

/// A root manager's mode: `wsa-magisk` or `wsa-kernelsu` checks the switch before zygote at the
/// next start of Android.
#[derive(Clone, Debug)]
pub struct Mode {
    /// How the log names it.
    pub name: &'static str,
    /// The manager's APK.
    pub apk: PathBuf,
    /// The switch: on while the file exists.
    pub flag: PathBuf,
}

/// The paths the daemon works with.
#[derive(Clone, Debug)]
pub struct Config {
    /// `wsa-elevate-exec`.
    pub launcher: PathBuf,
    /// The `su` link, on everyone's `PATH` (`wsa-elevated.rc`).
    pub su_link: PathBuf,
    /// What it points to.
    pub zero: PathBuf,
    /// The names of the app uids.
    pub packages_list: PathBuf,
    /// Magisk mode (folder made by `magisk/wsa-magisk.rc`).
    pub magisk: Mode,
    /// KernelSU-Next mode (folder made by `kernelsu/wsa-kernelsu.rc`).
    pub kernel_su: Mode,
    /// KernelSU-Next's kernel module: an image without it has no such mode.
    pub kernel_su_module: PathBuf,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            launcher: local::LAUNCHER.into(),
            su_link: "/dev/wsa/bin/su".into(),
            zero: "/system_ext/bin/0".into(),
            packages_list: "/data/system/packages.list".into(),
            magisk: Mode {
                name: "Magisk",
                apk: "/data/adb/wsa-magisk/magisk.apk".into(),
                flag: "/data/adb/wsa-magisk/enabled".into(),
            },
            kernel_su: Mode {
                name: "KernelSU-Next",
                apk: "/data/adb/wsa-kernelsu/manager.apk".into(),
                flag: "/data/adb/wsa-kernelsu/enabled".into(),
            },
            kernel_su_module: "/system_ext/etc/kernelsu/kernelsu.ko".into(),
        }
    }
}

/// Takes the next connection of a listener and tells the peer's CID ([`vsock::accept`]).
pub type Accept = fn(&Socket) -> io::Result<(Socket, Option<u32>)>;

/// A guarded value, also after another thread ended while it held the lock: the state behind
/// every lock here is valid at any point.
fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A socket as a blocking stream of bytes.
struct Stream<'a>(&'a Socket);

impl Read for Stream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.recv(buf, false)
    }
}

// ---- What the bridge turns on and off ----

/// "su for root apps": the link exists exactly while a bridge that wants it is connected.
fn set_su_link(config: &Config, present: bool) {
    if present {
        match std::os::unix::fs::symlink(&config.zero, &config.su_link) {
            Ok(()) => info!("su for root apps: on"),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => error!("Cannot create {}: {}", config.su_link.display(), errno::text(&e)),
        }
    } else if std::fs::remove_file(&config.su_link).is_ok() {
        info!("su for root apps: off");
    }
}

impl Mode {
    fn is_on(&self) -> bool {
        sys::exists(&self.flag)
    }

    /// Turns the mode on (only with the APK it needs) or off. It stays when the bridge goes away:
    /// the host turns it off explicitly.
    fn set(&self, on: bool) {
        let name = self.name;
        if !on {
            if std::fs::remove_file(&self.flag).is_ok() {
                info!("{name} mode: off from the next start of Android");
            }
        } else if !sys::exists(&self.apk) {
            error!("{name} mode: no {} yet", self.apk.display());
        } else {
            match OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&self.flag)
            {
                Ok(_) => info!("{name} mode: on from the next start of Android"),
                Err(e) => error!("Cannot create {}: {}", self.flag.display(), errno::text(&e)),
            }
        }
    }
}

/// Applies the bridge's `Config` bits; the state of the modes it named, `None` when it named none.
fn configure(config: &Config, bits: u8) -> Option<u8> {
    set_su_link(config, bits & proto::CONFIG_SU != 0);
    let mut state = 0;
    if bits & proto::CONFIG_KNOWS_MAGISK != 0 {
        config.magisk.set(bits & proto::CONFIG_MAGISK != 0);
        state |= proto::CONFIG_KNOWS_MAGISK;
        if config.magisk.is_on() {
            state |= proto::CONFIG_MAGISK;
        }
    }
    if bits & proto::CONFIG_KNOWS_KERNEL_SU != 0 && sys::exists(&config.kernel_su_module) {
        // One of the two at a time, whatever the host asks for.
        config
            .kernel_su
            .set(bits & proto::CONFIG_KERNEL_SU != 0 && !config.magisk.is_on());
        state |= proto::CONFIG_KNOWS_KERNEL_SU;
        if config.kernel_su.is_on() {
            state |= proto::CONFIG_KERNEL_SU;
        }
    }
    (bits & (proto::CONFIG_KNOWS_MAGISK | proto::CONFIG_KNOWS_KERNEL_SU) != 0).then_some(state)
}

/// An APK WSA-Rust downloaded and checked on Windows (the official release of topjohnwu/Magisk or
/// of KernelSU-Next, its SHA-256 as GitHub lists it): stored whole or not at all.
fn receive_apk(stream: &mut impl Read, path: &Path) -> bool {
    let mut length = [0u8; 4];
    if stream.read_exact(&mut length).is_err() {
        return false;
    }
    let Ok(length) = proto::decode_apk_length(&length) else {
        return false;
    };
    let mut part = path.as_os_str().to_owned();
    part.push(".new");
    let part = PathBuf::from(part);
    let mut file = match OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&part)
    {
        Ok(file) => Some(file),
        Err(e) => {
            error!("Cannot create {}: {}", part.display(), errno::text(&e));
            None
        }
    };
    let mut buffer = vec![0u8; 1 << 16];
    let mut left = length as usize;
    while left > 0 {
        // The bytes are read in any case, so that the next frame starts in place.
        let size = left.min(buffer.len());
        let chunk = &mut buffer[..size];
        if stream.read_exact(chunk).is_err() {
            let _ = std::fs::remove_file(&part);
            return false;
        }
        file = file.filter(|file| (&mut &*file).write_all(chunk).is_ok());
        left -= size;
    }
    let stored = file.is_some_and(|file| file.sync_all().is_ok()) && std::fs::rename(&part, path).is_ok();
    if stored {
        info!("{} stored", path.display());
    } else {
        error!("Cannot store {}", path.display());
        let _ = std::fs::remove_file(&part);
    }
    stored
}

// ---- The bridge ----

#[derive(Default)]
struct HostState {
    connection: Option<Arc<Socket>>,
    last_id: u32,
    /// The one request the bridge is deciding.
    pending: Option<u32>,
    answer: Option<Verdict>,
}

/// The connection from the elevation bridge, and the one request it is deciding.
struct HostLink {
    state: Mutex<HostState>,
    /// One dialog at a time.
    asking: Mutex<()>,
    answered: Event,
}

impl HostLink {
    /// Asks Windows. While waiting, a client that goes away cancels the dialog.
    fn ask(&self, uid: u32, packages: &[u8], command: &[u8], client: &Socket) -> Verdict {
        let _one = held(&self.asking);
        let id = {
            let mut state = held(&self.state);
            let Some(connection) = state.connection.clone() else {
                return Verdict::NoBridge;
            };
            state.last_id = state.last_id.wrapping_add(1);
            let id = state.last_id;
            state.answer = None;
            self.answered.clear(); // a late answer of an earlier request
            let frame = bridge::request_frame(id, uid, packages, command);
            if frame.is_empty() || connection.send_all(&frame).is_err() {
                return Verdict::NoBridge;
            }
            state.pending = Some(id);
            id
        };
        let mut canceled = false;
        loop {
            let client_fd = if canceled { -1 } else { client.as_raw_fd() };
            let mut fds = [entry(self.answered.as_raw_fd(), POLLIN), entry(client_fd, POLLRDHUP)];
            if poll(&mut fds, -1).is_err() {
                held(&self.state).pending = None;
                return Verdict::NoBridge;
            }
            if fds[0].revents & POLLIN != 0 {
                break;
            }
            if fds[1].revents != 0 {
                // The client gave up: close the dialog, its answer still ends the wait.
                canceled = true;
                if let Some(connection) = &held(&self.state).connection {
                    let _ = connection.send_all(&proto::encode_cancel(id));
                }
            }
        }
        let mut state = held(&self.state);
        state.pending = None;
        let answer = state.answer.take();
        if canceled {
            Verdict::Denied
        } else {
            answer.unwrap_or(Verdict::NoBridge)
        }
    }

    /// Ends the wait for an answer, with one or without (no bridge). Only the first one counts.
    fn answer(&self, state: &mut HostState, verdict: Option<Verdict>) {
        if state.pending.take().is_some() {
            state.answer = verdict;
            self.answered.raise();
        }
    }

    fn drop_connection(&self, config: &Config, state: &mut HostState) {
        state.connection = None;
        set_su_link(config, false);
        self.answer(state, None);
    }

    /// Takes the bridge's connections and messages, for as long as the daemon runs.
    fn serve(&self, config: &Config, listener: &Socket, accept: Accept) {
        loop {
            let connection = held(&self.state).connection.clone();
            let connection_fd = connection.as_ref().map_or(-1, |connection| connection.as_raw_fd());
            let mut fds = [
                entry(listener.as_raw_fd(), POLLIN),
                entry(connection_fd, POLLIN | POLLRDHUP),
            ];
            if poll(&mut fds, -1).is_err() {
                continue;
            }
            if fds[0].revents & POLLIN != 0 {
                // Only Windows answers for Windows Hello: a process in Android that posed as the
                // bridge could grant root to itself.
                if let Some(new) = accept_host(listener, accept, "Elevation bridge") {
                    let mut state = held(&self.state);
                    self.drop_connection(config, &mut state); // a new bridge replaces the previous one
                    state.connection = Some(Arc::new(new));
                    info!("The elevation bridge connected");
                }
                continue;
            }
            let Some(connection) = connection else { continue };
            if fds[1].revents == 0 {
                continue;
            }
            // Data first: a last frame may come with the hangup (read until recv says the end).
            let mut stream = Stream(&connection);
            let readable = fds[1].revents & POLLIN != 0;
            let message = if readable {
                bridge::read_message(&mut stream)
            } else {
                None
            };
            let reply = match message {
                Some(FromHost::Apk(manager)) => {
                    let path = match manager {
                        Manager::Magisk => &config.magisk.apk,
                        Manager::KernelSu => &config.kernel_su.apk,
                    };
                    let status = if receive_apk(&mut stream, path) {
                        proto::APK_STORED
                    } else {
                        proto::APK_FAILED
                    };
                    Some(FrameHeader::new(manager.op(), status, 0).encode())
                }
                Some(FromHost::Config(bits)) => configure(config, bits).map(proto::encode_config),
                _ => None,
            };
            let mut state = held(&self.state);
            match message {
                None => {
                    info!("The elevation bridge disconnected");
                    self.drop_connection(config, &mut state);
                }
                Some(FromHost::Answer { id, verdict }) if state.pending == Some(id) => {
                    self.answer(&mut state, Some(verdict));
                }
                Some(_) => {}
            }
            if reply.is_some_and(|reply| connection.send_all(&reply).is_err()) {
                self.drop_connection(config, &mut state);
            }
        }
    }
}

/// The next connection of a listener, if the Windows host made it: "only Windows" is the whole
/// authentication of these ports, and a process in Android has another CID.
fn accept_host(listener: &Socket, accept: Accept, what: &str) -> Option<Socket> {
    let (socket, cid) = accept(listener).ok()?;
    if cid == Some(vsock::HOST_CID) {
        return Some(socket);
    }
    match cid {
        Some(cid) => warn!("{what} connection from CID {cid} refused"),
        None => warn!("{what} connection without a CID refused"),
    }
    None
}

// ---- The daemon ----

/// The daemon.
pub struct Daemon {
    config: Config,
    host: HostLink,
    /// The always-on link to the host on Windows for Google Play registration (vsock `WSRG`): the
    /// host connects whenever it runs, whether root for apps is on or not.
    registration: Mutex<Option<Socket>>,
}

impl Daemon {
    /// The daemon, without any connection yet.
    pub fn new(config: Config) -> io::Result<Arc<Self>> {
        let host = HostLink {
            state: Mutex::default(),
            asking: Mutex::new(()),
            answered: Event::new()?,
        };
        Ok(Arc::new(Self {
            config,
            host,
            registration: Mutex::new(None),
        }))
    }

    /// Starts the threads of the five vsock ports. There is no `su` until a bridge says otherwise.
    pub fn start(self: &Arc<Self>) {
        set_su_link(&self.config, false);
        self.listen("on", proto::PORT, 1, |daemon, listener| {
            daemon.serve_bridge(listener, vsock::accept)
        });
        self.listen("on registration", registration::PORT, 1, |daemon, listener| {
            daemon.serve_registration(listener, vsock::accept);
        });
        self.listen("on install", apk::PORT, 4, |daemon, listener| loop {
            if let Some(connection) = accept_host(listener, vsock::accept, "Install") {
                info!("Installing apps from Windows");
                let status = daemon.hand_over(&connection, apk::OPTION);
                info!("Installation from Windows ended (status 0x{status:x})");
            }
        });
        self.listen("on identity", identity::PORT, 2, |_, listener| loop {
            if let Some(connection) = accept_host(listener, vsock::accept, "Identity") {
                let _ = spawn("identity", move || keep_identity(&connection));
            }
        });
        // Android's start with a screen lock: one connection per start of WSA. A new one (the host
        // started again) waits until the old one ended.
        self.listen("on lock", lock::PORT, 2, |daemon, listener| loop {
            if let Some(connection) = accept_host(listener, vsock::accept, "Lock") {
                daemon.hand_over(&connection, lock::OPTION);
            }
        });
    }

    fn listen(self: &Arc<Self>, what: &'static str, port: u32, backlog: i32, serve: fn(&Arc<Self>, &Socket)) {
        let daemon = Arc::clone(self);
        let started = spawn("vsock", move || match vsock::listen(port, backlog) {
            Ok(listener) => serve(&daemon, &listener),
            Err(e) => error!("Cannot listen {what} vsock port 0x{port:08x}: {}", errno::text(&e)),
        });
        if !started {
            error!("Cannot listen {what} vsock port 0x{port:08x}: no thread");
        }
    }

    /// Serves the bridge on Windows, for as long as the daemon runs.
    pub fn serve_bridge(&self, listener: &Socket, accept: Accept) {
        self.host.serve(&self.config, listener, accept);
    }

    /// Serves one connection of the host in the launcher, whose descriptors 0 and 1 it becomes;
    /// the launcher's wait status.
    fn hand_over(&self, connection: &Socket, option: &str) -> i32 {
        let args = vec![b"wsa-elevate-exec".to_vec(), option.into()];
        Program::new(self.config.launcher.as_os_str().as_bytes(), args, Vec::new())
            .and_then(|launcher| launcher.spawn(&[(connection.as_fd(), 0), (connection.as_fd(), 1)]))
            .and_then(sys::Child::wait)
            .unwrap_or(0)
    }

    // ---- Google Play registration ----

    fn serve_registration(self: &Arc<Self>, listener: &Socket, accept: Accept) {
        loop {
            let Some(connection) = accept_host(listener, accept, "Registration") else {
                continue;
            };
            *held(&self.registration) = Some(connection);
            info!("The registration helper connected");
            // The registration app offers the ID at start and check-in only. A host that connects
            // later (started or updated while Android runs, or simply after the start) gets it now,
            // or "Register" on Windows would wait for the next start.
            let daemon = Arc::clone(self);
            let _ = spawn("registration", move || {
                if let Some(id) = daemon.read_gsf_id() {
                    daemon.offer(&id);
                }
            });
        }
    }

    /// Hands the device ID to the host; its one-byte answer, or `Unavailable` without a host.
    fn offer(&self, id: &str) -> u8 {
        let mut link = held(&self.registration);
        let Some(connection) = link.as_ref() else {
            return Reply::Unavailable.raw();
        };
        let mut message = [0u8; 5 + registration::MAX_ID_LEN];
        let mut reply = [0u8; 1];
        let answered = registration::encode_offer(id, &mut message)
            .ok()
            .and_then(|length| message.get(..length))
            .is_some_and(|offer| connection.send_all(offer).is_ok() && connection.recv_exact(&mut reply).is_ok());
        if !answered {
            *link = None;
            return Reply::Unavailable.raw();
        }
        reply[0]
    }

    /// The Google Services Framework ID (decimal), or `None` before Play services have checked in.
    /// It lives in Play services' own data (`shared_prefs/Checkin.xml`), which this narrow domain
    /// cannot read: the launcher reads it in the elevated domain and prints nothing but the number.
    fn read_gsf_id(&self) -> Option<String> {
        let (reading, writing) = sys::pipe().ok()?;
        let args = vec![b"wsa-elevate-exec".to_vec(), local::GSF_ID_OPTION.into()];
        let launcher = Program::new(self.config.launcher.as_os_str().as_bytes(), args, Vec::new()).ok()?;
        let child = launcher.spawn(&[(writing.as_fd(), 1)]).ok()?;
        drop(writing);
        let mut id = Vec::new();
        // One byte more than an ID may have: a longer one is refused below.
        let read = std::fs::File::from(reading)
            .take(registration::MAX_ID_LEN as u64 + 1)
            .read_to_end(&mut id);
        let ended = child.wait();
        let good = read.is_ok() && matches!(ended, Ok(0)) && crate::text::is_gsf_id(&id);
        String::from_utf8(id).ok().filter(|_| good)
    }

    /// The packages of a uid, from `packages.list`.
    fn packages(&self, uid: u32) -> Vec<u8> {
        request::packages(uid, &std::fs::read(&self.config.packages_list).unwrap_or_default())
    }

    /// Only the registration app may have the ID or offer it on Windows.
    fn is_registration_app(&self, client: &Socket, uid: u32, what: &str) -> bool {
        if request::is_registration_app(&self.packages(uid)) {
            return true;
        }
        warn!(
            "uid {uid} asked to {what}: refused (only {} may)",
            local::REGISTRATION_PACKAGE
        );
        send_reply(client, Reply::Denied);
        false
    }

    fn serve_gsf_id(&self, client: &Socket, uid: u32) {
        if !self.is_registration_app(client, uid, "read the device ID") {
            return;
        }
        let Some(id) = self.read_gsf_id() else {
            return send_reply(client, Reply::Failed);
        };
        let mut reply = vec![Reply::Granted.raw(), id.len() as u8];
        reply.extend_from_slice(id.as_bytes());
        let _ = client.send_all(&reply);
    }

    fn serve_register_on_windows(&self, client: &Socket, uid: u32) {
        if !self.is_registration_app(client, uid, "offer the registration on Windows") {
            return;
        }
        let reply = self.read_gsf_id().map_or(Reply::Failed.raw(), |id| self.offer(&id));
        let _ = client.send_all(&[reply]);
    }

    // ---- Root for apps ----

    /// Takes the clients of `/dev/socket/wsa_elevate`, each in a thread of its own.
    pub fn serve_clients(self: &Arc<Self>, listener: &Socket) -> ! {
        loop {
            let Ok(client) = listener.accept() else { continue };
            let daemon = Arc::clone(self);
            // Without a thread for it the client is closed, which refuses its request.
            if !spawn("client", move || daemon.serve(&client)) {
                error!("A client was refused: no thread to serve it");
            }
        }
    }

    /// Serves one client, from its request to the end of its command.
    pub fn serve(&self, client: &Socket) {
        // Who asks: from the kernel, never from the request.
        let Ok(peer) = sys::peer(client) else { return };
        let uid = peer.uid;
        let mut magic = [0u8; 4];
        if client.recv_exact(&mut magic).is_err() {
            return;
        }
        let magic = u32::from_le_bytes(magic);
        match magic {
            local::GSF_ID_MAGIC => return self.serve_gsf_id(client, uid),
            local::REGISTER_ON_WINDOWS_MAGIC => return self.serve_register_on_windows(client, uid),
            _ => {}
        }
        // A reference to exactly this client process (its pid cannot be reused while held).
        let Ok(process) = sys::pidfd_open(peer.pid) else { return };
        let Some(request) = request::read_request(&mut Stream(client), magic) else {
            return send_reply(client, Reply::Invalid);
        };
        // The pid was the client's when it connected; its socket still open means it still is.
        let mut alive = [entry(client.as_raw_fd(), POLLRDHUP)];
        if !matches!(poll(&mut alive, 0), Ok(0)) {
            return;
        }

        let packages = self.packages(uid);
        let shown = request::shown(&request.argv);
        let or = |text: &[u8], other: &str| -> String {
            if text.is_empty() {
                other.to_owned()
            } else {
                String::from_utf8_lossy(text).into_owned()
            }
        };
        info!(
            "uid {uid} ({}) asks for root: {}",
            or(&packages, "?"),
            or(&shown, "<interactive shell>")
        );
        let verdict = if request::is_elevated(uid, sys::peer_context(client).as_deref()) {
            Verdict::Granted
        } else {
            self.host.ask(uid, &packages, &shown, client)
        };
        info!("uid {uid}: {}", verdict.shown());
        if verdict != Verdict::Granted {
            return send_reply(client, verdict.reply());
        }
        self.run(client, uid, &request, process);
    }

    /// Runs a granted request. The launcher keeps the client's pidfd as descriptor 3 and nothing
    /// else of the daemon.
    fn run(&self, client: &Socket, uid: u32, request: &ClientRequest, process: OwnedFd) {
        let args = request::launcher_args(request, &sys::executable);
        let child = Program::new(self.config.launcher.as_os_str().as_bytes(), args, request.env.clone())
            .and_then(|launcher| launcher.spawn(&[(process.as_fd(), 3)]));
        drop(process);
        let Ok(child) = child else {
            return send_reply(client, Reply::Failed);
        };
        send_reply(client, Reply::Granted);
        let status = relay(client, child);
        info!("uid {uid}: the elevated command ended (status 0x{status:x})");
    }
}

/// Until the command ends: the client's signals go to its process group; a client that goes away
/// hangs it up, as a closed terminal would. The command's wait status, which the client gets too.
fn relay(client: &Socket, child: sys::Child) -> i32 {
    let mut client_gone = false;
    // Without a descriptor to watch it by, the command is only waited for below.
    if let Ok(ended) = child.pidfd() {
        loop {
            let client_fd = if client_gone { -1 } else { client.as_raw_fd() };
            let mut fds = [entry(ended.as_raw_fd(), POLLIN), entry(client_fd, POLLIN | POLLRDHUP)];
            if poll(&mut fds, -1).is_err() || fds[0].revents != 0 {
                break;
            }
            if fds[1].revents == 0 {
                continue;
            }
            let readable = fds[1].revents & POLLIN != 0;
            match if readable {
                read_signal(&mut Stream(client))
            } else {
                None
            } {
                Some(number) if ALLOWED_SIGNALS.contains(&number) => child.signal(number),
                Some(_) => {}
                None => {
                    client_gone = true;
                    child.signal(libc::SIGHUP);
                }
            }
        }
    }
    let status = child.wait().unwrap_or(0);
    if !client_gone {
        let mut reply = [Reply::Exited.raw(), 0, 0, 0, 0];
        reply[1..].copy_from_slice(&status.to_le_bytes());
        let _ = client.send_all(&reply);
    }
    status
}

/// A signal of the client: [`local::SIGNAL`] and its number. `None`: the client went away, or sent
/// something else.
fn read_signal(stream: &mut impl Read) -> Option<i32> {
    let mut kind = [0u8; 1];
    stream.read_exact(&mut kind).ok()?;
    if kind[0] != local::SIGNAL {
        return None;
    }
    let mut number = [0u8; 4];
    stream.read_exact(&mut number).ok()?;
    Some(i32::from_le_bytes(number))
}

fn send_reply(client: &Socket, reply: Reply) {
    let _ = client.send_all(&[reply.raw()]);
}

/// Starts a thread; false when there is none to have (`thread::spawn` would panic, which ends the
/// daemon and with it the relay of every command that runs).
fn spawn(name: &str, run: impl FnOnce() + Send + 'static) -> bool {
    thread::Builder::new().name(name.to_owned()).spawn(run).is_ok()
}

// ---- The device's serial number ----

/// The device's serial number from the host on Windows (vsock `WSID`), kept in
/// `persist.wsa.serialno`; init sets `ro.serialno` from it (`init.wsa-rust.rc`). `ro.serialno` takes
/// one value per start, so a number that replaces another (Android data copied to another PC or
/// user) shows from the next start on.
fn keep_identity(connection: &Socket) {
    const PROPERTY: &str = "persist.wsa.serialno";
    let mut reply = identity::Reply::Refused;
    if let Some(serial) = read_serial(&mut Stream(connection)) {
        let stored = property::get(PROPERTY).unwrap_or_default();
        if stored == serial {
            reply = identity::Reply::Stored;
        } else if property::set(PROPERTY, &serial).is_ok() {
            reply = identity::Reply::Stored;
            let replaced = " in place of another one (ro.serialno follows at the next start)";
            info!(
                "Serial number from Windows stored{}",
                if stored.is_empty() { "" } else { replaced }
            );
        } else {
            error!("Cannot store the serial number in {PROPERTY}");
        }
    } else {
        warn!("Serial number from Windows refused: malformed");
    }
    if connection.send_all(&[reply.raw()]).is_err() {
        return;
    }
    // The host closes the connection when it or WSA ends.
    let mut rest = [0u8; 1];
    while matches!(connection.recv(&mut rest, false), Ok(1..)) {}
}

/// Reads the host's message: the magic, one length byte and 6 to 20 of 0-9 and A-Z.
fn read_serial(stream: &mut impl Read) -> Option<String> {
    let mut message = [0u8; 5 + identity::MAX_LEN];
    let (head, serial) = message.split_at_mut(5);
    stream.read_exact(&mut head[..4]).ok()?;
    if head[..4] != identity::MAGIC.to_le_bytes() {
        return None;
    }
    stream.read_exact(&mut head[4..]).ok()?;
    stream.read_exact(serial.get_mut(..usize::from(head[4]))?).ok()?;
    identity::decode(&message).ok().map(|(serial, _)| serial.to_owned())
}

#[cfg(test)]
mod tests;
