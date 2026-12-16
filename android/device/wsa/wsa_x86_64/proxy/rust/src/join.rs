// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The two ends of a connection joined (`Join` of `../proxy.cpp`).

use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;

use wsa_guest::poll::{self, POLLERR, POLLHUP, POLLIN, POLLOUT};
use wsa_guest::socket::Socket;

const BUFFER_SIZE: usize = 64 * 1024;

/// One direction of a joined pair: what was read from one end and not yet written to the other.
struct Direction {
    buffer: Vec<u8>,
    start: usize,
    end: usize,
    /// The reading end ended.
    eof: bool,
    /// Ended, everything written, the end passed on.
    done: bool,
}

impl Direction {
    fn new() -> Self {
        Self {
            buffer: vec![0; BUFFER_SIZE],
            start: 0,
            end: 0,
            eof: false,
            done: false,
        }
    }

    /// Read only into an empty buffer.
    fn wants_read(&self) -> bool {
        !self.eof && self.end == 0
    }

    /// Write only what is pending.
    fn wants_write(&self) -> bool {
        self.end > self.start
    }

    /// What can go without waiting, given what `poll` said of both ends.
    fn advance(&mut self, from: &Socket, to: &Socket, readable: bool, writable: bool) -> io::Result<()> {
        if self.wants_read() && readable {
            match from.recv(&mut self.buffer, true) {
                Ok(0) => self.eof = true,
                Ok(n) => (self.start, self.end) = (0, n),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        if self.wants_write() && writable {
            match to.send(&self.buffer[self.start..self.end], true) {
                Ok(n) => {
                    self.start += n;
                    if self.start == self.end {
                        (self.start, self.end) = (0, 0);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        if self.eof && self.end == 0 && !self.done {
            to.shutdown_write();
            self.done = true;
        }
        Ok(())
    }
}

/// Copies both ways until both directions end or one fails. Non-blocking, so that neither direction
/// waits for the other; the end of one direction is passed on as a half close (shutdown for
/// writing).
pub fn join(app: &Socket, host: &Socket) -> io::Result<()> {
    app.set_nonblocking()?;
    host.set_nonblocking()?;
    let (mut up, mut down) = (Direction::new(), Direction::new());
    while !(up.done && down.done) {
        let events = |read: &Direction, write: &Direction| {
            (if read.wants_read() { POLLIN } else { 0 }) | (if write.wants_write() { POLLOUT } else { 0 })
        };
        // An end nothing is wanted from is not watched: its hang-up would wake the poll for good.
        let entry = |s: &Socket, events| poll::entry(if events != 0 { s.as_raw_fd() } else { -1 }, events);
        let mut fds = [entry(app, events(&up, &down)), entry(host, events(&down, &up))];
        poll::poll(&mut fds, -1)?;
        let ready = |i: usize, event| fds[i].revents & (event | POLLHUP | POLLERR) != 0;
        up.advance(app, host, ready(0, POLLIN), ready(1, POLLOUT))?;
        down.advance(host, app, ready(1, POLLIN), ready(0, POLLOUT))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::thread;

    fn joined() -> (UnixStream, UnixStream, thread::JoinHandle<io::Result<()>>) {
        let (app, a) = UnixStream::pair().unwrap();
        let (host, h) = UnixStream::pair().unwrap();
        let thread = thread::spawn(move || join(&Socket::from(a), &Socket::from(h)));
        (app, host, thread)
    }

    #[test]
    fn bytes_go_both_ways_and_ends_are_passed_on() {
        let (mut app, mut host, thread) = joined();
        app.write_all(b"CONNECT").unwrap();
        app.shutdown(Shutdown::Write).unwrap();
        let mut request = String::new();
        host.read_to_string(&mut request).unwrap(); // ends: the half close went through
        assert_eq!(request, "CONNECT");
        host.write_all(b"200 OK").unwrap(); // the other direction still works
        drop(host);
        let mut answer = String::new();
        app.read_to_string(&mut answer).unwrap();
        assert_eq!(answer, "200 OK");
        thread.join().unwrap().unwrap();
    }

    #[test]
    fn neither_direction_waits_for_the_other() {
        const SIZE: usize = 5_000_000;
        let (app, host, thread) = joined();
        let data: Vec<u8> = (0..SIZE).map(|i| (i % 251) as u8).collect();
        // Both ends write everything first and read later: both directions fill up at once.
        let ends = [app, host].map(|mut end| {
            let data = data.clone();
            thread::spawn(move || {
                let mut reader = end.try_clone().unwrap();
                let writer = thread::spawn(move || {
                    end.write_all(&data).unwrap();
                    end.shutdown(Shutdown::Write).unwrap();
                });
                let mut got = Vec::new();
                reader.read_to_end(&mut got).unwrap();
                writer.join().unwrap();
                got
            })
        });
        for end in ends {
            assert!(end.join().unwrap() == data);
        }
        thread.join().unwrap().unwrap();
    }

    #[test]
    fn an_end_that_goes_ends_the_pair() {
        let (app, host, thread) = joined();
        drop(host);
        drop(app);
        let _ = thread.join().unwrap();
    }
}
