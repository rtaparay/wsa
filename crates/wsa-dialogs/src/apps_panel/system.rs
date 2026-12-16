// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the panel asks of Windows and Android ([`AppsSystem`]), and reading the apps on a worker
//! (the thread of `AppsPanel::Load`).
use super::state::App;
use crate::icons::{IconSource, Icons, source_of};
use crate::nls;
use std::io;
use std::path::{Path, PathBuf};
use wsa_bridges::apk::{self, AppEntry, WsaApkHost};
use wsa_core::apps_in_windows::{self, LauncherApp, shortcut_package};
use wsa_core::traces::android_package_name;
use wsa_core::{Message, Result, launch, shell_link};
use wsa_gui::text;
use wsa_hyperv::StopToken;
use wsa_win::settings::Store;

/// The user's packages as an Android that ran listed them last ("<package>\t<label>" lines): the
/// split between the user's apps and Android's own when Android does not run.
const USER_APPS_SETTING: &str = "UserApps";

/// What the panel asks of Windows and Android. Everything but the calls marked "window" runs on a
/// worker with COM; a token that stops ends a request.
pub trait AppsSystem: Send + Sync {
    /// WSA's shortcuts of Android apps.
    fn launcher_apps(&self) -> Vec<LauncherApp>;
    /// The user's apps, from an Android that runs now: it is never started for this.
    fn user_apps(&self, stop: &StopToken) -> Option<Vec<AppEntry>>;
    /// Android runs: the shortcuts of removed apps go.
    fn reconcile(&self, apps: &mut Vec<LauncherApp>, stop: &StopToken);
    /// The user's apps as kept the last time; None when they never were.
    fn kept(&self) -> Option<String>;
    fn keep(&self, apps: &str);
    /// An icon for each app asked, `px` square, premultiplied BGRA; empty for none. May end early.
    fn icons(&self, apps: &[IconSource], px: i32, stop: &StopToken) -> Vec<Vec<u8>>;
    /// The package manager's message, or why not, in the interface language. Starts Android.
    fn uninstall(&self, package: &str, stop: &StopToken) -> Result<String, String>;
    /// As [`uninstall`](Self::uninstall).
    fn clear_data(&self, package: &str, stop: &StopToken) -> Result<String, String>;
    /// (window)
    fn launch(&self, package: &str) -> Result<()>;
    /// The app's Google Play page in the browser (window).
    fn open_store(&self, package: &str);
    /// The app's shortcut on the desktop (window).
    fn desktop_shortcut(&self, shortcut: &Path, package: &str) -> Result<()>;
    /// The app the Launch button opens; empty: the default (window).
    fn launch_button_app(&self) -> String;
    /// False for a name that is no package (window).
    fn set_launch_button_app(&self, package: &str) -> bool;
}

/// This PC.
#[derive(Debug)]
pub(super) struct Windows(WsaApkHost);

impl Windows {
    pub fn new() -> Self {
        Self(WsaApkHost::default())
    }
    fn store(&self) -> &Store {
        &self.0.store
    }
}

