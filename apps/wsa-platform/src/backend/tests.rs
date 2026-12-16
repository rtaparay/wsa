// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The commands on a fake system: their output, exit codes, what they ask of the system and in
//! which order. Settings live in a throwaway key; nothing else of the PC changes.
use super::AppBackend;
use crate::host::HostLink;
use crate::sys::Gpu;
use crate::system::{Bytes, RootApk, System};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use wsa_biometrics::verify::HelloStatus;
use wsa_bridges::apk::{ApkError, AppEntry, GoogleAnswer, InstalledVersion, Stage};
use wsa_bridges::nfc::{Reader, ReaderKind};
use wsa_cli::exit::{CANCELED, FAILED, OK, RESTART, UNAVAILABLE, USAGE};
use wsa_cli::{Args, Capture, Context, run_with};
use wsa_core::apk_store::{ApkSource, StoredApk};
use wsa_core::install::{Callbacks, Options, Outcome};
use wsa_core::package::PackageInfo;
use wsa_core::privacy::{Access, Device};
use wsa_core::progress::Progress;
use wsa_core::release::ReleaseState;
use wsa_core::system::SystemInfo;
use wsa_core::uninstall::{Removal, RemovalOutcome};
use wsa_core::{Level, Message, Result};
use wsa_hyperv::VmStop;
use wsa_lang::ids::IDS_CANCELED;
use wsa_manifest::{KernelSuRelease, Manifest};
use wsa_win::handle::RegRoot;
use wsa_win::settings::{REG_PARENT, Store};
use wsa_win::signature::Origin;

/// `HKCU\Software\KVC\WSA-Test-<pid>-app-<n>`, deleted when dropped.
struct TestKey(Store);

impl TestKey {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = format!(r"{REG_PARENT}\WSA-Test-{}-app-{n}", std::process::id());
        let store = Store::new(RegRoot::CurrentUser, &path);
        store.remove_key();
        Self(store)
    }
}

impl Drop for TestKey {
    fn drop(&mut self) {
        self.0.remove_key();
    }
}

const MANIFEST: &str = r#"{
  "format": 1, "name": "WSA-Rust", "version": "15.0.2", "android": "Android 15", "variant": "Google Play",
  "components": [{
    "id": "system", "kind": "disk", "target": "system.vhdx", "url": "system.vhdx.zst",
    "packedSize": 431234567, "packedSha256": "83fa7ffc1baed569174f9b5c8667d913571b5be958985947cc20f66079c39667",
    "size": 1085665280, "sha256": "ed61c590188d4557a5e0dd8a91e9d1dfde2af0ab0a9dd9d496ac6226aac60285",
    "version": "15.0.2" }]
}"#;

fn manifest() -> Manifest {
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let json = MANIFEST.replacen("\"format\": 1,", &format!("\"format\": 1, \"arch\": \"{arch}\","), 1);
    wsa_manifest::parse(json.as_bytes()).expect("the test manifest")
}

/// What the fake answers; every change asked for is noted in `calls`.
struct Fake {
    key: TestKey,
    calls: Mutex<Vec<String>>,
    elevated: bool,
    official: bool,
    hello: HelloStatus,
    host_running: bool,
    host_listening: bool,
    vm_running: bool,
    /// Every change of a setting of WSA's fails with this.
    refuse: Option<&'static str>,
    info: SystemInfo,
    manifest: Option<Manifest>,
    /// What `install` asks; its answer decides whether it goes on.
    question: Option<&'static str>,
    restart: bool,
    leftovers: usize,
    setup: Option<String>,
    in_host_folder: bool,
    verdict: ReleaseState,
    stopped: VmStop,
    previous: u64,
    developer_live: bool,
    launch_button: &'static str,
    listed: bool,
    apps_folder: Option<PathBuf>,
    apps: Vec<AppEntry>,
    installed: Option<InstalledVersion>,
    google: GoogleAnswer,
    readers: Vec<Reader>,
    drive_supported: bool,
    proxy: &'static str,
    kernelsu: Option<KernelSuRelease>,
    stored: Option<StoredApk>,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            key: TestKey::new(),
            calls: Mutex::default(),
            elevated: true,
            official: true,
            hello: HelloStatus::Available,
            host_running: false,
            host_listening: false,
            vm_running: false,
            refuse: None,
            info: SystemInfo::default(),
            manifest: Some(manifest()),
            question: None,
            restart: false,
            leftovers: 0,
            setup: None,
            in_host_folder: false,
            verdict: ReleaseState::Official,
            stopped: VmStop::ShutDown,
            previous: 0,
            developer_live: true,
            launch_button: "",
            listed: true,
            apps_folder: None,
            apps: Vec::new(),
            installed: None,
            google: GoogleAnswer::default(),
            readers: Vec::new(),
            drive_supported: true,
            proxy: "",
            kernelsu: None,
            stored: None,
        }
    }
}

impl Fake {
    fn note(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }
    fn change(&self, call: String) -> Result<()> {
        self.note(call);
        self.refuse.map_or(Ok(()), |text| Err(Message::from(text)))
    }
    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
    fn run(&self, words: &[&str]) -> (i32, Capture) {
        let ctx = Context {
            default_folder: r"C:\Program Files\WSA".to_owned(),
            language_folder: PathBuf::from("does-not-exist"),
            physical_memory: || Some(16 << 30),
            com: false,
        };
        let argv: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
        let mut con = Capture::new();
        let code = run_with(&mut con, &AppBackend::new(self), &argv, &ctx);
        (code, con)
    }
    /// The exit code, stdout, stderr.
    fn say(&self, words: &[&str]) -> (i32, String, String) {
        let (code, con) = self.run(words);
        (code, con.out, con.err)
    }
}

impl HostLink for Fake {
    fn running(&self) -> bool {
        self.host_running
    }
    fn start(&self) -> Result<()> {
        self.note("host start");
        Ok(())
    }
    fn reload(&self) {
        self.note("host reload");
    }
    fn request_registration(&self) -> bool {
        self.host_running
    }
}

