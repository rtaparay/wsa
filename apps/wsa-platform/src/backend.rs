// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The commands of the command line on the finished crates: port of the command bodies of
//! `legacy/src/app/Cli.cpp` (arguments are checked in `wsa_cli::commands`). Same output, order and
//! exit codes as the C++, with the product's own names (WSA-Rust).
//!
//! | Module | Commands |
//! |---|---|
//! | [`status`] | `status` |
//! | [`install`] | `check`, `install`, `uninstall`, `verify`, `stop`, `backup`, `restore`, `discard-previous` |
//! | [`settings`] | `keep-running`, `auto-stop`, `proxy`, `android-drive`, `windows-folders`, `apps-in-windows`, `apps-folder`, `share-folders`, `developer-mode`, `memory`, `gles31`, `vulkan-apps`, `nfc`, `hello remember` |
//! | [`apps`] | `launch`, `launch-app`, `settings`, `files`, `apps`, `install-apk`, `uninstall-apk`, `clear-data`, `refresh-google-play`, `register` |
//! | [`elevation`] | `elevation` |
//! | [`devices`] | `keymapper`, `touch` (debug builds), `usb`, `modem`, `bluetooth`, `hello`, `hello --check`, `hello --test` |
mod apps;
mod devices;
mod elevation;
mod install;
mod settings;
mod status;
#[cfg(test)]
mod tests;

use crate::system::System;
use std::fmt::Display;
use std::path::PathBuf;
use wsa_cli::backend::{DeveloperMode, Elevation, Hello, LaunchApp, Nfc, Usb, WindowsFolders};
use wsa_cli::{Args, Backend, Level, Output, exit};
use wsa_core::progress::Progress;
use wsa_lang::{Catalog, English};
use wsa_win::settings::Store;

/// The command line's backend on a [`System`].
#[derive(Clone, Copy)]
pub struct AppBackend<'a> {
    sys: &'a dyn System,
}

impl std::fmt::Debug for AppBackend<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppBackend").finish_non_exhaustive()
    }
}

impl<'a> AppBackend<'a> {
    #[must_use]
    pub fn new(sys: &'a dyn System) -> Self {
        Self { sys }
    }
}

/// `Text::Get(id)`: the command line is always English.
fn text(id: u32) -> String {
    Catalog::english_only(English::builtin()).get(id).into_owned()
}

