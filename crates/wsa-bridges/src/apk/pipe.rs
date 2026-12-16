// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The named pipe between the user's app and the background host (`PipeName`, `OwnSession`,
//! `PipeChannel`, `PipeIo`, `PipeWriteAll`, `Relay`, `PipeSecurity`, `HostListening` and
//! `RunRelay` of `legacy/src/apk/Transfer.cpp`).
#![allow(unsafe_code)]

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FlushFileBuffers, PIPE_ACCESS_DUPLEX, ReadFile,
    SECURITY_IDENTIFICATION, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientSessionId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use wsa_hyperv::{StopSource, StopToken};
use wsa_win::wide::{from_wide_z, to_wide_z};

use super::{
    ApkError, ApkHost, BOOT_LIMIT_MS, BUSY_WAIT_MS, CONNECTED, Channel, INSTALL_REQUEST, NO_ANDROID, QUERY_LIMIT_MS,
    QUERY_REQUEST, RUNNING_LIMIT_MS, STARTING,
};
use crate::hooks::log;
use crate::io::{Duplex, write_all};
use crate::sys::{Event, Handle, wait_any};

/// The pipe of a session: `\\.\pipe\WSA-Rust.Apk.<session>` (`PipeName`).
#[must_use]
pub fn pipe_name(session: u32) -> String {
    format!(r"\\.\pipe\{}.Apk.{session}", crate::PRODUCT)
}

/// This process's Terminal Services session (`OwnSession`).
#[must_use]
pub fn own_session() -> u32 {
    let mut session = 0u32;
    // SAFETY: plain out-parameter.
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session) };
    session
}

/// The client's end of the host's pipe (`PipeChannel`), opened synchronously.
#[derive(Debug)]
pub struct PipeChannel {
    pipe: File,
    canceled: AtomicBool,
}

impl Channel for PipeChannel {
    fn write(&self, data: &[u8]) -> bool {
        let mut pipe = &self.pipe;
        for chunk in data.chunks(1 << 20) {
            if self.canceled.load(Ordering::SeqCst) || pipe.write_all(chunk).is_err() {
                return false;
            }
        }
        !self.canceled.load(Ordering::SeqCst)
    }

    fn read(&self, buf: &mut [u8]) -> bool {
        let mut pipe = &self.pipe;
        !self.canceled.load(Ordering::SeqCst) && pipe.read_exact(buf).is_ok() && !self.canceled.load(Ordering::SeqCst)
    }

    fn cancel(&self) {
        self.canceled.store(true, Ordering::SeqCst);
        // SAFETY: the pipe's handle, open while `self` lives.
        unsafe { CancelIoEx(self.pipe.as_raw_handle(), std::ptr::null()) };
    }
}

fn open_pipe(name: &str) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name)
}

/// The host's pipe, `Ok(None)` when no host listens. Busy: an installation (`wait`) waits for the
/// host to take the next client, a query does not ([`ApkError::Busy`]).
pub(crate) fn open_client(name: &str, wait: bool) -> Result<Option<PipeChannel>, ApkError> {
    let channel = |pipe| PipeChannel {
        pipe,
        canceled: AtomicBool::new(false),
    };
    match open_pipe(name) {
        Ok(pipe) => Ok(Some(channel(pipe))),
        Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
            // Another app is being installed: its turn ends when the host takes the next client.
            // Between two clients the host closes its only instance and creates the next; in that
            // moment the pipe does not exist (WaitNamedPipeW fails at once with
            // ERROR_FILE_NOT_FOUND), and another waiting client can take the new instance first
            // (ERROR_PIPE_BUSY again). Both mean "wait on" until BUSY_WAIT_MS has passed (legacy
            // bug L8: `Transfer.cpp` answered "busy" at once; fixed in both on 2026-12-13).
            if !wait {
                return Err(ApkError::Busy);
            }
            let wide = to_wide_z(name);
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(u64::from(BUSY_WAIT_MS));
            loop {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return Err(ApkError::Busy);
                }
                let left_ms = u32::try_from(left.as_millis()).unwrap_or(BUSY_WAIT_MS).max(1);
                // SAFETY: a NUL-terminated pipe name; GetLastError is read right after the failed
                // call, on the same thread.
                let vanished =
                    unsafe { WaitNamedPipeW(wide.as_ptr(), left_ms) == 0 && GetLastError() == ERROR_FILE_NOT_FOUND };
                if vanished {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                match open_pipe(name) {
                    Ok(pipe) => return Ok(Some(channel(pipe))),
                    Err(e)
                        if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                            || e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => {}
                    Err(_) => return Err(ApkError::Busy),
                }
            }
        }
        Err(_) => Ok(None),
    }
}

