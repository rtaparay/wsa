// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A PC that exists only in the tests: nothing is installed, stopped, started or opened, and the
//! settings are in a throwaway key.
use crate::panel::Panel;
use crate::platform::Platform;
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::UI::WindowsAndMessaging::{WM_ERASEBKGND, WM_PAINT, WM_PRINTCLIENT, WS_CHILD, WS_TABSTOP};
use wsa_app::host::HostLink;
use wsa_app::sys::Gpu;
use wsa_app::system::{Bytes, RootApk, System};
use wsa_biometrics::verify::HelloStatus;
use wsa_bridges::apk::{ApkError, AppEntry, GoogleAnswer, InstalledVersion, Stage};
use wsa_bridges::nfc::Reader;
use wsa_core::apk_store::{ApkSource, StoredApk};
use wsa_core::install::{Callbacks, Options, Outcome};
use wsa_core::package::PackageInfo;
use wsa_core::privacy::{Access, Device};
use wsa_core::progress::Progress;
use wsa_core::release::ReleaseState;
use wsa_core::system::SystemInfo;
use wsa_core::uninstall::{Removal, RemovalOutcome};
use wsa_core::{Level, Message, Result};
use wsa_dialogs::apps_panel::{AppAction, Hooks};
use wsa_gui::d2d::{self, Align, Font, SharedFonts};
use wsa_gui::geom::RectI;
use wsa_gui::win::{Class, ClassLook, Create, Handler, Msg};
use wsa_gui::{gdi, sys, theme};
use wsa_hyperv::{StopToken, VmStop};
use wsa_manifest::{AppRelease, KernelSuRelease, Manifest};
use wsa_win::handle::RegRoot;
use wsa_win::settings::Store;
use wsa_win::signature::Origin;

/// A settings key of one test, gone with it.
#[derive(Debug)]
struct Key(Store);

/// The keys made and not removed yet. A test that panics leaks its window, and with it the key's
/// owner: [`remove_keys`] takes them away then.
static KEYS: Mutex<Vec<Store>> = Mutex::new(Vec::new());

impl Key {
    fn new(name: &str) -> Self {
        let store = Store::new(RegRoot::CurrentUser, &format!(r"Software\KVC\WSA-Test-window-{name}"));
        KEYS.lock().unwrap_or_else(PoisonError::into_inner).push(store.clone());
        Self(store)
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        self.0.remove_key();
        let mut keys = KEYS.lock().unwrap_or_else(PoisonError::into_inner);
        keys.retain(|key| key.path() != self.0.path());
    }
}

/// Removes what a test that panicked left in the registry.
pub fn remove_keys() {
    for key in KEYS.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
        key.remove_key();
    }
}

/// A number no other test of this machine has now.
pub fn unique() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// What the PC is like.
#[derive(Debug, Clone)]
pub struct Pc {
    pub info: SystemInfo,
    pub manifest: Option<Manifest>,
    pub official: bool,
    pub adapter: Option<u64>,
    pub host_running: bool,
    pub bluetooth_connected: bool,
    pub vm_running: bool,
    pub android_window: bool,
    /// Installing waits until it is canceled.
    pub install_waits: bool,
    /// Installing asks this, and fails without a yes.
    pub question: Option<&'static str>,
    pub setup: Option<String>,
    pub stopped: VmStop,
    pub google: GoogleAnswer,
    pub previous: u64,
    pub blocked: bool,
    pub memory: u64,
    pub developer_mode: bool,
    pub gles31: bool,
}

/// The PC and what was done to it.
#[derive(Debug)]
pub struct Inner {
    key: Key,
    pub pc: Mutex<Pc>,
    calls: Mutex<Vec<String>>,
    /// The event of a host that does not run.
    event: String,
}

/// One handle of it: the window's, or a job's with its stop token.
#[derive(Debug, Clone)]
pub struct Fake(pub Arc<Inner>, StopToken);

impl Fake {
    pub fn new(pc: Pc) -> Self {
        let name = unique();
        let inner = Inner {
            key: Key::new(&name),
            pc: Mutex::new(pc),
            calls: Mutex::default(),
            event: format!(r"Local\wsa-window-test.{name}"),
        };
        // Never this PC's own installation, which the default folder may hold.
        let nowhere = std::env::temp_dir().join(format!("wsa-window-none-{name}"));
        let _ = inner.key.0.write("InstallFolder", &nowhere.to_string_lossy());
        Self(Arc::new(inner), StopToken::never())
    }
    fn pc(&self) -> Pc {
        self.0.pc.lock().unwrap().clone()
    }
    pub fn change(&self, change: impl FnOnce(&mut Pc)) {
        change(&mut self.0.pc.lock().unwrap());
    }
    fn note(&self, call: impl Into<String>) {
        self.0.calls.lock().unwrap().push(call.into());
    }
    /// What was done since the last time, in order.
    pub fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.0.calls.lock().unwrap())
    }
    pub fn settings(&self) -> &Store {
        &self.0.key.0
    }
}

