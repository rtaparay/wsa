// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The shell from a window: the open dialog (`BrowseFile` of `legacy/src/gui/Dialogs.cpp`,
//! `PickFolder`, `PickApk` of `MainWindowCommands.cpp`) and `ShellExecuteW`.
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
    IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use windows_core::{HSTRING, PCWSTR};

/// `ShellExecuteW(owner, "open", target)`: a folder, a file, a URL.
pub fn shell_open(owner: HWND, target: &str) {
    let target = HSTRING::from(target);
    // SAFETY: the strings live across the call.
    let _ = unsafe { ShellExecuteW(Some(owner), &HSTRING::from("open"), &target, None, None, SW_SHOWNORMAL) };
}

/// Runs a program hidden (`shutdown.exe /r /t 0` after an installation).
pub fn shell_run_hidden(program: &str, arguments: &str) {
    let program = HSTRING::from(program);
    let arguments = HSTRING::from(arguments);
    // SAFETY: the strings live across the call.
    let _ = unsafe { ShellExecuteW(None, &HSTRING::from("open"), &program, &arguments, None, SW_HIDE) };
}

/// What a file dialog picks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// One existing file.
    File,
    /// Several existing files.
    Files,
    /// A folder.
    Folder,
}

/// The shell's open dialog (`IFileOpenDialog`). `filter`: (name, "*.a;*.b") pairs; `start`: a folder
/// to open in. An empty `title` keeps the dialog's own. Empty when closed without a choice. The thread
/// is in an STA (`wsa_win::com::ComApartment::sta_gui`).
#[must_use]
pub fn pick(owner: HWND, kind: Pick, title: &str, filter: &[(String, String)], start: Option<&Path>) -> Vec<PathBuf> {
    // SAFETY: no outer object; without COM on this thread the call only fails.
    let Ok(dialog): windows_core::Result<IFileOpenDialog> =
        (unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) })
    else {
        return Vec::new();
    };
    let names: Vec<(HSTRING, HSTRING)> = filter
        .iter()
        .map(|(n, p)| (HSTRING::from(n.as_str()), HSTRING::from(p.as_str())))
        .collect();
    let specs: Vec<COMDLG_FILTERSPEC> = names
        .iter()
        .map(|(n, p)| COMDLG_FILTERSPEC {
            pszName: PCWSTR(n.as_ptr()),
            pszSpec: PCWSTR(p.as_ptr()),
        })
        .collect();
    let title = HSTRING::from(title);
    // SAFETY: `specs` and the strings it points to live across the calls; the dialog copies them.
    unsafe {
        if !specs.is_empty() {
            let _ = dialog.SetFileTypes(&specs);
        }
        let options = dialog.GetOptions().unwrap_or_default();
        let extra = match kind {
            Pick::File => FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM,
            Pick::Files => FOS_FILEMUSTEXIST | FOS_FORCEFILESYSTEM | FOS_ALLOWMULTISELECT,
            Pick::Folder => FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
        };
        let _ = dialog.SetOptions(options | extra);
        if !title.is_empty() {
            let _ = dialog.SetTitle(&title);
        }
        if let Some(start) = start {
            let path = HSTRING::from(start.as_os_str());
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&path, None) {
                let _ = dialog.SetFolder(&item);
            }
        }
        if dialog.Show(Some(owner)).is_err() {
            return Vec::new();
        }
    }
    let path_of = |item: &IShellItem| -> Option<PathBuf> {
        // SAFETY: the returned string is CoTaskMemAlloc'ed: read, then freed.
        unsafe {
            let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let text = p.to_string().ok();
            CoTaskMemFree(Some(p.0.cast()));
            text.map(PathBuf::from)
        }
    };
    if kind == Pick::Files {
        // SAFETY: results of a dialog that was shown and confirmed.
        let Ok(items) = (unsafe { dialog.GetResults() }) else {
            return Vec::new();
        };
        // SAFETY: as above.
        let count = unsafe { items.GetCount() }.unwrap_or(0);
        (0..count)
            // SAFETY: index below the count.
            .filter_map(|i| unsafe { items.GetItemAt(i) }.ok())
            .filter_map(|item| path_of(&item))
            .collect()
    } else {
        // SAFETY: the result of a dialog that was shown and confirmed.
        unsafe { dialog.GetResult() }
            .ok()
            .and_then(|item| path_of(&item))
            .into_iter()
            .collect()
    }
}
