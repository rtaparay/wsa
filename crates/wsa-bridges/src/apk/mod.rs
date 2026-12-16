// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Installing and managing Android apps from Windows, without developer mode or adb. Port of
//! `legacy/src/apk/Transfer.{h,cpp}` (namespace `WN::Apk`) and `legacy/src/core/ApkStore.{h,cpp}`
//! (namespace `WN::Core::ApkStore`: ported by `wsa-core` as [`wsa_core::apk_store`], re-exported
//! here as [`store`]); the vsock format is [`wsa_proto::apk`].
//!
//! ```text
//!   WSA-Rust.exe (the user's, not elevated) --named pipe--> background host (elevated)
//!     --Hyper-V socket, vsock port "WSAP"--> wsa-elevated in Android --> the package manager
//! ```
//!
//! The background host only relays ([`run_relay`]): it finds the VM (starting Android when it is
//! not running), connects, and passes the bytes both ways. It never opens a file for the client:
//! the client reads the app itself and sends its bytes. Elevated and without a host (an unsigned
//! build), the client connects to Android itself. The pipe is `\\.\pipe\WSA-Rust.Apk.<session>`
//! (the C++ named it `WSA-Next.Apk.<session>`; both ends are this app, so the name follows
//! [`crate::PRODUCT`]).
//!
//! | C++ | Rust |
//! |---|---|
//! | `Install` | [`install`] |
//! | `QueryInstalled` | [`query_installed`] (pure part [`parse_installed`]) |
//! | `ListApps` | [`list_apps`] (pure part [`parse_app_list`]) |
//! | `UninstallApp`, `ClearAppData` | [`uninstall_app`], [`clear_app_data`] |
//! | `RefreshGooglePlay` | [`refresh_google_play`] (pure part [`parse_google_answer`]) |
//! | `ApplyDeveloperMode` | [`apply_developer_mode`] |
//! | `LauncherApps`, `LauncherAppsIn` | [`wsa_core::apps_in_windows`] (re-exported) |
//! | `ReconcileLauncherApps` | [`reconcile_launcher_apps`] |
//! | `HostListening`, `RunRelay`, `Relay`, `PipeSecurity` | [`host_listening`], [`run_relay`] / [`run_relay_on`], [`pipe_security`] |
//! | `Channel`, `PipeChannel`, `SocketChannel`, `OpenChannel`, `ReadAnswer`, `Request` | [`Channel`] and the private helpers |
//! | `Install::StartAndroid`, `AndroidAppTraces`, ... (wsa-core) | the [`ApkHost`] trait |
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;

use wsa_hyperv::StopToken;
use wsa_lang::Catalog;
use wsa_lang::ids::{
    IDS_APK_BUSY, IDS_APK_LOST, IDS_APK_NO_ANDROID, IDS_APK_NO_HOST, IDS_CANCELED, IDS_VIRT_OFF, IDS_X64_ON_ARM64,
};
use wsa_proto::apk::{FileKind, InstallFile, InstallHeader, RequestKind, Status};
use wsa_win::settings::Store;

use crate::io::Duplex;

mod launcher;
mod pipe;

pub use pipe::{PipeChannel, host_listening, own_session, pipe_name, pipe_security, run_relay, run_relay_on};
pub use wsa_core::apk_store as store;
pub use wsa_core::apps_in_windows::{LauncherApp, launcher_apps, launcher_apps_in, shortcut_package};

/// Client -> host on the pipe, first: an installation (may start Android).
pub const INSTALL_REQUEST: u8 = b'I';
/// Client -> host on the pipe, first: a question (only an Android that runs is asked).
pub const QUERY_REQUEST: u8 = b'Q';
/// Host -> client before the relay: Android is being started.
pub const STARTING: u8 = b'A';
/// Host -> client before the relay: connected.
pub const CONNECTED: u8 = b'C';
/// Host -> client before the relay: Android not reached.
pub const NO_ANDROID: u8 = b'N';
/// How long Android may take to listen when started now (a cold boot).
pub const BOOT_LIMIT_MS: u32 = 180_000;
/// How long Android may take to listen when it already runs.
pub const RUNNING_LIMIT_MS: u32 = 60_000;
/// A question takes only an Android that listens at once.
pub const QUERY_LIMIT_MS: u32 = 3000;
/// How long a second installation waits for the first one to end.
pub const BUSY_WAIT_MS: u32 = 30_000;
/// The Google Play row's setting (see [`crate::registration::ANSWER_SETTING`]).
pub use crate::registration::ANSWER_SETTING;