impl System for Fake {
    fn store(&self) -> &Store {
        &self.key.0
    }
    fn host(&self) -> &dyn HostLink {
        self
    }
    fn is_elevated(&self) -> bool {
        self.elevated
    }
    fn origin(&self) -> Origin {
        if self.official {
            Origin::Official
        } else {
            Origin::Unsigned
        }
    }
    fn official_features(&self) -> bool {
        self.official
    }
    fn vm_running(&self) -> bool {
        self.vm_running
    }
    fn compute_systems_json(&self) -> String {
        "[]".to_owned()
    }
    fn inspect(&self) -> SystemInfo {
        self.info.clone()
    }
    fn memory(&self) -> (Option<u64>, Option<u64>) {
        (Some(32 << 30), Some(31 << 30))
    }
    fn graphics_preference(&self) -> u32 {
        2
    }
    fn first_gpu(&self, _: bool) -> Gpu {
        Gpu::Adapter {
            name: "Test GPU".to_owned(),
            driver: Some((32 << 48) | (15 << 16) | 9186),
        }
    }
    fn device_access(&self, device: Device) -> Access {
        match device {
            Device::Microphone => Access::Allowed,
            Device::Camera => Access::BlockedForApps,
        }
    }
    fn hello_status(&self) -> HelloStatus {
        self.hello
    }
    fn smart_app_control_on(&self) -> bool {
        true
    }
    fn load_manifest(&self, url: &str) -> Result<Manifest> {
        self.note(format!("manifest {url}"));
        self.manifest.clone().ok_or_else(|| Message::from("no manifest"))
    }
    fn install(&self, _: &Manifest, options: &Options, cb: &Callbacks<'_>) -> Result<Outcome> {
        self.note(format!(
            "install register={} keep={} older={}",
            options.register_package, options.keep_downloads, options.allow_older
        ));
        let step = |permille, done, speed| Progress {
            phase: Message::from("Downloading x"),
            permille,
            done,
            total: 4 << 20,
            speed,
            ..Progress::default()
        };
        (cb.log)(Level::Info, Message::from("first"));
        (cb.progress)(&step(-1, 0, 0)); // not shown
        (cb.progress)(&step(100, 1 << 20, 0));
        (cb.progress)(&step(200, 2 << 20, 3 << 20));
        (cb.log)(Level::Warning, Message::from("second"));
        if let Some(question) = self.question
            && !(cb.confirm)(&Message::from(question))
        {
            return Err(Message::Id(IDS_CANCELED));
        }
        Ok(Outcome {
            restart_needed: self.restart,
            installed: 1,
        })
    }
    fn uninstall(&self, _: &Path, mode: Removal, cb: &Callbacks<'_>) -> Result<RemovalOutcome> {
        self.note(format!("uninstall {mode:?}"));
        (cb.log)(Level::Info, Message::from("removing"));
        Ok(RemovalOutcome {
            restart_needed: self.restart,
            leftovers: vec![Message::from("left"); self.leftovers],
        })
    }
    fn verify_installed(&self, _: &Path) -> ReleaseState {
        self.verdict
    }
    fn wsa_folder(&self) -> Option<PathBuf> {
        self.info.package.as_ref().map(|p| p.location.clone())
    }
    fn package_data_folder(&self) -> PathBuf {
        PathBuf::from(r"C:\Data")
    }
    fn folder_size(&self, _: &Path) -> u64 {
        3 << 30
    }
    fn setup_product(&self) -> Option<String> {
        self.setup.clone()
    }
    fn runs_from_host_folder(&self) -> bool {
        self.in_host_folder
    }
    fn remove_through_setup(&self, product: &str, everything: bool, wait: bool) -> Result<()> {
        self.change(format!("setup {product} everything={everything} wait={wait}"))
    }
    fn stop_wsa(&self) -> VmStop {
        self.note("stop");
        self.stopped
    }
    fn backup(&self, parent: &Path, _: &str, progress: &dyn Fn(&Progress)) -> Result<PathBuf> {
        self.change(format!("backup {}", parent.display()))?;
        progress(&Progress {
            phase: Message::from("Copying"),
            done: 1 << 20,
            total: 2 << 20,
            ..Progress::default()
        });
        Ok(parent.join("saved"))
    }
    fn restore(&self, folder: &Path, _: &dyn Fn(&Progress)) -> Result<()> {
        self.change(format!("restore {}", folder.display()))
    }
    fn previous_bytes(&self) -> u64 {
        self.previous
    }
    fn discard_previous(&self) -> Result<()> {
        self.change("discard".to_owned())
    }
    fn vm_memory(&self) -> u64 {
        8 << 30
    }
    fn set_vm_memory(&self, bytes: u64) -> Result<()> {
        self.change(format!("memory {bytes}"))
    }
    fn developer_mode(&self) -> bool {
        true
    }
    fn set_developer_mode(&self, enabled: bool) -> Result<()> {
        self.change(format!("developer {enabled}"))
    }
    fn apply_developer_mode(&self, enabled: bool) -> bool {
        self.note(format!("developer live {enabled}"));
        self.developer_live
    }
    fn open_wsa_developer_settings(&self) -> Result<()> {
        self.change("open developer settings".to_owned())
    }
    fn keep_android_running(&self) -> bool {
        false
    }
    fn set_keep_android_running(&self, enabled: bool) -> Result<()> {
        self.change(format!("keep {enabled}"))
    }
    fn gles31(&self) -> bool {
        false
    }
    fn set_gles31(&self, enabled: bool) -> Result<()> {
        self.change(format!("gles31 {enabled}"))
    }
    fn vulkan_for_apps(&self) -> bool {
        true
    }
    fn set_vulkan_for_apps(&self, enabled: bool) -> Result<()> {
        self.change(format!("vulkan {enabled}"))
    }
    fn user_folder_sharing(&self) -> bool {
        true
    }
    fn set_user_folder_sharing(&self, enabled: bool) -> Result<()> {
        self.change(format!("share {enabled}"))
    }
    fn launch_android(&self) -> Result<()> {
        self.change("launch".to_owned())
    }
    fn launch_android_settings(&self) -> Result<()> {
        self.change("launch settings".to_owned())
    }
    fn launch_android_files(&self) -> Result<()> {
        self.change("launch files".to_owned())
    }
    fn launch_button_app(&self) -> String {
        self.launch_button.to_owned()
    }
    fn set_launch_button_app(&self, package: &str) {
        self.note(format!("launch button [{package}]"));
    }
    fn android_app_listed(&self, _: &str) -> bool {
        self.listed
    }
    fn apps_start_menu_folder(&self) -> Option<PathBuf> {
        self.apps_folder.clone()
    }
    fn release_apps_folder(&self, folder: &Path) {
        self.note(format!("release {}", folder.display()));
    }
    fn show_android_apps(&self) {
        self.note("show apps");
    }
    fn host_listening(&self) -> bool {
        self.host_listening
    }
    fn list_apps(&self) -> Result<Vec<AppEntry>, ApkError> {
        Ok(self.apps.clone())
    }
    fn reconcile_launcher_apps(&self) {
        self.note("reconcile");
    }
    fn query_installed(&self, _: &str) -> Option<InstalledVersion> {
        self.installed.clone()
    }
    fn install_app(
        &self,
        _: &mut wsa_apk::Bundle<File>,
        _: &mut dyn FnMut(Stage, u64, u64),
    ) -> Result<String, ApkError> {
        unreachable!("the tests install through install_opened")
    }
    fn uninstall_app(&self, package: &str) -> Result<String, ApkError> {
        self.note(format!("uninstall app {package}"));
        Ok("Success".to_owned())
    }
    fn clear_app_data(&self, _: &str) -> Result<String, ApkError> {
        Err(ApkError::NoAndroid)
    }
    fn refresh_google_play(&self) -> Result<GoogleAnswer, ApkError> {
        Ok(self.google.clone())
    }
    fn nfc_readers(&self) -> wsa_win::Result<Vec<Reader>> {
        Ok(self.readers.clone())
    }
    fn windows_proxy(&self) -> String {
        self.proxy.to_owned()
    }
    fn android_drive_supported(&self) -> bool {
        self.drive_supported
    }
    fn windows_shares(&self) -> Vec<(String, String)> {
        let folders = self.key.0.read_list("WindowsFolders");
        folders
            .into_iter()
            .enumerate()
            .map(|(i, path)| (format!("share{i}"), path))
            .collect()
    }
    fn kernelsu_release(&self) -> Option<KernelSuRelease> {
        self.kernelsu.clone()
    }
    fn root_apk(&self, _: RootApk) -> Option<StoredApk> {
        self.stored.clone()
    }
    fn find_magisk(&self) -> Result<ApkSource> {
        Ok(source("v31.1"))
    }
    fn find_kernelsu(&self, release: &KernelSuRelease) -> Result<ApkSource> {
        Ok(source(&release.tag))
    }
    fn download_root_apk(
        &self,
        which: RootApk,
        source: &ApkSource,
        progress: Bytes<'_>,
        log: &mut dyn FnMut(Message),
    ) -> Result<()> {
        progress(0, 0); // not shown
        progress(1 << 20, 2 << 20);
        log(Message::from("retrying"));
        self.change(format!("download {which:?} {}", source.version))
    }
}