/// Whether the background host of this session takes installations: its pipe exists
/// (`HostListening`).
#[must_use]
pub fn host_listening() -> bool {
    pipe_exists(&pipe_name(own_session()))
}

fn pipe_exists(name: &str) -> bool {
    let wide = to_wide_z(name);
    // SAFETY: a NUL-terminated pipe name; the last error is read right after.
    unsafe { WaitNamedPipeW(wide.as_ptr(), 1) != 0 || GetLastError() != ERROR_FILE_NOT_FOUND }
}

/// The user's SID as text (`S-1-5-21-...`).
fn user_sid() -> Option<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the current process pseudo handle; `token` becomes owned by `Handle`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = Handle::new(token)?;
    let mut size = 0u32;
    let mut buffer = [0u64; 32];
    // SAFETY: 256 bytes, aligned for TOKEN_USER and room for its SID.
    if unsafe { GetTokenInformation(token.raw(), TokenUser, buffer.as_mut_ptr().cast(), 256, &mut size) } == 0 {
        return None;
    }
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: the buffer holds a TOKEN_USER; the string is freed with LocalFree.
    unsafe {
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return None;
        }
        let mut len = 0;
        while *text.add(len) != 0 {
            len += 1;
        }
        let sid = from_wide_z(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Some(sid)
    }
}

/// The pipe's security (`PipeSecurity`): this user (not elevated too) and SYSTEM, reading and
/// writing but not creating instances; medium integrity. `None` without the user's SID.
#[must_use]
pub fn pipe_security() -> Option<String> {
    user_sid().map(|sid| format!("D:P(A;;GA;;;SY)(A;;0x12019b;;;{sid})S:(ML;;NW;;;ME)"))
}

/// A HANDLE that the relay's threads share (the pipe and its events outlive them).
#[derive(Clone, Copy)]
struct Shared(HANDLE);
// SAFETY: kernel handles may be used from any thread; the owners outlive the scoped threads.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

/// `PipeIo`: one overlapped read or write on the host's end; the bytes moved, `None` when it failed
/// or one of `abort` was set first.
fn pipe_io(pipe: HANDLE, event: &Event, write: bool, data: *mut u8, size: u32, abort: &[HANDLE]) -> Option<u32> {
    let mut io = OVERLAPPED {
        hEvent: event.raw(),
        ..Default::default()
    };
    event.reset();
    // SAFETY: `data` is valid for `size` bytes and `io` lives until the operation completed or was
    // cancelled and waited for below.
    unsafe {
        let started = if write {
            WriteFile(pipe, data, size, std::ptr::null_mut(), &mut io)
        } else {
            ReadFile(pipe, data, size, std::ptr::null_mut(), &mut io)
        };
        if started == 0 && GetLastError() != ERROR_IO_PENDING {
            return None;
        }
        let mut events = vec![event.raw()];
        events.extend_from_slice(abort);
        let mut done = 0u32;
        if wait_any(&events, None) != Some(0) {
            CancelIoEx(pipe, &io);
            GetOverlappedResult(pipe, &io, &mut done, 1);
            return None;
        }
        (GetOverlappedResult(pipe, &io, &mut done, 0) != 0 && done > 0).then_some(done)
    }
}

/// `PipeWriteAll`.
fn pipe_write_all(pipe: HANDLE, event: &Event, data: &[u8], stop_event: HANDLE) -> bool {
    let mut rest = data;
    while !rest.is_empty() {
        let Some(n) = pipe_io(
            pipe,
            event,
            true,
            rest.as_ptr().cast_mut(),
            rest.len() as u32,
            &[stop_event],
        ) else {
            return false;
        };
        rest = &rest[n as usize..];
    }
    true
}

fn flush(pipe: HANDLE) {
    // SAFETY: the connected pipe.
    unsafe { FlushFileBuffers(pipe) };
}

