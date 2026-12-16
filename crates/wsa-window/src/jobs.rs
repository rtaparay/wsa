// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What takes time: reading Windows and the release (`Refresh` of
//! `legacy/src/gui/MainWindowState.cpp`), and the jobs of `MainWindowCommands.cpp` - installing,
//! removing, stopping WSA, the app's own update, Magisk and KernelSU-Next, Android's data - each on a
//! worker thread, with what they tell the window ([`Event`], the `WM_APP_...` messages of
//! `MainWindowDetail.h`) and what the window makes of their end (`On...Done`).
//!
//! One job runs at a time ([`MainWindow::start_job`]); reading Windows and the release goes on beside
//! it. A question may stand open while something else begins (the background host asks for a restart
//! of Android), so a command that asked looks again before it starts its job.
use crate::ids;
use crate::model::{self, Job};
use crate::platform::Platform;
use crate::sys::Taskbar;
use crate::window::MainWindow;
use std::path::{Path, PathBuf};
use wsa_apk::format_bytes;
use wsa_app::google_play::{self, GooglePlay};
use wsa_app::host::{self, KERNELSU, MAGISK, RootMode};
use wsa_app::sys::user_time_text;
use wsa_app::system::{RootApk, System};
use wsa_bridges::apk::{ApkError, GoogleAnswer};
use wsa_core::install::{Callbacks, Options, Outcome};
use wsa_core::progress::{Progress, permille_of};
use wsa_core::system::SystemInfo;
use wsa_core::uninstall::{Removal, RemovalOutcome};
use wsa_core::{Level, Message, Result, backup};
use wsa_gui::text;
use wsa_gui::work::{Outbox, Reply, Worker};
use wsa_hyperv::{StopToken, VmStop};
use wsa_lang::ids::*;
use wsa_manifest::Manifest;

/// What a worker tells the window.
#[derive(Debug)]
pub enum Event {
    Refreshed(Box<Refreshed>),
    Log(Level, Message),
    Progress(Progress),
    /// The job waits for the answer.
    Confirm(Message, Reply<bool>),
    /// The job's last word. `canceled`: the user asked it to stop.
    Done {
        done: Done,
        canceled: bool,
    },
}

/// What was read about Windows and the release.
#[derive(Debug)]
pub struct Refreshed {
    pub system: SystemInfo,
    pub manifest: Result<Manifest>,
    /// The PC's Bluetooth adapter.
    pub adapter: Option<u64>,
    /// The background host starts with Windows.
    pub autostart: bool,
}

/// How a job ended.
#[derive(Debug)]
pub enum Done {
    Install(Result<Outcome>),
    Removal {
        result: Result<RemovalOutcome>,
        everything: bool,
    },
    /// WSA was stopped.
    Stop(VmStop),
    /// Windows Installer has the app's own update.
    AppUpdate(Result<()>),
    /// The APK of a root mode is here: its version.
    RootMode(RootMode, Result<String>),
    Google(std::result::Result<GoogleAnswer, ApkError>),
    /// The new backup's folder.
    Backup(Result<PathBuf>),
    Restore(Result<()>),
}

/// What a job works with, on its thread.
pub struct Task<'a> {
    /// This PC; what takes long in it ends when the user cancels.
    pub system: Box<dyn System>,
    pub platform: &'a dyn Platform,
    pub stop: &'a StopToken,
    out: &'a Outbox<Event>,
}

impl Task<'_> {
    pub fn log(&self, level: Level, text: Message) {
        self.out.post(Event::Log(level, text));
    }

    pub fn progress(&self, p: &Progress) {
        self.out.post(Event::Progress(p.clone()));
    }

    /// A download with one phase.
    fn download(&self, phase: &Message, done: u64, total: u64) {
        self.progress(&Progress {
            phase: phase.clone(),
            permille: if total == 0 {
                -1
            } else {
                permille_of(done, total, 0, 1000)
            },
            done,
            total,
            ..Progress::default()
        });
    }

    /// Asks the user; no when the window is gone.
    fn confirm(&self, question: &Message) -> bool {
        let ask = |reply| Event::Confirm(question.clone(), reply);
        self.out.ask(ask).unwrap_or(false)
    }
}