fn source(version: &str) -> ApkSource {
    ApkSource {
        version: version.to_owned(),
        sha256: "abc".to_owned(),
        ..ApkSource::default()
    }
}

const NEED_ADMIN: &str = "[FAIL] run this from an elevated (administrator) prompt\n";

#[test]
fn elevated_commands_refuse_first() {
    let sys = Fake {
        elevated: false,
        ..Fake::default()
    };
    for words in [
        &["install"][..],
        &["uninstall", "--yes"],
        &["stop"],
        &["backup", "x"],
        &["restore", "x", "--yes"],
        &["bluetooth", "--list-vms"],
    ] {
        assert_eq!(
            sys.say(words),
            (UNAVAILABLE, String::new(), NEED_ADMIN.into()),
            "{words:?}"
        );
    }
    assert!(sys.calls().is_empty());
}

#[test]
fn keymapper_setting() {
    let sys = Fake::default();
    let (code, out, _) = sys.say(&["keymapper"]);
    assert_eq!(code, OK);
    assert!(out.starts_with("Keymapper for games  on  (key maps: "), "{out}"); // on by default
    assert!(out.contains(r"WSA-Rust\keymaps"), "{out}");
    let (code, out, err) = sys.say(&["keymapper", "off"]);
    assert_eq!(code, OK);
    assert!(format!("{out}{err}").contains("the keymapper is off"));
    assert!(sys.say(&["keymapper"]).1.starts_with("Keymapper for games  off"));
}

#[test]
fn compute_systems() {
    let sys = Fake::default();
    assert_eq!(
        sys.say(&["bluetooth", "--list-vms"]),
        (OK, "[]\n".into(), String::new())
    );
}

#[test]
fn usb_changes_need_an_administrator() {
    let sys = Fake {
        elevated: false,
        ..Fake::default()
    };
    for words in [
        &["usb", "--detach"][..],
        &["usb", "--attach", "x"],
        &["usb", "--switch-driver", "x"],
        &["usb", "--restore-driver", "x"],
    ] {
        let (code, out, err) = sys.say(words);
        assert_eq!((code, out.as_str()), (FAILED, ""), "{words:?}");
        assert_eq!(
            err,
            "[FAIL] USB attachment and driver changes require an elevated WSA-Rust.\n"
        );
    }
}

#[test]
fn root_is_switched_on_only_by_official_builds() {
    let unofficial = Fake {
        official: false,
        ..Fake::default()
    };
    let (code, _, err) = unofficial.say(&["elevation", "on"]);
    assert_eq!(code, UNAVAILABLE);
    assert!(
        err.contains("root for Android apps is only in the official (signed) WSA-Rust"),
        "{err}"
    );
    assert!(!crate::host::elevation_enabled(unofficial.store()));

    let sys = Fake::default();
    let (code, out, err) = sys.say(&["elevation", "on"]);
    assert_eq!(code, OK);
    assert!(
        format!("{out}{err}").contains("apps ask with the command 0, Windows Hello decides"),
        "{out}{err}"
    );
    assert!(!format!("{out}{err}").contains("not set up"));
    assert!(crate::host::elevation_enabled(sys.store()));

    // Without Windows Hello it is on as well, and every request is refused: said at once.
    let sys = Fake {
        hello: HelloStatus::NotConfigured,
        ..Fake::default()
    };
    let (code, out, err) = sys.say(&["elevation", "on"]);
    assert_eq!(code, OK);
    assert!(
        format!("{out}{err}").contains("requests will be refused until it is"),
        "{out}{err}"
    );
}