/// `Relay`: one client of the pipe, relayed to Android.
fn relay<H: ApkHost>(pipe: HANDLE, stop_event: HANDLE, stop: &StopToken, host: &H) {
    let (Ok(write_event), Ok(read_event), Ok(finished)) = (
        Event::new(true, false),
        Event::new(true, false),
        Event::new(true, false),
    ) else {
        return;
    };
    let tell = |c: u8| pipe_write_all(pipe, &write_event, &[c], stop_event);

    // What the client wants: an installation, or the installed version (only from an Android that
    // runs now: WSA is not started for a question).
    let mut request = [0u8; 1];
    if pipe_io(pipe, &read_event, false, request.as_mut_ptr(), 1, &[stop_event]).is_none()
        || (request[0] != INSTALL_REQUEST && request[0] != QUERY_REQUEST)
    {
        return;
    }
    let query = request[0] == QUERY_REQUEST;
    let running = host.vm_running();
    if query && !running {
        let _ = tell(NO_ANDROID);
        flush(pipe);
        return;
    }

    // Until Android listens the client sends nothing: a read that completes means it went away.
    let waiting = StopSource::new();
    let _forward = {
        let w = waiting.clone();
        stop.on_stop(move || {
            w.request_stop();
        })
    };
    let mut probe = [0u8; 1];
    let mut io = Box::new(OVERLAPPED {
        hEvent: read_event.raw(),
        ..Default::default()
    });
    read_event.reset();
    // Anything but a pending read (the client is gone, or it sent a byte out of turn) ends it here,
    // before Android is started for no one.
    // SAFETY: `probe` and the boxed OVERLAPPED live until the read is cancelled and waited for.
    let pending = unsafe {
        ReadFile(pipe, probe.as_mut_ptr(), 1, std::ptr::null_mut(), &mut *io) == 0 && GetLastError() == ERROR_IO_PENDING
    };
    if !pending {
        return;
    }
    let limit = if query {
        QUERY_LIMIT_MS
    } else if running {
        RUNNING_LIMIT_MS
    } else {
        BOOT_LIMIT_MS
    };
    let (read_h, finished_h) = (Shared(read_event.raw()), Shared(finished.raw()));
    let socket = std::thread::scope(|s| {
        let watch_waiting = waiting.clone();
        s.spawn(move || {
            let (r, f) = (read_h, finished_h);
            if wait_any(&[r.0, f.0], None) == Some(0) {
                watch_waiting.request_stop();
            }
        });
        let socket = host.connect_android(&waiting.token(), limit, &|| {
            if query {
                return; // Android is not started for a question
            }
            log!("apk: starting Android");
            let _ = tell(STARTING);
            host.start_android();
        });
        finished.set();
        socket
    });
    finished.reset();
    let mut ignored = 0u32;
    // SAFETY: the probe read started above, cancelled and waited for while `io` and `probe` live.
    unsafe {
        CancelIoEx(pipe, &*io);
        GetOverlappedResult(pipe, &*io, &mut ignored, 1);
    }
    let Some(socket) = socket else {
        if !waiting.is_stopped() {
            if !query {
                log!(
                    "apk: Android does not listen on vsock port 0x{:08X}",
                    wsa_proto::apk::PORT
                );
            }
            let _ = tell(NO_ANDROID);
            flush(pipe);
        }
        return;
    };
    let socket = Arc::new(socket);
    let _cancel = {
        let s = Arc::clone(&socket);
        stop.on_stop(move || s.abort())
    };
    if !tell(CONNECTED) {
        return;
    }
    if !query {
        log!("apk: relaying a request to Android");
    }
    let shared_pipe = Shared(pipe);
    let stop_h = Shared(stop_event);
    std::thread::scope(|s| {
        // Client -> Android on its own thread; Android -> client here until Android closes.
        let up_socket = Arc::clone(&socket);
        let read_event = &read_event;
        s.spawn(move || {
            let (p, st, f) = (shared_pipe, stop_h, finished_h);
            let mut buffer = vec![0u8; 1 << 18];
            while let Some(n) = pipe_io(
                p.0,
                read_event,
                false,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                &[st.0, f.0],
            ) {
                if !write_all(&*up_socket, &buffer[..n as usize]) {
                    return;
                }
            }
            up_socket.shutdown_send(); // the client went away: Android stops receiving
        });
        let mut buffer = vec![0u8; 4096];
        loop {
            match socket.recv(&mut buffer) {
                Ok(n) if n > 0 && pipe_write_all(pipe, &write_event, &buffer[..n], stop_event) => {}
                _ => break,
            }
        }
        finished.set();
    });
    flush(pipe);
    if !query {
        log!("apk: request relayed");
    }
}

/// The background host's side (`RunRelay`): serves the pipe of its session until `stop`, one
/// client at a time, only clients of the same session.
pub fn run_relay<H: ApkHost>(stop: &StopToken, host: &H) {
    run_relay_on(&pipe_name(own_session()), stop, host);
}

