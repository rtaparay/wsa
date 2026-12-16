// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The control pipe between this user's elevated processes (window, command line) and the
//! background host (`PipeName`, `Peer`, `Transfer`, `Call` and the pipe loop of `Run` in
//! `legacy/src/usb/UsbBridge.cpp`).
//!
//! One request and one reply per connection, then one byte with which the client says that it has
//! read the reply (disconnecting discards what it has not). Both ends check each other: elevated,
//! same user, same session. The client opens with identification only; the host never
//! impersonates it.
#![allow(unsafe_code)]

use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::IntoRawHandle;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetLengthSid, GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY,
    TOKEN_USER, TokenElevation, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use wsa_hyperv::StopToken;
use wsa_usbip::host::{Kind, Reply, Request, State};
use wsa_win::wide::{from_wide_z, to_wide_z};

use crate::overlapped::{Call, Operation};
use crate::sys::{Event, FOREVER, Handle, last_error, wait_any};

/// Administrators only, high integrity.
const SECURITY: &str = "D:P(A;;GA;;;BA)S:(ML;;NW;;;HI)";
/// Limit of each read or write on the pipe.
const IO_LIMIT_MS: u32 = 350;
/// How long a client waits for its turn. The C++ tried once more after at most 100 ms and reported
/// "offline" (or a failed attach) when another client was faster.
const BUSY_WAIT: Duration = Duration::from_millis(2000);

/// UTF-16 units of the path field, with its NUL.
const PATH_UNITS: usize = wsa_usbip::host::MAX_PATH_UNITS + 1;
/// `Request`: operation, kind (32 bits each), VID, PID (16 bits each), path.
const REQUEST_LEN: usize = 12 + PATH_UNITS * 2;
/// `Reply`: state, accepted (32 bits each), path.
const REPLY_LEN: usize = 8 + PATH_UNITS * 2;

/// How a pipe is protected (tests run without elevation and use another one).
#[derive(Clone, Copy)]
pub(crate) struct Access {
    sddl: Option<&'static str>,
    /// Whether the process at the other end may talk to this one: (pipe, the other end is the server).
    peer: fn(HANDLE, bool) -> bool,
}

/// The access rules of the real pipe.
pub(crate) const ELEVATED: Access = Access {
    sddl: Some(SECURITY),
    peer: elevated_peer,
};

fn session_of(process: u32) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: plain out-parameter.
    (unsafe { ProcessIdToSessionId(process, &mut session) } != 0).then_some(session)
}

/// `PipeName`: the pipe of this session; `None` in session 0 (services).
pub(crate) fn pipe_name() -> Option<String> {
    let session = session_of(std::process::id()).filter(|&s| s != 0)?;
    Some(format!(r"\\.\pipe\{}.USB.1.{session}", wsa_core::config::PRODUCT))
}

fn token_of(process: HANDLE) -> Option<Handle> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a process handle with query access; `token` becomes owned by `Handle`.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    Handle::new(token)
}

/// The bytes of the token's user SID (equal SIDs have equal bytes).
fn user_sid(token: &Handle) -> Option<Vec<u8>> {
    // TOKEN_USER (16 bytes) and SECURITY_MAX_SID_SIZE (68 bytes), aligned for TOKEN_USER.
    let mut user = [0u64; 16];
    let mut bytes = 0u32;
    // SAFETY: the buffer is writable for the size given. On success it starts with a TOKEN_USER
    // whose SID is in the same buffer, which does not move while the SID is copied.
    unsafe {
        let size = size_of_val(&user) as u32;
        if GetTokenInformation(token.raw(), TokenUser, user.as_mut_ptr().cast(), size, &mut bytes) == 0 {
            return None;
        }
        let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let length = GetLengthSid(sid) as usize;
        Some(std::slice::from_raw_parts(sid.cast::<u8>().cast_const(), length).to_vec())
    }
}

