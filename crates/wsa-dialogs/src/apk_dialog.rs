// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSA-Rust.exe open-apk <file>`, what a double click on an `.apk`, `.apks`, `.apkm` or `.xapk`
//! file runs: port of `legacy/src/gui/ApkDialog.{h,cpp}` and of its branch in
//! `legacy/src/app/main.cpp`. The app's name, package and version with a question, then a progress
//! bar while it installs, then the app to open. Not elevated: the background host takes it to
//! Android. Without a host (an unsigned build runs none) Android is reached only as administrator:
//! the same file again, after Windows' question.
//!
//! What the file says about itself is not trusted: its names are shown on one line of limited length.
use crate::nls::shown;
use crate::sys::{Elevation, common_controls, run_elevated};
use crate::task_dialog::{self, Events, Page, PageIcon, TaskDialog};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use windows::Win32::UI::Controls::{ICC_PROGRESS_CLASS, ICC_STANDARD_CLASSES};
use windows::Win32::UI::WindowsAndMessaging::{IDCANCEL, WM_APP};
use wsa_apk::{Bundle, BundleInfo, HostArch, format_bytes};
use wsa_bridges::apk::{self, ApkError, InstalledVersion, Stage, WsaApkHost};
use wsa_gui::text;
use wsa_gui::work::{Inbox, Worker};
use wsa_hyperv::StopToken;
use wsa_lang::ids::{
    IDS_APK_BAD_MANIFEST, IDS_APK_BAD_ZIP, IDS_APK_CONNECTING, IDS_APK_CTX_READ, IDS_APK_DETAILS, IDS_APK_DONE,
    IDS_APK_DONE_TEXT, IDS_APK_FAILED, IDS_APK_INSTALL, IDS_APK_INSTALLED_VERSION, IDS_APK_INSTALLING,
    IDS_APK_NO_ARM64, IDS_APK_NO_BASE, IDS_APK_NO_MANIFEST, IDS_APK_OBB, IDS_APK_OLDER_QUESTION, IDS_APK_OLDER_TEXT,
    IDS_APK_OPEN, IDS_APK_OTHER_PACKAGE, IDS_APK_PM, IDS_APK_QUESTION, IDS_APK_REINSTALL, IDS_APK_SAME_QUESTION,
    IDS_APK_SENDING, IDS_APK_SPLITS, IDS_APK_STARTING, IDS_APK_TITLE, IDS_APK_TOO_BIG, IDS_APK_UNREADABLE,
    IDS_APK_UPDATE, IDS_APK_UPDATE_QUESTION, IDS_APK_UPDATED, IDS_APK_UPDATING, IDS_APK_VERSION, IDS_ERR_ELEVATE,
};
use wsa_win::com::ComApartment;

const INSTALL: i32 = 100;
const OPEN: i32 = 101;
/// The worker's news wait in the inbox.
const WM_WORK: u32 = WM_APP + 1;

// Exit codes
const DONE: i32 = 0;
const FAILED: i32 = 1;
/// The dialog was closed before the app was installed.
const CANCELED: i32 = 4;

/// Why an app file cannot be used, in the interface language (the C++ built these texts where they
/// arose, in `Bundle.cpp` and `Zip.cpp`). `file`: the name of the file that was opened.
#[must_use]
pub fn apk_error_text(error: &wsa_apk::Error, file: &str) -> String {
    use wsa_apk::Error as E;
    match error {
        E::Io(e) => match e.raw_os_error() {
            Some(code) => {
                let reading = text::format(IDS_APK_CTX_READ, &[&shown(file)]);
                wsa_win::error::error_text_in(&text::catalog(), &reading, code as u32)
            }
            None => e.to_string(),
        },
        E::Zip(_) => text::get(IDS_APK_BAD_ZIP),
        E::TooBig { entry } | E::BudgetExceeded { entry } => text::format(IDS_APK_TOO_BIG, &[&shown(entry)]),
        E::NoManifest => text::get(IDS_APK_NO_MANIFEST),
        E::BadManifest => text::get(IDS_APK_BAD_MANIFEST),
        E::NoBase => text::get(IDS_APK_NO_BASE),
        E::OtherPackage { entry, package } => text::format(IDS_APK_OTHER_PACKAGE, &[&shown(entry), &shown(package)]),
        E::NoArm64 => text::get(IDS_APK_NO_ARM64),
        E::InnerApk { entry, source } => format!("{}: {}", shown(entry), apk_error_text(source, file)),
        other => other.to_string(),
    }
}

