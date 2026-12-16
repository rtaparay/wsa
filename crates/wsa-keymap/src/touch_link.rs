// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The keymapper's fingers: Hyper-V socket ("WSKM", [`wsa_proto::touch`]) to wsa-touch in Android,
//! which plays them through a uinput touchscreen. Port of `legacy/src/keymap/TouchLink.{h,cpp}`
//! (and `TouchProtocol.h`, which is `wsa-proto`'s).
//!
//! Fixed against the C++ (and there too), K10: with the connection stuck (a paused VM) the queue
//! dropped its oldest messages, the lifts among them, and a finger could stay down in the game. Now
//! what is queued is replaced with a release of every finger and the app in front.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use wsa_core::hooks::log;
use wsa_hyperv::{HvSocket, StopSource, StopToken};
use wsa_proto::touch::{self, Contact, Frame, HelloAnswer, Op};

/// Android reads as fast as it comes; a queue this long means the connection is stuck.
const MAX_QUEUED: usize = 512;
/// Daemons take [`Op::Target`] since this version.
const TARGET_VERSION: u32 = 2;

#[derive(Debug, Default)]
struct Queue {
    /// Whole messages, oldest first.
    messages: VecDeque<Vec<u8>>,
    connected: bool,
    /// The connection ends (Android went away, or a stop was requested).
    over: bool,
    /// The daemon's protocol.
    version: u32,
    /// The app in front, as its message.
    target: Option<Vec<u8>>,
}

impl Queue {
    fn push(&mut self, message: Vec<u8>) {
        if self.messages.len() >= MAX_QUEUED {
            self.messages.clear();
            self.messages.push_back(touch::encode_release().to_vec());
            self.push_target();
        }
        self.messages.push_back(message);
    }

    fn push_target(&mut self) {
        if self.version >= TARGET_VERSION
            && let Some(target) = &self.target
        {
            self.messages.push_back(target.clone());
        }
    }
}

#[derive(Debug, Default)]
struct State {
    queue: Mutex<Queue>,
    /// A message was queued, or `connected` or `over` changed.
    changed: Condvar,
}

impl State {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, message: Vec<u8>) {
        let mut queue = self.lock();
        if queue.connected {
            queue.push(message);
            self.changed.notify_all();
        }
    }

    fn end(&self) {
        self.lock().over = true;
        self.changed.notify_all();
    }
}

/// Keeps the connection while WSA runs, from its making to its drop (`TouchLink`). [`TouchLink::send`]
/// and [`TouchLink::release_all`] may be called from any thread, also from low-level input hooks,
/// which must not block: they queue the message and return at once; a thread of its own writes it.
/// Nothing is queued while Android's touchscreen is not connected (fingers of a past connection mean
/// nothing to the next one).
#[derive(Debug)]
pub struct TouchLink {
    state: Arc<State>,
    stop: StopSource,
    thread: Option<JoinHandle<()>>,
}

impl TouchLink {
    /// Starts connecting to Android's touchscreen. Administrator (Hyper-V sockets).
    #[must_use]
    pub fn new() -> Self {
        let mut link = Self::detached();
        let (state, stop) = (Arc::clone(&link.state), link.stop.token());
        let serve = move || {
            let session = |socket: &HvSocket, stop: &StopToken| {
                run_session(&state, socket, stop, |s| {
                    let _ = s.shutdown(Shutdown::Both);
                    s.cancel_io(); // a Hyper-V socket's shutdown alone does not end a read
                });
            };
            wsa_hyperv::serve(touch::PORT, "Android touchscreen (keymapper)", session, &stop);
        };
        match std::thread::Builder::new().name("keymapper touch".into()).spawn(serve) {
            Ok(thread) => link.thread = Some(thread),
            Err(e) => log(&format!("keymapper: no thread for Android's touchscreen ({e})")),
        }
        link
    }

    /// One that never connects (tests).
    pub(crate) fn detached() -> Self {
        Self {
            state: Arc::default(),
            stop: StopSource::new(),
            thread: None,
        }
    }

    /// These contacts as one input frame in Android.
    pub fn send(&self, contacts: &[Contact]) {
        // Android takes at most SLOTS contacts a message; a frame with more (a finger lifted and down
        // again in one frame, Mapper::frame) goes in order, in more messages.
        for part in contacts.chunks(usize::from(touch::SLOTS)) {
            let mut message = vec![0u8; Frame::SIZE + part.len() * Contact::SIZE];
            if touch::encode_contacts(part, &mut message).is_ok() {
                self.state.push(message);
            }
        }
    }

    /// Lifts every finger.
    pub fn release_all(&self) {
        self.state.push(touch::encode_release().to_vec());
    }