impl HostLink for Fake {
    fn running(&self) -> bool {
        self.pc().host_running
    }
    fn start(&self) -> Result<()> {
        self.note("host start");
        Ok(())
    }
    fn reload(&self) {
        self.note("host reload");
    }
    fn request_registration(&self) -> bool {
        self.note("register");
        self.pc().host_running
    }
}

impl Platform for Fake {
    fn system(&self) -> &dyn System {
        self
    }
    fn job(&self, stop: &StopToken) -> Box<dyn System> {
        Box::new(Self(self.0.clone(), stop.clone()))
    }
    fn bluetooth_adapter(&self) -> Option<u64> {
        self.pc().adapter
    }
    fn bluetooth_connected(&self) -> bool {
        self.pc().bluetooth_connected
    }
    fn autostart_enabled(&self) -> bool {
        false
    }
    fn set_autostart(&self, on: bool) -> Result<()> {
        self.note(format!("autostart {on}"));
        Ok(())
    }
    fn host_changed_event(&self) -> String {
        self.0.event.clone()
    }
    fn virtualization_off(&self) -> bool {
        self.pc().info.virtualization_off
    }
    fn android_window_shown(&self) -> bool {
        self.pc().android_window
    }
    fn update_app(
        &self,
        app: &AppRelease,
        progress: Bytes<'_>,
        _: &mut dyn FnMut(Message),
        _: &StopToken,
    ) -> Result<()> {
        progress(app.size, app.size);
        self.note(format!("update to {}", app.version));
        Ok(())
    }
    fn open(&self, _: HWND, target: &str) {
        self.note(format!("open {target}"));
    }
    fn browse(&self, url: &str) {
        self.note(format!("browse {url}"));
    }
    fn install_app_file(&self, file: &Path) -> std::result::Result<(), u32> {
        self.note(format!("app {}", file.display()));
        if file.extension().is_some_and(|e| e == "bad") {
            return Err(5); // access denied
        }
        Ok(())
    }
    fn restart_windows(&self) {
        self.note("restart Windows");
    }
    fn usb_devices(&self, _: HWND) {
        self.note("usb");
    }
}