/// [`run_relay`] on any pipe name (tests use their own).
pub fn run_relay_on<H: ApkHost>(name: &str, stop: &StopToken, host: &H) {
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let sddl = pipe_security().map(|s| to_wide_z(&s));
    // SAFETY: a NUL-terminated SDDL; the descriptor is freed with LocalFree below.
    let made = sddl.as_ref().is_some_and(|s| unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            s.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) != 0
    });
    if !made {
        log!("apk: no pipe security descriptor ({})", crate::sys::last_error());
        return;
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let (Ok(stop_event), Ok(connected)) = (Event::new(true, false).map(Arc::new), Event::new(true, false)) else {
        // SAFETY: the descriptor made above.
        unsafe { LocalFree(descriptor) };
        return;
    };
    let _on_stop = {
        let e = Arc::clone(&stop_event);
        stop.on_stop(move || e.set())
    };
    let session = own_session();
    let wide = to_wide_z(name);
    while !stop.is_stopped() {
        // SAFETY: a NUL-terminated name and live security attributes; the handle is owned below.
        let raw = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                1 << 18,
                1 << 18,
                0,
                &attributes,
            )
        };
        let Some(pipe) = Handle::new(raw) else {
            log!("apk: cannot create {name} ({})", crate::sys::last_error());
            break;
        };
        let mut io = OVERLAPPED {
            hEvent: connected.raw(),
            ..Default::default()
        };
        connected.reset();
        // SAFETY: `io` lives until the connection completed or was cancelled and waited for.
        let mut client = unsafe { ConnectNamedPipe(pipe.raw(), &mut io) } != 0;
        if !client {
            // SAFETY: reads the calling thread's last error.
            let error = unsafe { GetLastError() };
            if error == ERROR_PIPE_CONNECTED {
                client = true;
            } else if error == ERROR_IO_PENDING {
                let mut ignored = 0u32;
                if wait_any(&[stop_event.raw(), connected.raw()], None) != Some(1) {
                    // SAFETY: the pending connect on this pipe, cancelled and waited for.
                    unsafe {
                        CancelIoEx(pipe.raw(), &io);
                        GetOverlappedResult(pipe.raw(), &io, &mut ignored, 1);
                    }
                    break;
                }
                // SAFETY: the completed connect.
                client = unsafe { GetOverlappedResult(pipe.raw(), &io, &mut ignored, 0) } != 0;
            }
        }
        let mut client_session = u32::MAX;
        // SAFETY: the connected pipe; plain out-parameter.
        let known = client && unsafe { GetNamedPipeClientSessionId(pipe.raw(), &mut client_session) } != 0;
        if known && client_session == session {
            relay(pipe.raw(), stop_event.raw(), stop, host);
        }
        // SAFETY: the pipe created above.
        unsafe { DisconnectNamedPipe(pipe.raw()) };
    }
    // SAFETY: the descriptor made above, freed once.
    unsafe { LocalFree(descriptor) };
}

#[cfg(test)]
pub(crate) fn exists(name: &str) -> bool {
    pipe_exists(name)
}

/// An instance of the pipe waits for a client now.
#[cfg(test)]
pub(crate) fn available(name: &str) -> bool {
    let wide = to_wide_z(name);
    // SAFETY: a NUL-terminated pipe name.
    unsafe { WaitNamedPipeW(wide.as_ptr(), 1) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;

    /// One instance of a single-instance pipe (the host's shape), waiting for a client.
    fn instance(name: &str) -> HANDLE {
        let wide = to_wide_z(name);
        // SAFETY: a NUL-terminated name; default security; the handle is closed by the caller.
        let pipe = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                4096,
                4096,
                0,
                std::ptr::null(),
            )
        };
        assert_ne!(pipe, INVALID_HANDLE_VALUE, "CreateNamedPipeW");
        pipe
    }

    /// Legacy bug L8: between two clients the host closes its only instance and creates the next.
    /// A client waiting for its turn must wait through that gap, not answer "busy" at once.
    #[test]
    fn a_waiting_install_waits_through_the_gap_between_instances() {
        let name = format!(r"\\.\pipe\WSA-Rust-Test-{}-gap", std::process::id());
        let first = instance(&name);
        let current = open_pipe(&name).expect("the first client takes the only instance");
        let waiting_name = name.clone();
        let waiting = std::thread::spawn(move || open_client(&waiting_name, true).map(|c| c.is_some()));
        std::thread::sleep(Duration::from_millis(200));
        // The first installation ends: its instance goes, and for a while no pipe exists.
        drop(current);
        // SAFETY: the instance created above, closed once.
        unsafe { CloseHandle(first) };
        std::thread::sleep(Duration::from_millis(300));
        let second = instance(&name);
        let result = waiting.join().expect("the waiting client's thread");
        // SAFETY: the second instance, closed once.
        unsafe { CloseHandle(second) };
        assert!(matches!(result, Ok(true)), "the waiting client got the next instance");
    }

    /// A query never waits for another installation.
    #[test]
    fn a_query_is_busy_at_once() {
        let name = format!(r"\\.\pipe\WSA-Rust-Test-{}-query", std::process::id());
        let only = instance(&name);
        let current = open_pipe(&name).expect("a client takes the only instance");
        assert!(matches!(open_client(&name, false), Err(ApkError::Busy)));
        drop(current);
        // SAFETY: the instance created above, closed once.
        unsafe { CloseHandle(only) };
    }
}