/// `Peer`: the process at the other end is elevated and belongs to this user and session. Checked
/// before a device path is sent or a request is read.
fn elevated_peer(pipe: HANDLE, server: bool) -> bool {
    let check = || {
        let mut pid = 0u32;
        // SAFETY: a connected pipe and an out-parameter.
        let known = unsafe {
            if server {
                GetNamedPipeServerProcessId(pipe, &mut pid)
            } else {
                GetNamedPipeClientProcessId(pipe, &mut pid)
            }
        };
        if known == 0 || session_of(pid)? != session_of(std::process::id())? {
            return None;
        }
        // SAFETY: query access only; the handle becomes owned by `Handle`.
        let process = Handle::new(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
        let token = token_of(process.raw())?;
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut bytes = 0u32;
        // SAFETY: the buffer is a TOKEN_ELEVATION of the size given.
        let ok = unsafe {
            GetTokenInformation(
                token.raw(),
                TokenElevation,
                (&raw mut elevation).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut bytes,
            )
        };
        if ok == 0 || elevation.TokenIsElevated == 0 {
            return None;
        }
        // SAFETY: the pseudo handle of this process needs no closing.
        let own = token_of(unsafe { GetCurrentProcess() })?;
        Some(user_sid(&token)? == user_sid(&own)?)
    };
    check().unwrap_or(false)
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

/// The path field, NUL-padded; `None` when the path does not fit with its NUL.
fn put_path(out: &mut Vec<u8>, path: &str) -> Option<()> {
    let mut units: Vec<u16> = path.encode_utf16().collect();
    if units.len() >= PATH_UNITS {
        return None;
    }
    units.resize(PATH_UNITS, 0);
    out.extend(units.iter().flat_map(|c| c.to_le_bytes()));
    Some(())
}

/// The path field from `at` to the end; `None` when it does not end in NUL.
fn get_path(bytes: &[u8], at: usize) -> Option<String> {
    let units: Vec<u16> = bytes[at..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    (units.last() == Some(&0)).then(|| from_wide_z(&units))
}

const KINDS: [Kind; 5] = [Kind::Blocked, Kind::Fido, Kind::Serial, Kind::WinUsb, Kind::NeedsDriver];
const STATES: [State; 5] = [
    State::Offline,
    State::Idle,
    State::Connecting,
    State::Connected,
    State::Failed,
];

fn encode_request(request: &Request) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(REQUEST_LEN);
    let (op, kind, vid, pid, path) = match request {
        Request::Query => (0u32, 0, 0, 0, ""),
        Request::Attach { kind, vid, pid, path } if !path.is_empty() => {
            let kind = KINDS.iter().position(|k| k == kind)? as u32;
            (1, kind, *vid, *pid, path.as_str())
        }
        Request::Attach { .. } => return None,
        Request::Detach => (2, 0, 0, 0, ""),
    };
    out.extend(op.to_le_bytes());
    out.extend(kind.to_le_bytes());
    out.extend(vid.to_le_bytes());
    out.extend(pid.to_le_bytes());
    put_path(&mut out, path)?;
    Some(out)
}

/// `None` for an operation or a selection that is not valid.
fn decode_request(bytes: &[u8]) -> Option<Request> {
    if bytes.len() != REQUEST_LEN {
        return None;
    }
    match u32_at(bytes, 0) {
        0 => Some(Request::Query),
        1 => Some(Request::Attach {
            kind: *KINDS.get(u32_at(bytes, 4) as usize)?,
            vid: u16_at(bytes, 8),
            pid: u16_at(bytes, 10),
            path: get_path(bytes, 12)?,
        }),
        2 => Some(Request::Detach),
        _ => None,
    }
}

fn encode_reply(reply: &Reply) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(REPLY_LEN);
    out.extend((STATES.iter().position(|s| *s == reply.state)? as u32).to_le_bytes());
    out.extend(u32::from(reply.accepted).to_le_bytes());
    put_path(&mut out, &reply.path)?;
    Some(out)
}

fn decode_reply(bytes: &[u8]) -> Option<Reply> {
    if bytes.len() != REPLY_LEN {
        return None;
    }
    Some(Reply {
        state: *STATES.get(u32_at(bytes, 0) as usize)?,
        accepted: u32_at(bytes, 4) != 0,
        path: get_path(bytes, 8)?,
    })
}

/// `Transfer`, writing all of `data`.
fn write(pipe: &Handle, data: Vec<u8>) -> bool {
    let size = data.len();
    // SAFETY: the pipe outlives the operation, which ends in this call.
    let Ok(operation) = (unsafe { Operation::start(Call::Write(pipe.raw()), data) }) else {
        return false;
    };
    operation.finish_within(IO_LIMIT_MS).is_some_and(|(_, n)| n == size)
}

/// `Transfer`, reading exactly `size` bytes.
fn read(pipe: &Handle, size: usize) -> Option<Vec<u8>> {
    // SAFETY: the pipe outlives the operation, which ends in this call.
    let operation = unsafe { Operation::start(Call::Read(pipe.raw()), vec![0; size]) }.ok()?;
    let (data, n) = operation.finish_within(IO_LIMIT_MS)?;
    (n == size).then_some(data)
}

/// Opens the host's pipe, waiting up to `busy` while it serves other clients.
fn open(name: &str, busy: Duration) -> Option<Handle> {
    let wide = to_wide_z(name);
    let deadline = Instant::now() + busy;
    loop {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name);
        match file {
            Ok(file) => return Handle::new(file.into_raw_handle()),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                let left = deadline.saturating_duration_since(Instant::now()).as_millis();
                if left == 0 {
                    return None;
                }
                // SAFETY: a NUL-terminated pipe name.
                unsafe { WaitNamedPipeW(wide.as_ptr(), u32::try_from(left).unwrap_or(1)) };
            }
            Err(_) => return None, // no host, or not elevated
        }
    }
}

