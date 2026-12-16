// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Opening a web page from WSA-Rust, which runs elevated (`legacy/src/support/Browser.{h,cpp}`):
//! the page opens with the desktop's rights, through Explorer, so the browser never runs as
//! administrator. Explorer may be missing (a shell replacement): then the page opens directly.
#![allow(unsafe_code)]

use crate::com::ComApartment;
use crate::wide::to_wide_z;
use windows::Win32::System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance, IDispatch, IServiceProvider};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Shell::{
    IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows, SID_STopLevelBrowser, SVGIO_BACKGROUND,
    SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
};
use windows_core::{BSTR, Interface};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};

/// The shell's own ShellExecute, reached through the desktop window's view: Explorer starts the
/// program, with its rights.
fn open_through_explorer(url: &str) -> bool {
    let _com = ComApartment::sta();
    // The interfaces are released before COM (declared after the apartment, dropped first).
    let attempt = || -> windows_core::Result<()> {
        // SAFETY: COM is usable on this thread (STA above, or the thread's own model); every call
        // is on live interfaces obtained just before; the VARIANTs are valid for the calls.
        unsafe {
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
            let empty = VARIANT::default();
            let mut hwnd: i32 = 0;
            let desktop: IDispatch = windows.FindWindowSW(
                &raw const empty,
                &raw const empty,
                SWC_DESKTOP,
                &raw mut hwnd,
                SWFO_NEEDDISPATCH,
            )?;
            let provider: IServiceProvider = desktop.cast()?;
            let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser)?;
            let view = browser.QueryActiveShellView()?;
            let background: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
            let folder_view: IShellFolderViewDual = background.cast()?;
            let shell: IShellDispatch2 = folder_view.Application()?.cast()?;
            let none = VARIANT::default();
            let mut show = VARIANT::default();
            let inner = &mut *show.Anonymous.Anonymous;
            inner.vt = VT_I4;
            inner.Anonymous.lVal = SW_SHOWNORMAL;
            shell.ShellExecute(&BSTR::from(url), &none, &none, &none, &show)
        }
    };
    attempt().is_ok()
}

/// Opens `url` in the user's default browser (`OpenInBrowser`). The caller may pass on its right
/// to bring a window to the front: the browser is started by Explorer, not by it.
pub fn open_in_browser(url: &str) {
    // SAFETY: no pointers; lets any process (Explorer's browser window) come to the front.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    if !open_through_explorer(url) {
        let verb = to_wide_z("open");
        let file = to_wide_z(url);
        // SAFETY: NUL-terminated verb and file; no window, parameters or directory.
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "opens a browser window on the desktop"]
    fn opens_the_project_page() {
        open_in_browser("https://wsa.factueco.com/wsa");
    }
}
