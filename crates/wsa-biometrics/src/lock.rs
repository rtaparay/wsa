// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Android's start with a screen lock (#172): port of `legacy/src/host/AndroidLock.{h,cpp}`.
//!
//! After a start Android keeps the user locked until its PIN, password or pattern is entered, and
//! starts no app that is not direct-boot aware until then: Microsoft's SystemApp among them, without
//! which WSA shows no Android window at all. Android's own lock screen cannot be seen, so this host
//! asks in a Windows window ([`crate::lock_window`]) and has Android check the answer.
//!
//! In Android `wsa-elevated` listens on vsock `WSLK` ([`wsa_proto::lock`]): at the end of every boot it
//! tells whether the user is locked and with which kind of credential, checks what is typed here as
//! Android's lock screen does, with its attempt counting, and tells when the user is unlocked.
//!
//! This module is the connection without the window: [`run_session`] over any stream and any
//! [`LockEnv`]. There is one window at most, as there is one connection at a time and a connection
//! asks once.
//!
//! Decisions:
//!
//! - What is typed goes to Android and nowhere else: never to the log, and every copy made here is
//!   overwritten ([`Secret`]).
//! - Text that cannot be right is not sent, as each try counts in Android: letters in a PIN, and
//!   fewer than four, repeated or wrong digits in a pattern ([`acceptable`]).
//! - If the window cannot be shown the connection stays open and nothing is asked. The C++ closed
//!   it, was connected again at once and tried again without a pause.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use wsa_bridges::io::{Duplex, read_exact, wait_for_end, write_all};
use wsa_hyperv::StopToken;
use wsa_lang::ids::IDS_LOCK_THROTTLED;
use wsa_proto::lock::{
    BOOTED, CredentialKind, LOCKED, MAX_CREDENTIAL, PORT, THROTTLED, UNLOCKED, VERIFIED, WRONG, encode_verify,
};

use crate::heartbeat::{HeartbeatHold, HoldKeys};
use crate::{lock_of, log};

/// Bytes that are overwritten when dropped.
pub struct Secret(Vec<u8>);

impl Secret {
    /// An empty one with room for `capacity` bytes: more would move it and leave a copy behind.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self(Vec::with_capacity(capacity))
    }

    /// The UTF-8 of UTF-16 text (U+FFFD for half a surrogate pair).
    #[must_use]
    pub fn from_utf16(text: &[u16]) -> Self {
        let mut secret = Self::with_capacity(text.len() * 3);
        for c in char::decode_utf16(text.iter().copied()) {
            let mut bytes = [0u8; 4];
            let encoded = c.unwrap_or(char::REPLACEMENT_CHARACTER).encode_utf8(&mut bytes);
            secret.0.extend_from_slice(encoded.as_bytes());
            wipe(&mut bytes);
        }
        secret
    }

    /// The bytes.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl From<Vec<u8>> for Secret {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrites `data` (`SecureZeroMemory`): `black_box` keeps the compiler from dropping the writes.
pub(crate) fn wipe<T: Default + Copy>(data: &mut [T]) {
    data.fill(T::default());
    std::hint::black_box(data);
}

/// Whether `credential` is worth one of Android's tries.
#[must_use]
pub fn acceptable(kind: CredentialKind, credential: &[u8]) -> bool {
    (1..=MAX_CREDENTIAL).contains(&credential.len())
        && match kind {
            CredentialKind::Pin => credential.iter().all(u8::is_ascii_digit),
            CredentialKind::Password => true,
            CredentialKind::Pattern => crate::pattern::is_pattern(credential),
        }
}

/// What Android tells the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockEvent {
    /// The user is unlocked, by this credential or otherwise.
    Unlocked,
    /// The credential is wrong.
    Wrong,
    /// Too many wrong ones: Android makes the user wait.
    Throttled,
    /// Android could not check the credential.
    Error,
    /// WSA or this host ended.
    Ended,
}

impl LockEvent {
    fn of(byte: u8) -> Self {
        match byte {
            VERIFIED | UNLOCKED => Self::Unlocked,
            WRONG => Self::Wrong,
            THROTTLED => Self::Throttled,
            _ => Self::Error,
        }
    }
}

type Listener = Box<dyn Fn(LockEvent) + Send>;
type Sender<'a> = Box<dyn Fn(&[u8]) -> bool + Send + Sync + 'a>;

#[derive(Default)]
struct Inbox {
    early: VecDeque<LockEvent>,
    listener: Option<Listener>,
}

/// The window's end of the connection.
pub struct LockLink<'a> {
    inbox: Mutex<Inbox>,
    send: Sender<'a>,
}

impl std::fmt::Debug for LockLink<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LockLink").finish_non_exhaustive()
    }
}

impl<'a> LockLink<'a> {
    /// Events kept until somebody listens; Android sends one or two.
    const MAX_EARLY: usize = 16;

    pub(crate) fn new(send: impl Fn(&[u8]) -> bool + Send + Sync + 'a) -> Self {
        Self {
            inbox: Mutex::default(),
            send: Box::new(send),
        }
    }

    /// Hands every event to `listener` from now on, those that came before first. It is called on the
    /// connection's thread and must not call the link.
    pub fn listen(&self, listener: impl Fn(LockEvent) + Send + 'static) {
        let mut inbox = lock_of(&self.inbox);
        inbox.early.drain(..).for_each(&listener);
        inbox.listener = Some(Box::new(listener));
    }