/// `Call`: one request to the background host; `None` when it does not answer.
pub(crate) fn call(request: &Request) -> Option<Reply> {
    call_on(&pipe_name()?, ELEVATED, BUSY_WAIT, request)
}

fn call_on(name: &str, access: Access, busy: Duration, request: &Request) -> Option<Reply> {
    let request = encode_request(request)?;
    let pipe = open(name, busy)?;
    if !(access.peer)(pipe.raw(), true) || !write(&pipe, request) {
        return None;
    }
    let reply = decode_reply(&read(&pipe, REPLY_LEN)?)?;
    write(&pipe, vec![1]); // the host may now discard this connection
    Some(reply)
}

/// Creates the only instance of the pipe `name`. The error is the Win32 code
/// (`ERROR_ACCESS_DENIED`: another process has it).
fn create(name: &str, sddl: Option<&str>) -> Result<Handle, u32> {
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    if let Some(sddl) = sddl {
        let sddl = to_wide_z(sddl);
        // SAFETY: a NUL-terminated SDDL; the descriptor is freed with LocalFree below.
        let made = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if made == 0 {
            return Err(last_error());
        }
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let wide = to_wide_z(name);
    // SAFETY: a NUL-terminated name and complete attributes (a null descriptor means the default
    // one); the descriptor is not used after it is freed.
    unsafe {
        let pipe = CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            REPLY_LEN as u32,
            REQUEST_LEN as u32,
            0,
            &attributes,
        );
        let error = last_error();
        LocalFree(descriptor.cast());
        Handle::new(pipe).ok_or(error)
    }
}

/// The host's end of the pipe.
pub(crate) struct Server {
    pipe: Handle,
    access: Access,
}

impl Server {
    /// Creates the pipe `name`; the error is the Win32 code.
    pub(crate) fn new(name: &str, access: Access) -> Result<Self, u32> {
        create(name, access.sddl).map(|pipe| Self { pipe, access })
    }

    /// Answers one client at a time with `handle` until `stop`. `handle` gets `None` for a request
    /// that is not valid.
    pub(crate) fn serve(&self, stop: &StopToken, mut handle: impl FnMut(Option<Request>) -> Reply) {
        let Some(quit) = Event::manual().map(Arc::new) else {
            return;
        };
        let _cancel = {
            let quit = Arc::clone(&quit);
            stop.on_stop(move || quit.set())
        };
        while !stop.is_stopped() {
            // SAFETY: the pipe is owned by `self`; the operation ends in this iteration.
            match unsafe { Operation::start(Call::Connect(self.pipe.raw()), Vec::new()) } {
                Ok(connect) => {
                    if wait_any(&[quit.raw(), connect.event()], FOREVER) != Some(1) {
                        return; // dropping the operation cancels it
                    }
                    if connect.finish().is_err() {
                        self.disconnect();
                        continue;
                    }
                }
                Err(ERROR_PIPE_CONNECTED) => {}
                Err(ERROR_NO_DATA) => {
                    self.disconnect(); // came and went
                    continue;
                }
                Err(_) => return,
            }
            if !stop.is_stopped()
                && (self.access.peer)(self.pipe.raw(), false)
                && let Some(request) = read(&self.pipe, REQUEST_LEN)
                && let Some(reply) = encode_reply(&handle(decode_request(&request)))
                && write(&self.pipe, reply)
            {
                read(&self.pipe, 1);
            }
            self.disconnect();
        }
    }