/// Where an installation is (`Stage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Connecting to the host or to Android.
    Connecting,
    /// Android is being started.
    StartingAndroid,
    /// Sending the files (done, total bytes).
    Sending,
    /// Every byte arrived; the package manager installs them.
    Installing,
}

/// Why a request failed; the text is a string of the catalog, or Android's own message.
#[derive(Debug)]
#[non_exhaustive]
pub enum ApkError {
    /// The connection to Android was lost (`IDS_APK_LOST`).
    Lost,
    /// Another app is being installed (`IDS_APK_BUSY`).
    Busy,
    /// Android could not be reached (`IDS_APK_NO_ANDROID`).
    NoAndroid,
    /// No background host takes installations, and this process is not elevated (`IDS_APK_NO_HOST`).
    NoHost,
    /// The stop was requested (`IDS_CANCELED`).
    Canceled,
    /// An x64 build on an ARM64 PC: no VM can run (`IDS_X64_ON_ARM64`).
    X64OnArm64,
    /// Virtualization is off in the firmware (`IDS_VIRT_OFF`).
    VirtualizationOff,
    /// Android refused and said why (the package manager's message).
    Android(String),
    /// The app's file could not be read.
    Read(wsa_apk::Error),
}

impl ApkError {
    /// The text in the language of `catalog`.
    #[must_use]
    pub fn message(&self, catalog: &Catalog<'_>) -> String {
        let id = match self {
            Self::Lost => IDS_APK_LOST,
            Self::Busy => IDS_APK_BUSY,
            Self::NoAndroid => IDS_APK_NO_ANDROID,
            Self::NoHost => IDS_APK_NO_HOST,
            Self::Canceled => IDS_CANCELED,
            Self::X64OnArm64 => IDS_X64_ON_ARM64,
            Self::VirtualizationOff => IDS_VIRT_OFF,
            Self::Android(text) => return text.clone(),
            Self::Read(e) => return e.to_string(),
        };
        catalog.get(id).into_owned()
    }

    fn lost_or_canceled(stop: &StopToken) -> Self {
        if stop.is_stopped() { Self::Canceled } else { Self::Lost }
    }
}

impl std::fmt::Display for ApkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let english = wsa_lang::English::builtin();
        f.write_str(&self.message(&Catalog::english_only(english)))
    }
}

impl std::error::Error for ApkError {}

/// One end of a request: the host's pipe, or vsock "WSAP" straight to Android.
pub trait Channel: Send + Sync {
    /// Writes all of `data`; false when it failed or was cancelled.
    fn write(&self, data: &[u8]) -> bool;
    /// Fills `buf`; false when the other end went or it was cancelled.
    fn read(&self, buf: &mut [u8]) -> bool;
    /// From another thread: the blocked call returns false.
    fn cancel(&self);
}

/// A [`Duplex`] stream as a [`Channel`] (`SocketChannel`).
#[derive(Debug)]
pub struct DuplexChannel<D>(pub D);

impl<D: Duplex> Channel for DuplexChannel<D> {
    fn write(&self, data: &[u8]) -> bool {
        data.chunks(1 << 20).all(|chunk| crate::io::write_all(&self.0, chunk))
    }
    fn read(&self, buf: &mut [u8]) -> bool {
        crate::io::read_exact(&self.0, buf)
    }
    fn cancel(&self) {
        self.0.abort();
    }
}

/// What the app side needs from the rest of the app (`Install::*`, `Guest::*`; the install side
/// belongs to `wsa-core`).
pub trait ApkHost: Sync {
    /// A connection to wsa-elevated's "WSAP".
    type Stream: Duplex + 'static;
    /// WSA's VM runs (`Guest::FindWsaVm`).
    fn vm_running(&self) -> bool;
    /// `Install::StartAndroid`.
    fn start_android(&self);
    /// `Install::X64BuildOnArm64`: no VM can run.
    fn x64_build_on_arm64(&self) -> bool;
    /// `Install::VirtualizationOffInFirmware`.
    fn virtualization_off_in_firmware(&self) -> bool;
    /// `Guest::ConnectWhenReady(WSAP, stop, limit_ms, start)`.
    fn connect_android(&self, stop: &StopToken, limit_ms: u32, start: &dyn Fn()) -> Option<Self::Stream>;
    /// This process is elevated (it may connect to Android itself).
    fn is_elevated(&self) -> bool;
    /// The background host's pipe of this session.
    fn pipe_name(&self) -> String {
        pipe_name(own_session())
    }
    /// `Install::AndroidAppTraces`: packages with WsaClient records.
    fn android_app_traces(&self) -> Vec<String>;
    /// `Install::RemoveAndroidAppTraces`.
    fn remove_android_app_traces(&self, package: &str);
    /// The app's settings (`HKCU\Software\KVC\WSA`).
    fn store(&self) -> &Store;
}