#[test]
fn status_rows() {
    let sys = Fake {
        info: SystemInfo {
            build: 28000,
            revision: 1,
            edition: "Windows 10 Pro".into(),
            display_version: "26H1".into(),
            virtual_machine_platform: Some(true),
            virtualization_off: true,
            x64_on_arm64: true,
            package: Some(PackageInfo {
                full_name: "full".into(),
                version: "2407.1".into(),
                location: r"C:\WSA".into(),
                development_mode: false,
            }),
            ..SystemInfo::default()
        },
        launch_button: "com.gone",
        listed: false,
        ..Fake::default()
    };
    let s = &sys.key.0;
    s.write("AndroidDriveLetter", "Z:").unwrap();
    s.write("GooglePlayId", "AA").unwrap();
    s.write("GooglePlayAnswer", "AA 0 0").unwrap();
    s.write_list("WindowsFolders", &["C:\\a", "C:\\b"]).unwrap();
    s.write_dword("Elevation", 1).unwrap();
    s.write_dword("HelloRemember", 30).unwrap();
    let (code, out, err) = sys.say(&["status", "--dir", r"C:\does-not-exist-wsa"]);
    assert_eq!((code, err.as_str()), (OK, ""));
    let arch = wsa_core::config::ARCH;
    let version = wsa_cli::APP_VERSION;
    let expected = format!(
        "\
WSA-Rust version          {version} ({arch})
WSA-Rust build            official (publisher signature)
Windows                   Windows 11 Pro 26H1 (28000.1)
Memory (PC)               32.00 GB installed, 31.00 GB usable
Supported                 yes
Virtual Machine Platform  yes
Architecture              x64 build on an ARM64 PC: x64 Android cannot run here, install WSA-Rust-arm64.msi
Virtualization            OFF in the BIOS/UEFI: turn on Intel VT-x or AMD SVM there, Android cannot start
Developer mode            off
WSAPatch                  needed on this build
WSA package               2407.1 (C:\\WSA, Microsoft Store)
Memory for Android        8.00 GB
GPU for Android           Test GPU, driver 32.0.15.9186 (WSA Settings may name another GPU)
Microphone for Android    allowed by Windows
Camera for Android        blocked by Windows for all apps (Settings > Privacy & security > Camera)
Install folder            C:\\does-not-exist-wsa
Installed release         none
Release check (host)      not checked yet
Android serial number     made at the background host's next start
Google Play               device ID NOT allowed by Google (last refresh): register it
Android's storage         Z:
Windows in Android        /sdcard/PC: share0, share1
Windows Hello             available (fingerprint / Windows Hello ready)
Remember Windows Hello    for 30 minutes
Root for Android apps     on (confirmed with Windows Hello)
Stop with last window     off (WSA stops on its own after a while)
Launch button             com.gone (not installed any more: the default)
Smart App Control         on: Windows starts only signed or well-known programs
OpenGL ES                 3.0
Vulkan for apps           on (experimental)
"
    );
    assert_eq!(out, expected);
    assert!(sys.calls().is_empty(), "status only reads");
}

#[test]
fn check_shows_the_plan() {
    let sys = Fake::default();
    let words = [
        "check",
        "--source",
        "http://h/m.json",
        "--dir",
        r"C:\does-not-exist-wsa",
    ];
    let (code, out, err) = sys.say(&words);
    assert_eq!((code, err.as_str()), (OK, ""));
    assert_eq!(
        out,
        "\
WSA-Rust 15.0.2  Android 15  Google Play
Source  http://h/m.json
Folder  C:\\does-not-exist-wsa
Release unofficial (not signed)

  system      system.vhdx              411.3 MB ->    1.01 GB  download

To download: 411.3 MB, unpacked: 1.01 GB
"
    );
    assert_eq!(sys.calls(), ["manifest http://h/m.json"]);

    let sys = Fake {
        manifest: None,
        ..Fake::default()
    };
    assert_eq!(
        sys.say(&words),
        (UNAVAILABLE, String::new(), "[FAIL] no manifest\n".into())
    );
}

#[test]
fn the_source_and_folder_of_the_window() {
    let sys = Fake::default();
    sys.key.0.write("Source", "custom").unwrap();
    sys.key.0.write("CustomManifest", "http://mine/m.json").unwrap();
    sys.key.0.write("InstallFolder", r"D:\Chosen").unwrap();
    let (_, out, _) = sys.say(&["check"]);
    assert!(
        out.contains("Source  http://mine/m.json\nFolder  D:\\Chosen\n"),
        "{out}"
    );
}

#[test]
fn install_reports_in_order() {
    let sys = Fake {
        question: Some("Go back?"),
        restart: true,
        ..Fake::default()
    };
    let words = [
        "install",
        "--source",
        "u",
        "--dir",
        r"C:\X",
        "--files-only",
        "--older",
        "--yes",
    ];
    let (code, con) = sys.run(&words);
    assert_eq!(code, RESTART);
    assert_eq!(
        con.out,
        "\
[INFO] manifest u
[INFO] first
[WARN] second
Go back?
  --yes: accepted
[ OK ] WSA-Rust 15.0.2 installed in C:\\X
[WARN] restart Windows to finish enabling Virtual Machine Platform
"
    );
    assert_eq!(
        con.progress,
        [
            "Downloading x|0.25|1.0 MB / 4.0 MB",
            "Downloading x|0.5|2.0 MB / 4.0 MB  3.0 MB/s"
        ]
    );
    assert_eq!(
        sys.calls(),
        ["manifest u", "install register=false keep=false older=true"]
    );

    // Not accepted: canceled.
    let (code, con) = sys.run(&["install", "--source", "u", "--no-progress"]);
    assert_eq!((code, con.err.as_str()), (CANCELED, "[FAIL] Canceled.\n"));
    assert!(con.out.ends_with("Go back?\n  not accepted (add --yes to accept)\n"));
    assert!(con.progress.is_empty());
}

#[test]
fn uninstall_paths() {
    let mut sys = Fake::default();
    let (code, out, _) = sys.say(&["uninstall", "--all", "--dir", r"C:\X"]);
    assert_eq!(code, CANCELED);
    assert_eq!(
        out,
        "uninstall --all removes WSA-Rust (C:\\X) and everything WSA left in Windows, including the Android apps, \
         their data and the Google account sign-in (3.00 GB in C:\\Data).\n  not done (add --yes to confirm)\n"
    );
    let (_, out, _) = sys.say(&["uninstall", "--dir", r"C:\X"]);
    assert!(out.starts_with(
        "uninstall removes WSA-Rust (C:\\X); the Android apps and their data stay in C:\\Data for the next installation.\n"
    ));
    assert!(sys.calls().is_empty());

    let kept = "[ OK ] WSA-Rust is uninstalled. Your Android apps and data are kept for the next installation.\n";
    assert_eq!(
        sys.say(&["uninstall", "--yes"]),
        (OK, format!("[INFO] removing\n{kept}"), String::new())
    );
    sys.leftovers = 2;
    let (code, out, _) = sys.say(&["uninstall", "--yes", "--all"]);
    assert_eq!(code, FAILED);
    assert!(out.ends_with("[WARN] 2 item(s) could not be removed (see above)\n"));
    assert_eq!(sys.calls(), ["uninstall KeepData", "uninstall Everything"]);

    // Installed with Setup: Windows Installer does it, unless it is the one calling.
    sys.leftovers = 0;
    sys.setup = Some("{P}".into());
    assert_eq!(sys.say(&["uninstall", "--yes"]), (OK, kept.into(), String::new()));
    sys.in_host_folder = true;
    assert_eq!(
        sys.say(&["uninstall", "--yes", "--all"]),
        (
            OK,
            "[INFO] WSA-Rust Setup ({P}) removes WSA-Rust now\n".into(),
            String::new()
        )
    );
    sys.say(&["uninstall", "--yes", "--from-setup"]);
    assert_eq!(
        sys.calls(),
        [
            "setup {P} everything=false wait=true",
            "setup {P} everything=true wait=false",
            "uninstall KeepData"
        ]
    );
}

