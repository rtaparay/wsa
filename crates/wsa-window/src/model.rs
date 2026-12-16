// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the window knows about Windows, the release and Android, what the cards say about it and
//! which commands are possible: the pure half of `legacy/src/gui/MainWindowState.cpp` (`UpdatePlan`,
//! `StatusFromPlan`, `Can`, `ComponentName`) and of `MainWindowLayout.cpp` (`SystemRows`, `MetaText`,
//! `SummaryText`, ...), and the checked items of `MainWindowMenus.cpp` (`ApplyMenuState`).
use crate::ids;
use crate::platform::Platform;
use std::path::{Path, PathBuf};
use wsa_apk::format_bytes;
use wsa_app::google_play::{self, GooglePlay};
use wsa_app::host::{self, KERNELSU, MAGISK};
use wsa_app::sys::user_time_text;
use wsa_app::system::System;
use wsa_core::config::APP_VERSION;
use wsa_core::progress::Progress;
use wsa_core::release::ReleaseState;
use wsa_core::system::SystemInfo;
use wsa_core::{Level, Message};
use wsa_gui::button::ButtonKind;
use wsa_gui::icon;
use wsa_gui::text;
use wsa_gui::theme::ThemeMode;
use wsa_lang::ids::*;
use wsa_manifest::sources::{GITHUB_REPO, LOCAL_MANIFEST, MIRROR_MANIFEST};
use wsa_manifest::{AppRelease, Component, InstalledState, Manifest};
use wsa_win::settings::Store;

/// Windows keeps this much of the PC's memory for itself.
const WINDOWS_MEMORY: u64 = 4 << 30;

/// `Core::Plan` without the borrow of its manifest: components by their place in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// Index into `Manifest::components`, and whether it has to be downloaded.
    pub items: Vec<(usize, bool)>,
    pub download_bytes: u64,
    pub disk_bytes: u64,
    /// The source offers an older release than the installed one.
    pub older: bool,
}

impl Plan {
    pub fn up_to_date(&self) -> bool {
        self.items.iter().all(|(_, needed)| !needed)
    }
}

/// Bluetooth for Android.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Bluetooth {
    /// Windows has been asked for the adapter.
    pub known: bool,
    /// The PC's adapter.
    pub adapter: Option<u64>,
    /// The background host serves it.
    pub running: bool,
    /// Android uses it now.
    pub connected: bool,
    /// The background host starts with Windows.
    pub autostart: bool,
}

/// What an installation means for the release installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    New,
    Update,
    /// The same release again.
    Repair,
    /// An older release.
    GoBack,
}

/// The row's mark in the "This PC" card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Ok,
    /// The installation does it, or something is left to do.
    Todo,
    Bad,
    /// The user has to act outside Windows (a red "!").
    Alert,
    Wait,
}

/// A row of the "This PC" card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Its string id, which also tells which row it is.
    pub label: u32,
    pub value: String,
    pub mark: Mark,
    /// What the installation will change, right of the label; may be empty.
    pub note: String,
}

/// What is known.
#[derive(Debug, Clone)]
pub struct Model {
    /// None: not read yet.
    pub system: Option<SystemInfo>,
    pub manifest: Option<Manifest>,
    /// Why there is no manifest.
    pub manifest_error: Option<Message>,
    /// The install folder.
    pub folder: PathBuf,
    /// What is installed in it.
    pub state: InstalledState,
    pub plan: Plan,
    /// The registered WSA package is the one in `folder`.
    pub package_is_ours: bool,
    /// A newer WSA-Rust the source offers; empty: none.
    pub app_update: String,
    pub bluetooth: Bluetooth,
    /// The background host's check of the installed release.
    pub release: ReleaseState,
    pub google: GooglePlay,
    /// Asked to register while Android had not handed over its ID yet.
    pub google_waiting: bool,
    /// The features of official builds.
    pub official: bool,
}