    /// The listener is not called any more once this returns.
    pub fn stop_listening(&self) {
        lock_of(&self.inbox).listener = None;
    }

    pub(crate) fn deliver(&self, event: LockEvent) {
        let mut inbox = lock_of(&self.inbox);
        if let Some(listener) = &inbox.listener {
            listener(event);
        } else {
            if inbox.early.len() == Self::MAX_EARLY {
                inbox.early.pop_front(); // the last ones count: how it stands, and the end
            }
            inbox.early.push_back(event);
        }
    }

    /// Sends `credential` for Android to check; false when the connection ended (the event
    /// [`LockEvent::Ended`] follows) or it is not a credential.
    pub fn verify(&self, credential: &Secret) -> bool {
        let mut message = Secret(vec![0u8; 3 + MAX_CREDENTIAL]);
        match encode_verify(credential.bytes(), &mut message.0) {
            Ok(length) => (self.send)(&message.0[..length]),
            Err(_) => false,
        }
    }
}

/// How the question ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Android is unlocked.
    Unlocked,
    /// WSA or this host ended.
    Ended,
    /// The user shut Android down instead.
    ShutDown,
    /// The window could not be shown (the Win32 error).
    NoWindow(u32),
}

/// What a locked start needs of Windows.
pub trait LockEnv {
    /// Keeps WsaClient waiting; dropped when the session ends.
    fn hold(&self) -> HeartbeatHold;
    /// Asks for the credential until Android is unlocked or the connection ends.
    fn ask(&self, kind: CredentialKind, link: &LockLink<'_>) -> Outcome;
    /// `Install::Stop`: shuts WSA down.
    fn shut_down(&self);
}

/// One connection to Android, until it ends.
pub fn run_session<D: Duplex + ?Sized>(stream: &D, env: &impl LockEnv) {
    let mut byte = [0u8; 1];
    if !read_exact(stream, &mut byte) {
        return;
    }
    if byte[0] != LOCKED || !read_exact(stream, &mut byte) {
        // Unlocked: kept open until WSA or this host ends, as a closed one would be connected again.
        wait_for_end(stream);
        return;
    }
    // A kind this version does not know: any text, as the C++.
    let kind = CredentialKind::try_from(byte[0]).unwrap_or(CredentialKind::Password);
    log!("android lock: Android started locked, its credential is asked for on Windows");
    let hold = env.hold(); // until SystemApp is initialized or the session ends
    let link = LockLink::new(|message| write_all(stream, message));
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut byte = [0u8; 1];
            while read_exact(stream, &mut byte) {
                if byte[0] == BOOTED {
                    log!("android lock: SystemApp is initialized, WsaClient gets its heartbeat again");
                    hold.release();
                } else {
                    link.deliver(LockEvent::of(byte[0]));
                }
            }
            link.deliver(LockEvent::Ended);
        });
        match env.ask(kind, &link) {
            Outcome::Unlocked => log!("android lock: unlocked"),
            Outcome::Ended => {}
            Outcome::ShutDown => {
                // Locked, Android can do nothing: WSA stops, and the next app starts it and asks again.
                log!("android lock: the user shut Android down instead of unlocking it");
                env.shut_down();
            }
            Outcome::NoWindow(error) => log!("android lock: the window could not be shown ({error})"),
        }
        link.stop_listening();
        // The reader goes on until WSA or this host ends the connection.
    });
}

/// The wait after Android refused to check a credential, shown second by second.
///
/// Android does not send how long it waits (the answer is one byte), so this is not Android's own
/// number: 30 seconds is what its lock screen starts with (Gatekeeper, after the fifth wrong
/// credential). If Android still refuses after it, the next one begins.
#[derive(Debug, Clone, Copy)]
pub struct RetryPause {
    until: Instant,
}

impl RetryPause {
    /// The length of one pause.
    pub const LENGTH: Duration = Duration::from_secs(30);

    /// A pause that begins at `now`.
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            until: now + Self::LENGTH,
        }
    }

    /// The seconds left, at least 1; `None` once it is over.
    #[must_use]
    pub fn seconds_left(&self, now: Instant) -> Option<u64> {
        let left = self.until.saturating_duration_since(now);
        (!left.is_zero()).then(|| left.as_secs() + u64::from(left.subsec_nanos() != 0))
    }

    /// The text of the window with the seconds left.
    #[must_use]
    pub fn message(seconds: u64) -> String {
        format!("{} ({seconds})", crate::strings::text(IDS_LOCK_THROTTLED))
    }
}

/// The real thing: the registry, the window, WSA.
#[derive(Debug, Clone, Copy, Default)]
struct Windows;

impl LockEnv for Windows {
    fn hold(&self) -> HeartbeatHold {
        HeartbeatHold::new(HoldKeys::user())
    }
    fn ask(&self, kind: CredentialKind, link: &LockLink<'_>) -> Outcome {
        crate::lock_window::ask(kind, link)
    }
    fn shut_down(&self) {
        let _ = wsa_core::processes::stop();
    }
}

/// Asks for the credential each time Android starts locked, until `stop` (`RunAndroidLock`). The
/// background host runs it on a thread of its own, which shows the window. Administrator (the Host
/// Compute Service).
pub fn run(stop: &StopToken) {
    HoldKeys::user().recover();
    wsa_hyperv::serve(
        PORT,
        "Android lock",
        |socket, _stop| run_session(socket, &Windows),
        stop,
    );
}

#[cfg(test)]
mod tests;