/// Text and version, size: "Downloading ... 1.2 (10.2 MB)".
fn download_phase(id: u32, version: &str, size: u64) -> Message {
    Message::Format(id, vec![version.into(), format_bytes(size).into()])
}

// ---------------------------------------------------------------------------------------------
// Reading Windows and the release
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// Reads Windows and the manifest on a worker thread (WMI, the package manager and the network
    /// block). `keep_result`: the bar goes on showing the job that just ended; otherwise it slides
    /// while reading.
    pub fn refresh(&self, keep_result: bool) {
        if self.busy() || self.refreshing.get() || self.closing.get() {
            return;
        }
        self.refreshing.set(true);
        if !keep_result {
            // Also what the last job left: its red or green bar says nothing about what comes now.
            self.reset_progress();
            self.show_in_taskbar(Taskbar::Nothing);
        }
        self.start_animation();
        self.set_status(Level::Info, text::get(IDS_STATUS_READING));
        self.update_controls();
        let url = wsa_core::update::saved_source_url_in(self.store());
        let (platform, out) = (self.platform.clone(), self.inbox.outbox());
        let reader = Worker::spawn("refresh", move |stop| {
            let _com = wsa_win::com::ComApartment::mta(); // the package manager's operations block
            let system = platform.job(stop);
            let windows = system.inspect();
            let adapter = platform.bluetooth_adapter();
            let autostart = platform.autostart_enabled();
            let manifest = if url.is_empty() {
                Err(Message::Id(IDS_CUSTOM_INVALID))
            } else {
                system.load_manifest(&url)
            };
            out.post(Event::Refreshed(Box::new(Refreshed {
                system: windows,
                manifest,
                adapter,
                autostart,
            })));
        });
        if reader.is_none() {
            self.refreshing.set(false);
            self.fail(&no_thread());
        }
        // The one before has posted its result and ended, or this one would not have begun.
        let before = self.reader.replace(reader);
        drop(before);
    }

    fn on_refreshed(&self, read: Refreshed) {
        let before = self.reader.take();
        drop(before);
        self.refreshing.set(false);
        let windows = read.system.version();
        let virtualization_off = read.system.virtualization_off;
        let (level, line) = match &read.manifest {
            Ok(m) => (
                Level::Info,
                text::format(IDS_LOG_MANIFEST, &[&m.version, &m.android, &m.variant, &m.source]),
            ),
            Err(e) => (Level::Error, text::format(IDS_STATUS_NO_MANIFEST, &[&text::render(e)])),
        };
        self.log(level, line);

        let (update, tell_host) = {
            let mut m = self.model.borrow_mut();
            m.system = Some(read.system);
            (m.manifest, m.manifest_error) = match read.manifest {
                Ok(manifest) => (Some(manifest), None),
                Err(e) => (None, Some(e)),
            };
            m.bluetooth.known = true;
            m.bluetooth.adapter = read.adapter;
            m.bluetooth.autostart = read.autostart;
            m.update_plan();
            // A newer app: the button left of "Support". What was found also goes to the background
            // host's icon (its dot), which reads it from the settings - unless "Remove everything" has
            // just deleted them.
            let mut update = String::new();
            let mut changed = false;
            if let Some(manifest) = &m.manifest {
                let newer = m.newer_app();
                update = newer.map(|app| app.version.clone()).unwrap_or_default();
                if !self.forget_settings.get() {
                    let now = google_play::unix_ms_now() / 1000;
                    changed = wsa_core::update::record_in(self.store(), manifest, &m.state, newer, now);
                }
            }
            m.app_update.clone_from(&update);
            (update, changed)
        };
        if !update.is_empty() {
            self.log(Level::Info, text::format(IDS_TRAY_APP_AVAILABLE, &[&update]));
        }
        if tell_host {
            self.platform.system().host().reload();
        }
        self.log(Level::Info, text::format(IDS_LOG_WINDOWS, &[&windows]));
        self.show_plan();
        if !self.busy() {
            self.status_from_plan(); // a job that began meanwhile has the line
        }
        self.fit_content(); // the components card grows with the release
        self.update_controls();
        self.access.children_changed(0);
        // Nothing starts without the processor's virtualization: said once, with how to turn it on.
        if virtualization_off && !self.virtualization_told.replace(true) {
            self.inform(IDS_VIRT_OFF_TITLE, &text::get(IDS_VIRT_OFF));
        }
    }
}