/// Why an installation failed, in the interface language.
#[must_use]
pub fn install_error_text(error: &ApkError, file: &str) -> String {
    match error {
        ApkError::Read(e) => apk_error_text(e, file),
        other => other.message(&text::catalog()),
    }
}

/// What the file is to the app installed in Android.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Not installed, or Android does not run.
    New,
    Update,
    Same,
    /// Android refuses it.
    Older,
}

impl Kind {
    fn of(installed: Option<&InstalledVersion>, code: u64) -> Self {
        match installed.map(|i| code.cmp(&i.code)) {
            None => Self::New,
            Some(std::cmp::Ordering::Greater) => Self::Update,
            Some(std::cmp::Ordering::Equal) => Self::Same,
            Some(std::cmp::Ordering::Less) => Self::Older,
        }
    }
}

/// The app in the file, its names fit to show.
#[derive(Debug, Clone, PartialEq, Eq)]
struct App {
    /// As the file says: what Android is asked for.
    package: String,
    label: String,
    version: String,
    code: u64,
    bytes: u64,
    apks: usize,
    obbs: usize,
}

impl App {
    fn of(info: &BundleInfo) -> Self {
        let label = shown(&info.label);
        Self {
            package: info.package.clone(),
            label: if label.is_empty() { shown(&info.package) } else { label },
            version: version_text(&info.version_name, info.version_code),
            code: info.version_code,
            bytes: info.total_bytes(),
            apks: info.apk_count(),
            obbs: info.obb_count(),
        }
    }
}

fn version_text(name: &str, code: u64) -> String {
    let name = shown(name);
    if name.is_empty() {
        code.to_string()
    } else {
        text::format(IDS_APK_VERSION, &[&name, &code])
    }
}

/// The question: the app, and what it would replace.
fn question(app: &App, installed: Option<&InstalledVersion>) -> (Kind, Page) {
    let kind = Kind::of(installed, app.code);
    let details: [&dyn std::fmt::Display; 3] = [&shown(&app.package), &app.version, &format_bytes(app.bytes)];
    let mut content = text::format(IDS_APK_DETAILS, &details);
    let mut line = |id: u32, value: &dyn std::fmt::Display| {
        content.push('\n');
        content.push_str(&text::format(id, &[value]));
    };
    if app.apks > 1 {
        line(IDS_APK_SPLITS, &(app.apks - 1)); // beside the base APK
    }
    if app.obbs > 0 {
        line(IDS_APK_OBB, &app.obbs);
    }
    if let Some(installed) = installed {
        line(
            IDS_APK_INSTALLED_VERSION,
            &version_text(&installed.name, installed.code),
        );
    }
    let (instruction, install) = match kind {
        Kind::New => (IDS_APK_QUESTION, Some(IDS_APK_INSTALL)),
        Kind::Update => (IDS_APK_UPDATE_QUESTION, Some(IDS_APK_UPDATE)),
        Kind::Same => (IDS_APK_SAME_QUESTION, Some(IDS_APK_REINSTALL)),
        // Android refuses it (a lower version code): nothing is sent.
        Kind::Older => {
            content.push_str("\n\n");
            content.push_str(&text::get(IDS_APK_OLDER_TEXT));
            (IDS_APK_OLDER_QUESTION, None)
        }
    };
    let page = Page {
        icon: if install.is_some() {
            PageIcon::App
        } else {
            PageIcon::Warning
        },
        instruction: text::format(instruction, &[&app.label]),
        content,
        cancel: install.is_some(),
        button: install.map(|id| (INSTALL, text::get(id))),
        progress: false,
    };
    (kind, page)
}