impl AppsSystem for Windows {
    fn launcher_apps(&self) -> Vec<LauncherApp> {
        apps_in_windows::launcher_apps()
    }
    fn user_apps(&self, stop: &StopToken) -> Option<Vec<AppEntry>> {
        apk::list_apps(stop, false, &self.0).ok()
    }
    fn reconcile(&self, apps: &mut Vec<LauncherApp>, stop: &StopToken) {
        apk::reconcile_launcher_apps(apps, stop, &self.0);
    }
    fn kept(&self) -> Option<String> {
        self.store()
            .exists(USER_APPS_SETTING)
            .then(|| self.store().read(USER_APPS_SETTING, ""))
    }
    fn keep(&self, apps: &str) {
        let _ = self.store().write(USER_APPS_SETTING, apps);
    }
    fn icons(&self, apps: &[IconSource], px: i32, stop: &StopToken) -> Vec<Vec<u8>> {
        let icons = Icons::new();
        apps.iter()
            .take_while(|_| !stop.is_stopped())
            .map(|app| icons.get(app, px))
            .collect()
    }
    fn uninstall(&self, package: &str, stop: &StopToken) -> Result<String, String> {
        apk::uninstall_app(package, stop, &self.0).map_err(|e| e.message(&text::catalog()))
    }
    fn clear_data(&self, package: &str, stop: &StopToken) -> Result<String, String> {
        apk::clear_app_data(package, stop, &self.0).map_err(|e| e.message(&text::catalog()))
    }
    fn launch(&self, package: &str) -> Result<()> {
        launch::launch_app(package)
    }
    fn open_store(&self, package: &str) {
        // Letters, digits, '.' and '_': nothing to escape. Another name has no page there.
        if android_package_name(package) {
            let page = format!("https://play.google.com/store/apps/details?id={package}");
            wsa_win::browser::open_in_browser(&page);
        }
    }
    fn desktop_shortcut(&self, shortcut: &Path, package: &str) -> Result<()> {
        const ERROR_PATH_NOT_FOUND: u32 = 3;
        let missing = || Message::error(shortcut.display().to_string(), ERROR_PATH_NOT_FOUND);
        let desktop = crate::sys::desktop().ok_or_else(missing)?;
        copy_shortcut(shortcut, &desktop, package, &|link| {
            shell_link::read(link).and_then(|l| shortcut_package(&l.arguments))
        })
        .map(drop)
        .map_err(|e| {
            let target = desktop.join(shortcut.file_name().unwrap_or_default());
            Message::error(target.display().to_string(), e.raw_os_error().unwrap_or(0) as u32)
        })
    }
    fn launch_button_app(&self) -> String {
        launch::launch_button_app()
    }
    fn set_launch_button_app(&self, package: &str) -> bool {
        launch::set_launch_button_app(package)
    }
}