/// A request header and its package name (files follow for an installation).
fn head(kind: RequestKind, count: u32, package: &str) -> Vec<u8> {
    let mut out = InstallHeader::new(kind, count, package.len() as u32).encode().to_vec();
    out.extend_from_slice(package.as_bytes());
    out
}

/// One installation file's record and name.
fn file_entry(obb: bool, name: &str, size: u64) -> Vec<u8> {
    let kind = if obb { FileKind::Obb } else { FileKind::Apk };
    let mut out = InstallFile {
        kind: kind.raw(),
        name_length: name.len() as u32,
        size,
    }
    .encode()
    .to_vec();
    out.extend_from_slice(name.as_bytes());
    out
}

/// Reads one answer's status, length and text (any status).
fn read_status(channel: &dyn Channel) -> Option<(u8, String)> {
    let mut status = [0u8; 1];
    let mut length = [0u8; 2];
    if !channel.read(&mut status) || !channel.read(&mut length) {
        return None;
    }
    let mut text = vec![0u8; usize::from(u16::from_le_bytes(length))];
    if !text.is_empty() && !channel.read(&mut text) {
        return None;
    }
    Some((status[0], String::from_utf8_lossy(&text).into_owned()))
}

/// `ReadAnswer`: a status byte (`Received` first, once every byte arrived), its length, its text.
fn read_answer(
    channel: &dyn Channel,
    progress: &mut dyn FnMut(Stage, u64, u64),
    total: u64,
) -> Result<String, ApkError> {
    let mut status = [0u8; 1];
    if !channel.read(&mut status) {
        return Err(ApkError::Lost);
    }
    if status[0] == Status::Received.raw() {
        progress(Stage::Installing, total, total);
        if !channel.read(&mut status) {
            return Err(ApkError::Lost);
        }
    }
    let mut length = [0u8; 2];
    if !channel.read(&mut length) {
        return Err(ApkError::Lost);
    }
    let mut message = vec![0u8; usize::from(u16::from_le_bytes(length))];
    if !message.is_empty() && !channel.read(&mut message) {
        return Err(ApkError::Lost);
    }
    let text = String::from_utf8_lossy(&message).into_owned();
    if status[0] == Status::Done.raw() {
        Ok(text)
    } else if text.is_empty() {
        Err(ApkError::Lost)
    } else {
        Err(ApkError::Android(text))
    }
}

/// `OpenChannel`: through the host's pipe, which relays it, or - elevated and without a host - over
/// vsock. A query does not wait for another installation and never starts Android.
fn open_channel<H: ApkHost>(
    query: bool,
    progress: &mut dyn FnMut(Stage, u64, u64),
    total: u64,
    stop: &StopToken,
    host: &H,
) -> Result<Box<dyn Channel>, ApkError> {
    // No virtual machine can run at all: say why now instead of waiting out Android's start.
    if !query && host.x64_build_on_arm64() {
        return Err(ApkError::X64OnArm64);
    }
    if !query && host.virtualization_off_in_firmware() {
        return Err(ApkError::VirtualizationOff);
    }
    match pipe::open_client(&host.pipe_name(), !query) {
        Ok(Some(channel)) => {
            let channel = Arc::new(channel);
            let _cancel = {
                let c = Arc::clone(&channel);
                stop.on_stop(move || c.cancel())
            };
            if !channel.write(&[if query { QUERY_REQUEST } else { INSTALL_REQUEST }]) {
                return Err(ApkError::Lost);
            }
            loop {
                let mut c = [0u8; 1];
                if !channel.read(&mut c) {
                    return Err(ApkError::lost_or_canceled(stop));
                }
                match c[0] {
                    CONNECTED => break,
                    STARTING => progress(Stage::StartingAndroid, 0, total),
                    _ => return Err(ApkError::NoAndroid),
                }
            }
            drop(_cancel);
            let channel = Arc::try_unwrap(channel).map_err(|_| ApkError::Lost)?;
            return Ok(Box::new(channel));
        }
        Ok(None) => {}
        Err(e) => return Err(e),
    }
    if !host.is_elevated() {
        return Err(ApkError::NoHost);
    }
    let running = host.vm_running();
    if query && !running {
        return Err(ApkError::NoAndroid);
    }
    let limit = if query {
        QUERY_LIMIT_MS
    } else if running {
        RUNNING_LIMIT_MS
    } else {
        BOOT_LIMIT_MS
    };
    let progress = RefCell::new(progress);
    let stream = host.connect_android(stop, limit, &|| {
        if query {
            return;
        }
        (progress.borrow_mut())(Stage::StartingAndroid, 0, total);
        host.start_android();
    });
    match stream {
        Some(s) => Ok(Box::new(DuplexChannel(s))),
        None if stop.is_stopped() => Err(ApkError::Canceled),
        None => Err(ApkError::NoAndroid),
    }
}