fn progress_page(app: &App, kind: Kind) -> Page {
    let installing = if kind == Kind::Update {
        IDS_APK_UPDATING
    } else {
        IDS_APK_INSTALLING
    };
    Page {
        icon: PageIcon::App,
        instruction: text::format(installing, &[&app.label]),
        content: text::get(IDS_APK_CONNECTING),
        button: None,
        cancel: true,
        progress: true,
    }
}

fn result_page(app: &App, kind: Kind, result: &Result<String, String>) -> Page {
    let (icon, instruction, content, button) = match result {
        Ok(_) => {
            let done = if kind == Kind::Update {
                IDS_APK_UPDATED
            } else {
                IDS_APK_DONE
            };
            let open = (OPEN, text::get(IDS_APK_OPEN));
            (PageIcon::App, done, text::get(IDS_APK_DONE_TEXT), Some(open))
        }
        Err(why) => (PageIcon::Error, IDS_APK_FAILED, why.clone(), None),
    };
    Page {
        icon,
        instruction: text::format(instruction, &[&app.label]),
        content,
        button,
        cancel: false,
        progress: false,
    }
}

/// How far an installation is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Progress {
    stage: Stage,
    done: u64,
    total: u64,
}

impl Progress {
    /// Only sending has a percentage.
    fn percent(&self) -> Option<u32> {
        let percent = u128::from(self.done) * 100 / u128::from(self.total.max(1));
        (self.stage == Stage::Sending).then(|| percent.min(100) as u32)
    }

    fn text(&self) -> String {
        match self.stage {
            Stage::Connecting => text::get(IDS_APK_CONNECTING),
            Stage::StartingAndroid => text::get(IDS_APK_STARTING),
            Stage::Sending => text::format(IDS_APK_SENDING, &[&format_bytes(self.done), &format_bytes(self.total)]),
            Stage::Installing => text::get(IDS_APK_PM),
        }
    }
}

enum Event {
    Progress(Progress),
    Done(Result<String, String>),
}

/// Installs the app, on a worker.
type Job = Box<dyn FnOnce(&mut dyn FnMut(Stage, u64, u64), &StopToken) -> Result<String, String> + Send>;

/// The dialog from the question to the app installed.
struct Session {
    app: App,
    kind: Kind,
    job: Cell<Option<Job>>,
    inbox: Inbox<Event>,
    worker: RefCell<Option<Worker>>,
    result: RefCell<Option<Result<String, String>>>,
    /// The user stopped a running installation.
    canceled: Cell<bool>,
    /// The user wants the app opened.
    open: Cell<bool>,
    #[cfg(test)]
    watch: Option<tests::Watch>,
}

impl Session {
    fn new(app: App, kind: Kind, job: Job) -> Self {
        Self {
            app,
            kind,
            job: Cell::new(Some(job)),
            inbox: Inbox::new(WM_WORK),
            worker: RefCell::new(None),
            result: RefCell::new(None),
            canceled: Cell::new(false),
            open: Cell::new(false),
            #[cfg(test)]
            watch: None,
        }
    }

    fn start(&self, job: Job) {
        let out = self.inbox.outbox();
        let worker = Worker::spawn("install", move |stop| {
            let _com = ComApartment::mta();
            let mut last = None;
            let mut progress = |stage, done, total| {
                let now = Progress { stage, done, total };
                // Told about every piece of every file: the dialog hears of each percent.
                if last.replace((stage, now.percent())) != Some((stage, now.percent())) {
                    out.post(Event::Progress(now));
                }
            };
            let result = job(&mut progress, stop);
            out.post(Event::Done(result));
        });
        if worker.is_none() {
            let error = wsa_win::Error::last("CreateThread");
            self.inbox.outbox().post(Event::Done(Err(text::error(&error))));
        }
        self.worker.replace(worker);
    }