#[allow(unused_variables)]
impl System for Fake {
    fn store(&self) -> &Store {
        self.settings()
    }
    fn host(&self) -> &dyn HostLink {
        self
    }
    fn is_elevated(&self) -> bool {
        true
    }
    fn origin(&self) -> Origin {
        Origin::Unsigned
    }
    fn official_features(&self) -> bool {
        self.pc().official
    }
    fn vm_running(&self) -> bool {
        self.pc().vm_running
    }
    fn compute_systems_json(&self) -> String {
        String::new()
    }
    fn inspect(&self) -> SystemInfo {
        self.pc().info
    }
    fn memory(&self) -> (Option<u64>, Option<u64>) {
        (Some(16 << 30), Some(15 << 30))
    }
    fn graphics_preference(&self) -> u32 {
        0
    }
    fn first_gpu(&self, minimum_power: bool) -> Gpu {
        Gpu::None
    }
    fn device_access(&self, device: Device) -> Access {
        if self.pc().blocked && device == Device::Microphone {
            Access::BlockedForWsa
        } else {
            Access::Allowed
        }
    }
    fn hello_status(&self) -> HelloStatus {
        HelloStatus::Available
    }
    fn smart_app_control_on(&self) -> bool {
        false
    }
    fn load_manifest(&self, url: &str) -> Result<Manifest> {
        self.note(format!("manifest {url}"));
        self.pc()
            .manifest
            .ok_or_else(|| Message::from("The server did not answer."))
    }
    fn install(&self, manifest: &Manifest, options: &Options, cb: &Callbacks<'_>) -> Result<Outcome> {
        self.note(format!("install {} older={}", manifest.version, options.allow_older));
        (cb.log)(Level::Info, Message::from("first line"));
        (cb.progress)(&Progress {
            phase: Message::from("Downloading system.vhdx"),
            permille: 400,
            ..Progress::default()
        });
        let pc = self.pc();
        if let Some(question) = pc.question
            && !(cb.confirm)(&Message::from(question))
        {
            return Err(Message::from("refused"));
        }
        while self.pc().install_waits {
            if self.1.is_stopped() {
                return Err(Message::Id(wsa_lang::ids::IDS_CANCELED));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(Outcome {
            restart_needed: false,
            installed: 1,
        })
    }
    fn uninstall(&self, folder: &Path, mode: Removal, cb: &Callbacks<'_>) -> Result<RemovalOutcome> {
        self.note(format!("uninstall {mode:?}"));
        Ok(RemovalOutcome {
            restart_needed: false,
            leftovers: Vec::new(),
        })
    }
    fn verify_installed(&self, folder: &Path) -> ReleaseState {
        ReleaseState::Official
    }
    fn wsa_folder(&self) -> Option<PathBuf> {
        None
    }
    fn package_data_folder(&self) -> PathBuf {
        PathBuf::new()
    }
    fn folder_size(&self, folder: &Path) -> u64 {
        3 << 30
    }
    fn setup_product(&self) -> Option<String> {
        self.pc().setup
    }
    fn runs_from_host_folder(&self) -> bool {
        false
    }
    fn remove_through_setup(&self, product: &str, everything: bool, wait: bool) -> Result<()> {
        self.note(format!("setup {product} everything={everything}"));
        Ok(())
    }
    fn stop_wsa(&self) -> VmStop {
        self.note("stop");
        self.change(|pc| pc.vm_running = false);
        self.pc().stopped
    }
    fn backup(&self, parent: &Path, release: &str, progress: &dyn Fn(&Progress)) -> Result<PathBuf> {
        self.note("backup");
        Ok(parent.to_owned())
    }
    fn restore(&self, folder: &Path, progress: &dyn Fn(&Progress)) -> Result<()> {
        self.note("restore");
        Ok(())
    }
    fn previous_bytes(&self) -> u64 {
        self.pc().previous
    }
    fn discard_previous(&self) -> Result<()> {
        self.note("discard");
        Ok(())
    }
    fn vm_memory(&self) -> u64 {
        self.pc().memory
    }
    fn set_vm_memory(&self, bytes: u64) -> Result<()> {
        self.change(|pc| pc.memory = bytes);
        Ok(())
    }
    fn developer_mode(&self) -> bool {
        self.pc().developer_mode
    }
    fn set_developer_mode(&self, enabled: bool) -> Result<()> {
        self.change(|pc| pc.developer_mode = enabled);
        Ok(())
    }
    fn apply_developer_mode(&self, enabled: bool) -> bool {
        false
    }
    fn open_wsa_developer_settings(&self) -> Result<()> {
        Ok(())
    }
    fn keep_android_running(&self) -> bool {
        false
    }
    fn set_keep_android_running(&self, enabled: bool) -> Result<()> {
        self.note(format!("keep running {enabled}"));
        Ok(())
    }
    fn gles31(&self) -> bool {
        self.pc().gles31
    }
    fn set_gles31(&self, enabled: bool) -> Result<()> {
        self.change(|pc| pc.gles31 = enabled);
        Ok(())
    }
    fn vulkan_for_apps(&self) -> bool {
        false
    }
    fn set_vulkan_for_apps(&self, enabled: bool) -> Result<()> {
        Ok(())
    }
    fn user_folder_sharing(&self) -> bool {
        false
    }
    fn set_user_folder_sharing(&self, enabled: bool) -> Result<()> {
        Ok(())
    }
    fn launch_android(&self) -> Result<()> {
        self.note("launch");
        Ok(())
    }
    fn launch_android_settings(&self) -> Result<()> {
        self.note("launch settings");
        Ok(())
    }
    fn launch_android_files(&self) -> Result<()> {
        self.note("launch files");
        Ok(())
    }
    fn launch_button_app(&self) -> String {
        String::new()
    }
    fn set_launch_button_app(&self, package: &str) {}
    fn android_app_listed(&self, package: &str) -> bool {
        true
    }
    fn apps_start_menu_folder(&self) -> Option<PathBuf> {
        None
    }
    fn release_apps_folder(&self, folder: &Path) {}
    fn show_android_apps(&self) {}
    fn host_listening(&self) -> bool {
        false
    }
    fn list_apps(&self) -> Result<Vec<AppEntry>, ApkError> {
        Ok(Vec::new())
    }
    fn reconcile_launcher_apps(&self) {}
    fn query_installed(&self, package: &str) -> Option<InstalledVersion> {
        None
    }
    fn install_app(
        &self,
        bundle: &mut wsa_apk::Bundle<File>,
        progress: &mut dyn FnMut(Stage, u64, u64),
    ) -> Result<String, ApkError> {
        Err(ApkError::NoHost)
    }
    fn uninstall_app(&self, package: &str) -> Result<String, ApkError> {
        Err(ApkError::NoHost)
    }
    fn clear_app_data(&self, package: &str) -> Result<String, ApkError> {
        Err(ApkError::NoHost)
    }
    fn refresh_google_play(&self) -> Result<GoogleAnswer, ApkError> {
        Ok(self.pc().google)
    }
    fn nfc_readers(&self) -> wsa_win::Result<Vec<Reader>> {
        Ok(Vec::new())
    }
    fn windows_proxy(&self) -> String {
        String::new()
    }
    fn android_drive_supported(&self) -> bool {
        false
    }
    fn windows_shares(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    fn kernelsu_release(&self) -> Option<KernelSuRelease> {
        None
    }
    fn root_apk(&self, which: RootApk) -> Option<StoredApk> {
        None
    }
    fn find_magisk(&self) -> Result<ApkSource> {
        Ok(ApkSource {
            version: "v31.1".into(),
            url: String::new(),
            size: 10 << 20,
            sha256: "00".into(),
        })
    }
    fn find_kernelsu(&self, release: &KernelSuRelease) -> Result<ApkSource> {
        self.find_magisk()
    }
    fn download_root_apk(
        &self,
        which: RootApk,
        source: &ApkSource,
        progress: Bytes<'_>,
        log: &mut dyn FnMut(Message),
    ) -> Result<()> {
        progress(source.size, source.size);
        self.note(format!("download {which:?}"));
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// States
// ---------------------------------------------------------------------------------------------

/// The ids and sizes of a real release.
const COMPONENTS: [(&str, u64); 9] = [
    ("system", 429_496_730),
    ("system_ext", 81_788_928),
    ("product", 647_391_027),
    ("vendor", 71_093_453),
    ("kernel", 17_511_219),
    ("initrd", 701_235),
    ("windows", 25_690_112),
    ("metadata", 10_445),
    ("userdata", 10_956),
];

/// The digest of component `index` in release `version`.
fn digest(version: &str, index: usize) -> String {
    let seed = version
        .bytes()
        .fold(index as u64 + 1, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
    format!("{seed:016x}").repeat(4)
}

/// A release manifest as it is published.
pub fn manifest(version: &str, variant: &str) -> Manifest {
    let components: Vec<String> = COMPONENTS
        .iter()
        .enumerate()
        .map(|(i, (id, size))| {
            let archive = *id == "windows";
            format!(
                r#"{{"id":"{id}","kind":"{}","target":"{}","url":"{id}.zst","packedSize":{size},"packedSha256":"{}","size":{}}}"#,
                if archive { "archive" } else { "disk" },
                if archive { ".".to_owned() } else { format!("{id}.vhdx") },
                digest(version, i),
                size * 3,
            )
        })
        .collect();
    let app = format!(
        r#"{{"version":"9.9.9","url":"https://example.org/WSA-Rust.msi","size":4000000,"sha256":"{}"}}"#,
        "ab".repeat(32)
    );
    let json = format!(
        r#"{{"format":1,"name":"WSA-Rust","version":"{version}","android":"Android 15 (BP1A.250505.005.D1)","variant":"{variant}","app":{app},"components":[{}]}}"#,
        components.join(",")
    );
    let mut manifest = wsa_manifest::parse(json.as_bytes()).unwrap_or_else(|e| panic!("{e:?}: {json}"));
    manifest.source = "https://example.org/manifest.json".into();
    manifest
}

/// A folder with release `version` installed, gone with the test.
#[derive(Debug)]
pub struct Installed(pub PathBuf);

impl Installed {
    pub fn new(version: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("wsa-window-test-{}", unique()));
        std::fs::create_dir_all(&folder).unwrap();
        let this = Self(folder);
        this.write(version);
        this
    }
    pub fn write(&self, version: &str) {
        let mut state = wsa_manifest::InstalledState {
            version: version.to_owned(),
            ..Default::default()
        };
        for (i, (id, _)) in COMPONENTS.iter().enumerate() {
            state.components.insert((*id).to_owned(), digest(version, i));
            if *id != "windows" {
                std::fs::write(self.0.join(format!("{id}.vhdx")), b"x").unwrap();
            }
        }
        std::fs::write(self.0.join(wsa_manifest::PACKAGE_MANIFEST), b"<Package/>").unwrap();
        wsa_core::install::write_state(&self.0, &state).unwrap();
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub const RELEASE: &str = "15.0.20261212.3";

/// A Windows 11 PC without WSA, for which the source offers [`RELEASE`].
pub fn bare_pc() -> Pc {
    Pc {
        info: SystemInfo {
            build: 26200,
            revision: 7171,
            edition: "Windows 11 Pro".into(),
            display_version: "25H2".into(),
            virtual_machine_platform: Some(false),
            ..SystemInfo::default()
        },
        manifest: Some(manifest(RELEASE, "Google Play")),
        official: true,
        adapter: Some(0x0011_2233_4455),
        host_running: true,
        bluetooth_connected: false,
        vm_running: false,
        android_window: false,
        install_waits: false,
        question: None,
        setup: None,
        stopped: VmStop::ShutDown,
        google: GoogleAnswer::default(),
        previous: 0,
        blocked: false,
        memory: 0,
        developer_mode: false,
        gles31: false,
    }
}

/// The same PC with WSA registered from `folder`.
pub fn wsa_pc(folder: &Path) -> Pc {
    let bare = bare_pc();
    Pc {
        info: SystemInfo {
            virtual_machine_platform: Some(true),
            developer_mode: true,
            package: Some(PackageInfo {
                full_name: "MicrosoftCorporationII.WindowsSubsystemForAndroid_2407".into(),
                version: "2407.40000.4.0".into(),
                location: folder.to_owned(),
                development_mode: true,
            }),
            ..bare.info.clone()
        },
        ..bare
    }
}

// ---------------------------------------------------------------------------------------------
// The apps panel
// ---------------------------------------------------------------------------------------------

/// A card in the panel's place.
pub struct FakePanel {
    fonts: SharedFonts,
    hooks: Hooks,
    hwnd: Cell<HWND>,
    open: Cell<bool>,
    pub ran: RefCell<Vec<AppAction>>,
}

struct Shared(Rc<FakePanel>);

pub fn fake_panel(fonts: SharedFonts, hooks: Hooks) -> Box<dyn Panel> {
    Box::new(Shared(Rc::new(FakePanel {
        fonts,
        hooks,
        hwnd: Cell::default(),
        open: Cell::new(false),
        ran: RefCell::default(),
    })))
}

impl FakePanel {
    fn paint(&self, hwnd: HWND, dc: HDC) {
        let (fonts, client) = (self.fonts.get(), sys::client_rect(hwnd));
        let draw = |c: &mut d2d::Canvas<'_>| {
            let (f, p, r) = (c.fonts(), theme::palette(), client.to_f());
            c.clear(theme::base());
            c.fill(r, p.card, f.f(8.0));
            c.stroke(r, p.card_stroke, f.f(8.0), 1.0);
            c.text("(the apps panel)", r, Font::Body, p.text3, Align::Center);
        };
        d2d::paint(dc, client, &fonts, draw, None);
    }
}

impl Handler for FakePanel {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        match msg.id {
            WM_PAINT => gdi::with_paint(msg.hwnd, |dc| self.paint(msg.hwnd, dc)),
            WM_PRINTCLIENT => self.paint(msg.hwnd, HDC(msg.wparam as *mut _)),
            WM_ERASEBKGND => return Some(1),
            _ => return None,
        }
        Some(0)
    }
}

impl Panel for Shared {
    fn create(&self, parent: HWND, id: i32) -> Result<HWND> {
        let class = Class::<FakePanel>::register("WSARust.Test.Panel", ClassLook::default())?;
        let with = Create {
            style: WS_CHILD | WS_TABSTOP,
            parent: Some(parent),
            id,
            ..Create::default()
        };
        let hwnd = class.create(&self.0, &with)?;
        self.0.hwnd.set(hwnd);
        Ok(hwnd)
    }
    fn hwnd(&self) -> HWND {
        self.0.hwnd.get()
    }
    fn is_open(&self) -> bool {
        self.0.open.get()
    }
    fn open(&self, open: bool) {
        self.0.open.set(open);
        sys::show(self.hwnd(), open);
        (self.0.hooks.toggled)(open);
    }
    fn place(&self, area: RectI) {
        sys::place(self.hwnd(), area);
    }
    fn reload(&self) {}
    fn relayout(&self) {}
    fn can(&self, action: AppAction) -> bool {
        action != AppAction::Store
    }
    fn run(&self, action: AppAction) {
        self.0.ran.borrow_mut().push(action);
        (self.0.hooks.log)(Level::Success, "the app did it");
    }
    fn selected_is_launch_button_app(&self) -> bool {
        false
    }
}