/// The installed version of a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledVersion {
    /// `versionCode`.
    pub code: u64,
    /// `versionName`.
    pub name: String,
}

/// A query's answer (`"<versionCode>\n<versionName>"` with `Done`): `(version, known)`. `known`
/// false: no answer (Android still starting, an older release); true and `None`: not installed.
#[must_use]
pub fn parse_installed(status: u8, text: &str) -> (Option<InstalledVersion>, bool) {
    if status == Status::NotInstalled.raw() {
        return (None, true);
    }
    if status != Status::Done.raw() {
        return (None, false);
    }
    let (code, name) = text.split_once('\n').map_or((text, ""), |(c, n)| (c, n));
    if code.is_empty() || code.len() > 19 || !code.bytes().all(|c| c.is_ascii_digit()) {
        return (None, false);
    }
    let Ok(code) = code.parse() else { return (None, false) };
    (
        Some(InstalledVersion {
            code,
            name: name.to_owned(),
        }),
        true,
    )
}

/// The version of `package` installed in Android, asked only while Android runs (WSA is not
/// started for it) and without waiting for another installation (`QueryInstalled`):
/// `(version, known)` as [`parse_installed`]; `known` is false without an answer.
pub fn query_installed<H: ApkHost>(package: &str, host: &H) -> (Option<InstalledVersion>, bool) {
    let stop = StopToken::never();
    let Ok(channel) = open_channel(true, &mut |_, _, _| {}, 0, &stop, host) else {
        return (None, false);
    };
    if !channel.write(&head(RequestKind::Query, 0, package)) {
        return (None, false);
    }
    match read_status(&*channel) {
        Some((status, text)) => parse_installed(status, &text),
        None => (None, false),
    }
}

/// `Request`: one request without files; its answer's text. `start_android` false: asked like a
/// version query, only from an Android that runs now.
fn request<H: ApkHost>(
    kind: RequestKind,
    package: &str,
    stop: &StopToken,
    start_android: bool,
    host: &H,
) -> Result<String, ApkError> {
    let channel: Arc<dyn Channel> = Arc::from(open_channel(!start_android, &mut |_, _, _| {}, 0, stop, host)?);
    let _cancel = {
        let c = Arc::clone(&channel);
        stop.on_stop(move || c.cancel())
    };
    if !channel.write(&head(kind, 0, package)) {
        return Err(ApkError::lost_or_canceled(stop));
    }
    read_answer(&*channel, &mut |_, _, _| {}, 0)
}

/// One of the user's apps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppEntry {
    /// Its package.
    pub package: String,
    /// Its `versionCode`.
    pub version_code: u64,
    /// From WSA's Start menu shortcut of the app, else as Android names it.
    pub label: String,
}