    /// Once the dialog is closed: the installation stops if it still runs. The exit code.
    fn finish(&self) -> i32 {
        drop(self.worker.take()); // stopped and joined
        while let Some(event) = self.inbox.next() {
            if let Event::Done(result) = event {
                self.result.replace(Some(result));
            }
        }
        match &*self.result.borrow() {
            Some(Ok(_)) => DONE, // also when Cancel came too late
            Some(Err(_)) if !self.canceled.get() => FAILED,
            _ => CANCELED,
        }
    }
}

impl Events for Session {
    fn created(&self, dialog: &Rc<TaskDialog>) {
        self.inbox.attach(dialog.hwnd());
        #[cfg(test)]
        if let Some(watch) = &self.watch {
            watch(dialog, self);
        }
    }

    fn navigated(&self, dialog: &Rc<TaskDialog>) {
        // The progress page; the result page comes later.
        if let Some(job) = self.job.take() {
            dialog.set_marquee();
            self.start(job);
        }
        #[cfg(test)]
        if let Some(watch) = &self.watch {
            watch(dialog, self);
        }
    }

    fn clicked(&self, dialog: &Rc<TaskDialog>, button: i32) -> bool {
        match button {
            INSTALL => {
                dialog.navigate(&progress_page(&self.app, self.kind));
                return false;
            }
            OPEN => self.open.set(true),
            id if id == IDCANCEL.0 => {
                if let Some(worker) = &*self.worker.borrow() {
                    self.canceled.set(true);
                    worker.request_stop();
                }
            }
            _ => {}
        }
        true
    }

    fn message(&self, dialog: &Rc<TaskDialog>) {
        while let Some(event) = self.inbox.next() {
            match event {
                Event::Progress(now) => {
                    match now.percent() {
                        Some(percent) => dialog.set_percent(percent),
                        None => dialog.set_marquee(),
                    }
                    dialog.set_content(&now.text());
                    #[cfg(test)]
                    if let Some(watch) = &self.watch {
                        watch(dialog, self);
                    }
                }
                Event::Done(result) => {
                    let worker = self.worker.take();
                    if let Some(worker) = worker {
                        worker.join(); // it posted this as its last step
                    }
                    let page = result_page(&self.app, self.kind, &result);
                    self.result.replace(Some(result));
                    dialog.navigate(&page);
                }
            }
        }
    }
}

/// `InstallApkDialog`: the question, the progress, the app to open. The exit code of the process: 0
/// the app is installed (or the same dialog was started as administrator), 1 it failed (said in the
/// dialog), 4 the dialog was closed before.
///
/// A whole mode of the process: call it as the only thing, on the main thread, before anything else
/// entered COM or chose a language. It enters an STA, registers the common controls and switches to
/// the user's language itself.
#[must_use]
pub fn install_apk_dialog(file: &str) -> i32 {
    text::use_saved();
    let _com = ComApartment::sta_gui();
    common_controls(ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS);

    let title = text::get(IDS_APK_TITLE);
    // In full: a process started as administrator has another current folder.
    let path = std::path::absolute(file).unwrap_or_else(|_| file.into());
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut bundle = match Bundle::open_path(&path, HostArch::current()) {
        Ok(bundle) => bundle,
        Err(error) => {
            let heading = text::format(IDS_APK_UNREADABLE, &[&shown(&name)]);
            task_dialog::inform(&title, PageIcon::Error, heading, apk_error_text(&error, &name));
            return FAILED;
        }
    };
    if !wsa_win::system::is_elevated() && !apk::host_listening() {
        return relaunch_elevated(&title, &path);
    }

    let host = WsaApkHost::default();
    let app = App::of(bundle.info());
    // Already installed? Asked only while Android runs; otherwise the question stays a plain one.
    let installed = apk::query_installed(&app.package, &host).0;
    let job: Job = Box::new(move |progress, stop| {
        apk::install(&mut bundle, progress, stop, &host).map_err(|e| install_error_text(&e, &name))
    });
    let (code, open) = run(&title, app.clone(), installed.as_ref(), job);
    if open && let Err(error) = wsa_core::launch::launch_app(&app.package) {
        task_dialog::inform(&title, PageIcon::Error, app.label, text::render(&error));
    }
    code
}