impl Model {
    pub fn new(folder: PathBuf, official: bool) -> Self {
        let state = wsa_core::install::read_state(&folder);
        Self {
            system: None,
            manifest: None,
            manifest_error: None,
            folder,
            state,
            plan: Plan::default(),
            package_is_ours: false,
            app_update: String::new(),
            bluetooth: Bluetooth::default(),
            release: ReleaseState::Unknown,
            google: GooglePlay::NotRegistered,
            google_waiting: false,
            official,
        }
    }

    /// Reads what is installed in the folder and compares it with what the source offers.
    pub fn update_plan(&mut self) {
        self.state = wsa_core::install::read_state(&self.folder);
        let package = self.system.as_ref().and_then(|s| s.package.as_ref());
        self.package_is_ours = package.is_some_and(|p| same_folder(&p.location, &self.folder));
        self.plan = match (&self.manifest, &self.system) {
            (Some(manifest), Some(system)) => {
                let plan = wsa_core::install::make_plan(manifest, &self.state, system, &self.folder);
                let place = |c: &Component| manifest.components.iter().position(|m| m.id == c.id);
                Plan {
                    items: plan
                        .items
                        .iter()
                        .filter_map(|i| Some((place(i.component)?, i.needed)))
                        .collect(),
                    download_bytes: plan.download_bytes,
                    disk_bytes: plan.disk_bytes,
                    older: plan.older,
                }
            }
            _ => Plan::default(),
        };
    }

    fn installed_before(&self) -> bool {
        !self.state.components.is_empty()
    }

    /// What the Install button does now.
    pub fn install(&self) -> Install {
        if !self.installed_before() {
            Install::New
        } else if self.plan.older {
            // An older release from the source is no update: nothing to do unless asked for.
            Install::GoBack
        } else if self.plan.up_to_date() {
            Install::Repair
        } else {
            Install::Update
        }
    }

    /// WSA is registered.
    pub fn has_package(&self) -> bool {
        self.system.as_ref().is_some_and(|s| s.package.is_some())
    }

    fn supported(&self) -> bool {
        self.system.as_ref().is_some_and(SystemInfo::supported)
    }

    /// The newer app the source offers: this product's, never the C++ one's.
    pub fn newer_app(&self) -> Option<&AppRelease> {
        wsa_manifest::newer_app(self.manifest.as_ref()?, APP_VERSION, self.official)
            .filter(|app| wsa_core::update::own_setup(app))
    }

    fn app_too_old(&self) -> bool {
        self.manifest
            .as_ref()
            .is_some_and(|m| wsa_manifest::app_too_old(m, APP_VERSION))
    }

    /// The "This PC" card has the Google Play row: an installed WSA whose release (as the source
    /// offers it) carries Google's apps.
    pub fn shows_google_play(&self) -> bool {
        self.has_package() && self.manifest.as_ref().is_none_or(|m| m.variant.contains("Google"))
    }

    /// `StatusFromPlan`.
    pub fn status(&self) -> (Level, String) {
        if self.system.is_some() && !self.supported() {
            let why = text::get(IDS_SYS_UNSUPPORTED);
            return (Level::Error, text::format(IDS_STATUS_UNSUPPORTED, &[&why]));
        }
        let Some(m) = &self.manifest else {
            return (Level::Error, text::get(IDS_STATUS_NO_RELEASE)); // the reason is shown in the card
        };
        if self.app_too_old() {
            let minimum = m.app.as_ref().and_then(|a| a.minimum.as_deref()).unwrap_or_default();
            return (Level::Warning, text::format(IDS_APP_TOO_OLD, &[&m.version, &minimum]));
        }
        let download = format_bytes(self.plan.download_bytes);
        match self.install() {
            Install::Repair => (Level::Success, text::format(IDS_STATUS_UPTODATE, &[&m.version])),
            Install::GoBack => (
                Level::Success,
                text::format(IDS_STATUS_NEWER, &[&self.state.version, &m.version]),
            ),
            Install::New => (Level::Info, text::format(IDS_STATUS_READY, &[&m.version, &download])),
            Install::Update => (Level::Info, text::format(IDS_STATUS_UPDATE, &[&m.version, &download])),
        }
    }

