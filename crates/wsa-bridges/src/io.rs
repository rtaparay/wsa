// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the bridges' sessions run on: a [`Duplex`] stream (a Hyper-V socket to Android, or a TCP
//! connection of this PC; tests use TCP loopback in place of the VM), the `RecvAll` / `SendAll` /
//! `Pump` / `WaitForEnd` helpers each C++ bridge had a copy of, and [`Signals`], the auto-reset and
//! manual-reset events a session waits on with `WaitForMultipleObjects`.
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::windows::io::AsRawSocket;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use wsa_hyperv::HvSocket;

/// A connected byte stream that several threads may use at once (one reading, one writing) and
/// that any thread may end.
pub trait Duplex: Send + Sync {
    /// One `recv`: the bytes read, 0 at the end of the stream.
    fn recv(&self, buf: &mut [u8]) -> io::Result<usize>;
    /// One `send`: the bytes sent.
    fn send(&self, buf: &[u8]) -> io::Result<usize>;
    /// `shutdown(SD_SEND)`: the peer reads the end of the stream.
    fn shutdown_send(&self);
    /// `shutdown(SD_BOTH)` and `CancelIoEx`: every blocked call on any thread returns.
    fn abort(&self);
}

impl Duplex for HvSocket {
    fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
    fn send(&self, buf: &[u8]) -> io::Result<usize> {
        (&*self).write(buf)
    }
    fn shutdown_send(&self) {
        let _ = self.shutdown(Shutdown::Write);
    }
    fn abort(&self) {
        self.shutdown_handle().shutdown();
    }
}

impl Duplex for TcpStream {
    fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self).read(buf)
    }
    fn send(&self, buf: &[u8]) -> io::Result<usize> {
        (&*self).write(buf)
    }
    fn shutdown_send(&self) {
        let _ = self.shutdown(Shutdown::Write);
    }
    fn abort(&self) {
        let _ = self.shutdown(Shutdown::Both);
        crate::sys::cancel_socket_io(self.as_raw_socket());
    }
}

impl<D: Duplex + ?Sized> Duplex for Arc<D> {
    fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        (**self).recv(buf)
    }
    fn send(&self, buf: &[u8]) -> io::Result<usize> {
        (**self).send(buf)
    }
    fn shutdown_send(&self) {
        (**self).shutdown_send();
    }
    fn abort(&self) {
        (**self).abort();
    }
}

impl<D: Duplex + ?Sized> Duplex for &D {
    fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        (**self).recv(buf)
    }
    fn send(&self, buf: &[u8]) -> io::Result<usize> {
        (**self).send(buf)
    }
    fn shutdown_send(&self) {
        (**self).shutdown_send();
    }
    fn abort(&self) {
        (**self).abort();
    }
}

/// `RecvAll`: fills `buf`; false when the stream ended or failed first.
pub fn read_exact<D: Duplex + ?Sized>(stream: &D, mut buf: &mut [u8]) -> bool {
    while !buf.is_empty() {
        match stream.recv(buf) {
            Ok(0) | Err(_) => return false,
            Ok(n) => buf = &mut buf[n..],
        }
    }
    true
}

/// `SendAll`: sends all of `buf`; false when a send failed or sent nothing.
pub fn write_all<D: Duplex + ?Sized>(stream: &D, mut buf: &[u8]) -> bool {
    while !buf.is_empty() {
        match stream.send(buf) {
            Ok(0) | Err(_) => return false,
            Ok(n) => buf = &buf[n..],
        }
    }
    true
}

/// `WaitForEnd`: reads and drops bytes until the stream ends (the peer closed, or a stop shut the
/// stream down).
pub fn wait_for_end<D: Duplex + ?Sized>(stream: &D) {
    let mut rest = [0u8; 1];
    while matches!(stream.recv(&mut rest), Ok(n) if n > 0) {}
}

