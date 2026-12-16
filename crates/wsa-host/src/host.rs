// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The body of "host --background" (`RunBackground` of `legacy/src/host/Host.cpp`): one process of
//! the user's session that checks the installed release, runs the bridges as their settings say,
//! shows the notification icon, and ends when it is told to.
//!
//! One instance per session (a named mutex, [`crate::names`]). The window and the command line
//! control it through named events ([`crate::control`]); the logon task ([`crate::task`]) starts it
//! at logon with the highest privileges, which the bridges need. Closing the window does not stop
//! it: Android keeps its Bluetooth and fingerprint.
use crate::bridge::{Bridge, Supervisor};
use crate::log::log;
use crate::names::Names;
use crate::settings::HostSettings;
use crate::sys::{self, Event, OwnedMutex};
use crate::tray::Tray;
use crate::{control, events};
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::Arc;
use wsa_bridges::registration::{ID_KNOWN_SETTING, Registration};
use wsa_core::config::{EXE_NAME, FILES_SHORTCUT_SETTING, PRODUCT, SEND_TO_SETTING};
use wsa_core::{release, traces};
use wsa_lang::ids::{IDS_SENDTO_ANDROID_APP, IDS_START_ANDROID_FILES};
use wsa_lang::{Catalog, English};
use wsa_win::com::ComApartment;
use wsa_win::release::{ReleaseState, set_host_verdict};
use wsa_win::settings::Store;

/// Ended as asked, or another instance serves this session.
pub const EXIT_OK: i32 = 0;
/// The host's kernel objects could not be made.
pub const EXIT_FAILED: i32 = 1;
/// Not an official build.
pub const EXIT_UNOFFICIAL_APP: i32 = 3;
/// The installed Android is not an official release.
pub const EXIT_UNOFFICIAL_RELEASE: i32 = 4;

/// How long a new host waits for the mutex when somebody has it: a window that looked whether a
/// host runs, or a host that is ending.
const TAKE_OVER_MS: u32 = 1000;

/// What the host needs from the app.
#[derive(Debug, Clone, Copy)]
pub struct HostOptions {
    /// The user's language, for the icon and the shortcuts (`Text::UseSaved`).
    pub catalog: &'static Catalog<'static>,
    /// Android's Bluetooth is connected (`Bt::AndroidConnected`), for the icon's tooltip.
    pub bluetooth_connected: fn() -> bool,
}

impl HostOptions {
    /// English texts.
    #[must_use]
    pub fn english(bluetooth_connected: fn() -> bool) -> Self {
        static ENGLISH: std::sync::OnceLock<Catalog<'static>> = std::sync::OnceLock::new();
        Self {
            catalog: ENGLISH.get_or_init(|| Catalog::english_only(English::builtin())),
            bluetooth_connected,
        }
    }
}

/// The kernel objects of a running host; its mutex belongs to the thread that made this.
#[derive(Debug)]
pub(crate) struct Instance {
    pub(crate) stop: Arc<Event>,
    pub(crate) reload: Event,
    _mutex: OwnedMutex,
}

/// Why there is no [`Instance`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NoInstance {
    AnotherRuns,
    Failed,
}

impl Instance {
    pub(crate) fn acquire(names: &Names) -> Result<Self, NoInstance> {
        // A mutex that cannot be made is another's too, as in the C++.
        let mutex = OwnedMutex::acquire(&names.mutex, TAKE_OVER_MS).ok_or(NoInstance::AnotherRuns)?;
        let stop = Event::create(true, Some(&names.stop)).ok_or(NoInstance::Failed)?;
        let reload = Event::create(false, Some(&names.reload)).ok_or(NoInstance::Failed)?;
        stop.reset(); // the host before may not have closed it yet
        Ok(Self {
            stop: Arc::new(stop),
            reload,
            _mutex: mutex,
        })
    }
}