    pub fn installed_text(&self) -> String {
        if self.state.version.is_empty() {
            text::get(IDS_INSTALLED_NONE)
        } else {
            text::format(IDS_INSTALLED_META, &[&self.state.version])
        }
    }

    /// The release the source offers, or why there is none.
    pub fn release_text(&self) -> String {
        match (&self.manifest, &self.manifest_error) {
            (Some(m), _) => text::format(IDS_RELEASE_META, &[&m.version, &m.android, &m.variant]),
            (None, Some(error)) => text::render(error),
            (None, None) => text::get(IDS_RELEASE_NONE),
        }
    }

    /// The Download row.
    pub fn summary_text(&self) -> String {
        if self.manifest.is_none() {
            return "\u{2014}".to_owned();
        }
        match self.install() {
            Install::Repair => text::get(IDS_SUMMARY_NONE),
            Install::GoBack => text::get(IDS_SUMMARY_NEWER),
            Install::New | Install::Update => {
                let (download, disk) = (
                    format_bytes(self.plan.download_bytes),
                    format_bytes(self.plan.disk_bytes),
                );
                text::format(IDS_SUMMARY_DOWNLOAD, &[&download, &disk])
            }
        }
    }

    /// The components the plan lists, with their state (`IDS_COMP_...`).
    pub fn components(&self) -> impl Iterator<Item = (&Component, u32)> {
        let all = self.manifest.as_ref().map_or(&[][..], |m| &m.components);
        self.plan.items.iter().filter_map(move |&(at, needed)| {
            let component = all.get(at)?;
            let state = if !needed {
                IDS_COMP_INSTALLED
            } else if self.state.components.contains_key(&component.id) {
                IDS_COMP_UPDATE
            } else {
                IDS_COMP_NEW
            };
            Some((component, state))
        })
    }

    /// The rows of the "This PC" card.
    pub fn rows(&self) -> Vec<Row> {
        let get = text::get;
        let row = |label, value: String, mark| Row {
            label,
            value,
            mark,
            note: String::new(),
        };
        let noted = |label, value: String, mark, note| Row {
            label,
            value,
            mark,
            note: get(note),
        };
        let Some(s) = &self.system else {
            let reading = [
                IDS_SYS_WINDOWS,
                IDS_SYS_VMP,
                IDS_SYS_DEVMODE,
                IDS_SYS_PACKAGE,
                IDS_SYS_BLUETOOTH,
            ];
            return reading.map(|id| row(id, get(IDS_SYS_READING), Mark::Wait)).into();
        };
        let mut rows = vec![if !s.supported() {
            noted(IDS_SYS_WINDOWS, s.version(), Mark::Bad, IDS_SYS_UNSUPPORTED)
        } else if s.needs_patch() {
            noted(IDS_SYS_WINDOWS, s.version(), Mark::Todo, IDS_SYS_PATCH)
        } else {
            row(IDS_SYS_WINDOWS, s.version(), Mark::Ok)
        }];
        if s.x64_on_arm64 {
            let text = get(IDS_SYS_X64_ON_ARM64);
            rows.push(noted(IDS_SYS_WINDOWS, text, Mark::Bad, IDS_X64_ON_ARM64));
        }
        rows.push(match s.virtual_machine_platform {
            _ if s.virtualization_off => noted(IDS_SYS_VMP, get(IDS_SYS_VIRT_OFF), Mark::Alert, IDS_SYS_VIRT_HINT),
            None => row(IDS_SYS_VMP, get(IDS_UNKNOWN), Mark::Wait),
            Some(true) => row(IDS_SYS_VMP, get(IDS_SYS_ENABLED), Mark::Ok),
            Some(false) => noted(IDS_SYS_VMP, get(IDS_SYS_DISABLED), Mark::Todo, IDS_SYS_VMP_OFF),
        });
        rows.push(if s.developer_mode {
            row(IDS_SYS_DEVMODE, get(IDS_SYS_DEVMODE_ON), Mark::Ok)
        } else {
            let text = get(IDS_SYS_DEVMODE_DISABLED);
            noted(IDS_SYS_DEVMODE, text, Mark::Todo, IDS_SYS_DEVMODE_OFF)
        });
        rows.push(match &s.package {
            None => row(IDS_SYS_PACKAGE, get(IDS_SYS_PKG_NONE), Mark::Todo),
            Some(p) if !p.development_mode => {
                let text = text::format(IDS_SYS_PKG_STORE, &[&p.version]);
                noted(IDS_SYS_PACKAGE, text, Mark::Todo, IDS_SYS_PKG_REPLACED)
            }
            Some(p) if self.package_is_ours => {
                let text = text::format(IDS_SYS_PKG_OURS, &[&p.version]);
                row(IDS_SYS_PACKAGE, text, Mark::Ok)
            }
            Some(p) => {
                let text = text::format(IDS_SYS_PKG_FOLDER, &[&p.version, &p.location.display()]);
                noted(IDS_SYS_PACKAGE, text, Mark::Todo, IDS_SYS_PKG_REPLACED)
            }
        });
        rows.push(self.bluetooth_row());
        if self.shows_google_play() {
            rows.push(self.google_row(google_play::unix_ms_now()));
        }
        rows
    }