#[test]
fn verify_and_stop() {
    let mut sys = Fake::default();
    for (verdict, code, text) in [
        (ReleaseState::Official, OK, "official WSA-Rust release, unchanged"),
        (
            ReleaseState::Modified,
            FAILED,
            "official release, but its Android files were changed after installing",
        ),
        (ReleaseState::Missing, UNAVAILABLE, "WSA is not installed"),
        (
            ReleaseState::Unsigned,
            FAILED,
            "not an official WSA-Rust release (no valid publisher signature)",
        ),
    ] {
        sys.verdict = verdict;
        let (got, out, err) = sys.say(&["verify"]);
        assert_eq!(got, code);
        assert!(out.starts_with("Folder  (WSA not installed)\n"));
        assert!(format!("{out}{err}").ends_with(&format!("] {text}\n")), "{out}{err}");
    }
    assert!(sys.say(&["verify", r"D:\W"]).1.starts_with("Folder  D:\\W\n"));

    for (stopped, code, start) in [
        (VmStop::ShutDown, OK, "[ OK ] WSA is stopped"),
        (VmStop::Terminated, OK, "[WARN] WSA did not shut down"),
        (VmStop::NotRunning, OK, "[INFO] WSA is not running."),
        (VmStop::Failed, FAILED, "[FAIL] WSA could not be stopped"),
    ] {
        sys.stopped = stopped;
        let (got, out, err) = sys.say(&["stop"]);
        assert_eq!(got, code);
        assert!(format!("{out}{err}").starts_with(start));
    }
}

#[test]
fn backups() {
    let folder = std::env::temp_dir().join(format!("wsa-platform-backup-{}", std::process::id()));
    let saved = folder.join("saved");
    std::fs::create_dir_all(&saved).unwrap();
    let info = wsa_core::backup::info_json("2026-12-01 10:00", "15.0.2", 5 << 20, &[]);
    std::fs::write(saved.join("backup.json"), info).unwrap();
    std::fs::write(saved.join("userdata.1.vhdx"), b"x").unwrap();
    let (parent, path) = (folder.to_string_lossy(), saved.to_string_lossy());

    let mut sys = Fake {
        previous: 5 << 20,
        ..Fake::default()
    };
    let (code, con) = sys.run(&["backup", &parent]);
    assert_eq!(code, OK);
    assert_eq!(
        con.out,
        format!("[ OK ] Android's data is backed up in {path} (5.0 MB).\n")
    );
    assert_eq!(con.progress, ["Copying|0.5|1.0 MB / 2.0 MB"]);

    let (code, out, err) = sys.say(&["restore", &path]);
    assert_eq!(code, USAGE);
    assert_eq!(out, "Backup of 2026-12-01 10:00 (Android 15.0.2, 5.0 MB)\n");
    assert_eq!(err, "[FAIL] restoring replaces Android's data: add --yes to confirm\n");
    assert_eq!(sys.calls(), [format!("backup {parent}")]);
    let (code, out, _) = sys.say(&["restore", &path, "--yes"]);
    assert_eq!(code, OK);
    assert!(out.contains("[ OK ] Android's data is restored."));
    assert_eq!(sys.calls(), [format!("restore {path}")]);
    let (code, _, err) = sys.say(&["restore", &parent, "--yes"]);
    assert_eq!(code, FAILED);
    assert_eq!(
        err,
        format!("[FAIL] {parent} holds no backup of Android's data made by WSA-Rust.\n")
    );
    let _ = std::fs::remove_dir_all(&folder);

    let (code, _, err) = sys.say(&["discard-previous"]);
    assert_eq!(code, USAGE);
    assert!(err.starts_with("[FAIL] 5.0 MB from before the last restore is kept in "));
    assert!(err.ends_with("WSA-Rust data before restore: add --yes to delete it\n"));
    assert!(sys.calls().is_empty());
    let deleted = "[ OK ] The data from before the restore is deleted (5.0 MB).\n";
    assert_eq!(
        sys.say(&["discard-previous", "--yes"]),
        (OK, deleted.into(), String::new())
    );
    sys.previous = 0;
    let none = "[INFO] no data from before a restore is kept\n";
    assert_eq!(sys.say(&["discard-previous"]), (OK, none.into(), String::new()));
}

#[test]
fn a_setting_starts_or_tells_the_host() {
    // (command, setting, host started when turned on, host started when turned off)
    for (name, setting) in [
        ("auto-stop", "StopWithLastWindow"),
        ("proxy", "AndroidProxy"),
        ("android-drive", "AndroidDrive"),
    ] {
        let mut sys = Fake::default();
        assert_eq!(sys.say(&[name, "on"]).0, OK);
        assert_eq!(sys.key.0.read_dword(setting, 9), 1, "{name}");
        assert!(sys.say(&[name]).1.contains("  on"), "{name}");
        assert_eq!(sys.calls().last().map(String::as_str), Some("host start"), "{name}");
        assert_eq!(sys.say(&[name, "off"]).0, OK);
        assert_eq!(sys.key.0.read_dword(setting, 9), 0, "{name}");
        assert!(sys.calls().is_empty(), "{name}: off starts nothing");
        sys.host_running = true;
        sys.say(&[name, "off"]);
        assert_eq!(sys.calls(), ["host reload"], "{name}");
    }
}

#[test]
fn keep_running_and_auto_stop_exclude_each_other() {
    let sys = Fake::default();
    sys.say(&["auto-stop", "on"]);
    assert_eq!(sys.calls(), ["keep false", "host start"]);
    sys.say(&["keep-running", "on"]);
    assert_eq!(sys.calls(), ["keep true"]);
    assert_eq!(sys.key.0.read_dword("StopWithLastWindow", 9), 0);
    let sys = Fake {
        refuse: Some("no"),
        ..Fake::default()
    };
    assert_eq!(
        sys.say(&["auto-stop", "on"]),
        (FAILED, String::new(), "[FAIL] no\n".into())
    );
    assert!(!sys.key.0.exists("StopWithLastWindow"));
}