/// Runs the host until it is told to stop; the process's exit code. Returns at once when another
/// instance already runs. [`crate::install_hooks`] first.
#[must_use]
pub fn run_background(options: HostOptions, bridges: Vec<Bridge>) -> i32 {
    if sys::in_session_zero() {
        log!("host: not started in session 0 (a service or an ssh logon): the host runs in the user's session");
        return EXIT_OK;
    }
    let names = Names::local();
    let instance = match Instance::acquire(&names) {
        Ok(instance) => instance,
        Err(NoInstance::AnotherRuns) => return EXIT_OK,
        Err(NoInstance::Failed) => return EXIT_FAILED,
    };
    control::set_in_host(true);
    prepare_installed_copy(options.catalog);
    if !wsa_win::signature::official_features() {
        log!(
            "host: this {EXE_NAME} is not an official build (no publisher signature): \
             Bluetooth and Windows Hello for Android are not available"
        );
        return EXIT_UNOFFICIAL_APP;
    }
    log!("host: started");
    let verdict = verify_release(&instance.stop);
    if verdict == ReleaseState::Unknown {
        return EXIT_OK; // stopped while checking
    }
    if verdict != ReleaseState::Official {
        log!(
            "host: the installed Android is {} - Bluetooth and Windows Hello are not served",
            match verdict {
                ReleaseState::Modified => "an official release changed after installing".to_owned(),
                ReleaseState::Missing => "missing".to_owned(),
                _ => format!("not an official {PRODUCT} release"),
            }
        );
        // Debug builds serve it all the same; USB stays with `bridges::official_release`.
        if !cfg!(debug_assertions) {
            return EXIT_UNOFFICIAL_RELEASE;
        }
    }

    // The window and the command line ask for the registration through this event.
    let register = Event::create(false, Some(&names.register));
    let _ = Store::user().write_dword(ID_KNOWN_SETTING, 0); // until Android hands the ID to this host
    let mut tray: Option<Tray> = None;
    serve(
        &instance,
        register.as_ref(),
        &mut Supervisor::new(bridges),
        &|| {
            // The browser is opened through Explorer's COM objects: this thread needs COM.
            let _com = ComApartment::sta();
            Registration::global().request(&crate::bridges::registration_env(0));
        },
        &mut |stopping| {
            if stopping || !HostSettings::user().tray_enabled() {
                tray = None;
            } else if tray.is_none() {
                tray = Some(Tray::show(options, Arc::clone(&instance.stop)));
            }
        },
    );
    EXIT_OK
}

/// The loop: the bridges and the icon (`follow_tray`, with true at the end) follow the settings at
/// the start and at each reload, until the stop event.
fn serve(
    instance: &Instance,
    register: Option<&Event>,
    bridges: &mut Supervisor,
    on_register: &dyn Fn(),
    follow_tray: &mut dyn FnMut(bool),
) {
    let mut events = vec![&*instance.stop, &instance.reload];
    events.extend(register);
    events::notify_host_changed();
    loop {
        bridges.follow();
        follow_tray(false);
        events::notify_host_changed();
        let mut wait = sys::wait_any(&events);
        while wait == Some(2) {
            on_register();
            wait = sys::wait_any(&events);
        }
        match wait {
            Some(1) => {}
            Some(_) => break,
            None => {
                log!(
                    "host: waiting for its events failed: {}",
                    std::io::Error::last_os_error()
                );
                break;
            }
        }
    }
    log!("host: stopping");
    follow_tray(true);
    bridges.stop();
    events::notify_host_changed();
}

/// The bridges serve an official release only, as published: the WSA package's folder must hold
/// the publisher-signed manifest and every Android disk with the digest listed in it. Digests are
/// remembered per file, so this reads the disks only after they changed. `Unknown`: told to stop.
fn verify_release(stop: &Event) -> ReleaseState {
    let _ = set_host_verdict(ReleaseState::Checking);
    events::notify_host_changed();
    let folder = wsa_core::package::find_wsa().map(|p| p.location).unwrap_or_default();
    let verdict = release::verify_installed(&folder, &|| stop.is_set());
    let _ = set_host_verdict(verdict);
    events::notify_host_changed();
    verdict
}