    /// The PC's Bluetooth adapter through the background host's bridge.
    fn bluetooth_row(&self) -> Row {
        let b = &self.bluetooth;
        let (value, mark, note) = if !b.known {
            (IDS_SYS_READING, Mark::Wait, None)
        } else if b.adapter.is_none() {
            (IDS_SYS_BT_NONE, Mark::Wait, None)
        } else if !self.official {
            (IDS_SYS_BT_UNOFFICIAL, Mark::Wait, None)
        } else if self.release == ReleaseState::Checking {
            (IDS_SYS_BT_CHECKING, Mark::Wait, None)
        } else if matches!(self.release, ReleaseState::Unsigned | ReleaseState::Modified) {
            (IDS_SYS_BT_RELEASE, Mark::Wait, None)
        } else if b.running {
            let note = b.autostart.then_some(IDS_SYS_BT_AUTOSTART);
            if b.connected {
                (IDS_SYS_BT_CONNECTED, Mark::Ok, note)
            } else {
                (IDS_SYS_BT_ON, Mark::Wait, note)
            }
        } else {
            (IDS_SYS_BT_OFF, Mark::Todo, Some(IDS_SYS_BT_HINT))
        };
        Row {
            label: IDS_SYS_BLUETOOTH,
            value: text::get(value),
            mark,
            note: note.map(text::get).unwrap_or_default(),
        }
    }

    /// Google lets an uncertified installation sign in once its device ID is registered.
    fn google_row(&self, now_ms: u64) -> Row {
        let (value, mark) = match self.google {
            _ if self.google_waiting => (text::get(IDS_SYS_GOOGLE_WAIT), Mark::Wait),
            GooglePlay::Allowed(until) => {
                // Google's answer at the last refresh. The hour only when it ends soon (a day for an
                // ID nobody registered): the row shares its line with the Register button.
                let soon = google_play::ends_soon(self.google, now_ms);
                let value = if until == 0 {
                    text::get(IDS_SYS_GOOGLE_ALLOWED_NOW)
                } else {
                    text::format(IDS_SYS_GOOGLE_ALLOWED, &[&user_time_text(until, soon)])
                };
                (value, if soon { Mark::Todo } else { Mark::Ok })
            }
            GooglePlay::Refused => (text::get(IDS_SYS_GOOGLE_REFUSED), Mark::Todo),
            GooglePlay::Registered => (text::get(IDS_SYS_GOOGLE_DONE), Mark::Ok),
            GooglePlay::NotRegistered => (text::get(IDS_SYS_GOOGLE_TODO), Mark::Todo),
        };
        Row {
            label: IDS_SYS_GOOGLE,
            value,
            mark,
            note: String::new(),
        }
    }
}

