// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Google Play registration of a new installation (Google Play variant). Port of
//! `legacy/src/host/Registration.{h,cpp}` (namespace `WN::Host`) and the Google Play settings and
//! `GooglePlayIdDigest` of `legacy/src/support/HostEvents.h`; the wire format is
//! [`wsa_proto::registration`].
//!
//! Google knows a new installation as an uncertified device until its Google Services Framework ID
//! is entered on Google's page. Android's notifications reach Windows, but a click on one does not
//! come back to Android for an app without a launcher activity, so the notice is Windows' own:
//!
//! ```text
//!   WsaNextRegistration (Play services checked in)  --/dev/socket/wsa_elevate "RGWN"-->
//!   wsa-elevated (reads the ID)  --vsock "WSRG": "RGID", length, digits-->  this host
//! ```
//!
//! The host's notification-area icon shows a notification; a click on it (or its menu item)
//! copies the ID to the clipboard and opens Google's page in the user's browser, unelevated. After
//! that click a digest of the ID is remembered (not the ID), and that ID is not offered again.
//! Reply to Android: 'S' shown, 'O' done before, 'N' no icon to show it (Android then shows its own
//! notification with the ID). The settings live in the app's key (`HKCU\Software\KVC\WSA`, through
//! [`wsa_win::settings::Store`]).
//!
//! | C++ | Rust |
//! |---|---|
//! | `g_pending`, `g_shown`, `g_requested` | [`Registration`] (one per host: [`Registration::global`]) |
//! | `Serve` | [`Registration::serve`] |
//! | `RunRegistration` | [`run`] |
//! | `PendingRegistrationId`, `RegisterWithGoogle`, `RequestRegistration` | [`Registration::pending_id`], [`Registration::register_with_google`], [`Registration::request`] |
//! | `CopyToClipboard`, `OpenInBrowser`, `HostRegistrationNotice` | [`RegistrationEnv`] ([`WindowsRegistration`]) |
//! | `GooglePlayIdDigest`, `kGooglePlay*Setting` | [`google_play_id_digest`], the `*_SETTING` constants |
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use wsa_hyperv::StopToken;
use wsa_proto::registration::{MAX_ID_LEN, OFFER_MAGIC, Reply};
use wsa_win::settings::Store;

use crate::hooks::{host_changed, log};
use crate::io::{Duplex, read_exact, write_all};

mod win;

pub use win::WindowsRegistration;

/// Google's page for uncertified devices.
pub const PAGE: &str = "https://www.google.com/android/uncertified";
/// DWORD 1 while Android has handed the device ID to this host, 0 otherwise (`kGooglePlayIdKnownSetting`).
pub const ID_KNOWN_SETTING: &str = "GooglePlayIdKnown";
/// A digest of the ID registered from Windows last; absent = never (`kGooglePlayRegisteredSetting`).
pub const REGISTERED_SETTING: &str = "GooglePlayRegistered";
/// A digest of the ID Android handed over last, kept between runs (#70) (`kGooglePlayIdSetting`).
pub const ID_SETTING: &str = "GooglePlayId";
/// Google's answer at the last refresh: "<digest> <1|0> <until>" (`kGooglePlayAnswerSetting`).
pub const ANSWER_SETTING: &str = "GooglePlayAnswer";

/// How the settings keep an ID: FNV-1a, 64 bits, over the low byte of each UTF-16 unit, as 16
/// upper-case hex digits; never the ID itself (`GooglePlayIdDigest`).
#[must_use]
pub fn google_play_id_digest(id: &str) -> String {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for unit in id.encode_utf16() {
        hash ^= u64::from(unit as u8);
        hash = hash.wrapping_mul(0x0100_0000_01B3);
    }
    format!("{hash:016X}")
}

/// What registration needs from Windows and the rest of the host.
pub trait RegistrationEnv {
    /// The app's settings.
    fn store(&self) -> &Store;
    /// Shows "Register this PC with Google Play" from the host's icon; false without the icon
    /// (`HostRegistrationNotice`).
    fn notice(&self) -> bool;
    /// Puts `text` on the clipboard; false when it could not.
    fn copy_to_clipboard(&self, text: &str) -> bool;
    /// Opens `url` in the user's browser, unelevated.
    fn open_in_browser(&self, url: &str);
}

/// The registration state of one host.
#[derive(Debug, Default)]
pub struct Registration {
    /// The ID Android offered last.
    pending: Mutex<String>,
    /// The ID whose notification this host has shown (Android offers it at every start and every
    /// check-in of Play services: several in seconds).
    shown: Mutex<String>,
    /// Asked for from the window or the command line before the ID came.
    requested: AtomicBool,
}

