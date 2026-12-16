// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Elevation bridge: Android's elevation daemon in WSA <-> Hyper-V socket (`WSEV`) <-> Windows Hello.
//!
//! Port of `legacy/src/biometrics/ElevationBridge.{h,cpp}` and `ElevationProtocol.h` (the frames are
//! [`wsa_proto::elevation`]'s). Root for Android apps without changing a byte of the signed images:
//! the daemon is part of the official system_ext image, learns who asks from the kernel, and every
//! request is confirmed on Windows with Windows Hello, whose dialog names the app and the command
//! ([`crate::shown`]). Off by default. The same connection carries Magisk mode and KernelSU-Next
//! mode: the verified APK and the switch Android starts it by.
//!
//! # When a request is granted
//!
//! Only when **all** of this holds, otherwise it is refused:
//!
//! 1. The bridge does not run only to turn a mode off ([`Mode::cleanup_only`]), and the setting
//!    `Elevation` is on, both when the request comes and when the dialog closes. (The C++ relied on
//!    the host restarting the bridge after a change.)
//! 2. Windows is not known to be locked when the request comes, and was not locked, left or
//!    disconnected until the dialog closed (the C++ left the dialog open).
//! 3. No other request is being decided (`Busy`).
//! 4. The app did not just have [`Limits::refusals`] requests refused within [`Limits::window`] (an
//!    app that asks again and again until somebody gives in, or that flashes dialogs; the C++ had no
//!    limit). A grant clears the count.
//! 5. Windows Hello says `Verified` for this very dialog. Never a remembered verification.
//! 6. Neither the app nor the daemon withdrew the request meanwhile. A verification in the same
//!    instant as the cancel is refused (the C++ granted it; the daemon then dropped the grant).
//! 7. The dialog was answered within [`Limits::dialog`] (the C++ waited for ever): nobody comes back
//!    to the PC, sees an old question and confirms it out of habit.
//!
//! Every request gets exactly one answer, with the id it came with: the daemon waits for it without
//! a time-out, also after a cancel. A malformed request, a bad magic or a payload above
//! [`wsa_proto::elevation::MAX_PAYLOAD`] ends the connection, and with it the open dialog.
//!
//! # The APKs of the root modes
//!
//! [`wsa_core::magisk::verified`] checks the file against the SHA-256 recorded when it was
//! downloaded; the bytes are then read once, hashed again and those very bytes are sent, so a file
//! changed in between is not. One larger than [`MAX_APK`] is neither read further nor sent.
use std::collections::VecDeque;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use wsa_bridges::io::{Duplex, read_exact, write_all};
use wsa_core::apk_store::StoredApk;
use wsa_hyperv::{StopSource, StopToken};
use wsa_lang::ids::{
    IDS_ELEVATE_APP_UID, IDS_ELEVATE_PROMPT, IDS_ELEVATE_SHELL, IDS_TRAY_ROOT_GRANTED, IDS_TRAY_ROOT_GRANTED_TEXT,
};
use wsa_proto::elevation::{
    APK_STORED, CONFIG_KERNEL_SU, CONFIG_KNOWS_KERNEL_SU, CONFIG_KNOWS_MAGISK, CONFIG_MAGISK, CONFIG_SU, FrameHeader,
    MAX_APK, Op, PORT, Request, Status, decode_id, encode_answer, encode_apk_preamble, encode_config,
};

use crate::root::{RootMode, RootSettings};
use crate::session::{SessionEvent, SessionState};
use crate::shown::{one_line, shown_app, shown_what};
use crate::strings::{format as format_text, text};
use crate::verify::{Verifier, VerifyResult, settle};
use crate::{lock_of, log};

/// What the bridge tells Android when it connects (`Mode`). [`RootSettings::bridge_mode`] makes it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mode {
    /// "su for root apps": `/dev/wsa/bin/su` -> `0`.
    pub su: bool,
    /// Magisk mode: the verified Magisk APK, then the switch on.
    pub magisk: bool,
    /// KernelSU-Next mode: the verified manager APK, then the switch on (only with an installed
    /// release that has KernelSU-Next).
    pub kernel_su: bool,
    /// Root is off: only tell Android that a mode is off, refuse every request.
    pub cleanup_only: bool,
}

