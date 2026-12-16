// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The seam between the commands and the system: what they ask of `wsa-core`, `wsa-bridges`,
//! `wsa-hyperv` and Windows. [`Windows`] is the real one; the tests run the commands on a fake, so
//! nothing on the PC changes. Settings go through [`System::store`] (the tests use a throwaway key).
use crate::host::{Background, HostLink};
use crate::sys::Gpu;
use std::fs::File;
use std::path::{Path, PathBuf};
use wsa_biometrics::verify::HelloStatus;
use wsa_bridges::apk::{ApkError, AppEntry, GoogleAnswer, InstalledVersion, Stage, WsaApkHost};
use wsa_bridges::nfc::Reader;
use wsa_core::apk_store::{ApkSource, StoredApk};
use wsa_core::install::{Callbacks, Options, Outcome};
use wsa_core::privacy::{Access, Device};
use wsa_core::progress::Progress;
use wsa_core::release::ReleaseState;
use wsa_core::system::SystemInfo;
use wsa_core::uninstall::{Removal, RemovalOutcome};
use wsa_core::{Message, Result};
use wsa_hyperv::{StopToken, VmStop};
use wsa_manifest::{KernelSuRelease, Manifest};
use wsa_win::handle::RegRoot;
use wsa_win::settings::Store;
use wsa_win::signature::Origin;

/// A download's progress: bytes done, bytes in all.
pub type Bytes<'a> = &'a mut dyn FnMut(u64, u64);

/// Magisk or KernelSU-Next: where its APK comes from and is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootApk {
    Magisk,
    KernelSu,
}

/// Everything the commands do outside their own text. No command can be canceled (Ctrl+C ends the
/// process), so no method takes a [`StopToken`]; the window, which cancels its jobs, makes a system
/// of its own for each ([`Windows::with_stop`]).
pub trait System: Sync {
    /// The app's settings.
    fn store(&self) -> &Store;
    /// The background host.
    fn host(&self) -> &dyn HostLink;
    fn is_elevated(&self) -> bool;
    /// This executable's signature.
    fn origin(&self) -> Origin;
    /// The features of official builds (`Signature::OfficialFeatures`).
    fn official_features(&self) -> bool;
    /// WSA's VM runs (`Guest::FindWsaVm`).
    fn vm_running(&self) -> bool;
    /// `Guest::ComputeSystemsJson`; empty on a failure.
    fn compute_systems_json(&self) -> String;

    // --- status ---
    fn inspect(&self) -> SystemInfo;
    /// The PC's memory in bytes: installed, usable by Windows.
    fn memory(&self) -> (Option<u64>, Option<u64>);
    /// WSA's `GraphicsPreference`: 0 high performance, 1 minimum power, 2 a GPU named in WSA Settings.
    fn graphics_preference(&self) -> u32;
    fn first_gpu(&self, minimum_power: bool) -> Gpu;
    fn device_access(&self, device: Device) -> Access;
    /// Whether Windows Hello is set up (`Bio::CheckAvailability`).
    fn hello_status(&self) -> HelloStatus;
    fn smart_app_control_on(&self) -> bool;