#[test]
fn proxy_and_drive_texts() {
    let mut sys = Fake {
        drive_supported: false,
        ..Fake::default()
    };
    assert_eq!(
        sys.say(&["proxy"]).1,
        "Android uses the Windows proxy  off\nWindows proxy now               none (direct)\n"
    );
    sys.proxy = "p:8080";
    assert!(
        sys.say(&["proxy"])
            .1
            .ends_with("Windows proxy now               p:8080\n")
    );
    let (code, _, err) = sys.say(&["android-drive", "on"]);
    assert_eq!(code, FAILED);
    assert!(err.contains("needs Windows 11 24H2 or later"));
    assert!(!sys.key.0.exists("AndroidDrive"));
    sys.key.0.write("AndroidDriveLetter", "Z:").unwrap();
    assert_eq!(
        sys.say(&["android-drive"]).1,
        "Android's storage as a drive  off  (Z:)\n"
    );
}

#[test]
fn windows_folders() {
    let sys = Fake::default();
    let folder = std::env::temp_dir().canonicalize().unwrap();
    let folder = folder.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    let typed = format!("{folder}\\");
    let (code, out, _) = sys.say(&["windows-folders", "add", &typed]);
    assert_eq!(code, OK);
    assert_eq!(
        out,
        format!("[ OK ] {typed} is in Android at /sdcard/PC while WSA runs\n")
    );
    // The same folder in another case is there already.
    sys.say(&["windows-folders", "add", &folder.to_uppercase()]);
    assert_eq!(sys.key.0.read_list("WindowsFolders"), std::slice::from_ref(&folder));
    assert_eq!(sys.calls(), ["host start", "host start"]);
    assert_eq!(
        sys.say(&["windows-folders"]).1,
        format!("Windows drives in Android  off\n  /sdcard/PC/share0  =  {folder}\n")
    );
    assert_eq!(sys.say(&["windows-folders", "remove", &typed.to_lowercase()]).0, OK);
    assert!(sys.key.0.read_list("WindowsFolders").is_empty());
    assert!(sys.calls().is_empty(), "nothing is shared: no host needed");
    let (code, _, err) = sys.say(&["windows-folders", "add", r"C:\does-not-exist-wsa"]);
    assert_eq!(code, FAILED);
    assert_eq!(err, "[FAIL] C:\\does-not-exist-wsa is not a folder Windows can find.\n");
    sys.say(&["windows-folders", "drives", "on"]);
    assert_eq!(sys.key.0.read_dword("WindowsDrives", 9), 1);
}

#[test]
fn apps_in_windows_and_their_folder() {
    let mut sys = Fake::default();
    assert!(sys.say(&["apps-in-windows"]).1.ends_with("  on\n"));
    let (_, out, _) = sys.say(&["apps-in-windows", "off"]);
    assert!(out.ends_with("(still installed in Android, and in WSA-Rust's apps panel)\n"));
    assert_eq!(sys.calls(), ["host start"]);
    sys.say(&["apps-in-windows", "on"]);
    assert_eq!(sys.calls(), ["show apps"]);
    sys.apps_folder = Some("Android".into());
    sys.say(&["apps-in-windows", "on"]);
    assert_eq!(sys.calls(), ["host start"]);

    let mut sys = Fake::default();
    assert_eq!(sys.say(&["apps-folder"]).1, "Start menu folder of Android apps  none\n");
    let (_, out, _) = sys.say(&["apps-folder", "My", "apps"]);
    assert_eq!(
        out,
        "[ OK ] the Start menu entries of Android apps go to the folder \"My apps\"\n"
    );
    assert_eq!(sys.calls(), ["host start"]);
    assert_eq!(
        sys.say(&["apps-folder"]).1,
        "Start menu folder of Android apps  My apps\n"
    );
    let (code, _, err) = sys.say(&["apps-folder", "a/b"]);
    assert_eq!(code, FAILED);
    assert!(err.starts_with("[FAIL] Choose another name"));
    // The fake's folder does not change: the same one is not released.
    sys.apps_folder = Some("Android".into());
    sys.say(&["apps-folder", "off"]);
    assert!(sys.calls().is_empty());
    assert_eq!(sys.key.0.read("AppsFolder", "x"), "");
}

#[test]
fn settings_of_wsa() {
    let mut sys = Fake {
        vm_running: true,
        developer_live: false,
        ..Fake::default()
    };
    assert_eq!(sys.say(&["memory"]).1, "Memory for Android: 8.00 GB\n");
    assert_eq!(
        sys.say(&["memory", "4"]).1,
        "[ OK ] Memory for Android: 4.00 GB from its next start.\n"
    );
    assert_eq!(
        sys.say(&["memory", "default"]).1,
        "[ OK ] Memory for Android: WSA's default from its next start.\n"
    );
    assert_eq!(sys.calls(), ["memory 4294967296", "memory 0"]);
    assert_eq!(sys.say(&["gles31"]).1, "OpenGL ES  3.0\n");
    let (_, out, _) = sys.say(&["gles31", "on"]);
    assert!(out.ends_with("(experimental).\nAndroid is running: \"stop\" restarts it now.\n"));
    assert_eq!(sys.say(&["vulkan-apps"]).1, "Vulkan for apps  on (experimental)\n");
    assert_eq!(
        sys.say(&["developer-mode"]).1,
        "Developer mode (adb 127.0.0.1:58526): on\n"
    );
    sys.calls();
    let (_, out, _) = sys.say(&["developer-mode", "on"]);
    assert!(out.starts_with("[ OK ] Developer mode is on: adb connect 127.0.0.1:58526\nAndroid takes it at its"));
    assert_eq!(sys.calls(), ["developer true", "developer live true", "host start"]);
    assert_eq!(
        sys.say(&["share-folders"]).1,
        "Share user folders  on (Android shows them as /sdcard/Windows)\n"
    );
    sys.refuse = Some("no");
    for words in [
        &["memory", "4"][..],
        &["gles31", "on"],
        &["vulkan-apps", "off"],
        &["developer-mode", "off"],
        &["developer-mode", "settings"],
        &["share-folders", "on"],
        &["keep-running", "on"],
        &["launch"],
        &["settings"],
        &["files"],
    ] {
        assert_eq!(
            sys.say(words),
            (FAILED, String::new(), "[FAIL] no\n".into()),
            "{words:?}"
        );
    }
}