/// `wcstoull(text, &rest, 10)`: leading white space, an optional sign, decimal digits (saturating);
/// the value and what follows. Without digits: 0 and the whole text.
fn wcstoull(text: &str) -> (u64, &str) {
    let trimmed = text.trim_start();
    let (negative, unsigned) = match trimmed.as_bytes().first() {
        Some(b'-') => (true, &trimmed[1..]),
        Some(b'+') => (false, &trimmed[1..]),
        _ => (false, trimmed),
    };
    let digits = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return (0, text);
    }
    let mut value: u64 = 0;
    let mut overflow = false;
    for c in unsigned[..digits].bytes() {
        match value.checked_mul(10).and_then(|v| v.checked_add(u64::from(c - b'0'))) {
            Some(v) => value = v,
            None => overflow = true,
        }
    }
    let value = if overflow {
        u64::MAX
    } else if negative {
        value.wrapping_neg()
    } else {
        value
    };
    (value, &unsigned[digits..])
}

/// The answer of a list (`"<package> <versionCode> <label>"` lines; older Android releases send no
/// label), each app labelled as its Start menu shortcut, else as Android names it (not when that is
/// the package itself), sorted by label (or package) without case, ordinally (`ListApps`).
#[must_use]
pub fn parse_app_list(text: &str, shortcuts: &[LauncherApp]) -> Vec<AppEntry> {
    let mut apps = Vec::new();
    for line in text.split('\n') {
        if line.is_empty() {
            continue;
        }
        let (package, rest) = line.split_once(' ').map_or((line, None), |(p, r)| (p, Some(r)));
        let mut app = AppEntry {
            package: package.to_owned(),
            version_code: 0,
            label: String::new(),
        };
        let mut named = String::new();
        if let Some(rest) = rest {
            let (code, after) = wcstoull(rest);
            app.version_code = code;
            if let Some(label) = after.strip_prefix(' ') {
                label.clone_into(&mut named);
            }
        }
        for s in shortcuts {
            if s.package == app.package {
                app.label.clone_from(&s.label); // as the Start menu shows it
            }
        }
        if app.label.is_empty() && named != app.package {
            app.label = named; // Android's own
        }
        apps.push(app);
    }
    apps.sort_by(|a, b| {
        let x = if a.label.is_empty() { &a.package } else { &a.label };
        let y = if b.label.is_empty() { &b.package } else { &b.label };
        launcher::compare_ordinal_ignore_case(x, y)
    });
    apps
}

/// The user's apps (not the image's), for `apps` / `uninstall-apk` / `clear-data` and the apps
/// panel (`ListApps`). Android is started when it is not running, as for an installation - unless
/// `start_android` is false (the panel): then an Android that does not run is an error.
pub fn list_apps<H: ApkHost>(stop: &StopToken, start_android: bool, host: &H) -> Result<Vec<AppEntry>, ApkError> {
    let text = request(RequestKind::List, "", stop, start_android, host)?;
    Ok(parse_app_list(&text, &launcher_apps()))
}

/// The packages of an `InstalledPackages` answer (pm's `package:<name>` lines, CR LF allowed);
/// `None` when a line is not one (an empty or partial answer must never remove anything).
#[must_use]
pub fn parse_installed_packages(text: &str) -> Option<HashSet<String>> {
    let mut packages = HashSet::new();
    let mut remaining = text;
    while !remaining.is_empty() {
        let (line, rest) = remaining.split_once('\n').unwrap_or((remaining, ""));
        let line = line.strip_suffix('\r').unwrap_or(line);
        let name = line.strip_prefix("package:").filter(|n| !n.is_empty())?;
        packages.insert(name.to_owned());
        remaining = rest;
    }
    Some(packages)
}

/// While Android runs, removes WSA shortcuts and WsaClient's other records whose packages are
/// absent from its complete package list (`ReconcileLauncherApps`). Never starts Android.
pub fn reconcile_launcher_apps<H: ApkHost>(apps: &mut Vec<LauncherApp>, stop: &StopToken, host: &H) {
    // Read before Android is asked: WsaClient writes an app's records only once its package is
    // installed, so a record read here whose package the answer lacks is a removed app's.
    let traces = host.android_app_traces();
    if traces.is_empty() && !apps.iter().any(|a| a.wsa_alias) {
        return;
    }
    let Ok(answer) = request(RequestKind::InstalledPackages, "", stop, false, host) else {
        return;
    };
    if stop.is_stopped() {
        return;
    }
    let Some(packages) = parse_installed_packages(&answer) else {
        return;
    };
    // Settings is always installed. An empty or partial answer must never remove anything.
    if !packages.contains("com.android.settings") {
        return;
    }
    apps.retain(|app| {
        if stop.is_stopped() || !app.wsa_alias || packages.contains(&app.package) {
            return true;
        }
        launcher::delete_shortcut(app);
        false
    });
    for package in &traces {
        if !stop.is_stopped() && !packages.contains(package) {
            host.remove_android_app_traces(package);
        }
    }
}

