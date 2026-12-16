// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Windows Hello bridge: Android's fingerprint HAL in WSA <-> Hyper-V socket (`WSFP`) <-> Windows
//! Hello.
//!
//! Port of `legacy/src/biometrics/HelloBridge.{h,cpp}` and `Protocol.h` (the frames are
//! [`wsa_proto::hello`]'s). The HAL listens, the bridge connects whenever WSA runs and keeps the
//! connection: it pushes whether the Windows session is locked and whether Windows Hello is
//! available (on connecting and on every change), and answers one verification at a time. It
//! serves also while Windows Hello is not set up, so Android notices when it is.
//!
//! Decisions:
//!
//! - The prompt is the host's own text: what the HAL sends is read and dropped, never shown.
//! - A second request during a dialog is answered `Busy`, as the C++. The C++ cleared its "busy"
//!   only after the answer was sent, so a HAL that asked again at once could get a wrong `Busy`;
//!   here the request ends first.
//! - A verification that was canceled meanwhile is `Canceled`, whatever Windows Hello said, and is
//!   not remembered.
//! - A remembered verification ([`crate::remember`]) is not used while Windows is locked.
//! - A lock of Windows leaves the dialog open (see [`crate::session`]).
//! - Frames with a bad magic or a payload above 512 bytes end the connection; unknown operations
//!   are ignored, both as the C++.
use std::sync::{Arc, Mutex};
use std::thread;

use wsa_bridges::io::{Duplex, read_exact, write_all};
use wsa_core::config::PRODUCT;
use wsa_hyperv::{StopSource, StopToken};
use wsa_lang::ids::IDS_HELLO_PROMPT;
use wsa_proto::hello::{FrameHeader, Op, PORT, Status, encode_simple};

use crate::remember::{self, RememberState};
use crate::session::{SessionEvent, SessionState, Signal};
use crate::verify::{HelloStatus, Verifier, VerifyResult, settle};
use crate::{lock_of, log};

/// Why [`run`] returned (`BridgeResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeResult {
    /// Stopped, or another instance serves Windows Hello.
    Stopped,
    /// Administrator rights are required.
    NotElevated,
}

/// `MapVerify`.
#[must_use]
pub fn map_verify(result: VerifyResult) -> Status {
    match result {
        VerifyResult::Verified => Status::Verified,
        VerifyResult::Canceled => Status::Canceled,
        VerifyResult::NotAvailable => Status::NotAvailable,
        VerifyResult::Busy => Status::Busy,
        VerifyResult::Failed => Status::Failed,
    }
}

type Source<T> = Box<dyn Fn() -> T + Send + Sync>;

/// The bridge without its socket: what answers the HAL, and the remembered verification, which
/// outlives a connection.
pub struct HelloBridge {
    verifier: Arc<dyn Verifier>,
    session: Arc<SessionState>,
    remember: Mutex<RememberState>,
    minutes: Source<u32>,
    now_ms: Source<u64>,
}