impl Registration {
    /// No ID yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The background host's state (the C++ globals).
    pub fn global() -> &'static Self {
        static GLOBAL: std::sync::OnceLock<Registration> = std::sync::OnceLock::new();
        GLOBAL.get_or_init(Self::new)
    }

    /// The ID Android last offered in this host's lifetime; empty when none.
    #[must_use]
    pub fn pending_id(&self) -> String {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Copies the pending ID to the clipboard and opens Google's page; remembers the ID as done.
    /// False without a pending ID (`RegisterWithGoogle`).
    pub fn register_with_google(&self, env: &dyn RegistrationEnv) -> bool {
        let id = self.pending_id();
        if id.is_empty() {
            return false;
        }
        let copied = env.copy_to_clipboard(&id);
        env.open_in_browser(PAGE); // unelevated, its window to the front (the user's click allows it)
        let store = env.store();
        let _ = store.write(REGISTERED_SETTING, &google_play_id_digest(&id));
        let _ = store.write(ANSWER_SETTING, ""); // Google's earlier answer is from before this registration
        log!(
            "host: Google Play registration page opened{}",
            if copied {
                ", device ID copied"
            } else {
                ", the device ID could not be copied"
            }
        );
        host_changed(); // the window shows "registered from this PC"
        true
    }

    /// A registration asked for from the window or the command line: done at once with a pending
    /// ID, otherwise when Android hands one over (`RequestRegistration`).
    pub fn request(&self, env: &dyn RegistrationEnv) {
        if self.register_with_google(env) {
            return;
        }
        self.requested.store(true, Ordering::SeqCst);
        log!("host: Google Play registration asked for - done when Android hands over the device ID");
    }

    /// One connection from wsa-elevated (`Serve`): "RGID", one length byte and the decimal ID, any
    /// number of times; one reply byte for each. Ends at anything else.
    pub fn serve<D: Duplex + ?Sized>(&self, socket: &D, env: &dyn RegistrationEnv) {
        loop {
            let mut magic = [0u8; 4];
            if !read_exact(socket, &mut magic) || magic != OFFER_MAGIC {
                return;
            }
            let mut length = [0u8; 1];
            if !read_exact(socket, &mut length) || length[0] == 0 || usize::from(length[0]) > MAX_ID_LEN {
                return;
            }
            let mut digits = vec![0u8; usize::from(length[0])];
            if !read_exact(socket, &mut digits) || !digits.iter().all(u8::is_ascii_digit) {
                return;
            }
            let id: String = digits.iter().map(|&d| char::from(d)).collect();
            let reply = self.offered(&id, env);
            if !write_all(socket, &[reply.raw()]) {
                return;
            }
        }
    }

    /// Android offered `id`: the settings, then the reply.
    fn offered(&self, id: &str, env: &dyn RegistrationEnv) -> Reply {
        let (known, shown_before) = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            let known = !pending.is_empty();
            id.clone_into(&mut pending);
            (known, *self.shown.lock().unwrap_or_else(PoisonError::into_inner) == id)
        };
        let store = env.store();
        let digest = google_play_id_digest(id);
        let new_id = store.read(ID_SETTING, "") != digest;
        if new_id {
            let _ = store.write(ID_SETTING, &digest); // the window compares it with the registered one
        }
        if !known {
            let _ = store.write_dword(ID_KNOWN_SETTING, 1);
        }
        if !known || new_id {
            host_changed(); // "Register" no longer has to start Android first; the row's state
        }
        if self.requested.swap(false, Ordering::SeqCst) && self.register_with_google(env) {
            log!(
                "host: Google Play registration - asked for from {}, done now that Android handed over the ID",
                crate::PRODUCT
            );
            Reply::Done
        } else if store.read(REGISTERED_SETTING, "") == digest {
            log!("host: Google Play registration - this installation was registered from Windows before");
            Reply::Done
        } else if shown_before {
            Reply::Shown // the notification is out already
        } else if env.notice() {
            id.clone_into(&mut self.shown.lock().unwrap_or_else(PoisonError::into_inner));
            log!("host: Google Play registration - offered in a Windows notification");
            Reply::Shown
        } else {
            log!("host: Google Play registration - no notification-area icon, Android shows its own notification");
            Reply::NotShown
        }
    }
}

/// Serves Android's registration helper until `stop` with the host's [`Registration::global`]
/// state (`RunRegistration`). Administrator (the Host Compute Service).
pub fn run(stop: &StopToken, env: &WindowsRegistration) {
    wsa_hyperv::serve(
        wsa_proto::registration::PORT,
        "Android registration helper",
        |socket, _| Registration::global().serve(socket, env),
        stop,
    );
}

#[cfg(test)]
mod tests;