/// Windows gave no thread.
fn no_thread() -> Message {
    wsa_win::Error::last("CreateThread").into()
}

// ---------------------------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// What a worker says, on the window's thread.
    pub fn on_event(&self, event: Event) {
        match event {
            Event::Refreshed(read) => self.on_refreshed(*read),
            Event::Log(level, message) => {
                let text = text::render(&message);
                if matches!(level, Level::Warning | Level::Error) {
                    self.set_status(level, text.clone());
                }
                self.log(level, text);
            }
            Event::Progress(p) => {
                self.show_in_taskbar(if p.permille < 0 {
                    Taskbar::Busy
                } else {
                    Taskbar::Progress(p.permille)
                });
                self.progress.replace(p.clone());
                // Too often to read out: announce_progress says what matters.
                self.show_status(Level::Info, model::progress_text(&p));
                self.announce_progress(&p);
                self.keep_moving();
            }
            Event::Confirm(question, reply) => {
                let question = text::render(&question);
                let yes = !self.closing.get() && self.confirm(IDS_CONFIRM_HEADING, &question, IDS_CONTINUE, false);
                reply.answer(yes);
            }
            Event::Done { done, canceled } => {
                if let Some(worker) = self.worker.take() {
                    worker.join(); // that was its last step
                }
                self.on_done(done, canceled);
            }
        }
    }

    /// Runs `work` on a worker thread as the window's job; its result comes to [`Self::on_done`].
    /// False: another one runs, or the window closes.
    pub fn start_job(&self, kind: Job, name: &str, work: impl FnOnce(&Task<'_>) -> Done + Send + 'static) -> bool {
        if self.busy() || self.closing.get() {
            return false;
        }
        self.job.set(kind);
        self.reset_progress();
        self.spoken.take();
        self.update_controls();
        self.show_in_taskbar(Taskbar::Busy);
        self.start_animation();
        let (platform, out) = (self.platform.clone(), self.inbox.outbox());
        let worker = Worker::spawn(name, move |stop| {
            let _com = wsa_win::com::ComApartment::mta(); // the package manager's operations block
            let done = work(&Task {
                system: platform.job(stop),
                platform: &*platform,
                stop,
                out: &out,
            });
            let canceled = stop.is_stopped();
            out.post(Event::Done { done, canceled });
        });
        if worker.is_none() {
            let error = no_thread();
            self.end_job(Some(true));
            self.fail(&error);
            self.update_controls();
            return false;
        }
        self.worker.replace(worker);
        true
    }

    /// The window has no job any more. `failed`: what the bar shows of it (none: it was canceled).
    fn end_job(&self, failed: Option<bool>) {
        self.job.set(Job::None);
        self.failed.set(failed);
        if failed == Some(false) {
            self.progress.borrow_mut().permille = 1000;
        }
        self.start_animation();
        self.show_in_taskbar(if failed == Some(true) {
            Taskbar::Failed
        } else {
            Taskbar::Nothing
        });
    }

    fn on_done(&self, done: Done, canceled: bool) {
        // Something that failed after the user canceled it was canceled.
        let failed = |ok: bool| if ok { Some(false) } else { (!canceled).then_some(true) };
        match done {
            Done::Install(result) => {
                self.end_job(failed(result.is_ok()));
                self.on_installed(result, canceled);
            }
            Done::AppUpdate(Err(e)) => {
                self.end_job(failed(false));
                self.on_installed(Err(e), canceled);
            }
            Done::AppUpdate(Ok(())) => {
                self.end_job(Some(false));
                let version = self.model.borrow().app_update.clone();
                self.report(Level::Info, text::format(IDS_STATUS_APP_SETUP, &[&version]));
                // Windows Installer replaces the program: this window closes now and opens again after it.
                self.close_later();
            }
            Done::Removal { result, everything } => self.on_removed(result, everything),
            Done::Stop(result) => self.on_stopped(result),
            Done::RootMode(mode, result) => {
                self.end_job(failed(result.is_ok()));
                self.on_root_apk(mode, result, canceled);
                self.update_controls();
            }
            Done::Google(result) => self.on_google_answer(result, canceled),
            Done::Backup(result) => {
                self.end_job(failed(result.is_ok()));
                match result {
                    Ok(folder) => {
                        let bytes = backup::read(&folder).map_or(0, |info| info.bytes);
                        let text = text::format(IDS_LOG_BACKUP_DONE, &[&folder.display(), &format_bytes(bytes)]);
                        self.report(Level::Success, text);
                    }
                    Err(e) => self.report_failure(&text::render(&e), canceled),
                }
                self.update_controls();
            }
            Done::Restore(result) => {
                self.end_job(failed(result.is_ok()));
                match result {
                    Ok(()) => self.report(
                        Level::Success,
                        text::format(IDS_LOG_RESTORE_DONE, &[&previous_data().display()]),
                    ),
                    Err(e) => self.report_failure(&text::render(&e), canceled),
                }
                self.update_controls();
            }
        }
    }

    /// Why a job did not do it, or that the user canceled it.
    fn report_failure(&self, error: &str, canceled: bool) {
        if canceled {
            self.report(Level::Warning, text::get(IDS_CANCELED));
        } else {
            self.report(Level::Error, error);
        }
    }

    /// Asks whether Windows restarts now.
    fn offer_restart(&self, why: &str) {
        if self.confirm(IDS_RESTART_HEADING, why, IDS_RESTART_OK, false) {
            self.platform.restart_windows();
        }
    }
}