    fn disconnect(&self) {
        // SAFETY: the server end of a pipe.
        unsafe { DisconnectNamedPipe(self.pipe.raw()) };
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! The pipe between two ends in this process, under a private name and without the elevation
    //! that the real one needs.
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use wsa_hyperv::StopSource;

    /// A synchronous byte pipe that stands in for a device (`Check` in ExporterTest.cpp).
    pub(crate) fn plain_pipe(name: &str) -> std::os::windows::io::OwnedHandle {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        let wide = to_wide_z(name);
        // SAFETY: a NUL-terminated name, default security; the handle is checked and owned.
        unsafe {
            let pipe = CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                4096,
                0,
                std::ptr::null(),
            );
            assert!(Handle::new(pipe).map(std::mem::forget).is_some(), "{}", last_error());
            OwnedHandle::from_raw_handle(pipe)
        }
    }

    /// Default security; the other end must be this process.
    pub(crate) const THIS_PROCESS: Access = Access {
        sddl: None,
        peer: |pipe, server| {
            let mut pid = 0;
            // SAFETY: a connected pipe and an out-parameter.
            let ok = unsafe {
                if server {
                    GetNamedPipeServerProcessId(pipe, &mut pid)
                } else {
                    GetNamedPipeClientProcessId(pipe, &mut pid)
                }
            };
            ok != 0 && pid == std::process::id()
        },
    };

    fn name(tag: &str) -> String {
        format!(r"\\.\pipe\WsaUsbTest-{tag}-{}", std::process::id())
    }

    fn attach(path: &str) -> Request {
        Request::Attach {
            kind: Kind::WinUsb,
            vid: 0x1234,
            pid: 0xabcd,
            path: path.into(),
        }
    }

    /// Runs a server on `name` while `clients` run; its replies echo the request's path.
    fn with_server(name: &str, access: Access, clients: impl FnOnce()) {
        let server = Server::new(name, access).unwrap();
        let source = StopSource::new();
        let token = source.token();
        std::thread::scope(|s| {
            s.spawn(|| {
                server.serve(&token, |request| Reply {
                    state: State::Connected,
                    accepted: request.is_some(),
                    path: match request {
                        Some(Request::Attach { path, .. }) => path,
                        _ => String::new(),
                    },
                });
            });
            clients();
            source.request_stop();
        });
    }

    #[test]
    fn wire_format() {
        // The layout of the C++ structures.
        assert_eq!((REQUEST_LEN, REPLY_LEN), (2060, 2056));
        for request in [Request::Query, Request::Detach, attach("\\\\?\\usb#é")] {
            let bytes = encode_request(&request).unwrap();
            assert_eq!(bytes.len(), REQUEST_LEN);
            assert_eq!(decode_request(&bytes), Some(request));
        }
        let mut bytes = encode_request(&attach("ab")).unwrap();
        assert_eq!(
            bytes[..16],
            [1, 0, 0, 0, 3, 0, 0, 0, 0x34, 0x12, 0xcd, 0xab, b'a', 0, b'b', 0]
        );
        bytes[4] = 5;
        assert_eq!(decode_request(&bytes), None, "unknown kind");
        bytes[4] = 1;
        bytes[REQUEST_LEN - 2] = 1;
        assert_eq!(decode_request(&bytes), None, "unterminated path");
        bytes[0] = 3;
        assert_eq!(decode_request(&bytes), None, "unknown operation");
        assert_eq!(decode_request(&bytes[1..]), None);
        assert!(encode_request(&attach(&"x".repeat(1023))).is_some());
        assert!(encode_request(&attach(&"x".repeat(1024))).is_none());
        assert!(encode_request(&attach("")).is_none());

        let reply = Reply {
            state: State::Failed,
            accepted: true,
            path: "p".into(),
        };
        let mut bytes = encode_reply(&reply).unwrap();
        assert_eq!(decode_reply(&bytes), Some(reply));
        for state in [5, 0xff] {
            bytes[0] = state;
            assert_eq!(decode_reply(&bytes), None);
        }
    }