/// Uninstalls `package`; the package manager's message (`UninstallApp`). The guest may finish
/// without WsaClient removing its Start menu link and its "Installed apps" entry (#40): they go too.
pub fn uninstall_app<H: ApkHost>(package: &str, stop: &StopToken, host: &H) -> Result<String, ApkError> {
    let answer = request(RequestKind::Uninstall, package, stop, true, host)?;
    for app in launcher_apps() {
        if app.wsa_alias && app.package == package {
            launcher::delete_shortcut(&app);
        }
    }
    host.remove_android_app_traces(package);
    Ok(answer)
}

/// Clears the data of `package`; the package manager's message (`ClearAppData`).
pub fn clear_app_data<H: ApkHost>(package: &str, stop: &StopToken, host: &H) -> Result<String, ApkError> {
    request(RequestKind::Clear, package, stop, true, host)
}

/// Google's answer for this device's ID at the check-in a refresh starts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoogleAnswer {
    /// The device ID that checked in; empty from an Android release that does not tell.
    pub id: String,
    /// Google lets the ID in now.
    pub allowed: bool,
    /// Allowed: until when, ms since 1970 (0 unknown).
    pub until: u64,
}

/// A refresh's answer (`"name=value\n"` lines: `android_id`, `uncertified_status`,
/// `uncertified_status_expiration_time_ms`) at `now_ms`. No ID (or not 1..=20 digits), or no
/// status at all, is no answer (the default).
#[must_use]
pub fn parse_google_answer(text: &str, now_ms: u64) -> GoogleAnswer {
    let field = |name: &str| -> String {
        for line in text.split('\n') {
            if line.len() > name.len() && line.starts_with(name) && line.as_bytes()[name.len()] == b'=' {
                return line[name.len() + 1..].to_owned();
            }
        }
        String::new()
    };
    let id = field("android_id");
    if id.is_empty() || id.len() > 20 || !id.bytes().all(|c| c.is_ascii_digit()) {
        return GoogleAnswer::default();
    }
    // No status at all is no answer: what Google means without one was never seen. A refusal is a
    // status other than 1, or a 1 whose time is up.
    let status = field("uncertified_status");
    if status.is_empty() {
        return GoogleAnswer::default();
    }
    let until = field("uncertified_status_expiration_time_ms");
    let mut until = if until.is_empty() { 0 } else { wcstoull(&until).0 };
    let allowed = status == "1" && (until == 0 || until > now_ms);
    if !allowed {
        until = 0;
    }
    GoogleAnswer { id, allowed, until }
}

/// The setting of a Google answer: `"<digest> <1|0> <until>"`.
#[must_use]
pub fn google_answer_setting(answer: &GoogleAnswer) -> String {
    format!(
        "{} {} {}",
        crate::registration::google_play_id_digest(&answer.id),
        u8::from(answer.allowed),
        answer.until
    )
}

/// Has Play services check in with Google at once, then stops Google Play Store and Play services
/// and clears only their local compliance verdicts; remembers Google's answer for the Google Play
/// row of the window and of `status` (`RefreshGooglePlay`).
pub fn refresh_google_play<H: ApkHost>(stop: &StopToken, host: &H) -> Result<GoogleAnswer, ApkError> {
    let text = request(RequestKind::RefreshGooglePlay, "", stop, true, host)?;
    let answer = parse_google_answer(&text, crate::sys::unix_ms_now());
    if answer.id.is_empty() {
        return Ok(answer);
    }
    let _ = host.store().write(ANSWER_SETTING, &google_answer_setting(&answer));
    crate::hooks::host_changed(); // an open window shows it, also when the command line refreshed
    Ok(answer)
}

/// WSA's developer mode applied to a running Android at once, as WSA's own switch does it. False
/// when Android does not run or is still starting, or its release has no such request
/// (`ApplyDeveloperMode`). Never starts Android.
pub fn apply_developer_mode<H: ApkHost>(enabled: bool, host: &H) -> bool {
    let stop = StopToken::never();
    let Ok(channel) = open_channel(true, &mut |_, _, _| {}, 0, &stop, host) else {
        return false;
    };
    let header = InstallHeader::developer(enabled).encode();
    channel.write(&header) && read_status(&*channel).is_some_and(|(status, _)| status == Status::Done.raw())
}