/// Copies WSA's own Start menu entry of an app into `folder`; "uninstall --all" removes it with the
/// others. `package_of` reads which Android app a shortcut starts. A file there of the same name
/// is replaced only when it is this app's: a Windows program often has the same name as its Android app
/// ("Spotify"), and its shortcut stays; the copy is called "Spotify (2)" then.
fn copy_shortcut(
    shortcut: &Path,
    folder: &Path,
    package: &str,
    package_of: &dyn Fn(&Path) -> Option<String>,
) -> io::Result<PathBuf> {
    let stem = shortcut.file_stem().unwrap_or_default().to_string_lossy();
    for n in 1..100 {
        let target = match n {
            1 => folder.join(shortcut.file_name().unwrap_or_default()),
            n => folder.join(format!("{stem} ({n}).lnk")),
        };
        let taken = target.symlink_metadata().is_ok();
        if !taken || package_of(&target).as_deref() == Some(package) {
            return std::fs::copy(shortcut, &target).map(|_| target);
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// A load's result, from its worker.
#[derive(Debug, Default)]
pub(super) struct Loaded {
    /// Sorted by label.
    pub apps: Vec<App>,
    /// The split comes from Android now (else from the last time, or there is none).
    pub live: bool,
    /// The split is known at all.
    pub known: bool,
}

/// What [`AppsSystem::keep`] keeps. A label's own line breaks and tabs would break the lines.
fn kept_lines(apps: &[AppEntry]) -> String {
    apps.iter()
        .map(|a| format!("{}\t{}\n", a.package, nls::shown(&a.label)))
        .collect()
}

fn parse_kept(kept: &str) -> Vec<AppEntry> {
    let entry = |line: &str| {
        let (package, label) = line.split_once('\t').unwrap_or((line, ""));
        AppEntry {
            package: package.to_owned(),
            version_code: 0,
            label: label.to_owned(),
        }
    };
    kept.split('\n').filter(|line| !line.is_empty()).map(entry).collect()
}

/// Reads the apps, with their icons `px` square. None when asked to stop.
pub(super) fn read_apps(system: &dyn AppsSystem, px: i32, stop: &StopToken) -> Option<Loaded> {
    let mut launcher = system.launcher_apps();
    let mut loaded = Loaded::default();
    // Which apps are the user's: from an Android that runs now (not started for the panel), else as
    // it listed them the last time.
    let mine = if let Some(live) = system.user_apps(stop) {
        (loaded.live, loaded.known) = (true, true);
        system.reconcile(&mut launcher, stop);
        system.keep(&kept_lines(&live));
        live
    } else if let Some(kept) = system.kept() {
        loaded.known = true;
        parse_kept(&kept)
    } else {
        Vec::new()
    };
    if stop.is_stopped() {
        return None;
    }
    let mut sources = Vec::new();
    for l in &launcher {
        loaded.apps.push(App {
            user: mine.iter().any(|a| a.package == l.package),
            shortcut: l.shortcut.clone(),
            ..App::new(&l.package, &l.label)
        });
        sources.push(source_of(l));
    }
    // The user's apps without a launcher entry (a keyboard, a service) can still be removed.
    for a in &mine {
        if loaded.apps.iter().all(|app| app.package != a.package) {
            loaded.apps.push(App {
                user: true,
                ..App::new(&a.package, &a.label)
            });
            sources.push(IconSource {
                package: a.package.clone(),
                ..Default::default()
            });
        }
    }
    let icons = system.icons(&sources, px, stop);
    for (app, icon) in loaded.apps.iter_mut().zip(icons) {
        app.icon_px = if icon.is_empty() { 0 } else { px as u32 };
        app.icon = icon;
    }
    loaded
        .apps
        .sort_by_cached_key(|a| (nls::sort_key(&a.label), a.package.clone()));
    (!stop.is_stopped()).then_some(loaded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_kept_split_reads_back() {
        let app = |package: &str, label: &str| AppEntry {
            package: package.into(),
            version_code: 0,
            label: label.into(),
        };
        let kept = kept_lines(&[app("org.a", "A\tb\nc"), app("org.b", "")]);
        assert_eq!(kept, "org.a\tA b c\norg.b\t\n");
        assert_eq!(parse_kept(&kept), [app("org.a", "A b c"), app("org.b", "")]);
        // The first releases kept the packages alone.
        assert_eq!(parse_kept("org.c\n\norg.d"), [app("org.c", ""), app("org.d", "")]);
        assert!(parse_kept("").is_empty());
    }

    #[test]
    fn a_shortcut_never_replaces_another_program() {
        let folder = std::env::temp_dir().join(format!("wsa-dialogs-desktop-{}", std::process::id()));
        let (menu, desktop) = (folder.join("menu"), folder.join("desktop"));
        fs::create_dir_all(&menu).unwrap();
        fs::create_dir_all(&desktop).unwrap();
        let shortcut = menu.join("Spotify.lnk");
        fs::write(&shortcut, "com.spotify.music").unwrap();
        // The files hold the package they start, "windows" for none.
        let package_of = |link: &Path| fs::read_to_string(link).ok().filter(|p| p != "windows");
        let copy = || copy_shortcut(&shortcut, &desktop, "com.spotify.music", &package_of).unwrap();
        assert_eq!(copy(), desktop.join("Spotify.lnk"));
        assert_eq!(copy(), desktop.join("Spotify.lnk"), "its own one is replaced");
        fs::write(desktop.join("Spotify.lnk"), "windows").unwrap();
        assert_eq!(copy(), desktop.join("Spotify (2).lnk"));
        assert_eq!(copy(), desktop.join("Spotify (2).lnk"));
        assert_eq!(fs::read_to_string(desktop.join("Spotify.lnk")).unwrap(), "windows");
        fs::write(desktop.join("Spotify (2).lnk"), "org.other").unwrap();
        assert_eq!(copy(), desktop.join("Spotify (3).lnk"));
        fs::remove_dir_all(folder).unwrap();
    }
}
