// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `0`: runs a command (or a shell) as root - uid 0 - once Windows Hello on the PC says yes.
//!
//! ```text
//!   0                  an interactive root shell
//!   0 -c "command"     the command through sh
//!   0 program [args]   the program
//! ```
//!
//! Called as `su` (/dev/wsa/bin/su, present only while "su for root apps" is on in WSA-Next) it
//! speaks su's syntax, so root apps and libsu work unchanged.
//!
//! On a terminal the root command gets a terminal of its own (a pty this process relays), so line
//! editing, job control and Ctrl+C behave as usual. Exits with the command's status.
#![forbid(unsafe_code)]

#[cfg(any(target_os = "android", target_os = "linux"))]
fn main() {
    std::process::exit(client::run());
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn main() {}

#[cfg(any(target_os = "android", target_os = "linux"))]
mod client {
    use std::fs::File;
    use std::io::{self, IsTerminal, Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::net::UnixStream;

    use wsa_elevate::command::{self, Action};
    use wsa_elevate::sys;
    use wsa_elevate::tty::{self, Pty, Raw, Signals};
    use wsa_guest::errno;
    use wsa_guest::poll::{entry, poll, POLLIN};
    use wsa_proto::elevation::local::{self, Reply, Request};

    /// The whole program; its exit code.
    pub fn run() -> i32 {
        let args: Vec<Vec<u8>> = std::env::args_os().map(OsStringExt::into_vec).collect();
        let asked = match command::parse(&args) {
            Action::Run(command) => ask(&command),
            Action::Print(text) => {
                let _ = io::stdout().write_all(text.as_bytes());
                return 0;
            }
            Action::Fail(text, code) => {
                let _ = io::stderr().write_all(text.as_bytes());
                return code;
            }
        };
        asked.unwrap_or_else(|why| {
            let _ = writeln!(io::stderr(), "0: {why}");
            1
        })
    }

    /// Asks the daemon for root for `command` and relays it; its exit code, or why it did not run.
    fn ask(command: &[Vec<u8>]) -> Result<i32, String> {
        let mut daemon = UnixStream::connect(local::SOCKET_PATH)
            .map_err(|e| format!("the elevation service is not available ({})", errno::text(&e)))?;

        // A terminal of its own for the root command when this one runs on a terminal.
        let mut request = Request::default();
        let mut pty = None;
        if io::stdin().is_terminal() && io::stdout().is_terminal() {
            let new = tty::open_pty().map_err(|e| format!("no pseudo-terminal: {}", errno::text(&e)))?;
            tty::copy_mode(io::stdin(), &new.slave);
            tty::copy_size(io::stdin(), &new.master);
            let slave = new.slave.as_raw_fd();
            let errors = if io::stderr().is_terminal() {
                slave
            } else {
                io::stderr().as_raw_fd()
            };
            request.fds = [slave, slave, errors];
            request.terminal = 1;
            pty = Some(new);
        }
        let cwd = std::env::current_dir().map_or_else(|_| b"/".to_vec(), |cwd| cwd.into_os_string().into_vec());
        let env = tty::environment();
        let sent = command::request_strings(&cwd, command, &env).is_some_and(|strings| {
            // All three are below MAX_STRINGS: every string has at least its NUL in `strings`.
            request.argc = command.len() as u32;
            request.envc = env.len() as u32;
            request.length = strings.len() as u32;
            daemon
                .write_all(&request.encode())
                .and_then(|()| daemon.write_all(&strings))
                .is_ok()
        });
        if !sent {
            return Err("the request is too large or the service went away".to_owned());
        }

        // Waits for Windows Hello. Signals stay deliverable meanwhile: Ctrl+C here cancels it.
        let mut reply = [Reply::Failed.raw()];
        if daemon.read_exact(&mut reply).is_err() {
            return Err(command::refusal(Reply::Failed.raw()).to_owned());
        }
        if reply[0] != Reply::Granted.raw() {
            return Err(command::refusal(reply[0]).to_owned());
        }
        Ok(relay(&mut daemon, pty.as_ref()).map_or(1, command::exit_code))
    }

    /// Relays the command until it ends; its wait status. `None`: the service went away.
    fn relay(daemon: &mut UnixStream, pty: Option<&Pty>) -> Option<i32> {
        let signals = Signals::collect().ok();
        let mut input = sys::file(io::stdin()).ok().filter(|_| pty.is_some());
        let mut output = sys::file(io::stdout()).ok().filter(|_| pty.is_some());
        let mut master = pty.and_then(|pty| sys::file(&pty.master).ok());
        // The root command has taken the pty's other end: this one only relays, in raw mode.
        let raw = pty.and_then(|_| Raw::enter());
        let mut master_open = master.is_some();
        let mut buffer = vec![0u8; 16_384];
        let fd = |file: Option<&File>| file.map_or(-1, |file| file.as_raw_fd());

        let status = loop {
            let mut fds = [
                entry(daemon.as_raw_fd(), POLLIN),
                entry(signals.as_ref().map_or(-1, |signals| signals.as_raw_fd()), POLLIN),
                entry(fd(input.as_ref()), POLLIN),
                entry(fd(master.as_ref().filter(|_| master_open)), POLLIN),
            ];
            if poll(&mut fds, -1).is_err() {
                break None;
            }
            if fds[3].revents != 0 {
                // EIO: nothing holds the terminal any more.
                master_open = copy(master.as_mut(), output.as_mut(), &mut buffer);
            }
            if fds[2].revents != 0 && !copy(input.as_mut(), master.as_mut(), &mut buffer) {
                input = None;
            }
            if fds[1].revents != 0 {
                if let Some(number) = signals.as_ref().and_then(Signals::next) {
                    pass_on(number, daemon, pty);
                }
            }
            if fds[0].revents != 0 {
                break read_end(daemon);
            }
        };
        if let Some(pty) = pty.filter(|_| master_open) {
            // What the command wrote last is still in the pty.
            tty::set_nonblocking(&pty.master);
            while copy(master.as_mut(), output.as_mut(), &mut buffer) {}
        }
        drop(raw);
        status
    }

    /// Copies what is there to read; false at the end of `from`. What `to` does not take is lost,
    /// as the command would lose it on a terminal that went away.
    fn copy(from: Option<&mut File>, to: Option<&mut File>, buffer: &mut [u8]) -> bool {
        let Some(from) = from else { return false };
        loop {
            match from.read(buffer) {
                Ok(0) => return false,
                Ok(n) => {
                    if let Some(to) = to {
                        let _ = to.write_all(&buffer[..n]);
                    }
                    return true;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
    }

    /// A signal this process got. On a terminal, Ctrl+C and friends are bytes for the pty: only
    /// signals from outside go to the command.
    fn pass_on(number: i32, daemon: &mut UnixStream, pty: Option<&Pty>) {
        match pty {
            Some(pty) if number == libc::SIGWINCH => tty::copy_size(io::stdin(), &pty.master),
            Some(_) if number != libc::SIGTERM && number != libc::SIGHUP => {}
            _ => {
                let mut message = [local::SIGNAL, 0, 0, 0, 0];
                message[1..].copy_from_slice(&number.to_le_bytes());
                let _ = daemon.write_all(&message);
            }
        }
    }

    /// The end of the command: `Exited` and its wait status. `None`: the service went away.
    fn read_end(daemon: &mut UnixStream) -> Option<i32> {
        let mut kind = [0u8; 1];
        daemon.read_exact(&mut kind).ok()?;
        if kind[0] != Reply::Exited.raw() {
            return None;
        }
        let mut status = [0u8; 4];
        daemon.read_exact(&mut status).ok()?;
        Some(i32::from_le_bytes(status))
    }
}