/// Writes a part's bytes to the channel as `Bundle::copy_part` reads them; marks the channel
/// broken (and fails) on a stop or a failed write (the `Copy` callback of `Install`).
struct PartWriter<'a> {
    channel: &'a dyn Channel,
    stop: &'a StopToken,
    broken: bool,
    done: &'a mut u64,
    total: u64,
    progress: &'a mut dyn FnMut(Stage, u64, u64),
}

impl std::io::Write for PartWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.stop.is_stopped() || !self.channel.write(buf) {
            self.broken = true;
            return Err(std::io::Error::other("the channel to Android is broken"));
        }
        *self.done += buf.len() as u64;
        (self.progress)(Stage::Sending, *self.done, self.total);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Installs (or updates) the app of `bundle`; the package manager's message when it is installed
/// (`Install`).
pub fn install<R: std::io::Read + std::io::Seek, H: ApkHost>(
    bundle: &mut wsa_apk::Bundle<R>,
    progress: &mut dyn FnMut(Stage, u64, u64),
    stop: &StopToken,
    host: &H,
) -> Result<String, ApkError> {
    progress(Stage::Connecting, 0, 0);
    let info = bundle.info().clone();
    let total = info.total_bytes();
    let channel: Arc<dyn Channel> = Arc::from(open_channel(false, progress, total, stop, host)?);
    let _cancel = {
        let c = Arc::clone(&channel);
        stop.on_stop(move || c.cancel())
    };
    if !channel.write(&head(RequestKind::Install, info.parts.len() as u32, &info.package)) {
        return Err(ApkError::lost_or_canceled(stop));
    }
    let mut done = 0u64;
    progress(Stage::Sending, 0, total);
    for part in &info.parts {
        let mut broken = !channel.write(&file_entry(part.obb, &part.name, part.size));
        if !broken {
            let mut writer = PartWriter {
                channel: &*channel,
                stop,
                broken: false,
                done: &mut done,
                total,
                progress,
            };
            let copied = bundle.copy_part(part, &mut writer);
            broken = writer.broken;
            if let Err(e) = copied
                && !broken
            {
                return Err(ApkError::Read(e)); // the file could not be read
            }
        }
        if broken {
            if stop.is_stopped() {
                return Err(ApkError::lost_or_canceled(stop));
            }
            return read_answer(&*channel, progress, total); // Android refused and said why, or is gone
        }
    }
    read_answer(&*channel, progress, total)
}

/// The real [`ApkHost`]: Hyper-V sockets into WSA's VM, and `wsa-core` for Android's start, the
/// checks before it and WsaClient's records.
#[derive(Debug, Clone)]
pub struct WsaApkHost {
    /// The app's settings (`Store::user()`: `HKCU\Software\KVC\WSA`).
    pub store: Store,
}

impl Default for WsaApkHost {
    fn default() -> Self {
        Self { store: Store::user() }
    }
}

impl ApkHost for WsaApkHost {
    type Stream = wsa_hyperv::HvSocket;
    fn vm_running(&self) -> bool {
        wsa_hyperv::find_wsa_vm().is_some()
    }
    fn start_android(&self) {
        let _ = wsa_core::launch::start_android();
    }
    fn x64_build_on_arm64(&self) -> bool {
        wsa_core::processes::x64_build_on_arm64()
    }
    fn virtualization_off_in_firmware(&self) -> bool {
        wsa_core::processes::virtualization_off_in_firmware()
    }
    fn connect_android(&self, stop: &StopToken, limit_ms: u32, start: &dyn Fn()) -> Option<Self::Stream> {
        wsa_hyperv::connect_when_ready(wsa_proto::apk::PORT, stop, limit_ms, start)
    }
    fn is_elevated(&self) -> bool {
        wsa_win::system::is_elevated()
    }
    fn android_app_traces(&self) -> Vec<String> {
        wsa_core::traces::android_app_traces()
    }
    fn remove_android_app_traces(&self, package: &str) {
        wsa_core::traces::remove_android_app_traces(package);
    }
    fn store(&self) -> &Store {
        &self.store
    }
}

#[cfg(test)]
mod tests;
