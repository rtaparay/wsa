// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Installing and updating (port of `legacy/src/core/Install.{h,cpp}`): compares the release
//! manifest with what is installed, downloads the changed components (resumable) while the
//! previous one unpacks, unpacks each to `<name>.new`, switches only when everything unpacked (WSA
//! stopped, all renames at once: a failure or a cancellation leaves the previous release as it
//! was), then prepares Windows and registers the package.
//!
//! ```text
//! <folder>\                      install folder (default %ProgramFiles%\WSA)
//!   AppxManifest.xml, WsaClient\  ...   the Windows part ("windows" component)
//!   system.vhdx, vendor.vhdx ...        Android disks
//!   Tools\kernel, Tools\initrd.img      boot files
//!   wsa-rust.json                       installed components (id -> packedSha256, entries)
//!   .download\                          compressed downloads in progress
//! ```
use crate::config::{
    DOWNLOAD_ATTEMPTS, DOWNLOAD_FOLDER, ENABLED_DEVELOPER_MODE, ENABLED_VMP, EXE_NAME, FILES_SHORTCUT_SETTING,
    MIN_WINDOWS_BUILD, PATCH_FROM_BUILD, SEND_TO_SETTING, STATE_FILE,
};
use crate::package::{OtherRegistration, PackageInfo};
use crate::paths::{equivalent, host_folder};
use crate::progress::{Meter, Progress};
use crate::system::SystemInfo;
use crate::text::{Level, Message, Result, msg, path_arg};
use crate::unpack::Staged;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use wsa_hyperv::{StopSource, StopToken};
use wsa_lang::ids::*;
use wsa_manifest::{Component, ComponentKind, InstalledState, Manifest, Plan, PlanOptions};
use wsa_win::settings::Store;

/// Overall progress: downloads 0-80 %, unpacking 80-97 %, Windows registration 97-100 %.
const DOWNLOAD_SHARE: i32 = 800;
const UNPACK_SHARE: i32 = 170;

/// What an installation does (`Options`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub folder: PathBuf,
    /// False: files only (tests, offline preparation).
    pub register_package: bool,
    /// Keep the .zst files after unpacking.
    pub keep_downloads: bool,
    /// Install a release older than the installed one (Roll back, --older).
    pub allow_older: bool,
}

impl Options {
    /// Into `folder`, registering the package, downloads removed, no going back.
    #[must_use]
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
            register_package: true,
            keep_downloads: false,
            allow_older: false,
        }
    }
}

/// The callbacks of a running job (`Callbacks`): progress and log come from two threads at once
/// (downloading and unpacking), `confirm` asks the person (true = yes), `localize` gives the text
/// of a message in the interface language (for the names of Start menu entries).
#[derive(Clone, Copy)]
pub struct Callbacks<'a> {
    pub progress: &'a (dyn Fn(&Progress) + Sync),
    pub log: &'a (dyn Fn(Level, Message) + Sync),
    pub confirm: &'a (dyn Fn(&Message) -> bool + Sync),
    pub localize: &'a (dyn Fn(&Message) -> String + Sync),
}

impl std::fmt::Debug for Callbacks<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Callbacks").finish_non_exhaustive()
    }
}

/// English text of a message: a [`Callbacks::localize`] for the command line.
#[must_use]
pub fn english(message: &Message) -> String {
    message.to_string()
}

/// What an installation did (`Outcome`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Virtual Machine Platform was just enabled.
    pub restart_needed: bool,
    /// Components written.
    pub installed: u32,
}

fn state_path(folder: &Path) -> PathBuf {
    folder.join(STATE_FILE)
}

/// The installed state of `folder` (`ReadState`): empty when missing or not JSON.
#[must_use]
pub fn read_state(folder: &Path) -> InstalledState {
    std::fs::read(state_path(folder)).map_or_else(|_| InstalledState::default(), |b| InstalledState::parse(&b))
}

/// Writes `wsa-rust.json` through `wsa-rust.json.new` (`WriteState`).
pub fn write_state(folder: &Path, state: &InstalledState) -> Result<()> {
    let path = state_path(folder);
    let mut temp = path.clone().into_os_string();
    temp.push(".new");
    let temp = PathBuf::from(temp);
    std::fs::write(&temp, state.to_json()).map_err(|_| msg!(IDS_CANNOT_CREATE_FILE, path_arg(&temp)))?;
    crate::sys::move_file(
        &temp,
        Some(&path),
        crate::sys::MOVEFILE_REPLACE_EXISTING | crate::sys::MOVEFILE_WRITE_THROUGH,
    )
    .map_err(|code| Message::error(msg!(IDS_CTX_REPLACE, path_arg(&path)), code))
}

/// The name a component is shown with: an archive's "<id> files", a file's file name (`TargetName`).
#[must_use]
pub fn target_name(c: &Component) -> Message {
    if c.kind == ComponentKind::Archive {
        msg!(IDS_COMPONENT_WINDOWS, &c.id)
    } else {
        Message::Plain(
            Path::new(&c.target)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        )
    }
}

/// First element of a path relative to the install folder ("Tools/kernel" -> "Tools"; "." -> "").
#[must_use]
pub fn top_level(relative: &str) -> String {
    relative
        .split(['/', '\\'])
        .find(|p| !p.is_empty() && *p != ".")
        .unwrap_or("")
        .to_owned()
}