#[test]
fn nfc() {
    let reader = |name: &str, kind| Reader {
        name: name.to_owned(),
        kind,
    };
    let mut sys = Fake::default();
    assert_eq!(sys.say(&["nfc", "--list-readers"]).1, "No PC/SC readers.\n");
    sys.readers = vec![
        reader("Air", ReaderKind::Contactless),
        reader("Slot", ReaderKind::Manual),
        reader("Bad", ReaderKind::Excluded),
    ];
    assert_eq!(
        sys.say(&["nfc", "--list-readers"]).1,
        "Air (contactless)\nSlot (explicit selection only)\nBad (excluded)\n"
    );
    assert_eq!(
        sys.say(&["nfc"]).1,
        "NFC for Android: off (automatic contactless reader)\n"
    );
    assert_eq!(sys.say(&["nfc", "reader", "Air"]).1, "NFC for Android: off (Air)\n");
    let (_, out, _) = sys.say(&["nfc", "reader", "Slot"]);
    assert!(out.starts_with("[WARN] this is a contact reader: every Android app"));
    assert!(out.ends_with("in Android there.\nNFC for Android: off (Slot)\n"));
    for name in ["Bad", "air"] {
        let (code, _, err) = sys.say(&["nfc", "reader", name]);
        assert_eq!(code, FAILED);
        assert_eq!(err, "[FAIL] Reader not found or excluded. Use nfc --list-readers.\n");
    }
    assert!(sys.calls().is_empty());
    assert_eq!(sys.say(&["nfc", "on"]).1, "NFC for Android: on (Slot)\n");
    assert_eq!(sys.calls(), ["host start"]);
    sys.official = false;
    sys.say(&["nfc", "off"]);
    let (code, _, err) = sys.say(&["nfc", "on"]);
    assert_eq!(
        (code, err.as_str()),
        (FAILED, "[FAIL] only in the official (signed) WSA-Rust\n")
    );
    assert_eq!(sys.key.0.read_dword("Nfc", 9), 0);
}

#[test]
fn hello_remember() {
    let sys = Fake::default();
    assert_eq!(
        sys.say(&["hello", "remember", "lock", "--yes"]).1,
        "[ OK ] Remember Windows Hello: until Windows is locked\n"
    );
    assert_eq!(
        sys.say(&["hello", "remember"]).1,
        "Remember Windows Hello  until Windows is locked\n"
    );
    assert_eq!(sys.key.0.read_dword("HelloRemember", 0), u32::MAX);
}

#[test]
fn apps_need_a_way_to_android() {
    let sys = Fake {
        elevated: false,
        ..Fake::default()
    };
    for words in [
        &["apps"][..],
        &["uninstall-apk", "a.b", "--yes"],
        &["clear-data", "a.b", "--yes"],
    ] {
        let (code, _, err) = sys.say(words);
        assert_eq!(code, UNAVAILABLE, "{words:?}");
        assert!(err.starts_with("[FAIL] WSA-Rust's background service is not running."));
    }
    assert!(sys.calls().is_empty());
}

#[test]
fn apps() {
    let app = |label: &str, package: &str| AppEntry {
        package: package.to_owned(),
        version_code: 7,
        label: label.to_owned(),
    };
    let sys = Fake {
        elevated: false,
        host_listening: true,
        apps: vec![app("Game", "com.game"), app("", "com.x")],
        ..Fake::default()
    };
    assert_eq!(
        sys.say(&["apps"]).1,
        format!(
            "{:<32} {:<48} 7\n{:<32} {:<48} 7\n2 app(s) installed by the user\n",
            "Game", "com.game", "-", "com.x"
        )
    );
    assert_eq!(sys.say(&["uninstall-apk", "a.b", "--yes"]).1, "[ OK ] a.b: Success\n");
    assert_eq!(sys.calls(), ["reconcile", "uninstall app a.b"]);
    let (code, _, err) = sys.say(&["clear-data", "a.b", "--yes"]);
    assert_eq!((code, err), (FAILED, format!("[FAIL] {}\n", ApkError::NoAndroid)));
}

#[test]
fn installing_an_app() {
    let app = super::apps::AppFile {
        label: "Game".into(),
        package: "com.game".into(),
        version_name: "1.2".into(),
        version_code: 12,
        apks: 1,
        expansions: 0,
        bytes: 4 << 20,
    };
    let mut sys = Fake {
        installed: Some(InstalledVersion {
            code: 11,
            name: "1.1".into(),
        }),
        ..Fake::default()
    };
    let install = |sys: &Fake, answer: fn() -> Result<String, ApkError>| {
        let mut con = Capture::new();
        let code = super::apps::install_opened(&mut con, sys, &app, &Args::default(), &mut |stages| {
            stages(Stage::Connecting, 0, 0);
            stages(Stage::StartingAndroid, 0, 0);
            stages(Stage::StartingAndroid, 0, 0); // said once
            stages(Stage::Sending, 1 << 20, 4 << 20);
            stages(Stage::Installing, 4 << 20, 4 << 20);
            answer()
        });
        (code, con)
    };
    let (code, con) = install(&sys, || Ok("Success".into()));
    assert_eq!(code, OK);
    let says = |id| super::text(id);
    assert_eq!(
        con.out,
        format!(
            "Game  com.game  1.2 (12)\n1 APK file(s), 0 expansion file(s), 4.0 MB\nInstalled: 1.1 (11)\n\
             [INFO] {}\n[INFO] {}\n[INFO] {}\n[ OK ] Game is installed\n",
            says(wsa_lang::ids::IDS_APK_CONNECTING),
            says(wsa_lang::ids::IDS_APK_STARTING),
            says(wsa_lang::ids::IDS_APK_PM)
        )
    );
    assert_eq!(con.progress, ["Sending|0.25|1.0 MB / 4.0 MB"]);
    let (code, con) = install(&sys, || Err(ApkError::Android("INSTALL_FAILED".into())));
    assert_eq!((code, con.err.as_str()), (FAILED, "[FAIL] INSTALL_FAILED\n"));
    // Never an older version over a newer one.
    sys.installed = Some(InstalledVersion {
        code: 13,
        name: "1.3".into(),
    });
    let (code, con) = install(&sys, || unreachable!("an older version"));
    assert_eq!(code, FAILED);
    assert!(con.out.ends_with("Installed: 1.3 (13)\n"));
    // A file that is not there.
    let (code, out, err) = sys.say(&["install-apk", r"C:\does-not-exist.apk"]);
    assert_eq!((code, out.as_str()), (FAILED, ""));
    assert!(err.contains("does-not-exist.apk"), "{err}");
}