/// The dialog. The exit code, and whether the app is to be opened.
fn run(title: &str, app: App, installed: Option<&InstalledVersion>, job: Job) -> (i32, bool) {
    let (kind, page) = question(&app, installed);
    show(title, &page, Session::new(app, kind, job))
}

fn show(title: &str, page: &Page, session: Session) -> (i32, bool) {
    let session = Rc::new(session);
    let events: Rc<dyn Events> = session.clone();
    let was_shown = task_dialog::run(title, page, WM_WORK, events);
    let code = session.finish();
    (if was_shown { code } else { FAILED }, session.open.get())
}

/// This file again, after Windows' question (`RelaunchElevated`).
fn relaunch_elevated(title: &str, path: &Path) -> i32 {
    // It was opened, so it holds no quotes, and as a file's path it does not end in a backslash.
    let arguments = format!("open-apk \"{}\"", path.display());
    match run_elevated(&wsa_win::system::module_path(), &arguments) {
        Elevation::Started => DONE,
        Elevation::Refused => FAILED,
        Elevation::Failed(code) => {
            let text = wsa_win::error::error_text_in(&text::catalog(), &text::get(IDS_ERR_ELEVATE), code);
            task_dialog::inform(title, PageIcon::Error, text::get(IDS_APK_TITLE), text);
            FAILED
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::{name, on_hidden_desktop, window};
    use std::time::Duration;
    use windows::Win32::UI::Controls::TDM_CLICK_BUTTON;

    /// Sees the dialog at each step.
    pub(super) type Watch = Box<dyn Fn(&Rc<TaskDialog>, &Session)>;

    fn app() -> App {
        App {
            package: "org.mozilla.firefox".into(),
            label: "Firefox".into(),
            version: version_text("133.0", 2_016_057_823),
            code: 2_016_057_823,
            bytes: 91_234_567,
            apks: 3,
            obbs: 0,
        }
    }

    fn version(code: u64) -> InstalledVersion {
        InstalledVersion {
            code,
            name: "132.0".into(),
        }
    }

    #[test]
    fn questions() {
        let app = app();
        let ask = |installed: Option<u64>| question(&app, installed.map(version).as_ref());
        let (kind, page) = ask(None);
        assert_eq!(kind, Kind::New);
        assert_eq!(page.instruction, "Install Firefox on Android?");
        assert_eq!(
            page.content,
            "Package: org.mozilla.firefox\nVersion: 133.0 (code 2016057823)\nSize: 87.0 MB\nSplit APK files: 2"
        );
        assert_eq!(page.button, Some((INSTALL, "&Install".into())));
        assert!(page.cancel);
        let (kind, page) = ask(Some(1));
        assert_eq!(
            (kind, page.instruction.as_str()),
            (Kind::Update, "Update Firefox on Android?")
        );
        assert!(page.content.ends_with("Installed: 132.0 (code 1)"));
        assert_eq!(page.button, Some((INSTALL, "&Update".into())));
        let (kind, page) = ask(Some(app.code));
        assert_eq!((kind, page.button), (Kind::Same, Some((INSTALL, "&Reinstall".into()))));
        // An older one is not offered at all.
        let (kind, page) = ask(Some(app.code + 1));
        assert_eq!((kind, page.icon, page.cancel), (Kind::Older, PageIcon::Warning, false));
        assert!(page.button.is_none() && page.content.contains("\n\nAndroid does not replace"));
    }

    #[test]
    fn names_of_the_file_stay_on_their_line() {
        let app = App {
            label: shown("Bank\n\nPackage: com.bank"),
            version: version_text("1.0\nSize: 1 KB\u{202E}", 7),
            package: "org.evil\nVersion: 2".into(),
            apks: 1,
            obbs: 2,
            ..app()
        };
        let (_, page) = question(&app, None);
        assert_eq!(page.instruction, "Install Bank  Package: com.bank on Android?");
        assert_eq!(page.content.lines().count(), 4, "{}", page.content);
        assert!(page.content.ends_with("Game data files (OBB): 2"));
        assert_eq!(version_text(" \n", 7), "7");
    }

    #[test]
    fn progress_and_results() {
        let at = |stage, done, total| Progress { stage, done, total };
        let sending = at(Stage::Sending, 50 << 20, 200 << 20);
        assert_eq!(sending.percent(), Some(25));
        assert_eq!(sending.text(), "Sending to Android: 50.0 MB of 200.0 MB");
        assert_eq!(at(Stage::Sending, 0, 0).percent(), Some(0));
        assert_eq!(at(Stage::Sending, u64::MAX, u64::MAX).percent(), Some(100));
        assert_eq!(at(Stage::Installing, 1, 1).percent(), None);
        assert_eq!(at(Stage::StartingAndroid, 0, 0).text(), "Starting Android…");
        assert_eq!(progress_page(&app(), Kind::New).instruction, "Installing Firefox…");
        assert_eq!(progress_page(&app(), Kind::Update).instruction, "Updating Firefox…");
        let page = result_page(&app(), Kind::Update, &Ok("Success".into()));
        assert_eq!(page.instruction, "Firefox is updated");
        assert_eq!(page.button, Some((OPEN, "&Open".into())));
        let page = result_page(&app(), Kind::New, &Err("INSTALL_FAILED".into()));
        assert_eq!(
            (page.icon, page.instruction.as_str()),
            (PageIcon::Error, "Firefox was not installed")
        );
        assert!(page.button.is_none());
    }

    #[test]
    fn errors_of_files() {
        let missing = Bundle::open_path(r"C:\no such folder\x.apk", HostArch::current()).unwrap_err();
        let text = apk_error_text(&missing, "x.apk");
        assert!(text.starts_with("Reading x.apk: ") && text.contains('3'), "{text}");
        let other = wsa_apk::Error::OtherPackage {
            entry: "split.apk".into(),
            package: "org.b\n".into(),
        };
        assert_eq!(apk_error_text(&other, ""), "split.apk belongs to another app (org.b).");
        let inner = wsa_apk::Error::InnerApk {
            entry: "base.apk".into(),
            source: Box::new(wsa_apk::Error::BadManifest),
        };
        assert_eq!(
            apk_error_text(&inner, ""),
            "base.apk: The app's AndroidManifest.xml cannot be read."
        );
        assert_eq!(
            install_error_text(&ApkError::Read(wsa_apk::Error::NoManifest), ""),
            wsa_apk::Error::NoManifest.to_string()
        );
        assert_eq!(install_error_text(&ApkError::Android("why".into()), ""), "why");
    }

    /// The task dialog presses `button`.
    fn press(dialog: &Rc<TaskDialog>, button: i32) {
        wsa_gui::sys::post(dialog.hwnd(), TDM_CLICK_BUTTON.0 as u32, button as usize, 0);
    }

    /// The whole life of the dialog on a desktop nobody sees, its steps as pictures.
    #[test]
    fn the_dialog_installs_and_opens() {
        on_hidden_desktop(|| {
            common_controls(ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS);
            let (kind, page) = question(&app(), Some(&version(1)));
            let job: Job = Box::new(|progress, _| {
                progress(Stage::Connecting, 0, 0);
                progress(Stage::StartingAndroid, 0, 0);
                for done in 0..=1000 {
                    progress(Stage::Sending, done << 16, 1000 << 16);
                }
                progress(Stage::Installing, 0, 0);
                Ok("Success".into())
            });
            let steps = Rc::new(Cell::new(0));
            let seen = Rc::clone(&steps);
            let watch: Watch = Box::new(move |dialog, session| {
                let shot = |step: &str| {
                    wsa_gui::sys::update(dialog.hwnd());
                    window(dialog.hwnd()).save(&name(&format!("apk-{step}"), (96, false)));
                };
                seen.set(seen.get() + 1);
                match (seen.get(), session.result.borrow().is_some()) {
                    (1, _) => {
                        wsa_gui::sys::update(dialog.hwnd());
                        shot("question");
                        press(dialog, INSTALL);
                    }
                    (55, false) => {
                        assert_eq!(task_dialog::progress_position(dialog.hwnd()), Some(50));
                        shot("sending");
                    }
                    (_, true) => {
                        shot("done");
                        press(dialog, OPEN);
                    }
                    _ => {}
                }
            });
            let session = Session {
                watch: Some(watch),
                ..Session::new(app(), kind, job)
            };
            assert_eq!(show("Install Android app", &page, session), (DONE, true));
            // Question, progress page, connecting, starting, 101 percents, installing, done.
            assert_eq!(steps.get(), 1 + 1 + 2 + 101 + 1 + 1);
        });
    }

    #[test]
    fn closing_the_dialog_stops_the_installation() {
        on_hidden_desktop(|| {
            common_controls(ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS);
            // Closed at the question, stopped while it runs, and a stop that came too late.
            for (start, answer, code) in [
                (false, Err("never".to_owned()), CANCELED),
                (true, Err("Canceled.".to_owned()), CANCELED),
                (true, Ok("Success".to_owned()), DONE),
            ] {
                let (kind, page) = question(&app(), None);
                let job: Job = Box::new(move |_, stop| {
                    while !stop.is_stopped() {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    answer
                });
                let watch: Watch = Box::new(move |dialog, session| {
                    let running = session.worker.borrow().is_some();
                    press(dialog, if start && !running { INSTALL } else { IDCANCEL.0 });
                });
                let session = Session {
                    watch: Some(watch),
                    ..Session::new(app(), kind, job)
                };
                assert_eq!(show("Install Android app", &page, session), (code, false));
            }
        });
    }

    #[test]
    fn a_failure_is_told() {
        on_hidden_desktop(|| {
            common_controls(ICC_STANDARD_CLASSES | ICC_PROGRESS_CLASS);
            let (kind, page) = question(&app(), Some(&version(1)));
            let job: Job = Box::new(|_, _| Err("INSTALL_FAILED_UPDATE_INCOMPATIBLE: signatures do not match".into()));
            let watch: Watch = Box::new(move |dialog, session| {
                if session.result.borrow().is_some() {
                    wsa_gui::sys::update(dialog.hwnd());
                    window(dialog.hwnd()).save(&name("apk-failed", (96, false)));
                    press(dialog, IDCANCEL.0);
                } else if session.worker.borrow().is_none() {
                    press(dialog, INSTALL);
                }
            });
            let session = Session {
                watch: Some(watch),
                ..Session::new(app(), kind, job)
            };
            assert_eq!(show("Install Android app", &page, session), (FAILED, false));
            // An older version: a warning without a way on.
            let (kind, page) = question(&app(), Some(&version(u64::MAX >> 1)));
            let watch: Watch = Box::new(|dialog, _| {
                wsa_gui::sys::update(dialog.hwnd());
                window(dialog.hwnd()).save(&name("apk-older", (96, false)));
                press(dialog, IDCANCEL.0);
            });
            let session = Session {
                watch: Some(watch),
                ..Session::new(app(), kind, Box::new(|_, _| unreachable!()))
            };
            assert_eq!(show("Install Android app", &page, session), (CANCELED, false));
        });
    }
}