/// What a component wrote into the folder: its target's first element, or for an archive unpacked
/// into the folder itself every top-level entry of the archive (`EntriesOf`).
#[must_use]
pub fn entries_of(c: &Component, archive_top: Option<&BTreeSet<String>>) -> Vec<String> {
    let top = top_level(&c.target);
    match archive_top {
        Some(names) if top.is_empty() => names.iter().cloned().collect(),
        _ => vec![top],
    }
}

/// What has to be downloaded into `folder` (`MakePlan`): optional components only when `system`
/// needs them.
#[must_use]
pub fn make_plan<'m>(manifest: &'m Manifest, state: &InstalledState, system: &SystemInfo, folder: &Path) -> Plan<'m> {
    wsa_manifest::plan(
        manifest,
        state,
        &PlanOptions {
            needs_patch: system.needs_patch(),
        },
        |relative| folder.join(relative).exists(),
    )
}

/// The checks before anything is downloaded, in the C++ order: this executable new enough, Windows
/// 11, not x64 on ARM64, the release's minimum build, and an official release for an official
/// executable (`official_exe`). Ok(true) for an official release, Ok(false) for an unofficial one
/// that may be installed (with a warning).
pub fn preflight(manifest: &Manifest, system: &SystemInfo, app_too_old: bool, official_exe: bool) -> Result<bool> {
    if app_too_old {
        let minimum = manifest
            .app
            .as_ref()
            .and_then(|a| a.minimum.clone())
            .unwrap_or_default();
        return Err(msg!(IDS_APP_TOO_OLD, &manifest.version, minimum));
    }
    if !system.supported() {
        return Err(msg!(IDS_WINDOWS_TOO_OLD, system.build, MIN_WINDOWS_BUILD));
    }
    if system.x64_on_arm64 {
        return Err(Message::Id(IDS_X64_ON_ARM64));
    }
    if manifest.min_windows_build > system.build {
        return Err(msg!(IDS_WINDOWS_TOO_OLD, system.build, manifest.min_windows_build));
    }
    if manifest.official {
        Ok(true)
    } else if official_exe {
        Err(msg!(IDS_RELEASE_UNOFFICIAL, &manifest.source))
    } else {
        Ok(false)
    }
}

/// What to do about the WSA registration found before registering ours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegistrationStep {
    /// Nothing registered, or ours from this folder.
    None,
    /// Registered from a folder that is gone: removed first, Android data kept (#1).
    RemoveBroken,
    /// WSA from the Microsoft Store: replaced after the person agrees.
    ReplaceStore { version: String },
    /// Another unpacked WSA (same identity): ours takes its place.
    ReplacesOther { location: PathBuf },
}

/// The decision on the registration found (the C++ branches before `InstallDependencies`).
#[must_use]
pub fn registration_step(
    package: Option<&PackageInfo>,
    folder: &Path,
    same: impl Fn(&Path, &Path) -> bool,
) -> RegistrationStep {
    match package {
        None => RegistrationStep::None,
        Some(p) if p.location.as_os_str().is_empty() => RegistrationStep::RemoveBroken,
        Some(p) if !p.development_mode => RegistrationStep::ReplaceStore {
            version: p.version.clone(),
        },
        Some(p) if !same(&p.location, folder) => RegistrationStep::ReplacesOther {
            location: p.location.clone(),
        },
        Some(_) => RegistrationStep::None,
    }
}

/// WSA registered for another Windows user only: whether this installation may update it from
/// `folder` (it must be the same folder), and the refusal otherwise.
pub fn other_user_check(other: &OtherRegistration, folder: &Path, same: impl Fn(&Path, &Path) -> bool) -> Result<()> {
    if !same(&other.location, folder) {
        return Err(msg!(IDS_OTHER_USER_FOLDER, &other.user, path_arg(&other.location)));
    }
    Ok(())
}

/// Free bytes on the volume of `folder` or its first existing parent; unknown counts as plenty.
fn free_bytes(folder: &Path) -> u64 {
    let mut probe = Some(folder);
    while let Some(p) = probe {
        if p.exists() {
            return crate::sys::free_bytes(p).unwrap_or(u64::MAX);
        }
        probe = p.parent().filter(|q| !q.as_os_str().is_empty());
    }
    u64::MAX
}

/// Replaces `target` with a copy of `source`; a running `target` (the host) is renamed out of the
/// way first and deleted now or at the next restart (`ReplaceFile`).
pub fn replace_file(source: &Path, target: &Path) -> Result<()> {
    let mut old = target.as_os_str().to_owned();
    old.push(".old");
    let old = PathBuf::from(old);
    let existed = target.exists();
    if existed {
        crate::sys::move_file(target, Some(&old), crate::sys::MOVEFILE_REPLACE_EXISTING)
            .map_err(|code| Message::error(msg!(IDS_CTX_REPLACE, path_arg(target)), code))?;
    }
    if let Err(e) = std::fs::copy(source, target) {
        // The logon task points at `target`: put the previous file back.
        if existed {
            let _ = crate::sys::move_file(&old, Some(target), crate::sys::MOVEFILE_REPLACE_EXISTING);
        }
        return Err(Message::error(
            msg!(IDS_CANNOT_CREATE_FILE, path_arg(target)),
            e.raw_os_error().unwrap_or(0) as u32,
        ));
    }
    if old.exists() && std::fs::remove_file(&old).is_err() {
        let _ = crate::sys::move_file(&old, None, crate::sys::MOVEFILE_DELAY_UNTIL_REBOOT);
    }
    Ok(())
}