impl std::fmt::Debug for HelloBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HelloBridge")
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl HelloBridge {
    /// A bridge that asks `verifier`; the setting and the clock are Windows'.
    #[must_use]
    pub fn new(verifier: Arc<dyn Verifier>, session: Arc<SessionState>) -> Self {
        Self::with(
            verifier,
            session,
            Box::new(remember::minutes),
            Box::new(crate::sys::tick_count),
        )
    }

    fn with(
        verifier: Arc<dyn Verifier>,
        session: Arc<SessionState>,
        minutes: Source<u32>,
        now_ms: Source<u64>,
    ) -> Self {
        Self {
            verifier,
            session,
            remember: Mutex::new(RememberState::default()),
            minutes,
            now_ms,
        }
    }

    fn remembered(&self) -> bool {
        self.session.locked() != Some(true)
            && lock_of(&self.remember).remembered(
                (self.minutes)(),
                self.session.lock_watched(),
                self.session.lock_epoch(),
                (self.now_ms)(),
            )
    }

    /// One connection to the HAL (`RunSession`), until it ends. `changed` is set by whoever sees
    /// that Windows Hello may have become available or not ([`crate::watch::HelloChangeWatch`]).
    pub fn run_session<D: Duplex + ?Sized>(&self, stream: &D, changed: &Arc<Signal>) {
        changed.set(); // push the state at once
        let on_session = Arc::clone(changed);
        let _waiter = self.session.subscribe(move |event| {
            if event == SessionEvent::Changed {
                on_session.set();
            }
        });
        let sending = Mutex::new(());
        let send = |op: Op, status: u8| {
            let _guard = lock_of(&sending);
            write_all(stream, &encode_simple(op, status));
        };
        // What closes the dialog of the verification being decided.
        let current: Mutex<Option<StopSource>> = Mutex::new(None);
        let ended = StopSource::new();

        thread::scope(|scope| {
            let token = ended.token();
            let (send, current) = (&send, &current);
            scope.spawn(move || self.push_state(&token, changed, send));

            loop {
                let mut header = [0u8; FrameHeader::SIZE];
                if !read_exact(stream, &mut header) {
                    break;
                }
                let request = match FrameHeader::decode(&header) {
                    Ok(request) => request,
                    Err(e) => {
                        log!("hello: invalid frame ({e}), dropping the connection");
                        break;
                    }
                };
                let mut prompt = vec![0u8; usize::from(request.payload_len)];
                if !read_exact(stream, &mut prompt) {
                    break;
                }
                match request.op() {
                    Ok(Op::Authenticate) => {
                        if lock_of(current).is_some() {
                            send(Op::Authenticate, Status::Busy.raw());
                        } else if self.remembered() {
                            log!(
                                "hello: verification requested, remembered (setting {})",
                                remember::SETTING
                            );
                            send(Op::Authenticate, Status::Verified.raw());
                        } else {
                            log!("hello: verification requested");
                            let cancel = StopSource::new();
                            *lock_of(current) = Some(cancel.clone());
                            scope.spawn(move || {
                                let result = self.verify(&cancel.token(), current);
                                send(Op::Authenticate, map_verify(result).raw());
                                changed.set(); // the dialog may have shown that Windows Hello is gone
                            });
                        }
                    }
                    Ok(Op::Cancel) => close(current),
                    _ => {}
                }
            }
            ended.request_stop();
            close(current); // the HAL is gone: close a dialog that is still open
        });
    }

    /// The dialog; `current` is cleared before the answer is sent, as the HAL may ask again at once.
    fn verify(&self, cancel: &StopToken, current: &Mutex<Option<StopSource>>) -> VerifyResult {
        let epoch = self.session.lock_epoch(); // of the question, not of the answer
        let answer = self.verifier.verify(&crate::strings::text(IDS_HELLO_PROMPT), cancel);
        *lock_of(current) = None; // no cancel can reach it any more
        let result = settle(answer, cancel);
        log!("hello: verification -> {}", result.cli_text());
        lock_of(&self.remember).record(result, epoch, (self.now_ms)());
        result
    }

    /// Pushes the session and Windows Hello's availability, now and on every change.
    fn push_state(&self, stop: &StopToken, changed: &Arc<Signal>, send: &(impl Fn(Op, u8) + ?Sized)) {
        let mut last = None;
        let mut last_locked = None;
        while changed.wait(stop) {
            // The session first: a lock must reach Android before anything slower.
            let locked = self.session.locked();
            if locked.is_some() && locked != last_locked {
                last_locked = locked;
                let locked = locked == Some(true);
                log!("hello: Windows {}", if locked { "locked" } else { "unlocked" });
                send(Op::Session, u8::from(locked));
            }
            let now = self.verifier.availability() == HelloStatus::Available;
            if last == Some(now) {
                continue;
            }
            last = Some(now);
            log!(
                "hello: Windows Hello {}",
                if now { "available" } else { "not available" }
            );
            let status = if now { Status::Ok } else { Status::NotAvailable };
            send(Op::Availability, status.raw());
        }
    }
}

fn close(current: &Mutex<Option<StopSource>>) {
    let source = lock_of(current).clone();
    if let Some(source) = source {
        source.request_stop(); // outside the lock: it runs callbacks
    }
}

/// Serves Android's fingerprint HAL until `stop` (`RunBridge`): the background host, or `hello` on
/// the command line. Also watches the Windows session for [`SessionState::global`], which the
/// elevation bridge reads. Administrator (the Host Compute Service).
pub fn run(verifier: Arc<dyn Verifier>, stop: &StopToken) -> BridgeResult {
    if !wsa_win::system::is_elevated() {
        log!("hello: administrator rights are required (Host Compute Service)");
        return BridgeResult::NotElevated;
    }
    let _instance = match crate::sys::instance_mutex(&format!(r"Local\{PRODUCT}.HelloBridge")) {
        crate::sys::Instance::First(handle) => handle,
        crate::sys::Instance::Another => return BridgeResult::Stopped, // it serves Windows Hello
        crate::sys::Instance::Failed(error) => {
            log!("hello: cannot create the instance mutex (error {error})");
            return BridgeResult::Stopped;
        }
    };
    log!("Windows Hello bridge ready (vsock port 0x{PORT:08X})");
    let session = Arc::clone(SessionState::global());
    let _lock_watch = crate::watch::SessionLockWatch::start(&session);
    let bridge = HelloBridge::new(verifier, session);
    wsa_hyperv::serve(
        PORT,
        "Android fingerprint HAL",
        |socket, _stop| {
            let changed = Arc::new(Signal::new(true));
            let _watch = crate::watch::HelloChangeWatch::new(&changed);
            bridge.run_session(socket, &changed);
        },
        stop,
    );
    log!("Windows Hello bridge stopped");
    BridgeResult::Stopped
}

#[cfg(test)]
mod tests;