    /// The Android app in front on Windows (its package): Android ties the touchscreen to the display
    /// that shows it. Kept, and told again to each new connection; sent only when it changes. Anything
    /// that is no Android package (empty, not ASCII, too long) changes nothing.
    pub fn set_target(&self, package: &str) {
        let mut message = vec![0u8; Frame::SIZE + package.len()];
        if package.is_empty() || touch::encode_target(package.as_bytes(), &mut message).is_err() {
            return;
        }
        let mut queue = self.state.lock();
        if queue.target.as_ref() == Some(&message) {
            return;
        }
        queue.target = Some(message.clone());
        if queue.connected && queue.version >= TARGET_VERSION {
            queue.push(message);
            self.state.changed.notify_all();
        }
    }

    /// Android's touchscreen is connected.
    #[must_use]
    pub fn connected(&self) -> bool {
        self.state.lock().connected
    }

    /// Waits up to `limit` for Android's touchscreen (`ConnectedEvent`); whether it is connected.
    #[must_use]
    pub fn wait_connected(&self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        let mut queue = self.state.lock();
        while !queue.connected {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            queue = self
                .state
                .changed
                .wait_timeout(queue, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }

    /// The messages queued since the last call, with the state of a connection of `version` (tests).
    #[cfg(test)]
    pub(crate) fn connect_for_test(&self, version: u32) {
        let mut queue = self.state.lock();
        queue.connected = true;
        queue.version = version;
    }

    #[cfg(test)]
    pub(crate) fn take_queued(&self) -> Vec<Vec<u8>> {
        self.state.lock().messages.drain(..).collect()
    }
}

impl Default for TouchLink {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TouchLink {
    fn drop(&mut self) {
        self.stop.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The hello and the daemon's answer.
fn greet(mut socket: impl Read + Write) -> io::Result<HelloAnswer> {
    let bad = |_| io::Error::from(io::ErrorKind::InvalidData);
    socket.write_all(&touch::encode_hello())?;
    let mut header = [0u8; Frame::SIZE];
    socket.read_exact(&mut header)?;
    // Not Frame::decode: a later daemon may answer with more than MAX_PAYLOAD, which is skipped.
    let length = usize::from(u16::from_le_bytes([header[6], header[7]]));
    if header[..4] != touch::MAGIC.to_le_bytes() || header[4] != Op::Hello as u8 || length < HelloAnswer::SIZE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut payload = vec![0u8; length];
    socket.read_exact(&mut payload)?;
    HelloAnswer::decode(&payload).map_err(bad)
}

/// One connection to wsa-touch (`RunSession`); `end` ends the reads blocked on the socket.
fn run_session<S: Sync>(state: &Arc<State>, socket: &S, stop: &StopToken, end: impl Fn(&S))
where
    for<'a> &'a S: Read + Write,
{
    let Ok(info) = greet(socket) else {
        log("keymapper: Android's touchscreen did not answer");
        return;
    };
    log(&format!(
        "keymapper: Android's touchscreen is ready (protocol {}, {} fingers)",
        info.version, info.slots
    ));
    {
        let mut queue = state.lock();
        queue.messages.clear();
        queue.over = false;
        queue.version = info.version;
        queue.push_target();
        queue.connected = true;
        state.changed.notify_all();
    }
    let stopping = Arc::clone(state);
    let on_stop = stop.on_stop(move || stopping.end());
    std::thread::scope(|scope| {
        // Android sends nothing more: a read that ends tells that it went away. Our own end of the
        // session cancels the read.
        scope.spawn(|| {
            let mut buffer = [0u8; 64];
            let mut reader = socket;
            while reader.read(&mut buffer).is_ok_and(|n| n > 0) {}
            state.end();
        });
        loop {
            let batch = {
                let mut queue = state.lock();
                while queue.messages.is_empty() && !queue.over {
                    queue = state.changed.wait(queue).unwrap_or_else(PoisonError::into_inner);
                }
                if queue.messages.is_empty() {
                    break;
                }
                std::mem::take(&mut queue.messages)
            };
            let mut writer = socket;
            if batch.iter().any(|message| writer.write_all(message).is_err()) {
                break;
            }
        }
        {
            let mut queue = state.lock();
            queue.connected = false;
            queue.messages.clear();
        }
        end(socket);
    });
    drop(on_stop);
    log("keymapper: Android's touchscreen disconnected");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn contact(slot: u8) -> Contact {
        Contact {
            slot,
            flags: touch::DOWN,
            x: 1,
            y: 2,
            reserved: 0,
        }
    }

    fn op(message: &[u8]) -> Op {
        Frame::decode(message).unwrap().op().unwrap()
    }

    #[test]
    fn nothing_is_queued_while_not_connected() {
        let link = TouchLink::detached();
        link.send(&[contact(1)]);
        link.release_all();
        link.set_target("com.example");
        assert!(link.take_queued().is_empty());
        assert!(!link.connected() && !link.wait_connected(Duration::ZERO));
    }

    #[test]
    fn a_frame_of_more_than_ten_contacts_goes_in_order() {
        let link = TouchLink::detached();
        link.connect_for_test(2);
        assert!(link.wait_connected(Duration::ZERO));
        let contacts: Vec<Contact> = (0..11).map(contact).collect();
        link.send(&contacts);
        link.send(&[]);
        let queued = link.take_queued();
        assert_eq!(queued.len(), 2);
        assert_eq!((queued[0].len(), queued[0][5]), (88, 10));
        assert_eq!((queued[1].len(), queued[1][5], queued[1][8]), (16, 1, 10));
    }

    #[test]
    fn the_target_is_sent_when_it_changes() {
        let link = TouchLink::detached();
        link.set_target("com.before");
        link.connect_for_test(2);
        link.set_target("com.before"); // known: told by the connection's start
        link.set_target("com.example");
        link.set_target("");
        link.set_target("com.é");
        link.set_target(&"a".repeat(92));
        let queued = link.take_queued();
        assert_eq!(queued.len(), 1);
        assert_eq!((op(&queued[0]), &queued[0][8..]), (Op::Target, &b"com.example"[..]));
        let old = TouchLink::detached();
        old.connect_for_test(1);
        old.set_target("com.example"); // version 1 does not know it
        assert!(old.take_queued().is_empty());
    }

    #[test]
    fn a_stuck_queue_becomes_a_release() {
        // K10: the C++ dropped the oldest messages, lifts among them.
        let link = TouchLink::detached();
        link.connect_for_test(2);
        link.set_target("com.example");
        for _ in 0..MAX_QUEUED {
            link.send(&[contact(3)]);
        }
        let queued = link.take_queued();
        assert_eq!(queued.len(), 3);
        assert_eq!(
            queued.iter().map(|m| op(m)).collect::<Vec<_>>(),
            [Op::Release, Op::Target, Op::Contacts]
        );
    }

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (host, listener.accept().unwrap().0)
    }

    fn serve(link: &TouchLink, host: &TcpStream, stop: &StopToken) {
        run_session(&link.state, host, stop, |s| {
            let _ = s.shutdown(Shutdown::Both);
        });
    }

    fn answer(daemon: &mut TcpStream, version: u32) {
        let mut hello = [0u8; 12];
        daemon.read_exact(&mut hello).unwrap();
        assert_eq!(hello, touch::encode_hello());
        // Three bytes more than this version knows: skipped.
        let mut message = Frame::new(Op::Hello, 0, 11).encode().to_vec();
        message.extend(
            HelloAnswer {
                version,
                ..HelloAnswer::default()
            }
            .encode(),
        );
        message.extend([1, 2, 3]);
        daemon.write_all(&message).unwrap();
    }

    fn read_message(daemon: &mut TcpStream) -> Vec<u8> {
        let mut message = vec![0u8; Frame::SIZE];
        daemon.read_exact(&mut message).unwrap();
        let length = usize::from(Frame::decode(&message).unwrap().length);
        message.resize(Frame::SIZE + length, 0);
        daemon.read_exact(&mut message[Frame::SIZE..]).unwrap();
        message
    }

    #[test]
    fn a_session_until_the_stop() {
        let link = TouchLink::detached();
        link.set_target("com.example");
        let (host, mut daemon) = pair();
        let source = StopSource::new();
        let token = source.token();
        std::thread::scope(|scope| {
            let session = scope.spawn(|| serve(&link, &host, &token));
            answer(&mut daemon, 2);
            assert!(link.wait_connected(Duration::from_secs(10)));
            assert_eq!(&read_message(&mut daemon)[8..], b"com.example"); // told again to each connection
            link.send(&[contact(4)]);
            assert_eq!(read_message(&mut daemon)[8..], contact(4).encode());
            link.release_all();
            assert_eq!(op(&read_message(&mut daemon)), Op::Release);
            source.request_stop();
            assert_eq!(daemon.read(&mut [0u8; 8]).unwrap_or(0), 0);
            drop(daemon); // ends the host's blocked read (a Hyper-V socket's is cancelled by cancel_io)
            session.join().unwrap();
        });
        assert!(!link.connected());
    }

    #[test]
    fn a_session_ends_when_android_goes_away() {
        let link = TouchLink::detached();
        let (host, mut daemon) = pair();
        std::thread::scope(|scope| {
            let session = scope.spawn(|| serve(&link, &host, &StopToken::never()));
            answer(&mut daemon, 1);
            assert!(link.wait_connected(Duration::from_secs(10)));
            drop(daemon);
            session.join().unwrap();
        });
        assert!(!link.connected());
    }

    #[test]
    fn a_wrong_answer_is_no_session() {
        for bytes in [
            [0u8; 8],
            Frame::new(Op::Hello, 0, 4).encode(),
            Frame::new(Op::Target, 0, 8).encode(),
        ] {
            let link = TouchLink::detached();
            let (host, mut daemon) = pair();
            daemon.write_all(&bytes).unwrap();
            serve(&link, &host, &StopToken::never()); // returns
            assert!(!link.connected());
        }
    }
}