/// `fs::equivalent`: links resolved; a folder that does not exist is another one.
fn same_folder(a: &Path, b: &Path) -> bool {
    a.canonicalize().is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

/// What the Install button says: text, icon; and whether it (true) or Launch is the thing to do now.
pub fn install_look(install: Install) -> (u32, char, bool) {
    match install {
        Install::New => (IDS_BTN_INSTALL, icon::DOWNLOAD, true),
        Install::Update => (IDS_BTN_UPDATE, icon::SYNC, true),
        Install::Repair => (IDS_BTN_REINSTALL, icon::REPAIR, false),
        Install::GoBack => (IDS_BTN_ROLLBACK, icon::UNDO, false),
    }
}

/// Accent for the one thing to do.
pub fn kind(primary: bool) -> ButtonKind {
    if primary {
        ButtonKind::Accent
    } else {
        ButtonKind::Standard
    }
}

/// A component's name in the interface language; one this version does not know by its id.
pub fn component_name(id: &str) -> String {
    let name = match id {
        "system" => IDS_COMPNAME_SYSTEM,
        "system_ext" => IDS_COMPNAME_SYSTEM_EXT,
        "product" => IDS_COMPNAME_PRODUCT,
        "vendor" => IDS_COMPNAME_VENDOR,
        "kernel" => IDS_COMPNAME_KERNEL,
        "initrd" => IDS_COMPNAME_INITRD,
        "windows" => IDS_COMPNAME_WINDOWS,
        "wsapatch" => IDS_COMPNAME_WSAPATCH,
        _ => return id.to_owned(),
    };
    text::get(name)
}

/// The source chosen: "github", "mirror", "local" or "custom".
pub fn source_key(store: &Store) -> &'static str {
    match store.read("Source", "").as_str() {
        "local" => "local",
        "mirror" => "mirror",
        "custom" => "custom",
        _ => "github",
    }
}

/// What the source's button says.
pub fn source_text(store: &Store) -> String {
    match source_key(store) {
        "local" => text::format(IDS_SOURCE_LOCAL, &[&LOCAL_MANIFEST]),
        "mirror" => text::format(IDS_SOURCE_MIRROR, &[&MIRROR_MANIFEST]),
        "custom" => text::format(IDS_SOURCE_CUSTOM, &[&store.read("CustomManifest", "")]),
        _ => text::format(IDS_SOURCE_GITHUB, &[&GITHUB_REPO]),
    }
}

/// The status line of a running job (`ProgressText`).
pub fn progress_text(p: &Progress) -> String {
    const DOT: &str = "  \u{B7}  ";
    let phase = text::render(&p.phase);
    if p.permille < 0 {
        return format!("{phase}\u{2026}");
    }
    let mut text = format!("{}%{DOT}", p.permille / 10);
    if p.steps > 1 {
        text += &format!("{}/{}  ", p.step, p.steps);
    }
    text += &phase;
    if p.total != 0 {
        text += &format!("{DOT}{} / {}", format_bytes(p.done), format_bytes(p.total));
    }
    if p.speed != 0 {
        text += &format!("{DOT}{}/s", format_bytes(p.speed));
    }
    if p.eta > 0.0 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let left = text::format_duration(p.eta as u64);
        text += &format!("{DOT}{}", text::format(IDS_PROGRESS_LEFT, &[&left]));
    }
    text
}

/// What runs in the window now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Job {
    #[default]
    None,
    /// Can be canceled.
    Cancelable,
    /// WSA is being stopped: it takes as long as it takes.
    Stopping,
    /// An uninstallation: it takes seconds and cannot stop half-way.
    Removing,
}

/// The window's state as far as it decides what is possible.
#[derive(Debug, Clone, Copy)]
pub struct Now<'a> {
    pub model: &'a Model,
    pub job: Job,
    /// Windows and the release are being read.
    pub refreshing: bool,
    pub log_lines: usize,
}

