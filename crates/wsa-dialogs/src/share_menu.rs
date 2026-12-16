// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `WSA-Rust.exe share [--package <package>] <file>...`: Windows files to an Android app as Android
//! shares files (github.com/wesmar/wsa-next/discussions/93). Port of `legacy/src/gui/ShareMenu.{h,cpp}`
//! and of its branch in `legacy/src/app/main.cpp`.
//!
//! Explorer's "Send to > Android app" runs it with every selected file in one process. A menu of the
//! Android apps (WSA's Start menu entries, also those WSA-Rust moved, with WSA's icons of them) opens
//! at the mouse pointer, and the chosen app gets the files through WsaClient `/share`
//! (`wsa_core::launch::share_with_android_app`). With `--package` they go to that app at once,
//! without the menu (scripts). Not elevated, no console.

mod popup;

use crate::icons::{Icons, source_of};
use crate::{nls, sys};
use std::collections::HashSet;
use std::path::PathBuf;
use wsa_core::apps_in_windows::{LauncherApp, launcher_apps};
use wsa_core::config::EXE_NAME;
use wsa_core::{Message, launch};
use wsa_gui::text;
use wsa_lang::ids::IDS_SHARE_NO_APPS;
use wsa_win::com::ComApartment;

const DONE: i32 = 0;
const FAILED: i32 = 1;
const NO_CHOICE: i32 = 2;

/// What `share` was asked: the app, if it was named, and the files.
#[derive(Debug, PartialEq, Eq, Default)]
struct Request {
    package: Option<String>,
    files: Vec<PathBuf>,
}

impl Request {
    /// The arguments after `share`. The first `--package` with a value names the app; everything else
    /// is a file.
    fn parse(args: &[String]) -> Self {
        let mut request = Self::default();
        let mut args = args.iter().peekable();
        while let Some(arg) = args.next() {
            if request.package.is_none() && arg.eq_ignore_ascii_case("--package") && args.peek().is_some() {
                request.package = args.next().cloned();
            } else {
                request.files.push(arg.into());
            }
        }
        request
    }
}

/// The apps of the menu: each once, by label.
fn menu_apps(apps: Vec<LauncherApp>) -> Vec<LauncherApp> {
    let mut seen = HashSet::new();
    let mut apps: Vec<LauncherApp> = apps
        .into_iter()
        .filter(|app| seen.insert(app.package.clone()))
        .collect();
    apps.sort_by_cached_key(|app| nls::sort_key(&app.label));
    apps
}

/// How choosing an app ended.
enum Picked {
    Package(String),
    /// The menu closed without a choice.
    Nothing,
    Failed(Message),
}

/// The Android app chosen in a menu at the mouse pointer.
fn pick_app() -> Picked {
    let apps = menu_apps(launcher_apps());
    if apps.is_empty() {
        return Picked::Failed(Message::Id(IDS_SHARE_NO_APPS));
    }
    let icons = Icons::new();
    let items = |px: i32| {
        let item = |app: &LauncherApp| popup::Item {
            label: nls::shown(&app.label),
            icon: icons.get(&source_of(app), px),
        };
        apps.iter().map(item).collect()
    };
    match popup::choose(items) {
        Ok(Some(index)) => Picked::Package(apps[index].package.clone()),
        Ok(None) => Picked::Nothing,
        Err(error) => Picked::Failed(error.into()),
    }
}

/// `ShareWithAndroid`: `args` are the arguments after `share`. 0 handed over, 1 failed (said in a
/// message box), 2 the menu was closed without a choice.
///
/// A whole mode of the process: call it as the only thing, on the main thread, before anything else
/// entered COM or chose a language. It enters an STA and switches to the user's language itself.
#[must_use]
pub fn share_with_android(args: &[String]) -> i32 {
    text::use_saved();
    let _com = ComApartment::sta_gui();
    let failed = |message: &Message| {
        sys::message_box(&text::render(message));
        FAILED
    };
    let request = Request::parse(args);
    if request.files.is_empty() {
        // How a script writes it: the same in every language, as the command line's help.
        return failed(&format!("{EXE_NAME} share [--package <package>] <file>...").into());
    }
    let package = match request.package.map_or_else(pick_app, Picked::Package) {
        Picked::Package(package) => package,
        Picked::Nothing => return NO_CHOICE,
        Picked::Failed(error) => return failed(&error),
    };
    match launch::share_with_android_app(&package, &request.files) {
        Ok(()) => DONE,
        Err(error) => failed(&error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> (Option<String>, Vec<String>) {
        let args: Vec<String> = args.iter().map(|&a| a.into()).collect();
        let request = Request::parse(&args);
        let files = request.files.iter().map(|f| f.display().to_string()).collect();
        (request.package, files)
    }

    #[test]
    fn arguments() {
        let files = |names: &[&str]| names.iter().map(|&n| n.to_owned()).collect::<Vec<_>>();
        assert_eq!(parse(&["a.txt", "b c.txt"]), (None, files(&["a.txt", "b c.txt"])));
        assert_eq!(
            parse(&["a.txt", "--PACKAGE", "org.x", "b.txt"]),
            (Some("org.x".into()), files(&["a.txt", "b.txt"]))
        );
        // Only once, and only with a value: what is left names files.
        assert_eq!(
            parse(&["--package", "org.x", "--package", "y"]),
            (Some("org.x".into()), files(&["--package", "y"]))
        );
        assert_eq!(parse(&["--package"]), (None, files(&["--package"])));
        assert_eq!(parse(&[]), (None, vec![]));
    }

    #[test]
    fn every_app_once_by_label() {
        let app = |package: &str, label: &str| LauncherApp {
            package: package.into(),
            label: label.into(),
            shortcut: PathBuf::new(),
            icon: PathBuf::new(),
            icon_index: 0,
            wsa_alias: true,
        };
        let apps = menu_apps(vec![
            app("c", "Zoo"),
            app("a", "App 10"),
            app("c", "Zoo"),
            app("b", "app 2"),
        ]);
        let packages: Vec<&str> = apps.iter().map(|a| a.package.as_str()).collect();
        assert_eq!(packages, ["b", "a", "c"]);
    }
}