/// Where the data a restoration replaced is kept.
pub fn previous_data() -> PathBuf {
    backup::data_folder().join(backup::previous_folder_name())
}

// ---------------------------------------------------------------------------------------------
// Installation and the app's own update
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    pub fn start_install(&self) {
        let (manifest, folder, question) = {
            let m = self.model.borrow();
            let Some(manifest) = m.manifest.clone() else { return };
            // The source offers an older release: going back happens only when the person confirms it.
            let older = m.install() == model::Install::GoBack;
            let versions: [&dyn std::fmt::Display; 2] = [&m.state.version, &manifest.version];
            let question = older.then(|| text::format(IDS_ROLLBACK_TEXT, &versions));
            (manifest, m.folder.clone(), question)
        };
        if let Some(question) = &question
            && !self.confirm(IDS_ROLLBACK_HEADING, question, IDS_ROLLBACK_OK, true)
        {
            return;
        }
        let options = Options {
            allow_older: question.is_some(),
            ..Options::new(folder)
        };
        self.start_job(Job::Cancelable, "install", move |task| {
            Done::Install(task.system.install(
                &manifest,
                &options,
                &Callbacks {
                    progress: &|p| task.progress(p),
                    log: &|level, text| task.log(level, text),
                    confirm: &|question| task.confirm(question),
                    localize: &text::render,
                },
            ))
        });
    }

    fn on_installed(&self, result: Result<Outcome>, canceled: bool) {
        self.read_state();
        // The outcome stays in the status line while the window reads the new state.
        let mut restart = false;
        let (level, text) = match result {
            Ok(outcome) => {
                restart = outcome.restart_needed;
                let m = self.model.borrow();
                let version = m.manifest.as_ref().map_or("", |m| &m.version);
                let id = if restart { IDS_STATUS_RESTART } else { IDS_STATUS_DONE };
                (Level::Success, text::format(id, &[&version]))
            }
            Err(_) if canceled => (Level::Warning, text::get(IDS_STATUS_CANCELED)),
            Err(e) => (Level::Error, text::format(IDS_STATUS_FAILED, &[&text::render(&e)])),
        };
        self.report(level, text.clone());
        if level == Level::Success {
            crate::sys::flash(self.hwnd.get());
        }
        if restart {
            self.offer_restart(&text);
        }
        self.refresh(true); // the package and the components changed
        self.set_status(level, text);
    }

    /// The release in the install folder is another one.
    fn read_state(&self) {
        self.model.borrow_mut().update_plan();
        self.show_plan();
    }

    /// The app's own update: Setup of the newer version, downloaded and checked here, then Windows
    /// Installer replaces this program and opens it again. Without Setup (the ZIP) the release page
    /// opens instead.
    pub fn update_app(&self) {
        let app = {
            let m = self.model.borrow();
            m.newer_app().cloned()
        };
        let Some(app) = app else { return };
        if self.platform.system().setup_product().is_none() {
            return self.platform.browse(&wsa_manifest::sources::latest_release_page_url());
        }
        let phase = download_phase(IDS_LOG_APP_DOWNLOAD, &app.version, app.size);
        let line = text::render(&phase);
        let started = self.start_job(Job::Cancelable, "update", move |task| {
            Done::AppUpdate(task.platform.update_app(
                &app,
                &mut |done, total| task.download(&phase, done, total),
                &mut |line| task.log(Level::Info, line),
                task.stop,
            ))
        });
        if started {
            self.log(Level::Info, line);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Removal: keep the Android data, or remove everything (asked twice)
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    pub fn uninstall(&self) {
        let sys = self.platform.system();
        let folder = self.model.borrow().folder.clone();
        let data = format_bytes(sys.folder_size(&sys.package_data_folder()));
        let Some(mode) = self.ask_removal(&folder, &data) else {
            return;
        };
        let everything = mode == Removal::Everything;
        // Installed with Setup: Windows Installer removes the app (with its own progress bar) and this
        // window closes, so that the program is not in use.
        if let Some(product) = sys.setup_product() {
            if let Err(e) = sys.remove_through_setup(&product, everything, false) {
                return self.fail(&e);
            }
            self.forget_settings.set(everything); // closing must not write them again
            return self.close_later();
        }
        self.start_job(Job::Removing, "uninstall", move |task| Done::Removal {
            result: task.system.uninstall(
                &folder,
                mode,
                &Callbacks {
                    progress: &|p| task.progress(p),
                    log: &|level, text| task.log(level, text),
                    confirm: &|_| true, // asked before the start
                    localize: &text::render,
                },
            ),
            everything,
        });
    }

    fn on_removed(&self, result: Result<RemovalOutcome>, everything: bool) {
        let (restart, leftovers) = match &result {
            Ok(outcome) => (outcome.restart_needed, outcome.leftovers.len()),
            Err(_) => (false, 0),
        };
        self.end_job(Some(result.is_err() || leftovers > 0));
        self.progress.borrow_mut().permille = 1000; // red or green, it went to the end
        if result.is_ok() && everything {
            self.forget_settings.set(true);
        }
        self.read_state();
        let (level, text) = match &result {
            Err(e) => (
                Level::Error,
                text::format(IDS_STATUS_REMOVE_FAILED, &[&text::render(e)]),
            ),
            Ok(_) => {
                let level = if leftovers > 0 { Level::Warning } else { Level::Success };
                let id = if everything {
                    IDS_STATUS_REMOVED_ALL
                } else {
                    IDS_STATUS_REMOVED
                };
                (level, text::get(id))
            }
        };
        self.log(level, text.clone());
        self.refresh(true); // the package and the folder are gone; the release can be installed again
        self.set_status(level, text);
        if restart {
            self.offer_restart(&text::get(IDS_LOG_VMP_OFF));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Stopping WSA, starting it again
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    pub fn stop_wsa(&self) -> bool {
        let started = self.start_job(Job::Stopping, "stop", |task| Done::Stop(task.system.stop_wsa()));
        if started {
            self.set_status(Level::Info, text::get(IDS_STATUS_WSA_STOPPING));
        }
        started
    }

    /// A setting Android reads at its start changed: a running Android restarts and opens again.
    pub fn restart_android(&self) {
        if !self.busy() && self.platform.system().vm_running() {
            self.relaunch_after_stop.set(true);
            self.stop_wsa();
        }
    }

    fn on_stopped(&self, result: VmStop) {
        let failed = result == VmStop::Failed;
        self.end_job(Some(failed));
        self.progress.borrow_mut().permille = 1000;
        let (level, id) = match result {
            VmStop::ShutDown => (Level::Success, IDS_STATUS_WSA_STOPPED),
            VmStop::Terminated => (Level::Warning, IDS_STATUS_WSA_TERMINATED),
            VmStop::NotRunning => (Level::Success, IDS_STATUS_WSA_NOT_RUNNING),
            VmStop::Failed => (Level::Error, IDS_STATUS_WSA_STOP_FAILED),
        };
        self.report(level, text::get(id));
        self.update_controls();
        // A change of a setting asked for a restart. Android may have stopped on its own already.
        let launch = self.launch_after_stop.replace(false);
        let relaunch = self.relaunch_after_stop.replace(false);
        if failed {
            return;
        }
        if launch {
            self.launch();
        } else if relaunch && let Err(e) = self.platform.system().launch_android_settings() {
            self.fail(&e);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Magisk and KernelSU-Next, Google Play
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    /// Downloads what a root mode needs - Magisk, or the manager of the release's KernelSU-Next - from
    /// its project's GitHub releases, checked against the SHA-256 GitHub lists.
    pub fn fetch_root_apk(&self, mode: RootMode) {
        let kernelsu = {
            let m = self.model.borrow();
            m.system.as_ref().and_then(|s| s.kernelsu.clone())
        };
        self.start_job(Job::Cancelable, "root mode", move |task| {
            let sys = &*task.system;
            let (which, phase, source) = if mode == MAGISK {
                (RootApk::Magisk, IDS_LOG_MAGISK_DOWNLOAD, sys.find_magisk())
            } else {
                let Some(release) = kernelsu else {
                    return Done::RootMode(mode, Err(Message::Id(IDS_STATUS_NO_RELEASE)));
                };
                (
                    RootApk::KernelSu,
                    IDS_LOG_KERNELSU_DOWNLOAD,
                    sys.find_kernelsu(&release),
                )
            };
            let result = source.and_then(|source| {
                let phase = download_phase(phase, &source.version, source.size);
                let kept = sys.root_apk(which).is_some_and(|kept| kept.sha256 == source.sha256);
                if !kept {
                    task.log(Level::Info, phase.clone()); // else the checked copy stays
                }
                sys.download_root_apk(
                    which,
                    &source,
                    &mut |done, total| task.download(&phase, done, total),
                    &mut |line| task.log(Level::Info, line),
                )?;
                Ok(source.version)
            });
            Done::RootMode(mode, result)
        });
    }

    /// The APK is here: the mode is on. Android takes it at its next start, so once Android confirms
    /// that, it restarts on its own.
    fn on_root_apk(&self, mode: RootMode, result: Result<String>, canceled: bool) {
        let version = match result {
            Ok(version) => version,
            Err(e) => return self.report_failure(&text::render(&e), canceled), // the mode stays off
        };
        if let Err(e) = host::set_mode_enabled(self.platform.system(), mode, true) {
            return self.fail(&e);
        }
        let id = if mode == KERNELSU {
            IDS_LOG_KERNELSU_ON
        } else {
            IDS_LOG_MAGISK_ON
        };
        self.report(Level::Success, text::format(id, &[&version]));
        self.root_mode_restart.set(Some(mode));
    }

    pub fn refresh_google_play(&self) {
        self.start_job(Job::Cancelable, "google play", |task| {
            Done::Google(task.system.refresh_google_play())
        });
    }

    /// Google's answer at the check-in: let in until a time (a short one without a registration), not
    /// let in (#148), or none from an older Android release.
    fn on_google_answer(&self, result: std::result::Result<GoogleAnswer, ApkError>, canceled: bool) {
        let state = match &result {
            Ok(answer) if answer.id.is_empty() => None,
            Ok(answer) if answer.allowed => Some(GooglePlay::Allowed(answer.until)),
            Ok(_) => Some(GooglePlay::Refused),
            Err(_) => None,
        };
        let refused = state == Some(GooglePlay::Refused);
        let soon = state.is_some_and(|s| google_play::ends_soon(s, google_play::unix_ms_now()));
        self.end_job(match &result {
            Ok(_) if refused || soon => None, // done, but not what was hoped for
            Ok(_) => Some(false),
            Err(_) => (!canceled).then_some(true),
        });
        let done = if refused || soon {
            Level::Warning
        } else {
            Level::Success
        };
        match (result, state) {
            (Err(e), _) => self.report_failure(&e.message(&text::catalog()), canceled),
            (Ok(_), Some(GooglePlay::Refused)) => self.report(done, text::get(IDS_STATUS_GOOGLE_REFUSED)),
            (Ok(_), Some(GooglePlay::Allowed(until))) if until != 0 => {
                let id = if soon {
                    IDS_STATUS_GOOGLE_SHORT
                } else {
                    IDS_STATUS_GOOGLE_ALLOWED
                };
                self.report(done, text::format(id, &[&user_time_text(until, true)]));
            }
            (Ok(_), _) => self.report(done, text::get(IDS_STATUS_GOOGLE_PLAY_REFRESHED)),
        }
        self.update_controls();
        self.update_host_state(); // the Google Play row shows Google's answer
        let question = text::get(IDS_GOOGLE_REFUSED_TEXT);
        if refused && self.confirm(IDS_SYS_GOOGLE, &question, IDS_BTN_REGISTER, false) && self.can(ids::REGISTER) {
            self.register_with_google();
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Android's data: WSA stops, its disks are copied with the progress bar
// ---------------------------------------------------------------------------------------------

impl MainWindow {
    pub fn back_up(&self, parent: PathBuf) {
        let release = self.model.borrow().state.version.clone();
        let started = self.start_job(Job::Cancelable, "backup", move |task| {
            Done::Backup(task.system.backup(&parent, &release, &|p| task.progress(p)))
        });
        if started {
            self.log(Level::Info, text::get(IDS_LOG_BACKUP_START));
        }
    }

    pub fn restore(&self, folder: &Path) {
        let Some(info) = backup::read(folder) else {
            return self.report(Level::Error, text::format(IDS_BACKUP_NOT_ONE, &[&folder.display()]));
        };
        let release = if info.release.is_empty() {
            text::get(IDS_UNKNOWN)
        } else {
            info.release
        };
        let question = text::format(
            IDS_RESTORE_TEXT,
            &[
                &info.created,
                &release,
                &format_bytes(info.bytes),
                &previous_data().display(),
            ],
        );
        if !self.confirm(IDS_RESTORE_HEADING, &question, IDS_RESTORE_OK, true) {
            return;
        }
        let folder = folder.to_owned();
        self.start_job(Job::Cancelable, "restore", move |task| {
            Done::Restore(task.system.restore(&folder, &|p| task.progress(p)))
        });
    }
}