/// `Can`: whether a command is possible now. Those of the apps panel are the panel's to say.
pub fn can(command: u32, now: &Now<'_>, platform: &dyn Platform) -> bool {
    let (m, sys) = (now.model, platform.system());
    let store = sys.store();
    let busy = now.job != Job::None;
    let idle = !busy && !now.refreshing;
    let removing = now.job == Job::Removing;
    let package = m.has_package();
    // A feature of the background host, which only the official build runs.
    let hosted = !removing && m.official;
    match command {
        ids::INSTALL => idle && m.manifest.is_some() && m.supported() && !m.app_too_old(),
        ids::UPDATE_APP => idle && !m.app_update.is_empty(),
        ids::UPDATE_CHECK => m.official, // the background host looks
        ids::CANCEL => now.job == Job::Cancelable,
        ids::UNINSTALL => {
            let system = m.system.as_ref();
            idle && system.is_some_and(|s| wsa_core::uninstall::removable(&m.folder, s))
        }
        ids::BT_START => hosted && m.bluetooth.adapter.is_some() && !m.bluetooth.running,
        ids::BT_STOP => m.bluetooth.running,
        ids::BT_TOGGLE | ids::BT_AUTOSTART => hosted && m.bluetooth.adapter.is_some(),
        ids::BT_LOG => wsa_host::log::path().is_some_and(|p| p.exists()),
        ids::NFC
        | ids::ELEVATION
        | ids::TRAY
        | ids::STOP_WITH_LAST_WINDOW
        | ids::KEYMAPPER
        | ids::APPS_IN_WINDOWS
        | ids::APPS_FOLDER
        | ids::WINDOWS_DRIVES
        | ids::WINDOWS_FOLDER_ADD
        | ids::ANDROID_PROXY
        | ids::HELLO_REMEMBER_OFF
        | ids::HELLO_REMEMBER_5
        | ids::HELLO_REMEMBER_30
        | ids::HELLO_REMEMBER_LOCK => hosted,
        ids::ANDROID_DRIVE => hosted && sys.android_drive_supported(), // SMB on its own port
        // Magisk and KernelSU-Next bring their own su: the link to 0 stays off while one of them is on.
        ids::ELEVATION_SU => {
            let mode = host::mode_enabled(store, MAGISK) || host::mode_enabled(store, KERNELSU);
            hosted && host::elevation_enabled(store) && !mode
        }
        ids::ELEVATION_MAGISK => !busy && m.official && host::elevation_enabled(store),
        // Only with an installed release that has KernelSU-Next's module (its manifest names it); off
        // works always.
        ids::ELEVATION_KERNELSU => {
            let offered = m.system.as_ref().is_some_and(|s| s.kernelsu.is_some());
            let possible = host::mode_enabled(store, KERNELSU) || offered;
            !busy && m.official && host::elevation_enabled(store) && possible
        }
        // Android's own settings and WSA's: any build.
        ids::SCREEN_LOCK => !busy && package,
        ids::SHARE_FOLDERS
        | ids::INSTALL_APK
        | ids::BACKUP
        | ids::RESTORE
        | ids::DEVELOPER_MODE
        | ids::MEMORY_DEFAULT
        | ids::GLES31
        | ids::VULKAN_APPS
        | ids::LAUNCH
        | ids::ANDROID_SETTINGS
        | ids::ANDROID_FILES
        | ids::STOP_WSA => !busy && package,
        ids::DISCARD_PREVIOUS => !busy && sys.previous_bytes() > 0,
        ids::OPEN_SHARED_FOLDER => package && sys.user_folder_sharing(),
        ids::COPY_ADB => package && sys.developer_mode(),
        ids::MEMORY_4 | ids::MEMORY_6 | ids::MEMORY_8 | ids::MEMORY_12 | ids::MEMORY_16 => {
            let size = ids::memory_of(command).unwrap_or(u64::MAX - WINDOWS_MEMORY);
            !busy && package && sys.memory().1.is_some_and(|all| size + WINDOWS_MEMORY <= all)
        }
        ids::REGISTER => !busy && m.shows_google_play() && m.official, // the host does it
        ids::REFRESH_GOOGLE_PLAY => !busy && m.shows_google_play(),
        ids::USB_DEVICES => !busy,                 // the inventory needs no Android
        ids::KEEP_RUNNING => !removing && package, // WSA's own setting
        ids::OPEN_FOLDER => m.folder.exists(),
        ids::CHECK
        | ids::CHANGE_FOLDER
        | ids::SOURCE_MENU
        | ids::SOURCE_LOCAL
        | ids::SOURCE_MIRROR
        | ids::SOURCE_GITHUB
        | ids::SOURCE_CUSTOM => idle,
        ids::COPY_LOG | ids::CLEAR_LOG => now.log_lines > 0,
        ids::APPS => !removing,
        _ => true,
    }
}