impl Mode {
    /// The root mode to turn on: Magisk wins over KernelSU-Next (the settings never have both), and
    /// with root off there is none whatever the other fields say.
    fn root_mode(self) -> Option<RootMode> {
        match self {
            Self { cleanup_only: true, .. } => None,
            Self { magisk: true, .. } => Some(RootMode::Magisk),
            Self { kernel_su: true, .. } => Some(RootMode::KernelSu),
            _ => None,
        }
    }

    /// The status byte of `Config`. Bits 7 and 6 only when a root mode matters (`modes`): Android
    /// images before Magisk mode take exactly 0 or 1. Both together, so that a daemon that knows
    /// only Magisk still answers (and so says that it has no KernelSU-Next).
    #[must_use]
    pub fn config(self, modes: bool) -> u8 {
        let mode = self.root_mode();
        let mut status = if self.su && mode.is_none() && !self.cleanup_only {
            CONFIG_SU
        } else {
            0
        };
        if modes {
            status |= CONFIG_KNOWS_MAGISK | CONFIG_KNOWS_KERNEL_SU;
            status |= match mode {
                Some(RootMode::Magisk) => CONFIG_MAGISK,
                Some(RootMode::KernelSu) => CONFIG_KERNEL_SU,
                None => 0,
            };
        }
        status
    }
}

/// What the bridge reads and calls in the host. [`UserRoot`] is the real one.
pub trait RootHost: Send + Sync {
    /// Root for Android apps is on now (`Host::ElevationEnabled`).
    fn enabled(&self) -> bool;
    /// A mode was turned off and Android has not confirmed it (`MagiskOffPending`, ...).
    fn off_pending(&self, mode: RootMode) -> bool;
    /// Android's answer (`ConfirmMagisk`, ...).
    fn confirm(&self, mode: RootMode, on_in_android: bool);
    /// The APK of a mode, checked against its recorded SHA-256.
    fn verified_apk(&self, mode: RootMode) -> Option<StoredApk>;
    /// `HostNotice`: every grant shows on Windows afterwards too.
    fn notice(&self, title: &str, text: &str);
}

/// The user's settings and the host's hooks.
#[derive(Debug, Clone, Copy, Default)]
pub struct UserRoot;

impl RootHost for UserRoot {
    fn enabled(&self) -> bool {
        RootSettings::user().elevation()
    }
    fn off_pending(&self, mode: RootMode) -> bool {
        RootSettings::user().off_pending(mode)
    }
    fn confirm(&self, mode: RootMode, on_in_android: bool) {
        crate::root::confirm(mode, on_in_android);
    }
    fn verified_apk(&self, mode: RootMode) -> Option<StoredApk> {
        match mode {
            RootMode::Magisk => wsa_core::magisk::verified(),
            RootMode::KernelSu => wsa_core::kernelsu::verified(),
        }
    }
    fn notice(&self, title: &str, text: &str) {
        crate::hooks::notice(title, text);
    }
}

/// How long and how often the user is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// An unanswered dialog closes after this, refused.
    pub dialog: Duration,
    /// After this many refused requests of one uid within [`Limits::window`], its next ones are
    /// refused without a dialog.
    pub refusals: usize,
    /// The time refusals count for.
    pub window: Duration,
}

impl Default for Limits {
    /// Two minutes; five refusals within a minute.
    fn default() -> Self {
        Self {
            dialog: Duration::from_secs(120),
            refusals: 5,
            window: Duration::from_secs(60),
        }
    }
}

/// Refused requests of the last [`Limits::window`], by uid. Each entry took a dialog of its own and
/// there is one dialog at a time, so it stays small; [`Refusals::MAX`] bounds it all the same.
#[derive(Debug, Default)]
struct Refusals(VecDeque<(u32, Instant)>);

impl Refusals {
    const MAX: usize = 256;

    fn too_many(&mut self, uid: u32, limits: &Limits, now: Instant) -> bool {
        self.0
            .retain(|&(_, at)| now.saturating_duration_since(at) < limits.window);
        self.0.iter().filter(|&&(u, _)| u == uid).count() >= limits.refusals
    }

    fn refused(&mut self, uid: u32, now: Instant) {
        if self.0.len() >= Self::MAX {
            self.0.pop_front();
        }
        self.0.push_back((uid, now));
    }

    fn granted(&mut self, uid: u32) {
        self.0.retain(|&(u, _)| u != uid);
    }
}