/// Whether both paths are the same existing file (`std::filesystem::equivalent`).
fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Run from the installed copy: what the Setup, which works in session 0, cannot do for the user.
fn prepare_installed_copy(catalog: &Catalog<'_>) {
    let folder = wsa_core::paths::host_folder();
    let exe = folder.join(EXE_NAME);
    if !same_file(&wsa_win::system::module_path(), &exe) {
        return;
    }
    // A deletion at the next start that an older version scheduled for these files (removed, then
    // installed again before a restart) must not take them.
    wsa_core::processes::cancel_pending_deletions(&folder);
    notify_file_types(&exe);
    let store = Store::user();
    // Once for this user each: "Send to > Android app" (#93; one the user deleted stays deleted)
    // and Android's Files in the Start menu (D#103).
    let once = |setting: &str, make: &dyn Fn() -> wsa_core::Result<()>| {
        if store.read_dword(setting, 0) == 0 {
            let _com = ComApartment::sta();
            if make().is_ok() {
                let _ = store.write_dword(setting, 1);
            }
        }
    };
    once(SEND_TO_SETTING, &|| {
        traces::create_send_to_shortcut(&catalog.get(IDS_SENDTO_ANDROID_APP), &exe)
    });
    once(FILES_SHORTCUT_SETTING, &|| {
        let name = catalog.get(IDS_START_ANDROID_FILES);
        traces::create_system_app_shortcut(traces::ANDROID_FILES_PACKAGE, &name, &exe, 2)
    });
}

/// The Setup registers .apk, .apks and .xapk as registry values, which Explorer does not watch, and
/// its own actions run in session 0, out of Explorer's reach. The Setup starts this host in the
/// user's session right after it: once for every executable it installs, the host tells Explorer,
/// so that the files' icons and "Open with" are current at once.
fn notify_file_types(exe: &Path) {
    const NOTIFIED: &str = "FileTypesNotified";
    let Ok(data) = std::fs::metadata(exe) else { return };
    let time = data.last_write_time();
    let stamp = time as u32 ^ (time >> 32) as u32 ^ data.file_size() as u32;
    let store = Store::user();
    if store.read_dword(NOTIFIED, 0) == stamp {
        return;
    }
    sys::notify_associations_changed();
    let _ = store.write_dword(NOTIFIED, stamp);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::tests::unique;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    #[test]
    fn one_instance_at_a_time() {
        let names = unique();
        let first = Instance::acquire(&names).unwrap();
        let other = names.clone();
        let second = std::thread::spawn(move || Instance::acquire(&other).err())
            .join()
            .unwrap();
        assert_eq!(second, Some(NoInstance::AnotherRuns));
        first.stop.set();
        drop(first);
        assert!(!Instance::acquire(&names).unwrap().stop.is_set());
    }

    /// The whole loop with a fake bridge, icon and registration, driven by the named events.
    #[test]
    fn serves_until_told_to_stop() {
        let names = unique();
        let counts: Arc<[AtomicU32; 4]> = Arc::default(); // starts, ends, registrations, icon
        let (tx, rx) = std::sync::mpsc::channel();
        let (c, n) = (Arc::clone(&counts), names.clone());
        let host = std::thread::spawn(move || {
            let instance = Instance::acquire(&n).unwrap();
            let register = Event::create(false, Some(&n.register));
            let bridge = {
                let c = Arc::clone(&c);
                Bridge::always("fake", move |stop| {
                    c[0].fetch_add(1, Ordering::SeqCst);
                    while !stop.wait_timeout(Duration::from_secs(60)) {}
                    c[1].fetch_add(1, Ordering::SeqCst);
                })
            };
            serve(
                &instance,
                register.as_ref(),
                &mut Supervisor::new(vec![bridge]),
                &|| {
                    c[2].fetch_add(1, Ordering::SeqCst);
                    tx.send("register").unwrap();
                },
                &mut |stopping| {
                    c[3].fetch_add(1, Ordering::SeqCst);
                    tx.send(if stopping { "stopping" } else { "follow" }).unwrap();
                },
            );
        });
        let next = || rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(next(), "follow");
        assert!(sys::signal(&names.register));
        assert_eq!(next(), "register");
        assert!(sys::signal(&names.reload));
        assert_eq!(next(), "follow");
        assert!(sys::wait_mutex_free(&names.mutex, 10_000, 500, || {
            sys::signal(&names.stop);
        }));
        host.join().unwrap();
        assert_eq!(next(), "stopping");
        let count = |i: usize| counts[i].load(Ordering::SeqCst);
        assert_eq!((count(0), count(1), count(2), count(3)), (1, 1, 1, 3));
    }

    #[test]
    fn same_files() {
        let exe = wsa_win::system::module_path();
        assert!(same_file(&exe, &exe));
        assert!(!same_file(&exe, Path::new(r"C:\does-not-exist.exe")));
    }
}