/// The executable and its language files into the host folder (`%ProgramFiles%\WSA`), wherever
/// Android is; then the logon task and the host restarted from there, for the current user only
/// (`this_user`). Start with Windows is turned on by a first installation only (#78): an update
/// keeps the logon task the user left, and a host that was not running stays stopped
/// (`InstallHost`).
fn install_host(folder: &Path, state: &mut InstalledState, this_user: bool, update: bool) -> Result<()> {
    let host = host_folder();
    let _ = std::fs::create_dir_all(&host);
    let me = wsa_win::system::module_path();
    let host_exe = host.join(EXE_NAME);
    if !equivalent(&me, &host_exe) && crate::setup::setup_product().is_none() {
        replace_file(&me, &host_exe)?;
        if let Some(languages) = me.parent().map(|p| p.join("language"))
            && languages.is_dir()
        {
            let _ = std::fs::create_dir_all(host.join("language"));
            for entry in std::fs::read_dir(&languages).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "lng") {
                    let _ = replace_file(&path, &host.join("language").join(entry.file_name()));
                }
            }
        }
    }
    crate::processes::cancel_pending_deletions(&host); // left by an older removal before this installation
    if equivalent(folder, &host) {
        state
            .entries
            .insert("host".into(), vec![EXE_NAME.into(), "language".into()]);
        write_state(folder, state)?;
    }
    if !this_user {
        return Ok(());
    }
    if !update || crate::hooks::host_autostart_enabled() {
        crate::hooks::host_set_autostart(true)?; // the task runs this executable
    } else if !crate::hooks::host_running() {
        return Ok(());
    }
    crate::hooks::host_restart()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What both stages report under one lock (C++ `ui`).
struct Ui<'a, 'm> {
    meter: Meter<'a>,
    /// The meter shows the downloads.
    downloading: bool,
    /// The component being unpacked and its step.
    unpacking: Option<(&'m Component, i32)>,
    /// Bytes of components unpacked completely.
    unpacked_before: u64,
}

/// The unpacking stage's results.
#[derive(Default)]
struct Unpacked<'m> {
    error: Option<Message>,
    staged: Staged,
    entries: BTreeMap<String, Vec<String>>,
    /// Disks whose digest the unpacking has just checked.
    digested: Vec<&'m Component>,
}

/// The queue between the two stages.
struct Queue<'m> {
    items: Mutex<(VecDeque<&'m Component>, bool)>,
    ready: Condvar,
}