/// `Text::Format(id, args...)`.
fn format(id: u32, args: &[&dyn Display]) -> String {
    Catalog::english_only(English::builtin()).format(id, args)
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// `con.Status(Level::Error, text)` and the exit code.
fn fail(con: &mut dyn Output, text: impl Display, code: i32) -> i32 {
    con.status(Level::Error, &text.to_string());
    code
}

/// A setting changed: its success line, or why not.
fn done<E: Display>(con: &mut dyn Output, result: Result<(), E>, success: &str) -> i32 {
    match result {
        Ok(()) => {
            con.status(Level::Success, success);
            exit::OK
        }
        Err(e) => fail(con, e, exit::FAILED),
    }
}

fn need_elevation(con: &mut dyn Output) -> i32 {
    fail(
        con,
        "run this from an elevated (administrator) prompt",
        exit::UNAVAILABLE,
    )
}

fn level(level: wsa_core::Level) -> Level {
    match level {
        wsa_core::Level::Info => Level::Info,
        wsa_core::Level::Success => Level::Success,
        wsa_core::Level::Warning => Level::Warning,
        wsa_core::Level::Error => Level::Error,
    }
}

/// "480.2 MB / 1.07 GB".
fn of_total(done: u64, total: u64) -> String {
    use wsa_apk::format_bytes;
    format!("{} / {}", format_bytes(done), format_bytes(total))
}

#[allow(clippy::cast_precision_loss)]
fn fraction(done: u64, total: u64) -> f64 {
    done as f64 / total as f64
}

/// The bar of a job's progress; nothing while the total is not known.
fn bar(con: &mut dyn Output, p: &Progress, detail: &str) {
    if p.total != 0 {
        con.progress(&p.phase.to_string(), fraction(p.done, p.total), detail);
    }
}

/// `FolderOf`: `--dir`, else the folder chosen in the window, else the default.
fn folder_of(args: &Args, store: &Store) -> PathBuf {
    if !args.dir.is_empty() {
        return std::path::absolute(&args.dir).unwrap_or_else(|_| PathBuf::from(&args.dir));
    }
    let saved = store.read("InstallFolder", "");
    if saved.is_empty() {
        wsa_core::paths::default_folder()
    } else {
        PathBuf::from(saved)
    }
}

/// `SourceOf`: `--source`, else the window's choice.
fn source_of(args: &Args, store: &Store) -> String {
    if !args.source.is_empty() {
        return wsa_cli::source_url(&args.source);
    }
    let saved = store.read("Source", "github");
    if saved == "custom" {
        store.read("CustomManifest", "")
    } else {
        wsa_cli::source_url(&saved)
    }
}

impl Backend for AppBackend<'_> {
    fn status(&self, con: &mut dyn Output, args: &Args) -> i32 {
        status::status(con, self.sys, args)
    }
    fn check(&self, con: &mut dyn Output, args: &Args) -> i32 {
        install::check(con, self.sys, args)
    }
    fn install(&self, con: &mut dyn Output, args: &Args) -> i32 {
        install::install(con, self.sys, args)
    }
    fn uninstall(&self, con: &mut dyn Output, args: &Args) -> i32 {
        install::uninstall(con, self.sys, args)
    }
    fn bluetooth(&self, con: &mut dyn Output, args: &Args) -> i32 {
        devices::bluetooth(con, self.sys, args)
    }
    fn usb(&self, con: &mut dyn Output, request: &Usb) -> i32 {
        devices::usb(con, self.sys, request)
    }
    fn keymapper(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        devices::keymapper(con, self.sys, value)
    }
    fn touch(&self, con: &mut dyn Output, args: &Args) -> i32 {
        devices::touch(con, self.sys, args)
    }
    fn modem(&self, con: &mut dyn Output) -> i32 {
        devices::modem(con)
    }
    fn hello(&self, con: &mut dyn Output, request: Hello) -> i32 {
        devices::hello(con, request)
    }
    fn nfc(&self, con: &mut dyn Output, request: &Nfc) -> i32 {
        settings::nfc(con, self.sys, request)
    }
    fn hello_remember_show(&self, con: &mut dyn Output) -> i32 {
        settings::hello_remember_show(con, self.sys)
    }
    fn hello_remember_set(&self, con: &mut dyn Output, minutes: u32) -> i32 {
        settings::hello_remember_set(con, self.sys, minutes)
    }
    fn elevation(&self, con: &mut dyn Output, request: Elevation, args: &Args) -> i32 {
        elevation::elevation(con, self.sys, request, args)
    }
    fn keep_running(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        settings::keep_running(con, self.sys, value)
    }
    fn auto_stop(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        settings::auto_stop(con, self.sys, value)
    }
    fn proxy(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        settings::proxy(con, self.sys, value)
    }
    fn android_drive(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        settings::android_drive(con, self.sys, value)
    }
    fn windows_folders(&self, con: &mut dyn Output, request: &WindowsFolders) -> i32 {
        settings::windows_folders(con, self.sys, request)
    }
    fn apps_in_windows(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        settings::apps_in_windows(con, self.sys, value)
    }
    fn apps_folder(&self, con: &mut dyn Output, name: Option<&str>) -> i32 {
        settings::apps_folder(con, self.sys, name)
    }
    fn share_folders(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        settings::share_folders(con, self.sys, value)
    }
    fn discard_previous(&self, con: &mut dyn Output, args: &Args) -> i32 {
        install::discard_previous(con, self.sys, args)
    }
    fn backup(&self, con: &mut dyn Output, folder: &str, args: &Args) -> i32 {
        install::backup(con, self.sys, folder, args)
    }
    fn restore(&self, con: &mut dyn Output, folder: &str, args: &Args) -> i32 {
        install::restore(con, self.sys, folder, args)
    }
    fn developer_mode(&self, con: &mut dyn Output, request: DeveloperMode) -> i32 {
        settings::developer_mode(con, self.sys, request)
    }
    fn memory(&self, con: &mut dyn Output, bytes: Option<u64>) -> i32 {
        settings::memory(con, self.sys, bytes)
    }
    fn gles31(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        settings::gles31(con, self.sys, value)
    }
    fn vulkan_apps(&self, con: &mut dyn Output, value: Option<bool>) -> i32 {
        settings::vulkan_apps(con, self.sys, value)
    }
    fn apps(&self, con: &mut dyn Output) -> i32 {
        apps::apps(con, self.sys)
    }
    fn uninstall_apk(&self, con: &mut dyn Output, package: &str) -> i32 {
        apps::change(con, self.sys, package, |sys, p| sys.uninstall_app(p))
    }
    fn clear_data(&self, con: &mut dyn Output, package: &str) -> i32 {
        apps::change(con, self.sys, package, |sys, p| sys.clear_app_data(p))
    }
    fn install_apk(&self, con: &mut dyn Output, file: &str, args: &Args) -> i32 {
        apps::install_apk(con, self.sys, file, args)
    }
    fn verify(&self, con: &mut dyn Output, folder: Option<&str>) -> i32 {
        install::verify(con, self.sys, folder)
    }
    fn stop(&self, con: &mut dyn Output) -> i32 {
        install::stop(con, self.sys)
    }
    fn launch_app(&self, con: &mut dyn Output, request: &LaunchApp) -> i32 {
        apps::launch_app(con, self.sys, request)
    }
    fn launch(&self, con: &mut dyn Output) -> i32 {
        apps::started(con, self.sys.launch_android())
    }
    fn android_settings(&self, con: &mut dyn Output) -> i32 {
        apps::started(con, self.sys.launch_android_settings())
    }
    fn files(&self, con: &mut dyn Output) -> i32 {
        apps::started(con, self.sys.launch_android_files())
    }
    fn refresh_google_play(&self, con: &mut dyn Output) -> i32 {
        apps::refresh_google_play(con, self.sys)
    }
    fn register(&self, con: &mut dyn Output) -> i32 {
        apps::register(con, self.sys)
    }
}