/// The check mark of a menu item that has one, from the settings; `None`: the item has none, or it
/// belongs to the window (the log, the apps panel, the language).
pub fn checked(command: u32, model: &Model, platform: &dyn Platform, theme: ThemeMode) -> Option<bool> {
    let sys: &dyn System = platform.system();
    let store = sys.store();
    let remember = |minutes| host::hello_remember_minutes(store) == minutes;
    Some(match command {
        ids::UPDATE_CHECK => store.read_dword("UpdateCheck", 1) != 0,
        ids::SOURCE_GITHUB => source_key(store) == "github",
        ids::SOURCE_MIRROR => source_key(store) == "mirror",
        ids::SOURCE_LOCAL => source_key(store) == "local",
        ids::SOURCE_CUSTOM => source_key(store) == "custom",
        ids::BT_AUTOSTART => model.bluetooth.autostart,
        ids::BT_TOGGLE => model.bluetooth.running,
        ids::NFC => host::nfc_enabled(store),
        ids::ELEVATION => host::elevation_enabled(store),
        ids::ELEVATION_SU => {
            let mode = host::mode_enabled(store, MAGISK) || host::mode_enabled(store, KERNELSU);
            host::elevation_su_enabled(store) && !mode
        }
        ids::ELEVATION_MAGISK => host::mode_enabled(store, MAGISK),
        ids::ELEVATION_KERNELSU => host::mode_enabled(store, KERNELSU),
        ids::SHARE_FOLDERS => sys.user_folder_sharing(),
        ids::DEVELOPER_MODE => sys.developer_mode(),
        ids::GLES31 => sys.gles31(),
        ids::VULKAN_APPS => sys.vulkan_for_apps(),
        ids::THEME_AUTO => theme == ThemeMode::Automatic,
        ids::THEME_LIGHT => theme == ThemeMode::Light,
        ids::THEME_DARK => theme == ThemeMode::Dark,
        ids::MEMORY_DEFAULT => sys.vm_memory() == 0,
        ids::MEMORY_4 | ids::MEMORY_6 | ids::MEMORY_8 | ids::MEMORY_12 | ids::MEMORY_16 => {
            ids::memory_of(command) == Some(sys.vm_memory())
        }
        ids::TRAY => host::tray_enabled(store),
        ids::STOP_WITH_LAST_WINDOW => host::stop_with_last_window(store),
        ids::KEEP_RUNNING => sys.keep_android_running(),
        ids::KEYMAPPER => host::keymapper_enabled(store),
        ids::APPS_IN_WINDOWS => host::apps_in_windows(store),
        ids::APPS_FOLDER => !host::apps_folder(store).is_empty(),
        ids::ANDROID_DRIVE => host::android_drive_enabled(store),
        ids::ANDROID_PROXY => host::android_proxy_enabled(store),
        ids::WINDOWS_DRIVES => host::windows_drives_enabled(store),
        ids::HELLO_REMEMBER_OFF => remember(0),
        ids::HELLO_REMEMBER_5 => remember(5),
        ids::HELLO_REMEMBER_30 => remember(30),
        ids::HELLO_REMEMBER_LOCK => remember(wsa_host::settings::HELLO_UNTIL_LOCKED),
        ids::WINDOWS_FOLDER_FIRST..=ids::WINDOWS_FOLDER_LAST => true, // shared: a click removes it
        _ => return None,
    })
}