    #[test]
    fn name_belongs_to_this_product() {
        let name = pipe_name().expect("tests run in a desktop session");
        assert!(name.starts_with(r"\\.\pipe\WSA-Rust.USB.1."), "{name}");
    }

    #[test]
    fn requests_and_replies() {
        let name = name("calls");
        assert_eq!(
            call_on(&name, THIS_PROCESS, BUSY_WAIT, &Request::Query),
            None,
            "no host"
        );
        with_server(&name, THIS_PROCESS, || {
            assert!(Server::new(&name, THIS_PROCESS).is_err(), "one instance");
            for path in ["first", "second"] {
                let reply = call_on(&name, THIS_PROCESS, BUSY_WAIT, &attach(path)).unwrap();
                assert_eq!(
                    (reply.state, reply.accepted, reply.path.as_str()),
                    (State::Connected, true, path)
                );
            }
            // A client that leaves at once, one that says nothing and one that sends rubbish do
            // not stop the host.
            drop(open(&name, BUSY_WAIT).unwrap());
            let silent = open(&name, BUSY_WAIT).unwrap();
            assert!(read(&silent, REPLY_LEN).is_none());
            drop(silent);
            let rubbish = open(&name, BUSY_WAIT).unwrap();
            assert!(write(&rubbish, vec![9; REQUEST_LEN]));
            let reply = decode_reply(&read(&rubbish, REPLY_LEN).unwrap()).unwrap();
            assert!(!reply.accepted);
            drop(rubbish);
            assert!(
                call_on(&name, THIS_PROCESS, BUSY_WAIT, &Request::Query)
                    .unwrap()
                    .accepted
            );
        });
    }

    /// Clients that come together wait for their turn (the C++ gave up when another was faster).
    #[test]
    fn busy_clients_wait() {
        let name = name("busy");
        let answered = AtomicU32::new(0);
        with_server(&name, THIS_PROCESS, || {
            std::thread::scope(|s| {
                for _ in 0..8 {
                    s.spawn(|| {
                        for _ in 0..10 {
                            if call_on(&name, THIS_PROCESS, Duration::from_secs(10), &Request::Query).is_some() {
                                answered.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                    });
                }
            });
        });
        assert_eq!(answered.load(Ordering::SeqCst), 80);
    }

    #[test]
    fn peers_are_checked() {
        const STRANGER: Access = Access {
            sddl: None,
            peer: |_, _| false,
        };
        let name = name("peer");
        with_server(&name, STRANGER, || {
            assert_eq!(
                call_on(&name, THIS_PROCESS, BUSY_WAIT, &Request::Query),
                None,
                "refused by the host"
            );
            assert_eq!(
                call_on(&name, STRANGER, BUSY_WAIT, &Request::Query),
                None,
                "refused by the client"
            );
            // The real check: this user and session on both ends, so only elevation decides.
            let pipe = open(&name, BUSY_WAIT).unwrap();
            assert_eq!(elevated_peer(pipe.raw(), true), wsa_win::system::is_elevated());
        });
        assert!(!elevated_peer(std::ptr::null_mut(), true));
    }

    #[test]
    fn the_real_security_is_valid() {
        let name = name("security");
        let server = Server::new(&name, ELEVATED);
        if wsa_win::system::is_elevated() {
            assert!(server.is_ok());
        }
        // Without elevation Windows may refuse the high integrity label, or create a pipe this
        // process cannot open; never one that it can.
        if server.is_ok() && !wsa_win::system::is_elevated() {
            assert!(open(&name, Duration::ZERO).is_none());
        }
    }
}