/// Installs or updates `manifest` into `options.folder` (`Run`).
#[allow(clippy::too_many_lines)]
pub fn run<'m>(manifest: &'m Manifest, options: &Options, cb: &Callbacks<'_>, stop: &StopToken) -> Result<Outcome> {
    let mut outcome = Outcome::default();
    let log = |level: Level, text: Message| (cb.log)(level, text);
    let folder = options.folder.as_path();
    let downloads = folder.join(DOWNLOAD_FOLDER);
    let ui: Mutex<Ui<'_, 'm>> = Mutex::new(Ui {
        meter: Meter::new(cb.progress),
        downloading: true,
        unpacking: None,
        unpacked_before: 0,
    });
    let phase = |text: Message, permille: i32| lock(&ui).meter.phase(text, permille);

    // --- What this Windows has, what has to be installed -----------------------------------
    phase(Message::Id(IDS_PHASE_CHECKING), -1);
    if crate::update::app_too_old(manifest) {
        preflight(manifest, &SystemInfo::default(), true, false)?;
    }
    let system = crate::system::inspect();
    if stop.is_stopped() {
        return Err(Message::Id(IDS_CANCELED)); // Cancel while Windows was read
    }
    log(Level::Info, msg!(IDS_LOG_WINDOWS, system.version()));
    // An official executable installs official releases only; a build from the sources installs
    // any release, with a warning.
    let official = preflight(manifest, &system, false, wsa_win::signature::official())?;
    if official {
        log(Level::Info, Message::Id(IDS_LOG_RELEASE_OFFICIAL));
    } else {
        log(Level::Warning, Message::Id(IDS_LOG_RELEASE_UNSIGNED));
    }

    let mut state = read_state(folder);
    let update = state.is_installed();
    let plan = make_plan(manifest, &state, &system, folder);
    if plan.older && !options.allow_older {
        return Err(msg!(IDS_RELEASE_OLDER, &manifest.version, &state.version));
    }
    if plan.up_to_date() {
        log(Level::Info, msg!(IDS_LOG_UP_TO_DATE, &manifest.version));
    } else {
        log(
            Level::Info,
            msg!(
                IDS_LOG_PLAN,
                &manifest.version,
                wsa_net::format_bytes(plan.download_bytes),
                wsa_net::format_bytes(plan.disk_bytes)
            ),
        );
    }
    // Downloads and unpacked disks live on the same volume at the same time (briefly).
    let free = free_bytes(folder);
    let needed = plan.download_bytes.saturating_add(plan.disk_bytes);
    if needed > free {
        return Err(msg!(
            IDS_NO_SPACE,
            wsa_net::format_bytes(needed),
            wsa_net::format_bytes(free)
        ));
    }

    // WSA registered for another Windows user only: from this folder the installation updates the
    // files for that user; from another folder it cannot be done here. Their running WSA is never
    // cut off.
    let for_other_user = system.package.is_none() && system.other_user.is_some();
    if let Some(other) = system.other_user.as_ref().filter(|_| for_other_user) {
        other_user_check(other, folder, equivalent)?;
        if wsa_hyperv::find_wsa_vm().is_some() {
            return Err(msg!(IDS_OTHER_USER_RUNNING, &other.user));
        }
        log(Level::Info, msg!(IDS_LOG_OTHER_USER, &other.user));
    }

    // --- Downloads and unpacking, overlapped (WSA may keep running meanwhile) ---------------
    let order = plan.download_order();
    let steps = order.len() as i32;
    let unpack_total = order.iter().map(|c| c.size).sum::<u64>().max(1);
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let unpack_permille = |bytes: u64| (f64::from(UNPACK_SHARE) * bytes as f64 / unpack_total as f64) as i32;
    let report = |level: Level, text: Message| {
        let _guard = lock(&ui);
        log(level, text);
    };
    let unpacked_bytes = AtomicU64::new(0);
    let abort = StopSource::new(); // the user's Cancel, a failed download or a failed unpack
    let forward = {
        let abort = abort.clone();
        stop.on_stop(move || {
            abort.request_stop();
        })
    };
    let abort_token = abort.token();
    let queue: Queue<'m> = Queue {
        items: Mutex::new((VecDeque::new(), false)),
        ready: Condvar::new(),
    };
    let results: Mutex<Unpacked<'m>> = Mutex::new(Unpacked::default());

    let unpack_one = |c: &'m Component, step: i32| -> Result<()> {
        {
            let mut ui = lock(&ui);
            ui.unpacking = Some((c, step));
            if !ui.downloading {
                ui.meter.step(msg!(IDS_PHASE_UNPACK, target_name(c)), step, steps);
            }
        }
        let mut progress = |done: u64, total: u64| {
            let mut ui = lock(&ui);
            unpacked_bytes.store(ui.unpacked_before + done, Ordering::SeqCst);
            if !ui.downloading {
                let base = DOWNLOAD_SHARE + unpack_permille(ui.unpacked_before);
                ui.meter.bytes(done, total, base, unpack_permille(c.size));
            }
        };
        let zst = downloads.join(format!("{}.zst", c.id));
        if c.kind == ComponentKind::Archive {
            let r = crate::unpack::unpack_archive(&zst, folder, &c.target, c.size, &mut progress, &abort_token)
                .map_err(|e| msg!(IDS_UNPACK_FAILED, target_name(c), e))?;
            report(
                Level::Success,
                msg!(
                    IDS_LOG_UNPACKED_ARCHIVE,
                    target_name(c),
                    r.files,
                    wsa_net::format_bytes(r.bytes)
                ),
            );
            let mut results = lock(&results);
            results.entries.insert(c.id.clone(), entries_of(c, Some(&r.top_level)));
            results.staged.append(r.staged);
        } else {
            let r = crate::unpack::unpack_file(&zst, folder, &c.target, c.size, c.sha256, &mut progress, &abort_token)
                .map_err(|e| msg!(IDS_UNPACK_FAILED, target_name(c), e))?;
            report(
                Level::Success,
                msg!(IDS_LOG_UNPACKED, target_name(c), wsa_net::format_bytes(r.bytes)),
            );
            let mut results = lock(&results);
            results.entries.insert(c.id.clone(), entries_of(c, None));
            results.staged.append(r.staged);
            if c.sha256.is_some() {
                results.digested.push(c);
            }
        }
        let mut ui = lock(&ui);
        ui.unpacked_before += c.size;
        unpacked_bytes.store(ui.unpacked_before, Ordering::SeqCst);
        ui.unpacking = None;
        Ok(())
    };
    let close = || {
        lock(&queue.items).1 = true;
        queue.ready.notify_all();
    };

    let downloaded: Result<()> = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            for step in 1.. {
                let c = {
                    let mut items = lock(&queue.items);
                    loop {
                        if let Some(c) = items.0.pop_front() {
                            break c;
                        }
                        if items.1 {
                            return; // closed: all done, or stopped
                        }
                        items = queue.ready.wait(items).unwrap_or_else(PoisonError::into_inner);
                    }
                };
                if abort.is_stopped() {
                    return;
                }
                if let Err(e) = unpack_one(c, step) {
                    lock(&results).error = Some(e);
                    abort.request_stop(); // ends the download that runs meanwhile
                    return;
                }
            }
        });
        let mut downloaded_before = 0u64;
        for (index, c) in order.iter().enumerate() {
            if abort.is_stopped() {
                break;
            }
            {
                let mut ui = lock(&ui);
                ui.meter
                    .step(msg!(IDS_PHASE_DOWNLOAD, target_name(c)), index as i32 + 1, steps);
                log(
                    Level::Info,
                    msg!(IDS_LOG_DOWNLOAD, &c.url, wsa_net::format_bytes(c.packed_size)),
                );
            }
            let before = downloaded_before;
            let all = plan.download_bytes.max(1);
            #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
            let (base, share) = (
                (f64::from(DOWNLOAD_SHARE) * before as f64 / all as f64) as i32,
                (f64::from(DOWNLOAD_SHARE) * c.packed_size as f64 / all as f64) as i32,
            );
            let r = wsa_net::download(
                &c.url,
                &downloads.join(format!("{}.zst", c.id)),
                c.packed_size,
                &c.packed_sha256.to_hex(),
                DOWNLOAD_ATTEMPTS,
                &mut |done, total| {
                    let mut ui = lock(&ui);
                    let unpacked = unpacked_bytes.load(Ordering::SeqCst);
                    ui.meter.bytes(done, total, base + unpack_permille(unpacked), share);
                },
                &mut |event| report(Level::Info, Message::from(event)),
                &abort_token,
            );
            if let Err(e) = r {
                // A failed unpack stops the download that runs meanwhile; its error explains it best.
                let stopped = abort.is_stopped();
                abort.request_stop();
                close();
                let _ = worker.join();
                if stop.is_stopped() {
                    return Err(Message::Id(IDS_CANCELED));
                }
                if stopped && let Some(unpack_error) = lock(&results).error.take() {
                    return Err(unpack_error);
                }
                return Err(msg!(IDS_DOWNLOAD_FAILED, target_name(c), Message::Net(e)));
            }
            downloaded_before += c.packed_size;
            report(Level::Success, msg!(IDS_LOG_VERIFIED, target_name(c)));
            lock(&queue.items).0.push_back(c);
            queue.ready.notify_one();
        }
        {
            // The downloads are done: the meter follows the unpacking that is left.
            let mut ui = lock(&ui);
            ui.downloading = false;
            if let Some((c, step)) = ui.unpacking {
                ui.meter.step(msg!(IDS_PHASE_UNPACK, target_name(c)), step, steps);
            }
        }
        close();
        let _ = worker.join();
        Ok(())
    });
    // Every way out of the stage above stopped the unpacking and joined the worker.
    abort.request_stop();
    drop(forward);
    downloaded?;
    if stop.is_stopped() {
        return Err(Message::Id(IDS_CANCELED));
    }
    let Unpacked {
        error,
        mut staged,
        mut entries,
        digested,
    } = std::mem::take(&mut *lock(&results));
    if let Some(error) = error {
        return Err(error);
    }

    // --- The switch: WSA must not use the disks while they are replaced ---------------------
    if steps > 0 {
        if system.package.is_some() {
            log(Level::Info, Message::Id(IDS_LOG_SHUTDOWN));
            let _ = crate::processes::stop();
        } else if for_other_user && wsa_hyperv::find_wsa_vm().is_some() {
            let user = system.other_user.as_ref().map(|o| o.user.clone()).unwrap_or_default();
            return Err(msg!(IDS_OTHER_USER_RUNNING, user)); // started meanwhile
        }
        crate::processes::release_folder(folder);
        phase(Message::Id(IDS_PHASE_SWITCH), DOWNLOAD_SHARE + UNPACK_SHARE);
        staged.commit()?;
        // The host checks the installed disks by their digests, taken here while unpacking: handed
        // on only where nobody but an administrator could have changed the files since.
        if crate::paths::admin_only_folder(folder) {
            for c in &digested {
                if let Some(sha) = c.sha256 {
                    crate::release::remember(&folder.join(&c.target), &sha.to_hex());
                }
            }
        }
    }
    for item in plan.items.iter().filter(|i| i.needed) {
        let c = item.component;
        state
            .entries
            .insert(c.id.clone(), entries.remove(&c.id).unwrap_or_default());
        state.components.insert(c.id.clone(), c.packed_sha256.to_hex());
        outcome.installed += 1;
    }
    state.version.clone_from(&manifest.version);
    state.source.clone_from(&manifest.source);
    write_state(folder, &state)?; // the files have switched
    if !options.keep_downloads {
        for item in plan.items.iter().filter(|i| i.needed) {
            let _ = std::fs::remove_file(downloads.join(format!("{}.zst", item.component.id)));
        }
        let _ = std::fs::remove_dir(&downloads); // only when empty
    }
    // The signed manifest stays with the release: the background host checks the images by it.
    crate::release::record(folder, manifest)?;
    if manifest.official {
        state.entries.insert(
            "release".into(),
            vec![
                wsa_manifest::INSTALLED_MANIFEST.into(),
                wsa_manifest::INSTALLED_CATALOG.into(),
            ],
        );
    } else {
        state.entries.remove("release");
    }
    write_state(folder, &state)?;
    if !options.register_package {
        phase(Message::Id(IDS_PHASE_DONE), 1000);
        return Ok(outcome);
    }
    if for_other_user {
        // Their registration and logon task stay; the host's files in Program Files are shared.
        if let Err(e) = install_host(folder, &mut state, false, update) {
            log(Level::Warning, e);
        }
        let user = system.other_user.as_ref().map(|o| o.user.clone()).unwrap_or_default();
        log(Level::Success, msg!(IDS_LOG_OTHER_USER_DONE, &manifest.version, user));
        phase(Message::Id(IDS_PHASE_DONE), 1000);
        return Ok(outcome);
    }
    register(manifest, folder, &system, &mut state, update, steps, cb, &mut outcome)?;
    phase(Message::Id(IDS_PHASE_DONE), 1000);
    Ok(outcome)
}