/// `MapVerify`: only a verified answer grants.
#[must_use]
pub fn map_verify(result: VerifyResult) -> Status {
    match result {
        VerifyResult::Verified => Status::Granted,
        VerifyResult::NotAvailable => Status::NotAvailable,
        VerifyResult::Busy => Status::Busy,
        VerifyResult::Canceled | VerifyResult::Failed => Status::Denied,
    }
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Granted => "granted",
        Status::NotAvailable => "refused (Windows Hello is not set up)",
        Status::Busy => "refused (busy)",
        Status::Denied => "denied",
    }
}

/// A request as it is shown and logged; it outlives its frame.
struct Asked {
    id: u32,
    uid: u32,
    app: String,
    what: String,
    log_package: String,
    log_command: String,
}

impl Asked {
    fn new(r: &Request<'_>) -> Self {
        let or = |bytes: &[u8], empty: &str| {
            if bytes.is_empty() {
                empty.to_owned()
            } else {
                one_line(bytes)
            }
        };
        Self {
            id: r.id,
            uid: r.uid,
            app: shown_app(r.uid, r.packages, &text(IDS_ELEVATE_APP_UID)),
            what: shown_what(r.command, &text(IDS_ELEVATE_SHELL)),
            log_package: or(r.packages, "?"),
            log_command: or(r.command, "<interactive shell>"),
        }
    }
}

/// The request being decided: its id and what closes its dialog.
type Current = Arc<Mutex<Option<(u32, StopSource)>>>;

/// Closes the dialog of the current request; with `id`, only when it is that one.
fn close(current: &Current, id: Option<u32>) {
    let source = lock_of(current)
        .as_ref()
        .filter(|(asked, _)| id.is_none_or(|id| id == *asked))
        .map(|(_, source)| source.clone());
    if let Some(source) = source {
        source.request_stop(); // outside the lock: it runs callbacks
    }
}

/// The bridge without its socket. Refusals outlive a connection: reconnecting does not clear them.
pub struct ElevationBridge {
    verifier: Arc<dyn Verifier>,
    session: Arc<SessionState>,
    host: Arc<dyn RootHost>,
    limits: Limits,
    refusals: Mutex<Refusals>,
}

impl std::fmt::Debug for ElevationBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElevationBridge")
            .field("limits", &self.limits)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

impl ElevationBridge {
    /// A bridge that asks `verifier`.
    #[must_use]
    pub fn new(
        verifier: Arc<dyn Verifier>,
        session: Arc<SessionState>,
        host: Arc<dyn RootHost>,
        limits: Limits,
    ) -> Self {
        Self {
            verifier,
            session,
            host,
            limits,
            refusals: Mutex::new(Refusals::default()),
        }
    }

    /// One connection to the daemon (`RunSession`), until it ends.
    pub fn run_session<D: Duplex + ?Sized>(&self, stream: &D, mode: Mode) {
        let modes = mode.magisk
            || mode.kernel_su
            || mode.cleanup_only
            || self.host.off_pending(RootMode::Magisk)
            || self.host.off_pending(RootMode::KernelSu);
        // The APK before the switch, so that Android has it when the switch comes.
        if let Some(root_mode) = mode.root_mode()
            && !self.send_apk(stream, root_mode)
        {
            return;
        }
        if !write_all(stream, &encode_config(mode.config(modes))) {
            return;
        }

        let sending = Mutex::new(());
        let answer = |status: Status, id: u32| -> bool {
            let _guard = lock_of(&sending);
            write_all(stream, &encode_answer(status, id))
        };
        let current: Current = Arc::default();
        let on_leave = Arc::clone(&current);
        let _waiter = self.session.subscribe(move |event| {
            if event == SessionEvent::Left {
                close(&on_leave, None);
            }
        });

        thread::scope(|scope| {
            let (answer, current) = (&answer, &current);
            loop {
                let mut header = [0u8; FrameHeader::SIZE];
                if !read_exact(stream, &mut header) {
                    break;
                }
                let frame = match FrameHeader::decode(&header) {
                    Ok(frame) => frame,
                    Err(e) => {
                        log!("elevate: invalid frame ({e}), dropping the connection");
                        break;
                    }
                };
                let mut payload = vec![0u8; usize::from(frame.payload_len)];
                if !read_exact(stream, &mut payload) {
                    break;
                }
                match frame.op() {
                    Ok(Op::Config) => self.android_state(frame.status, mode, modes),
                    Ok(op @ (Op::MagiskApk | Op::KernelSuApk)) => {
                        let stored = frame.status == APK_STORED;
                        log!(
                            "elevate: Android {} the {} APK",
                            if stored { "stored" } else { "could not store" },
                            if op == Op::MagiskApk { "Magisk" } else { "KernelSU-Next" }
                        );
                    }
                    Ok(Op::Request) => {
                        let Ok(request) = Request::decode_payload(&payload) else {
                            log!("elevate: malformed request, dropping the connection");
                            break;
                        };
                        // The locking period of the question: it must still be the same at the end.
                        let epoch = self.session.lock_epoch();
                        if let Some(status) = self.refuse(&request, mode, current) {
                            answer(status, request.id);
                            continue;
                        }
                        let cancel = StopSource::new();
                        *lock_of(current) = Some((request.id, cancel.clone()));
                        let asked = Asked::new(&request);
                        scope.spawn(move || self.decide(&asked, &cancel, epoch, current, answer));
                    }
                    Ok(Op::Cancel) => {
                        if let Ok(id) = decode_id(&payload) {
                            close(current, Some(id));
                        }
                    }
                    _ => {} // `Answer` is ours to send; unknown operations are a newer daemon's
                }
            }
            close(current, None); // the daemon is gone: close a dialog that is still open
        });
    }