/// `Pump` of `AdbRelay.cpp` and `Share.cpp`: copies `from` to `to` until `from` ends, then ends the
/// sending direction of `to`; a failed send shuts `from` down instead.
pub fn pump<A: Duplex + ?Sized, B: Duplex + ?Sized>(from: &A, to: &B, buffer_size: usize) {
    let mut buffer = vec![0u8; buffer_size];
    loop {
        let n = match from.recv(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if !write_all(to, &buffer[..n]) {
            // `shutdown(from, SD_BOTH)`; cancelling its I/O too ends the other direction's read
            // at once on a Hyper-V socket, whose shutdown alone only tells Android.
            from.abort();
            return;
        }
    }
    to.shutdown_send();
}

/// Both directions of a relay: `b -> a` on a thread of its own, `a -> b` here, until both ended.
pub fn relay<A: Duplex + ?Sized, B: Duplex + ?Sized>(a: &A, b: &B, buffer_size: usize) {
    std::thread::scope(|s| {
        s.spawn(|| pump(b, a, buffer_size));
        pump(a, b, buffer_size);
    });
}

/// Wakes a thread blocked in `accept` on `listener` (a connection to it, closed at once): the
/// `closesocket(listener)` the C++ did from the stop callback. The accepting thread then sees its
/// stop flag and drops the listener.
pub(crate) fn wake_accept(listener: &TcpListener) {
    if let Ok(address) = listener.local_addr() {
        let _ = TcpStream::connect_timeout(&address, Duration::from_secs(2));
    }
}

/// Events a session waits on (`WaitForMultipleObjects` over auto-reset and manual-reset events):
/// up to 32, numbered; [`Signals::wait`] returns the lowest one set, as the C++ waits did, and
/// clears it unless it is manual-reset.
#[derive(Debug)]
pub(crate) struct Signals {
    set: Mutex<u32>,
    manual: u32,
    changed: Condvar,
}

impl Signals {
    /// `manual`: a bit mask of the manual-reset signals; `initial`: those set at the start.
    pub(crate) fn new(manual: u32, initial: u32) -> Self {
        Self {
            set: Mutex::new(initial),
            manual,
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, u32> {
        self.set.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set(&self, signal: u32) {
        *self.lock() |= 1 << signal;
        self.changed.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn is_set(&self, signal: u32) -> bool {
        *self.lock() & (1 << signal) != 0
    }

    /// The lowest signal set among `mask` (waiting for one), cleared unless manual-reset.
    pub(crate) fn wait(&self, mask: u32) -> u32 {
        let mut set = self.lock();
        loop {
            let ready = *set & mask;
            if ready != 0 {
                let signal = ready.trailing_zeros();
                *set &= !(1 << signal) | self.manual;
                return signal;
            }
            set = self.changed.wait(set).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// As [`Signals::wait`], `None` after `timeout`.
    #[cfg(test)]
    pub(crate) fn wait_timeout(&self, mask: u32, timeout: Duration) -> Option<u32> {
        let deadline = std::time::Instant::now() + timeout;
        let mut set = self.lock();
        loop {
            let ready = *set & mask;
            if ready != 0 {
                let signal = ready.trailing_zeros();
                *set &= !(1 << signal) | self.manual;
                return Some(signal);
            }
            let left = deadline.checked_duration_since(std::time::Instant::now())?;
            if left.is_zero() {
                return None;
            }
            set = self
                .changed
                .wait_timeout(set, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::net::{TcpListener, TcpStream};

    /// Two connected TCP loopback streams: (the session's end, the peer's end).
    pub(crate) fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (far, _) = listener.accept().unwrap();
        (near, far)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::pair;
    use super::*;
    use std::thread;
    use std::time::Instant;

    #[test]
    fn exact_reads_and_writes() {
        let (a, b) = pair();
        assert!(write_all(&a, b"hello world"));
        let mut buf = [0u8; 11];
        assert!(read_exact(&b, &mut buf));
        assert_eq!(&buf, b"hello world");
        a.shutdown_send();
        assert!(!read_exact(&b, &mut buf[..1]));
    }

    #[test]
    fn relay_copies_both_ways_and_passes_half_closes() {
        let (client, client_far) = pair();
        let (android, android_far) = pair();
        let worker = thread::spawn(move || relay(&client_far, &android, 1024));
        assert!(write_all(&client, b"ping"));
        let mut buf = [0u8; 4];
        assert!(read_exact(&android_far, &mut buf));
        assert_eq!(&buf, b"ping");
        assert!(write_all(&android_far, b"pong"));
        assert!(read_exact(&client, &mut buf));
        assert_eq!(&buf, b"pong");
        client.shutdown_send();
        assert!(!read_exact(&android_far, &mut buf[..1]), "the half close passes on");
        assert!(write_all(&android_far, b"late"), "the other direction still works");
        assert!(read_exact(&client, &mut buf));
        assert_eq!(&buf, b"late");
        android_far.shutdown_send();
        worker.join().unwrap();
    }

    #[test]
    fn abort_ends_a_blocked_read() {
        let (a, _b) = pair();
        let a = Arc::new(a);
        let reader = {
            let a = Arc::clone(&a);
            thread::spawn(move || wait_for_end(&*a))
        };
        thread::sleep(Duration::from_millis(50));
        a.abort();
        reader.join().unwrap();
    }

    #[test]
    fn wake_accept_unblocks_accept() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let listener = Arc::new(listener);
        let t = {
            let listener = Arc::clone(&listener);
            thread::spawn(move || listener.accept().is_ok())
        };
        thread::sleep(Duration::from_millis(30));
        wake_accept(&listener);
        assert!(t.join().unwrap());
        assert_eq!(listener.local_addr().unwrap(), address);
    }

    #[test]
    fn signals_lowest_first_auto_and_manual() {
        let s = Signals::new(1 << 0, 1 << 2);
        s.set(0);
        s.set(3);
        assert_eq!(s.wait(u32::MAX), 0);
        assert_eq!(s.wait(u32::MAX), 0, "manual stays set");
        assert_eq!(s.wait(!1), 2);
        assert_eq!(s.wait(!1), 3);
        assert_eq!(s.wait_timeout(!1, Duration::from_millis(20)), None);
        let s = Arc::new(Signals::new(0, 0));
        let t = Instant::now();
        let setter = {
            let s = Arc::clone(&s);
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(30));
                s.set(5);
            })
        };
        assert_eq!(s.wait(1 << 5), 5);
        assert!(t.elapsed() >= Duration::from_millis(20));
        assert!(!s.is_set(5));
        setter.join().unwrap();
    }
}
