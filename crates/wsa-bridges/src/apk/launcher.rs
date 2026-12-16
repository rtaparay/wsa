// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What `legacy/src/apk/Transfer.cpp` needs of WSA's Start menu shortcuts beyond
//! [`wsa_core::apps_in_windows`] (which ports `LauncherApps`, `LauncherAppsIn`,
//! `CollectLauncherApps` and `WsaClientAlias`): `DeleteLauncherShortcut` and the
//! `CompareStringOrdinal` sort of `ListApps`.
#![allow(unsafe_code)]

use windows_sys::Win32::Globalization::CompareStringOrdinal;
use windows_sys::Win32::UI::Shell::{SHCNE_DELETE, SHCNF_PATHW, SHChangeNotify};
use wsa_core::apps_in_windows::LauncherApp;
use wsa_win::wide::path_to_wide_z;

/// `CompareStringOrdinal(..., TRUE)`: ordinal, case folded as Windows does.
pub(crate) fn compare_ordinal_ignore_case(a: &str, b: &str) -> std::cmp::Ordering {
    let (x, y): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
    // SAFETY: two UTF-16 buffers with their lengths.
    let r = unsafe { CompareStringOrdinal(x.as_ptr(), x.len() as i32, y.as_ptr(), y.len() as i32, 1) };
    match r {
        1 => std::cmp::Ordering::Less,
        3 => std::cmp::Ordering::Greater,
        _ => std::cmp::Ordering::Equal,
    }
}

/// `DeleteLauncherShortcut`: removes the shortcut and tells the shell.
pub(crate) fn delete_shortcut(app: &LauncherApp) {
    if std::fs::remove_file(&app.shortcut).is_ok() {
        let wide = path_to_wide_z(&app.shortcut);
        // SAFETY: a NUL-terminated path that lives through the call.
        unsafe { SHChangeNotify(SHCNE_DELETE as i32, SHCNF_PATHW, wide.as_ptr().cast(), std::ptr::null()) };
    }
}