    // --- install, update, remove ---
    fn load_manifest(&self, url: &str) -> Result<Manifest>;
    /// Runs on a worker thread, as [`Self::uninstall`].
    fn install(&self, manifest: &Manifest, options: &Options, cb: &Callbacks<'_>) -> Result<Outcome>;
    fn uninstall(&self, folder: &Path, mode: Removal, cb: &Callbacks<'_>) -> Result<RemovalOutcome>;
    fn verify_installed(&self, folder: &Path) -> ReleaseState;
    /// Where the registered WSA package is.
    fn wsa_folder(&self) -> Option<PathBuf>;
    /// `%LOCALAPPDATA%\Packages\<WSA>`.
    fn package_data_folder(&self) -> PathBuf;
    fn folder_size(&self, folder: &Path) -> u64;
    /// The product code of WSA-Rust Setup, when it is installed.
    fn setup_product(&self) -> Option<String>;
    /// This executable is in the folder Setup removes.
    fn runs_from_host_folder(&self) -> bool;
    fn remove_through_setup(&self, product: &str, everything: bool, wait: bool) -> Result<()>;
    /// Stops WSA (`Install::Stop`).
    fn stop_wsa(&self) -> VmStop;
    /// Saves Android's data under `parent`; the new folder.
    fn backup(&self, parent: &Path, release: &str, progress: &dyn Fn(&Progress)) -> Result<PathBuf>;
    fn restore(&self, folder: &Path, progress: &dyn Fn(&Progress)) -> Result<()>;
    /// The size of the data a restoration replaced, 0 without any.
    fn previous_bytes(&self) -> u64;
    fn discard_previous(&self) -> Result<()>;

    // --- WSA's own settings ---
    fn vm_memory(&self) -> u64;
    fn set_vm_memory(&self, bytes: u64) -> Result<()>;
    fn developer_mode(&self) -> bool;
    fn set_developer_mode(&self, enabled: bool) -> Result<()>;
    /// Switches a running Android at once; false when none took it.
    fn apply_developer_mode(&self, enabled: bool) -> bool;
    fn open_wsa_developer_settings(&self) -> Result<()>;
    fn keep_android_running(&self) -> bool;
    fn set_keep_android_running(&self, enabled: bool) -> Result<()>;
    fn gles31(&self) -> bool;
    fn set_gles31(&self, enabled: bool) -> Result<()>;
    fn vulkan_for_apps(&self) -> bool;
    fn set_vulkan_for_apps(&self, enabled: bool) -> Result<()>;
    fn user_folder_sharing(&self) -> bool;
    fn set_user_folder_sharing(&self, enabled: bool) -> Result<()>;

    // --- Android and its apps ---
    fn launch_android(&self) -> Result<()>;
    fn launch_android_settings(&self) -> Result<()>;
    fn launch_android_files(&self) -> Result<()>;
    fn launch_button_app(&self) -> String;
    fn set_launch_button_app(&self, package: &str);
    fn android_app_listed(&self, package: &str) -> bool;
    /// The Start menu folder chosen for Android apps.
    fn apps_start_menu_folder(&self) -> Option<PathBuf>;
    fn release_apps_folder(&self, folder: &Path);
    /// `Apk::PlaceAndroidApps(false)`.
    fn show_android_apps(&self);
    /// The host's pipe takes apps (`Apk::HostListening`).
    fn host_listening(&self) -> bool;
    fn list_apps(&self) -> Result<Vec<AppEntry>, ApkError>;
    /// Windows loses what WsaClient left of removed apps (#40).
    fn reconcile_launcher_apps(&self);
    fn query_installed(&self, package: &str) -> Option<InstalledVersion>;
    fn install_app(
        &self,
        bundle: &mut wsa_apk::Bundle<File>,
        progress: &mut dyn FnMut(Stage, u64, u64),
    ) -> Result<String, ApkError>;
    fn uninstall_app(&self, package: &str) -> Result<String, ApkError>;
    fn clear_app_data(&self, package: &str) -> Result<String, ApkError>;
    fn refresh_google_play(&self) -> Result<GoogleAnswer, ApkError>;

    // --- bridges ---
    fn nfc_readers(&self) -> wsa_win::Result<Vec<Reader>>;
    /// "host:port" of the proxy Windows uses now, or empty.
    fn windows_proxy(&self) -> String;
    fn android_drive_supported(&self) -> bool;
    /// What the settings share with Android now: name at /sdcard/PC, Windows path.
    fn windows_shares(&self) -> Vec<(String, String)>;

    // --- root modes ---
    /// The installed release's KernelSU-Next.
    fn kernelsu_release(&self) -> Option<KernelSuRelease>;
    /// The APK kept for Android, checked.
    fn root_apk(&self, which: RootApk) -> Option<StoredApk>;
    /// Magisk's newest release on GitHub.
    fn find_magisk(&self) -> Result<ApkSource>;
    /// The manager APK of that KernelSU-Next release on GitHub.
    fn find_kernelsu(&self, release: &KernelSuRelease) -> Result<ApkSource>;
    fn download_root_apk(
        &self,
        which: RootApk,
        source: &ApkSource,
        progress: Bytes<'_>,
        log: &mut dyn FnMut(Message),
    ) -> Result<()>;
}

/// This PC.
#[derive(Debug)]
pub struct Windows {
    store: Store,
    apk: WsaApkHost,
    stop: StopToken,
}

impl Default for Windows {
    fn default() -> Self {
        Self::new()
    }
}

impl Windows {
    #[must_use]
    pub fn new() -> Self {
        Self {
            store: Store::user(),
            apk: WsaApkHost::default(),
            stop: StopToken::never(),
        }
    }

    /// This PC for one job of the window: what takes long ends when `stop` asks for it.
    #[must_use]
    pub fn with_stop(stop: &StopToken) -> Self {
        Self {
            stop: stop.clone(),
            ..Self::new()
        }
    }
}

impl System for Windows {
    fn store(&self) -> &Store {
        &self.store
    }
    fn host(&self) -> &dyn HostLink {
        &Background
    }
    fn is_elevated(&self) -> bool {
        wsa_win::system::is_elevated()
    }
    fn origin(&self) -> Origin {
        wsa_win::signature::check()
    }
    fn official_features(&self) -> bool {
        wsa_win::signature::official_features()
    }
    fn vm_running(&self) -> bool {
        wsa_hyperv::find_wsa_vm().is_some()
    }
    fn compute_systems_json(&self) -> String {
        wsa_hyperv::compute_systems_json().unwrap_or_default()
    }

    fn inspect(&self) -> SystemInfo {
        wsa_core::system::inspect()
    }
    fn memory(&self) -> (Option<u64>, Option<u64>) {
        (
            crate::sys::installed_memory_kb().map(|kb| kb * 1024),
            wsa_cli::sys::total_physical_memory(),
        )
    }
    fn graphics_preference(&self) -> u32 {
        Store::new(RegRoot::LocalMachine, r"Software\Microsoft\WSA").read_dword("GraphicsPreference", 0)
    }
    fn first_gpu(&self, minimum_power: bool) -> Gpu {
        crate::sys::first_gpu(minimum_power)
    }
    fn device_access(&self, device: Device) -> Access {
        wsa_core::privacy::device_access(device)
    }
    fn hello_status(&self) -> HelloStatus {
        wsa_biometrics::hello::check_availability()
    }
    fn smart_app_control_on(&self) -> bool {
        wsa_core::processes::smart_app_control_on()
    }

    fn load_manifest(&self, url: &str) -> Result<Manifest> {
        wsa_core::release::load_manifest_default(url, &self.stop)
    }
    fn install(&self, manifest: &Manifest, options: &Options, cb: &Callbacks<'_>) -> Result<Outcome> {
        wsa_core::install::run(manifest, options, cb, &self.stop)
    }
    fn uninstall(&self, folder: &Path, mode: Removal, cb: &Callbacks<'_>) -> Result<RemovalOutcome> {
        wsa_core::uninstall::uninstall(folder, mode, cb)
    }
    fn verify_installed(&self, folder: &Path) -> ReleaseState {
        wsa_core::release::verify_installed(folder, &|| false)
    }
    fn wsa_folder(&self) -> Option<PathBuf> {
        wsa_core::package::find_wsa().map(|p| p.location)
    }
    fn package_data_folder(&self) -> PathBuf {
        wsa_core::paths::package_data_folder().unwrap_or_default()
    }
    fn folder_size(&self, folder: &Path) -> u64 {
        wsa_core::traces::folder_size(folder)
    }
    fn setup_product(&self) -> Option<String> {
        wsa_core::setup::setup_product()
    }
    fn runs_from_host_folder(&self) -> bool {
        // fs::equivalent: links resolved on both sides; a folder that does not exist is another one.
        let module = wsa_win::system::module_path();
        let own = module.parent().and_then(|p| p.canonicalize().ok());
        own.is_some() && own == wsa_core::paths::host_folder().canonicalize().ok()
    }
    fn remove_through_setup(&self, product: &str, everything: bool, wait: bool) -> Result<()> {
        wsa_core::setup::remove_through_setup(product, everything, wait)
    }
    fn stop_wsa(&self) -> VmStop {
        wsa_core::processes::stop()
    }
    fn backup(&self, parent: &Path, release: &str, progress: &dyn Fn(&Progress)) -> Result<PathBuf> {
        wsa_core::backup::save(parent, release, progress, &self.stop)
    }
    fn restore(&self, folder: &Path, progress: &dyn Fn(&Progress)) -> Result<()> {
        wsa_core::backup::restore(folder, progress, &self.stop)
    }
    fn previous_bytes(&self) -> u64 {
        wsa_core::backup::previous_bytes()
    }
    fn discard_previous(&self) -> Result<()> {
        wsa_core::backup::discard_previous()
    }

    fn vm_memory(&self) -> u64 {
        wsa_core::wsa_settings::vm_memory()
    }
    fn set_vm_memory(&self, bytes: u64) -> Result<()> {
        wsa_core::wsa_settings::set_vm_memory(bytes)
    }
    fn developer_mode(&self) -> bool {
        wsa_core::wsa_settings::developer_mode()
    }
    fn set_developer_mode(&self, enabled: bool) -> Result<()> {
        wsa_core::wsa_settings::set_developer_mode(enabled)
    }
    fn apply_developer_mode(&self, enabled: bool) -> bool {
        wsa_bridges::apk::apply_developer_mode(enabled, &self.apk)
    }
    fn open_wsa_developer_settings(&self) -> Result<()> {
        wsa_core::launch::open_wsa_developer_settings()
    }
    fn keep_android_running(&self) -> bool {
        wsa_core::wsa_settings::keep_android_running()
    }
    fn set_keep_android_running(&self, enabled: bool) -> Result<()> {
        wsa_core::wsa_settings::set_keep_android_running(enabled)
    }
    fn gles31(&self) -> bool {
        wsa_core::wsa_settings::gles31()
    }
    fn set_gles31(&self, enabled: bool) -> Result<()> {
        wsa_core::wsa_settings::set_gles31(enabled)
    }
    fn vulkan_for_apps(&self) -> bool {
        wsa_core::wsa_settings::vulkan_for_apps()
    }
    fn set_vulkan_for_apps(&self, enabled: bool) -> Result<()> {
        wsa_core::wsa_settings::set_vulkan_for_apps(enabled)
    }
    fn user_folder_sharing(&self) -> bool {
        wsa_core::wsa_settings::user_folder_sharing()
    }
    fn set_user_folder_sharing(&self, enabled: bool) -> Result<()> {
        wsa_core::wsa_settings::set_user_folder_sharing(enabled)
    }

    fn launch_android(&self) -> Result<()> {
        wsa_core::launch::launch_android()
    }
    fn launch_android_settings(&self) -> Result<()> {
        wsa_core::launch::launch_android_settings()
    }
    fn launch_android_files(&self) -> Result<()> {
        wsa_core::launch::launch_android_files()
    }
    fn launch_button_app(&self) -> String {
        wsa_core::launch::launch_button_app()
    }
    fn set_launch_button_app(&self, package: &str) {
        wsa_core::launch::set_launch_button_app(package);
    }
    fn android_app_listed(&self, package: &str) -> bool {
        wsa_core::traces::android_app_listed(package)
    }
    fn apps_start_menu_folder(&self) -> Option<PathBuf> {
        wsa_core::traces::apps_start_menu_folder()
    }
    fn release_apps_folder(&self, folder: &Path) {
        wsa_core::apps_in_windows::release_apps_folder(folder);
    }
    fn show_android_apps(&self) {
        wsa_core::apps_in_windows::place_android_apps(false);
    }
    fn host_listening(&self) -> bool {
        wsa_bridges::apk::host_listening()
    }
    fn list_apps(&self) -> Result<Vec<AppEntry>, ApkError> {
        wsa_bridges::apk::list_apps(&self.stop, true, &self.apk)
    }
    fn reconcile_launcher_apps(&self) {
        let mut launcher = wsa_bridges::apk::launcher_apps();
        wsa_bridges::apk::reconcile_launcher_apps(&mut launcher, &self.stop, &self.apk);
    }
    fn query_installed(&self, package: &str) -> Option<InstalledVersion> {
        wsa_bridges::apk::query_installed(package, &self.apk).0
    }
    fn install_app(
        &self,
        bundle: &mut wsa_apk::Bundle<File>,
        progress: &mut dyn FnMut(Stage, u64, u64),
    ) -> Result<String, ApkError> {
        wsa_bridges::apk::install(bundle, progress, &self.stop, &self.apk)
    }
    fn uninstall_app(&self, package: &str) -> Result<String, ApkError> {
        wsa_bridges::apk::uninstall_app(package, &self.stop, &self.apk)
    }
    fn clear_app_data(&self, package: &str) -> Result<String, ApkError> {
        wsa_bridges::apk::clear_app_data(package, &self.stop, &self.apk)
    }
    fn refresh_google_play(&self) -> Result<GoogleAnswer, ApkError> {
        wsa_bridges::apk::refresh_google_play(&self.stop, &self.apk)
    }

    fn nfc_readers(&self) -> wsa_win::Result<Vec<Reader>> {
        wsa_bridges::nfc::list_readers()
    }
    fn windows_proxy(&self) -> String {
        wsa_bridges::proxy::describe(wsa_bridges::proxy::windows_proxy().as_ref())
    }
    fn android_drive_supported(&self) -> bool {
        wsa_bridges::share::android_drive_supported()
    }
    fn windows_shares(&self) -> Vec<(String, String)> {
        let shares = wsa_bridges::folders::windows_shares();
        shares.into_iter().map(|s| (s.name, s.path)).collect()
    }

    fn kernelsu_release(&self) -> Option<KernelSuRelease> {
        wsa_core::kernelsu::installed()
    }
    fn root_apk(&self, which: RootApk) -> Option<StoredApk> {
        match which {
            RootApk::Magisk => wsa_core::magisk::verified(),
            RootApk::KernelSu => wsa_core::kernelsu::verified(),
        }
    }
    fn find_magisk(&self) -> Result<ApkSource> {
        wsa_core::magisk::latest(&self.stop)
    }
    fn find_kernelsu(&self, release: &KernelSuRelease) -> Result<ApkSource> {
        wsa_core::kernelsu::find(release, &self.stop)
    }
    fn download_root_apk(
        &self,
        which: RootApk,
        source: &ApkSource,
        progress: Bytes<'_>,
        log: &mut dyn FnMut(Message),
    ) -> Result<()> {
        match which {
            RootApk::Magisk => wsa_core::magisk::download(source, progress, log, &self.stop),
            RootApk::KernelSu => wsa_core::kernelsu::download(source, progress, log, &self.stop),
        }
    }
}