    /// The answer to a request that nobody is asked about; `None`: ask.
    fn refuse(&self, request: &Request<'_>, mode: Mode, current: &Current) -> Option<Status> {
        if mode.cleanup_only || !self.host.enabled() {
            return Some(Status::Denied);
        }
        if lock_of(current).is_some() {
            return Some(Status::Busy);
        }
        let (id, uid) = (request.id, request.uid);
        if self.session.locked() == Some(true) {
            log!("elevate: request {id} of uid {uid} denied, Windows is locked");
            return Some(Status::Denied);
        }
        if lock_of(&self.refusals).too_many(uid, &self.limits, Instant::now()) {
            log!(
                "elevate: request {id} of uid {uid} denied without asking ({} refused within {} s)",
                self.limits.refusals,
                self.limits.window.as_secs()
            );
            return Some(Status::Denied);
        }
        None
    }

    /// Asks the user about one request and answers it.
    fn decide(
        &self,
        asked: &Asked,
        cancel: &StopSource,
        epoch: u64,
        current: &Current,
        answer: &(impl Fn(Status, u32) -> bool + ?Sized),
    ) {
        let Asked { id, uid, app, what, .. } = asked;
        log!(
            "elevate: {} (uid {uid}) asks for root: {}",
            asked.log_package,
            asked.log_command
        );
        if self.session.lock_epoch() != epoch {
            cancel.request_stop(); // Windows was left before this request could hear of it
        }
        let prompt = format_text(IDS_ELEVATE_PROMPT, &[app, uid, what]);
        let result = self.ask(&prompt, cancel);
        // From here on no cancel can reach this request: what is read now decides. Cleared before
        // the answer, or a daemon that asks again at once would hear a wrong "busy" (the C++ did).
        *lock_of(current) = None;
        let mut status = map_verify(settle(result, &cancel.token()));
        if status == Status::Granted && (self.session.lock_epoch() != epoch || !self.host.enabled()) {
            status = Status::Denied;
        }
        log!("elevate: request {id} {}", status_name(status));
        match status {
            Status::Granted => lock_of(&self.refusals).granted(*uid),
            Status::Denied => lock_of(&self.refusals).refused(*uid, Instant::now()),
            Status::NotAvailable | Status::Busy => {} // Windows Hello's answer, not the user's
        }
        if answer(status, *id) && status == Status::Granted {
            self.host.notice(
                &text(IDS_TRAY_ROOT_GRANTED),
                &format_text(IDS_TRAY_ROOT_GRANTED_TEXT, &[app, uid, what]),
            );
        }
    }

    /// The dialog, closed (and canceled) after [`Limits::dialog`].
    fn ask(&self, prompt: &str, cancel: &StopSource) -> VerifyResult {
        let token = cancel.token();
        if token.is_stopped() {
            return VerifyResult::Canceled;
        }
        let done = StopSource::new();
        let answered = done.token();
        let limit = self.limits.dialog;
        thread::scope(|scope| {
            scope.spawn(move || {
                if !answered.wait_timeout(limit) {
                    log!("elevate: nobody answered for {} s", limit.as_secs());
                    cancel.request_stop();
                }
            });
            let result = self.verifier.verify(prompt, &token);
            done.request_stop();
            result
        })
    }