#[test]
fn launch_button() {
    let mut sys = Fake::default();
    assert_eq!(
        sys.say(&["launch-app"]).1,
        "Launch button             default (the Play Store, or Android's Settings)\n"
    );
    assert_eq!(
        sys.say(&["launch-app", "com.game"]).1,
        "[ OK ] launch and the Launch button open com.game now\n"
    );
    sys.say(&["launch-app", "default"]);
    assert_eq!(sys.calls(), ["launch button [com.game]", "launch button []"]);
    sys.listed = false;
    let (code, _, err) = sys.say(&["launch-app", "com.game"]);
    assert_eq!(code, FAILED);
    assert!(err.starts_with("[FAIL] WSA has no app com.game to open"));
    assert!(sys.calls().is_empty());
    assert_eq!(sys.say(&["launch"]), (OK, String::new(), String::new()));
    assert_eq!(sys.calls(), ["launch"]);
}

#[test]
fn google_play() {
    let mut sys = Fake::default();
    let refreshed = "[ OK ] Open Play Store to check with Google again.\n";
    assert_eq!(sys.say(&["refresh-google-play"]), (OK, refreshed.into(), String::new()));
    let answer = |allowed, until| GoogleAnswer {
        id: "1".into(),
        allowed,
        until,
    };
    sys.google = answer(false, 0);
    let (code, out, _) = sys.say(&["refresh-google-play"]);
    assert_eq!(code, FAILED);
    assert!(out.ends_with("Register the device ID with Google: WSA-Rust.exe register\n"));
    let now = crate::google_play::unix_ms_now();
    sys.google = answer(true, now + 60_000);
    assert!(sys.say(&["refresh-google-play"]).1.starts_with("[WARN] "));
    sys.google = answer(true, now + (60 << 30));
    assert!(sys.say(&["refresh-google-play"]).1.starts_with("[ OK ] "));

    // No host: nobody takes the registration.
    let (code, _, err) = sys.say(&["register"]);
    assert_eq!(code, FAILED);
    assert_eq!(err, "[FAIL] WSA-Rust's background service is not running.\n");
    assert!(sys.calls().is_empty());
    sys.host_running = true;
    assert!(sys.say(&["register"]).1.starts_with("[INFO] Starting Android"));
    assert_eq!(sys.calls(), ["launch"]);
    sys.key.0.write_dword("GooglePlayIdKnown", 1).unwrap();
    assert!(sys.say(&["register"]).1.starts_with("[ OK ] ID copied"));
    assert!(sys.calls().is_empty());
}

#[test]
fn elevation_modes() {
    let mut sys = Fake::default();
    let s = |sys: &Fake, name: &str| sys.key.0.read_dword(name, 9);
    assert_eq!(
        sys.say(&["elevation"]).1,
        "\
Root for Android apps  off
su for root apps       off
Magisk mode            off
Magisk in Android      off
KernelSU-Next mode     off (the installed release does not have it)
KernelSU-Next in Android off
"
    );
    let (code, con) = sys.run(&["elevation", "magisk", "on"]);
    assert_eq!(code, OK);
    assert_eq!(
        con.out,
        "\
[INFO] retrying
[ OK ] Magisk v31.1 downloaded from GitHub and checked (SHA-256 abc)
[WARN] root for Android apps is off: Magisk mode starts once it is on
[ OK ] Magisk mode is on: Android starts Magisk from its next start (\"stop\" restarts it now)
"
    );
    assert_eq!(con.progress, ["Magisk v31.1|0.5|1.0 MB / 2.0 MB"]);
    assert_eq!(sys.calls(), ["download Magisk v31.1", "host start"]);
    assert_eq!((s(&sys, "ElevationMagisk"), s(&sys, "MagiskInAndroid")), (1, 2));

    // KernelSU-Next: only with a release that has it, and Magisk goes off.
    let (code, _, err) = sys.say(&["elevation", "kernelsu", "on"]);
    assert_eq!(code, UNAVAILABLE);
    assert!(err.contains("does not have KernelSU-Next"));
    sys.kernelsu = Some(KernelSuRelease {
        tag: "v3".into(),
        version: 1,
    });
    sys.stored = Some(StoredApk {
        version: "v3".into(),
        sha256: "abc".into(),
        ..StoredApk::default()
    });
    let (_, out, _) = sys.say(&["elevation", "kernelsu", "on"]);
    assert!(out.contains("[ OK ] KernelSU-Next manager v3 is already here, checked (SHA-256 abc)\n"));
    assert!(out.contains("[INFO] Magisk mode is off now: one of Magisk and KernelSU-Next at a time\n"));
    assert_eq!(
        (
            s(&sys, "ElevationMagisk"),
            s(&sys, "MagiskOffPending"),
            s(&sys, "ElevationKernelSu")
        ),
        (0, 1, 1)
    );
    let (_, out, _) = sys.say(&["elevation"]);
    assert!(out.contains("Magisk in Android      waiting for Android to confirm the change\n"));
    assert!(out.contains("KernelSU-Next mode     on (manager v3 kept for Android)\n"));

    // Root off: the mode that is on has to go in Android too.
    assert_eq!(
        sys.say(&["elevation", "off"]).1,
        "[ OK ] root for Android apps is off\n"
    );
    assert_eq!((s(&sys, "Elevation"), s(&sys, "KernelSuOffPending")), (0, 1));
    assert_eq!(
        sys.say(&["elevation", "su", "on"]).1,
        "[ OK ] su for root apps is on (while root for Android apps is on)\n"
    );

    sys.official = false;
    sys.calls();
    for (words, what) in [
        (&["elevation", "on"][..], "root for Android apps"),
        (&["elevation", "magisk", "on"], "Magisk mode"),
        (&["elevation", "kernelsu", "on"], "KernelSU-Next mode"),
    ] {
        let expected = format!("[FAIL] {what} is only in the official (signed) WSA-Rust\n");
        assert_eq!(sys.say(words), (UNAVAILABLE, String::new(), expected));
    }
    assert!(sys.calls().is_empty());
}

#[test]
fn a_failed_download_changes_no_setting() {
    let sys = Fake {
        refuse: Some("broken"),
        ..Fake::default()
    };
    let (code, _, err) = sys.say(&["elevation", "magisk", "on"]);
    assert_eq!((code, err.as_str()), (FAILED, "[FAIL] broken\n"));
    assert!(!sys.key.0.exists("ElevationMagisk"));
}