/// The Windows part of [`run`]: developer mode, Virtual Machine Platform, the package, the host
/// and the Start menu entries.
#[allow(clippy::too_many_arguments)]
fn register(
    manifest: &Manifest,
    folder: &Path,
    system: &SystemInfo,
    state: &mut InstalledState,
    update: bool,
    steps: i32,
    cb: &Callbacks<'_>,
    outcome: &mut Outcome,
) -> Result<()> {
    let log = |level: Level, text: Message| (cb.log)(level, text);
    (cb.progress)(&Progress {
        phase: Message::Id(IDS_PHASE_REGISTER),
        permille: DOWNLOAD_SHARE + UNPACK_SHARE,
        ..Progress::default()
    });
    let settings = Store::user();
    if !system.developer_mode {
        if !(cb.confirm)(&Message::Id(IDS_ASK_DEVMODE)) {
            return Err(Message::Id(IDS_CANCELED));
        }
        crate::system::enable_developer_mode()?;
        let _ = settings.write_dword(ENABLED_DEVELOPER_MODE, 1);
        log(Level::Success, Message::Id(IDS_LOG_DEVMODE));
    }
    if system.virtualization_off {
        log(Level::Warning, Message::Id(IDS_VIRT_OFF)); // installs anyway: it is the BIOS's turn
    }
    if system.virtual_machine_platform == Some(false) {
        if !(cb.confirm)(&Message::Id(IDS_ASK_VMP)) {
            return Err(Message::Id(IDS_CANCELED));
        }
        let restart = crate::system::enable_virtual_machine_platform(&mut |t| log(Level::Info, t))?;
        let _ = settings.write_dword(ENABLED_VMP, 1);
        outcome.restart_needed = restart;
    }
    match registration_step(system.package.as_ref(), folder, equivalent) {
        RegistrationStep::RemoveBroken => {
            log(Level::Warning, Message::Id(IDS_LOG_BROKEN_REGISTRATION));
            if let Some(package) = &system.package {
                crate::package::unregister(package, true)?;
            }
        }
        RegistrationStep::ReplaceStore { version } => {
            if !(cb.confirm)(&msg!(IDS_ASK_REPLACE_STORE, version)) {
                return Err(Message::Id(IDS_CANCELED));
            }
            if let Some(package) = &system.package {
                crate::package::unregister(package, true)?;
            }
            log(Level::Info, Message::Id(IDS_LOG_STORE_REMOVED));
        }
        RegistrationStep::ReplacesOther { location } => log(Level::Info, msg!(IDS_LOG_REPLACES, path_arg(&location))),
        RegistrationStep::None => {}
    }
    // A reinstall that replaced nothing did not shut WSA down above; registering while WSA runs
    // fails (0x80070020), so WSA goes down here too.
    if steps == 0 && system.package.is_some() && wsa_hyperv::find_wsa_vm().is_some() {
        log(Level::Info, Message::Id(IDS_LOG_SHUTDOWN));
        let _ = crate::processes::stop();
    }
    let mut info = |t: Message| log(Level::Info, t);
    crate::package::install_dependencies(folder, &mut info)?;
    if let Err(e) = crate::package::register(folder, &mut info) {
        // Windows may refuse to move a registration to another folder: the old one goes with its
        // data kept and ours is registered.
        let current = crate::package::find_wsa();
        let Some(current) = current.filter(|c| c.development_mode && !equivalent(&c.location, folder)) else {
            return Err(e);
        };
        log(Level::Warning, msg!(IDS_LOG_REREGISTER, e));
        crate::package::unregister(&current, true)?;
        crate::package::register(folder, &mut info)?;
    }
    log(Level::Success, msg!(IDS_LOG_REGISTERED, &manifest.version));
    crate::package::default_wsa_settings(); // a new WSA starts without its diagnostics question
    if system.build >= PATCH_FROM_BUILD && !crate::system::wsa_client_patched(folder) {
        log(Level::Warning, msg!(IDS_LOG_PATCH_NEEDED, system.build));
    }
    // The background host starts at logon with the highest privileges, so it runs from a folder
    // only administrators can change.
    match install_host(folder, state, true, update) {
        Err(e) => log(Level::Warning, e),
        Ok(()) if crate::hooks::host_autostart_enabled() => log(Level::Success, Message::Id(IDS_LOG_HOST_INSTALLED)),
        Ok(()) => {}
    }
    // Android's own Settings and Files in the Start menu (icons 1 and 2 of the installed
    // executable), and "Send to > Android app" (#93).
    let host_exe = host_folder().join(EXE_NAME);
    let icon_file = if host_exe.exists() {
        host_exe
    } else {
        wsa_win::system::module_path()
    };
    let name = (cb.localize)(&Message::Id(IDS_START_ANDROID_SETTINGS));
    match crate::traces::create_system_app_shortcut(crate::traces::ANDROID_SETTINGS_PACKAGE, &name, &icon_file, 1) {
        Ok(()) => log(Level::Info, msg!(IDS_LOG_SETTINGS_SHORTCUT, name)),
        Err(e) => log(Level::Warning, e),
    }
    let files = (cb.localize)(&Message::Id(IDS_START_ANDROID_FILES));
    match crate::traces::create_system_app_shortcut(crate::traces::ANDROID_FILES_PACKAGE, &files, &icon_file, 2) {
        Ok(()) => {
            let _ = settings.write_dword(FILES_SHORTCUT_SETTING, 1);
            log(Level::Info, msg!(IDS_LOG_FILES_SHORTCUT, files));
        }
        Err(e) => log(Level::Warning, e),
    }
    let send_to = (cb.localize)(&Message::Id(IDS_SENDTO_ANDROID_APP));
    match crate::traces::create_send_to_shortcut(&send_to, &icon_file) {
        Ok(()) => {
            let _ = settings.write_dword(SEND_TO_SETTING, 1);
            log(Level::Info, msg!(IDS_LOG_SENDTO_SHORTCUT, send_to));
        }
        Err(e) => log(Level::Warning, e),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unpack::tests::{scratch, tar, zstd_raw};
    use wsa_manifest::Sha256Digest;

    fn component(id: &str, kind: ComponentKind, target: &str) -> Component {
        Component {
            id: id.into(),
            kind,
            target: target.into(),
            url: String::new(),
            packed_size: 1,
            packed_sha256: Sha256Digest([0; 32]),
            sha256: None,
            size: 1,
            version: String::new(),
            optional: false,
        }
    }

    #[test]
    fn names_and_entries() {
        let archive = component("windows", ComponentKind::Archive, ".");
        let kernel = component("kernel", ComponentKind::File, "Tools/kernel");
        assert_eq!(target_name(&archive), msg!(IDS_COMPONENT_WINDOWS, "windows"));
        assert_eq!(target_name(&kernel), Message::from("kernel"));
        assert_eq!(top_level("Tools/kernel"), "Tools");
        assert_eq!(top_level("./a/b"), "a");
        assert_eq!(top_level("."), "");
        let top: BTreeSet<String> = ["AppxManifest.xml".to_owned(), "WsaClient".to_owned()].into();
        assert_eq!(entries_of(&archive, Some(&top)), ["AppxManifest.xml", "WsaClient"]);
        assert_eq!(entries_of(&kernel, None), ["Tools"]);
        assert_eq!(
            entries_of(&component("w", ComponentKind::Archive, "Sub"), Some(&top)),
            ["Sub"]
        );
        assert_eq!(entries_of(&archive, None), [""]);
    }

    fn manifest_with(official: bool, min_build: u32, minimum: Option<&str>) -> Manifest {
        let app = minimum.map_or(String::new(), |m| {
            format!(
                r#", "app": {{"version": "0.5.0", "url": "x.msi", "size": 1, "sha256": "{}", "minimum": "{m}"}}"#,
                "1".repeat(64)
            )
        });
        let text = format!(
            r#"{{"format": 1, "version": "15.0.2", "arch": "{}", "minWindowsBuild": {min_build}, "components": [
              {{"id": "kernel", "kind": "file", "target": "Tools/kernel", "url": "k.zst", "packedSize": 1, "packedSha256": "{}"}}]{app}}}"#,
            wsa_manifest::HOST_ARCH,
            "0".repeat(64)
        );
        let mut m = wsa_manifest::parse(text.as_bytes()).unwrap();
        m.official = official;
        m.source = "https://example.invalid/manifest.json".into();
        m
    }

    #[test]
    fn preflight_in_order() {
        let win11 = SystemInfo {
            build: 26100,
            ..SystemInfo::default()
        };
        let m = manifest_with(true, 22000, Some("9.0.0"));
        assert_eq!(
            preflight(&m, &win11, true, true).unwrap_err(),
            msg!(IDS_APP_TOO_OLD, "15.0.2", "9.0.0")
        );
        let win10 = SystemInfo {
            build: 19045,
            ..SystemInfo::default()
        };
        assert_eq!(
            preflight(&m, &win10, false, true).unwrap_err(),
            msg!(IDS_WINDOWS_TOO_OLD, 19045u32, 22000u32)
        );
        let arm = SystemInfo {
            build: 26100,
            x64_on_arm64: true,
            ..SystemInfo::default()
        };
        assert_eq!(
            preflight(&m, &arm, false, true).unwrap_err(),
            Message::Id(IDS_X64_ON_ARM64)
        );
        let newer = manifest_with(true, 27000, None);
        assert_eq!(
            preflight(&newer, &win11, false, true).unwrap_err(),
            msg!(IDS_WINDOWS_TOO_OLD, 26100u32, 27000u32)
        );
        assert_eq!(preflight(&m, &win11, false, true), Ok(true));
        let unofficial = manifest_with(false, 0, None);
        assert_eq!(
            preflight(&unofficial, &win11, false, true).unwrap_err(),
            msg!(IDS_RELEASE_UNOFFICIAL, "https://example.invalid/manifest.json")
        );
        assert_eq!(preflight(&unofficial, &win11, false, false), Ok(false));
    }

    #[test]
    fn registration_decisions() {
        let folder = Path::new(r"C:\Program Files\WSA");
        let same = |a: &Path, b: &Path| a == b;
        assert_eq!(registration_step(None, folder, same), RegistrationStep::None);
        let mut p = PackageInfo {
            full_name: "x".into(),
            version: "2407.40000.4.0".into(),
            location: PathBuf::new(),
            development_mode: true,
        };
        assert_eq!(
            registration_step(Some(&p), folder, same),
            RegistrationStep::RemoveBroken
        );
        p.location = PathBuf::from(r"C:\Program Files\WindowsApps\x");
        p.development_mode = false;
        assert_eq!(
            registration_step(Some(&p), folder, same),
            RegistrationStep::ReplaceStore {
                version: "2407.40000.4.0".into()
            }
        );
        p.development_mode = true;
        assert!(matches!(
            registration_step(Some(&p), folder, same),
            RegistrationStep::ReplacesOther { .. }
        ));
        p.location = folder.to_path_buf();
        assert_eq!(registration_step(Some(&p), folder, same), RegistrationStep::None);
        let other = OtherRegistration {
            user: "Ana".into(),
            location: PathBuf::from(r"D:\WSA"),
        };
        assert!(other_user_check(&other, folder, same).is_err());
        assert!(other_user_check(&other, Path::new(r"D:\WSA"), same).is_ok());
    }

    #[test]
    fn state_round_trip_and_replace() {
        let dir = scratch("state");
        assert_eq!(read_state(&dir), InstalledState::default());
        let mut state = InstalledState {
            version: "15.0.1".into(),
            ..Default::default()
        };
        state.components.insert("kernel".into(), "a".repeat(64));
        write_state(&dir, &state).unwrap();
        assert_eq!(read_state(&dir), state);
        assert!(!dir.join("wsa-rust.json.new").exists());
        std::fs::write(dir.join("src"), b"new").unwrap();
        std::fs::write(dir.join("dst"), b"old").unwrap();
        replace_file(&dir.join("src"), &dir.join("dst")).unwrap();
        assert_eq!(std::fs::read(dir.join("dst")).unwrap(), b"new");
        assert!(!dir.join("dst.old").exists());
        assert!(replace_file(&dir.join("missing"), &dir.join("dst")).is_err());
        assert_eq!(std::fs::read(dir.join("dst")).unwrap(), b"new"); // put back
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_counts_present_components() {
        let dir = scratch("plan");
        let text = format!(
            r#"{{"format": 1, "version": "15.0.2", "arch": "{}", "components": [
              {{"id": "kernel", "kind": "file", "target": "Tools/kernel", "url": "k.zst", "packedSize": 5, "packedSha256": "{z}", "size": 7}},
              {{"id": "windows", "kind": "archive", "target": ".", "url": "w.zst", "packedSize": 3, "packedSha256": "{z}", "size": 4}}]}}"#,
            wsa_manifest::HOST_ARCH,
            z = "0".repeat(64)
        );
        let m = wsa_manifest::parse(text.as_bytes()).unwrap();
        let mut state = InstalledState::default();
        state.components.insert("kernel".into(), "0".repeat(64));
        state.components.insert("windows".into(), "0".repeat(64));
        let system = SystemInfo::default();
        let plan = make_plan(&m, &state, &system, &dir);
        assert_eq!((plan.download_bytes, plan.disk_bytes), (8, 11));
        std::fs::create_dir_all(dir.join("Tools")).unwrap();
        std::fs::write(dir.join("Tools").join("kernel"), b"k").unwrap();
        std::fs::write(dir.join("AppxManifest.xml"), b"<Package/>").unwrap();
        assert!(make_plan(&m, &state, &system, &dir).up_to_date());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpack_messages_name_the_component() {
        // The worker wraps unpack errors as "<name>: <error>".
        let archive = component("windows", ComponentKind::Archive, ".");
        let e = msg!(IDS_UNPACK_FAILED, target_name(&archive), Message::Id(IDS_CANCELED));
        assert!(e.to_string().contains("windows"));
        // And the fixtures of the unpacker still build archives the installer can unpack.
        let dir = scratch("fixture");
        std::fs::write(dir.join("w.zst"), zstd_raw(&tar(&[("AppxManifest.xml", b"x")]))).unwrap();
        let r = crate::unpack::unpack_archive(&dir.join("w.zst"), &dir, ".", 0, &mut |_, _| {}, &StopToken::never())
            .unwrap();
        assert_eq!(entries_of(&archive, Some(&r.top_level)), ["AppxManifest.xml"]);
        drop(r);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "runs a real installation: inspects Windows, downloads, may register the WSA package and stop WSA"]
    fn installs_a_release_into_a_folder() {
        let url = std::env::var("WSA_CORE_MANIFEST").expect("WSA_CORE_MANIFEST");
        let folder = std::env::var("WSA_CORE_FOLDER").expect("WSA_CORE_FOLDER (never the real install folder)");
        let manifest = crate::release::load_manifest_default(&url, &StopToken::never()).unwrap();
        let progress = |_: &Progress| {};
        let log = |level: Level, m: Message| eprintln!("{level:?}: {m}");
        let confirm = |_: &Message| false;
        let cb = Callbacks {
            progress: &progress,
            log: &log,
            confirm: &confirm,
            localize: &english,
        };
        let mut options = Options::new(folder);
        options.register_package = false;
        run(&manifest, &options, &cb, &StopToken::never()).unwrap();
    }
}
