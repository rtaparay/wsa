// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The few Windows calls the dialogs share: common controls, message boxes, the desktop folder and a
//! program started as administrator.
#![allow(unsafe_code)]

use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_CANCELLED, GetLastError};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Controls::{INITCOMMONCONTROLSEX, INITCOMMONCONTROLSEX_ICC, InitCommonControlsEx};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW, SW_SHOWNORMAL};
use windows_core::{HSTRING, PCWSTR, w};
use wsa_core::config::PRODUCT;

/// `InitCommonControlsEx`.
pub(crate) fn common_controls(classes: INITCOMMONCONTROLSEX_ICC) {
    let controls = INITCOMMONCONTROLSEX {
        dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: classes,
    };
    // SAFETY: `controls` has its size set and lives across the call.
    let _ = unsafe { InitCommonControlsEx(&raw const controls) };
}

/// An error box without a window behind it.
pub(crate) fn message_box(text: &str) {
    let (text, title) = (HSTRING::from(text), HSTRING::from(PRODUCT));
    // SAFETY: the strings live across the call.
    unsafe { MessageBoxW(None, &text, &title, MB_OK | MB_ICONERROR | MB_SETFOREGROUND) };
}

/// The user's desktop folder.
pub(crate) fn desktop() -> Option<PathBuf> {
    // SAFETY: a static id; the string returned is read, then freed, once.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Desktop, KF_FLAG_DEFAULT, None).ok()?;
        let folder = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Some(folder)
    }
}

/// How an attempt to start a program as administrator ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Elevation {
    Started,
    /// The user said no to Windows' question.
    Refused,
    Failed(u32),
}

/// `ShellExecuteExW("runas")`.
pub(crate) fn run_elevated(program: &Path, arguments: &str) -> Elevation {
    let (file, arguments) = (HSTRING::from(program.as_os_str()), HSTRING::from(arguments));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `info` has its size set; its strings live across the call; the error is read at once.
    unsafe {
        if ShellExecuteExW(&raw mut info).is_ok() {
            return Elevation::Started;
        }
        match GetLastError() {
            ERROR_CANCELLED => Elevation::Refused,
            error => Elevation::Failed(error.0),
        }
    }
}