    /// `Config` from the daemon: the state of the modes in Android.
    fn android_state(&self, status: u8, mode: Mode, modes: bool) {
        let name = |on: bool| if on { "on" } else { "off" };
        if status & CONFIG_KNOWS_MAGISK != 0 {
            let on = status & CONFIG_MAGISK != 0;
            log!("elevate: Magisk mode is {} in Android (from its next start)", name(on));
            self.host.confirm(RootMode::Magisk, on);
        }
        if status & CONFIG_KNOWS_KERNEL_SU != 0 {
            let on = status & CONFIG_KERNEL_SU != 0;
            log!(
                "elevate: KernelSU-Next mode is {} in Android (from its next start)",
                name(on)
            );
            self.host.confirm(RootMode::KernelSu, on);
        } else if modes {
            // Android without KernelSU-Next's module: nothing of it can be on there.
            if mode.kernel_su {
                log!("elevate: this Android image has no KernelSU-Next module");
            }
            self.host.confirm(RootMode::KernelSu, false);
        }
    }

    /// `SendApk`: exactly the bytes whose SHA-256 matches the one recorded when the APK was
    /// downloaded. False when the connection broke: after half an APK nothing else can follow. An
    /// APK that is missing or changed is only left out, as Android keeps its own copy.
    fn send_apk<D: Duplex + ?Sized>(&self, stream: &D, mode: RootMode) -> bool {
        let (op, what) = match mode {
            RootMode::Magisk => (Op::MagiskApk, "Magisk"),
            RootMode::KernelSu => (Op::KernelSuApk, "KernelSU-Next"),
        };
        let Some(stored) = self.host.verified_apk(mode) else {
            log!("elevate: {what} mode is on, but there is no verified APK for it");
            return true;
        };
        let Some((preamble, data)) = checked_apk(&stored, op) else {
            log!("elevate: the {what} APK changed since it was checked; not sent");
            return true;
        };
        if !write_all(stream, &preamble) || !write_all(stream, &data) {
            return false;
        }
        log!(
            "elevate: {what} {} sent to Android ({} bytes)",
            one_line(stored.version.as_bytes()),
            data.len()
        );
        true
    }
}

/// The APK's bytes and what goes before them, when they are what was recorded.
fn checked_apk(stored: &StoredApk, op: Op) -> Option<([u8; FrameHeader::SIZE + 4], Vec<u8>)> {
    let mut data = Vec::new();
    std::fs::File::open(&stored.apk)
        .ok()?
        .take(u64::from(MAX_APK) + 1)
        .read_to_end(&mut data)
        .ok()?;
    let preamble = encode_apk_preamble(op, u32::try_from(data.len()).ok()?).ok()?;
    let digest = wsa_win::sha256::digest_hex(&data).ok()?;
    digest.eq_ignore_ascii_case(&stored.sha256).then_some((preamble, data))
}

/// Serves Android's elevation daemon in `mode` until `stop` (`RunBridge`). The background host runs it
/// while [`RootSettings::bridge_mode`] gives a mode, and again when that changes. Administrator (the
/// Host Compute Service).
///
/// It reads [`SessionState::global`], which [`crate::hello_bridge::run`] keeps: the host runs both.
/// Without that bridge Windows' lock state is unknown here, and Windows Hello alone decides.
pub fn run(verifier: Arc<dyn Verifier>, mode: Mode, stop: &StopToken) {
    if !wsa_win::system::is_elevated() {
        log!("elevate: administrator rights are required (Host Compute Service)");
        return;
    }
    log!(
        "elevation bridge ready (vsock port 0x{PORT:08X}, su for root apps {}, root mode {})",
        if mode.config(false) & CONFIG_SU != 0 {
            "on"
        } else {
            "off"
        },
        match mode.root_mode() {
            Some(RootMode::Magisk) => "Magisk",
            Some(RootMode::KernelSu) => "KernelSU-Next",
            None if mode.cleanup_only => "turning off",
            None => "none",
        }
    );
    let session = Arc::clone(SessionState::global());
    let bridge = ElevationBridge::new(verifier, session, Arc::new(UserRoot), Limits::default());
    wsa_hyperv::serve(
        PORT,
        "Android elevation daemon",
        |socket, _stop| bridge.run_session(socket, mode),
        stop,
    );
    log!("elevation bridge stopped");
}

#[cfg(test)]
mod tests;
