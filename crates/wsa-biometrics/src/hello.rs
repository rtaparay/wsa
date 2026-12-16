// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Windows Hello dialog: WinRT's `UserConsentVerifier` (fingerprint, face or PIN).
//!
//! Port of `legacy/src/biometrics/WindowsHello.cpp`. [`WindowsHello`] is the [`Verifier`] of the
//! bridges and of `hello --check` / `--test`.
//!
//! - A desktop process has no CoreWindow, so the dialog is asked for through
//!   `IUserConsentVerifierInterop` with a window that owns it: WSA's topmost window (Android's own
//!   prompt covered the dialog otherwise, #13), else an invisible window of this process.
//! - Windows Hello Face answers "failed" to an elevated caller (#27), and the background host is
//!   elevated: the dialog then comes from a helper, `WSA-Rust.exe hello-verify <event> <prompt>`,
//!   started with the user's own token. `<event>` is set to close its dialog, and its exit code is
//!   the answer. When the helper cannot be started, this process shows the dialog itself.
//!
//! # Limits of the helper, and what is done about them
//!
//! The helper runs without elevation, so another program of the **same Windows user** can control
//! it (end it with an exit code of its choice, inject into it). Such a program could forge a
//! verification, in the C++ as here. Nothing in Android can: the helper hears only the event and
//! shows only the prompt. What is done:
//!
//! - exit codes are distinctive ([`crate::verify::helper_exit_code`]): 0, a crash or any other code
//!   is a refusal. In the C++ 0 meant "verified";
//! - the helper is the very executable that runs ([`wsa_win::system::module_path`]), started by its
//!   full path;
//! - after a cancel the helper has [`CANCEL_GRACE_MS`] to close its dialog, then it is ended (the C++
//!   waited for ever), and the answer is `Canceled` whatever its exit code says;
//! - a command line longer than `CreateProcessWithTokenW` takes is not cut: no helper, the dialog is
//!   shown here (`quote.rs`).
//!
//! COM: the process's multithreaded apartment is kept for good on the first use
//! (`CoIncrementMTAUsage`), as the WinRT factories are cached for the life of the process. Call the
//! functions from worker threads: they block.
#![allow(unsafe_code)]

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once};

use windows::Security::Credentials::UI::{
    UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
use windows_core::HSTRING;
use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT, WAIT_FAILED, WAIT_OBJECT_0};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, EqualSid, GetTokenInformation, SecurityImpersonation, TOKEN_ADJUST_DEFAULT,
    TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
    TokenElevation, TokenPrimary, TokenUser,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateProcessWithTokenW, GetCurrentProcess, GetExitCodeProcess, INFINITE, OpenProcess, OpenProcessToken,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, STARTUPINFOW, TerminateProcess,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, EnumWindows, GetShellWindow, GetSystemMetrics, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, LWA_ALPHA, MSG, MsgWaitForMultipleObjects, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, SetForegroundWindow,
    SetLayeredWindowAttributes, ShowWindow, TranslateMessage, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use wsa_core::config::PRODUCT;
use wsa_hyperv::{StopSource, StopToken};
use wsa_win::handle::owned_handle;
use wsa_win::system::{is_elevated, module_path};
use wsa_win::wide::{from_wide, path_to_wide_z, to_wide_z};

use crate::quote::helper_command;
use crate::sys::{Event, set_named_event, wait_any};
use crate::verify::{HelloStatus, Verifier, VerifyResult, helper_exit_code, helper_result};
use crate::{lock_of, log};

/// How long a canceled helper may take to close its dialog before it is ended.
pub const CANCEL_GRACE_MS: u32 = 5000;

/// The helper's command on the command line of this executable.
pub const HELPER_COMMAND: &str = "hello-verify";

/// Windows Hello itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsHello;

impl Verifier for WindowsHello {
    fn availability(&self) -> HelloStatus {
        check_availability()
    }
    fn verify(&self, prompt: &str, cancel: &StopToken) -> VerifyResult {
        request_verification(prompt, cancel)
    }
}

fn keep_mta() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: no preconditions; the cookie is dropped on purpose, the apartment stays.
        let _ = unsafe { CoIncrementMTAUsage() };
    });
}

/// Whether Windows Hello is set up for the interactive Windows user (`CheckAvailability`). Blocks.
#[must_use]
pub fn check_availability() -> HelloStatus {
    keep_mta();
    match UserConsentVerifier::CheckAvailabilityAsync().and_then(|operation| operation.join()) {
        Ok(UserConsentVerifierAvailability::Available) => HelloStatus::Available,
        Ok(UserConsentVerifierAvailability::DeviceNotPresent) => HelloStatus::DeviceNotPresent,
        Ok(UserConsentVerifierAvailability::NotConfiguredForUser) => HelloStatus::NotConfigured,
        Ok(UserConsentVerifierAvailability::DisabledByPolicy) => HelloStatus::DisabledByPolicy,
        Ok(UserConsentVerifierAvailability::DeviceBusy) => HelloStatus::DeviceBusy,
        _ => HelloStatus::Error,
    }
}

/// An invisible top-level window that owns the dialog, centred on the primary monitor
/// (`OwnerWindow`). Destroyed on the thread that made it, as it is not `Send`.
struct OwnerWindow(HWND);

impl OwnerWindow {
    fn new() -> Option<Self> {
        let (class, title) = (to_wide_z("STATIC"), to_wide_z(PRODUCT));
        // SAFETY: plain queries.
        let (x, y) = unsafe { (GetSystemMetrics(SM_CXSCREEN) / 2, GetSystemMetrics(SM_CYSCREEN) / 2) };
        // SAFETY: a system class and a NUL-terminated title that outlive the call; no parent, menu
        // or creation data.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                x,
                y,
                1,
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        // SAFETY: the window just made, on its own thread. Fully transparent.
        unsafe {
            SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetForegroundWindow(hwnd);
        }
        Some(Self(hwnd))
    }
}

impl Drop for OwnerWindow {
    fn drop(&mut self) {
        // SAFETY: our own window, on the thread that made it.
        unsafe { DestroyWindow(self.0) };
    }
}

/// `PROCESS_QUERY_LIMITED_INFORMATION` on the process that owns `window`.
fn process_of(window: HWND) -> Option<OwnedHandle> {
    let mut pid = 0u32;
    // SAFETY: any window handle is allowed; `pid` receives the process ID.
    if unsafe { GetWindowThreadProcessId(window, &raw mut pid) } == 0 || pid == 0 {
        return None;
    }
    // SAFETY: no pointers.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    // SAFETY: null, or a process handle that we own from here on.
    unsafe { owned_handle(raw) }
}

fn is_wsa_client_path(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(r"\wsaclient.exe")
}

fn is_wsa_client_window(window: HWND) -> bool {
    let Some(process) = process_of(window) else {
        return false;
    };
    let mut path = [0u16; 1024];
    let mut size = path.len() as u32;
    // SAFETY: `path` has room for `size` units; `size` receives the length without the NUL.
    let named =
        unsafe { QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &raw mut size) } != 0;
    named && is_wsa_client_path(&from_wide(&path[..(size as usize).min(path.len())]))
}

/// The topmost visible window of WSA: Android's prompt that asked for Windows Hello
/// (`WsaWindowOnTop`). WSA shows Android's system dialogs as windows of their own, always on top; a
/// dialog owned by the prompt's window stays above it. `EnumWindows` goes from the top of the Z order.
fn wsa_window_on_top() -> Option<HWND> {
    unsafe extern "system" fn each(window: HWND, param: LPARAM) -> i32 {
        let mut r = RECT::default();
        // SAFETY: `window` is the window being enumerated; `r` receives its rectangle.
        let shown = unsafe {
            IsWindowVisible(window) != 0
                && IsIconic(window) == 0
                && GetWindowRect(window, &raw mut r) != 0
                && r.right > r.left
                && r.bottom > r.top
        };
        if !shown || !is_wsa_client_window(window) {
            return 1;
        }
        // SAFETY: `param` is the address of `found` below, alive during EnumWindows.
        unsafe { *(param as *mut HWND) = window };
        0
    }
    let mut found: HWND = std::ptr::null_mut();
    // SAFETY: `each` follows WNDENUMPROC and only writes to `found`, during this call.
    unsafe { EnumWindows(Some(each), &raw mut found as LPARAM) };
    (!found.is_null()).then_some(found)
}

/// Shows the dialog from this process and waits for its answer (`Verify`).
fn show(message: &HSTRING, cancel: &StopToken) -> windows_core::Result<UserConsentVerificationResult> {
    let interop = windows_core::factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
    let request = |owner: HWND| {
        // SAFETY: an owner window (Windows Hello refuses one it does not like) and a live string;
        // the operation's type is the one the method returns.
        unsafe { interop.RequestVerificationForWindowAsync(windows::Win32::Foundation::HWND(owner), message) }
    };
    // Owned by WSA's topmost window; else, or if Windows Hello refuses that window, by an invisible
    // window of this process, which lives until the answer is here.
    let mut _fallback = None;
    let operation = match wsa_window_on_top().map(request) {
        Some(Ok(operation)) => operation,
        _ => {
            _fallback = OwnerWindow::new();
            match &_fallback {
                Some(owner) => request(owner.0)?,
                None => UserConsentVerifier::RequestVerificationAsync(message)?,
            }
        }
    };
    let cancelable = operation.clone();
    let _on_cancel = cancel.on_stop(move || {
        let _ = cancelable.Cancel();
    });
    // The completion handler shares the event, so it never sets a closed (or reused) handle.
    let done =
        Arc::new(Event::new().map_err(|e| windows_core::Error::from_hresult(windows_core::HRESULT(e.as_hresult())))?);
    let answer = Arc::new(Mutex::new(None));
    {
        let (done, answer) = (Arc::clone(&done), Arc::clone(&answer));
        operation.when(move |result| {
            *lock_of(&answer) = Some(result);
            done.set();
        })?;
    }
    pump_until(&done)?;
    lock_of(&answer)
        .take()
        .unwrap_or_else(|| Err(windows_core::Error::empty()))
}

/// Waits for `done` while this thread's windows (the owner) keep getting their messages.
fn pump_until(done: &Event) -> windows_core::Result<()> {
    let handles = [done.raw()];
    loop {
        // SAFETY: one live event handle.
        let wait = unsafe { MsgWaitForMultipleObjects(1, handles.as_ptr(), 0, INFINITE, QS_ALLINPUT) };
        if wait == WAIT_OBJECT_0 {
            return Ok(());
        }
        if wait == WAIT_FAILED {
            return Err(windows_core::Error::from_thread());
        }
        let mut msg = MSG::default();
        // SAFETY: `msg` receives a message of this thread, then is handed on unchanged.
        unsafe {
            while PeekMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&raw const msg);
                DispatchMessageW(&raw const msg);
            }
        }
    }
}

/// The dialog shown by this process (`VerifyHere`). Any error is [`VerifyResult::Failed`].
fn verify_here(prompt: &str, cancel: &StopToken) -> VerifyResult {
    if cancel.is_stopped() {
        return VerifyResult::Canceled;
    }
    keep_mta();
    let message = if prompt.is_empty() {
        HSTRING::from(format!("Android ({PRODUCT}) requests Windows Hello verification"))
    } else {
        HSTRING::from(prompt)
    };
    match show(&message, cancel) {
        Ok(result) => map_consent(result),
        // A canceled operation has no result, only an error.
        Err(_) if cancel.is_stopped() => VerifyResult::Canceled,
        Err(e) => {
            log!("hello: the Windows Hello dialog failed (0x{:08X})", e.code().0);
            VerifyResult::Failed
        }
    }
}

fn map_consent(result: UserConsentVerificationResult) -> VerifyResult {
    match result {
        UserConsentVerificationResult::Verified => VerifyResult::Verified,
        UserConsentVerificationResult::Canceled => VerifyResult::Canceled,
        UserConsentVerificationResult::DeviceNotPresent
        | UserConsentVerificationResult::NotConfiguredForUser
        | UserConsentVerificationResult::DisabledByPolicy => VerifyResult::NotAvailable,
        UserConsentVerificationResult::DeviceBusy => VerifyResult::Busy,
        _ => VerifyResult::Failed, // retries exhausted, and anything Windows adds later
    }
}

/// Opens the token of `process` with `access`.
fn token_of(process: windows_sys::Win32::Foundation::HANDLE, access: u32) -> Option<OwnedHandle> {
    let mut raw = std::ptr::null_mut();
    // SAFETY: a live process handle (or the pseudo handle); `raw` receives the token.
    if unsafe { OpenProcessToken(process, access, &raw mut raw) } == 0 {
        return None;
    }
    // SAFETY: OpenProcessToken succeeded: a token handle that we own from here on.
    unsafe { owned_handle(raw) }
}

/// `TokenUser`: the structure and the SID it points to, in one aligned buffer.
fn user_of(token: &OwnedHandle) -> Option<Vec<u64>> {
    let mut buffer = vec![0u64; 32]; // TOKEN_USER and the longest SID (68 bytes) fit in 256 bytes
    let mut size = 0u32;
    // SAFETY: the buffer is writable for the size given and aligned for TOKEN_USER.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            (buffer.len() * size_of::<u64>()) as u32,
            &raw mut size,
        )
    };
    (ok != 0).then_some(buffer)
}

fn same_user(a: &OwnedHandle, b: &OwnedHandle) -> bool {
    let (Some(a), Some(b)) = (user_of(a), user_of(b)) else {
        return false;
    };
    // SAFETY: both buffers hold a TOKEN_USER written by GetTokenInformation, whose SID pointers lead
    // into the same, unmoved heap blocks.
    unsafe {
        let (a, b) = (&*a.as_ptr().cast::<TOKEN_USER>(), &*b.as_ptr().cast::<TOKEN_USER>());
        EqualSid(a.User.Sid, b.User.Sid) != 0
    }
}

fn token_is_elevated(token: &OwnedHandle) -> Option<bool> {
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut size = 0u32;
    // SAFETY: a TOKEN_ELEVATION of the size given.
    let ok = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut size,
        )
    };
    (ok != 0).then_some(elevation.TokenIsElevated != 0)
}

/// The user's own token without elevation (`UserToken`): the shell's, when it runs as this user and is
/// not elevated itself (with UAC off it is, and a helper would gain nothing).
fn user_token() -> Option<OwnedHandle> {
    // SAFETY: plain query.
    let shell = unsafe { GetShellWindow() };
    if shell.is_null() {
        return None;
    }
    let process = process_of(shell)?;
    let token = token_of(process.as_raw_handle(), TOKEN_DUPLICATE | TOKEN_QUERY)?;
    // SAFETY: the pseudo handle of this process needs no closing.
    let own = token_of(unsafe { GetCurrentProcess() }, TOKEN_QUERY)?;
    if !same_user(&token, &own) || token_is_elevated(&token) != Some(false) {
        return None;
    }
    let mut primary = std::ptr::null_mut();
    // SAFETY: a live token with TOKEN_DUPLICATE; default security; `primary` receives the new one.
    let ok = unsafe {
        DuplicateTokenEx(
            token.as_raw_handle(),
            TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &raw mut primary,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: DuplicateTokenEx succeeded: a token handle that we own from here on.
    unsafe { owned_handle(primary) }
}

/// Starts the helper with `token`; `None` when it cannot be started.
fn start_helper(token: &OwnedHandle, event: &str, prompt: &str) -> Option<OwnedHandle> {
    let exe = module_path();
    let mut command = helper_command(exe.to_str()?, event, prompt)?;
    let application = path_to_wide_z(&exe);
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..STARTUPINFOW::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    // SAFETY: a live primary token; NUL-terminated strings, the command line writable as the API
    // asks; no environment or folder; `info` receives the handles.
    let ok = unsafe {
        CreateProcessWithTokenW(
            token.as_raw_handle(),
            0,
            application.as_ptr(),
            command.as_mut_ptr(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            &raw const startup,
            &raw mut info,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: CreateProcessWithTokenW succeeded: both handles are ours. The thread's is not needed.
    unsafe {
        drop(owned_handle(info.hThread));
        owned_handle(info.hProcess)
    }
}

/// #27: the dialog from a helper with the user's own token (`VerifyAsUser`); `None` when the helper
/// cannot be started and the caller shows the dialog itself.
fn verify_as_user(prompt: &str, cancel: &StopToken) -> Option<VerifyResult> {
    static SERIAL: AtomicU32 = AtomicU32::new(0);
    let token = user_token()?;
    let name = format!(
        r"Local\{PRODUCT}.Hello.{}.{}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    );
    let canceled = Arc::new(Event::new().ok()?);
    let helper = start_helper(&token, &name, prompt)?;
    Some(wait_for_helper(&helper, &canceled, cancel, &|| set_named_event(&name)))
}

/// The helper's answer. After a stop request on `cancel` (which sets `canceled`), `close` asks the
/// helper to close its dialog; one that does not hear it (it has not made its event yet) or does not
/// end in time is terminated.
fn wait_for_helper(
    helper: &OwnedHandle,
    canceled: &Arc<Event>,
    cancel: &StopToken,
    close: &dyn Fn() -> bool,
) -> VerifyResult {
    let on_cancel = Arc::clone(canceled);
    let _guard = cancel.on_stop(move || on_cancel.set());
    let process = helper.as_raw_handle();
    if wait_any(&[process, canceled.raw()], None) != Some(0) {
        // Canceled (or the wait failed, and nobody would hear the answer): no grant from here on.
        if !close() || wait_any(&[process], Some(CANCEL_GRACE_MS)).is_none() {
            // SAFETY: the process handle CreateProcessWithTokenW gave us, with all access.
            unsafe { TerminateProcess(process, helper_exit_code(VerifyResult::Canceled)) };
        }
        return if cancel.is_stopped() {
            VerifyResult::Canceled
        } else {
            VerifyResult::Failed
        };
    }
    let mut code = 0u32;
    // SAFETY: a live process handle; `code` receives the exit code.
    if unsafe { GetExitCodeProcess(process, &raw mut code) } == 0 {
        return VerifyResult::Failed;
    }
    helper_result(code)
}

/// Whether [`request_verification`] shows the dialog through the helper here (`hello --test`).
#[must_use]
pub fn verifies_through_helper() -> bool {
    is_elevated() && user_token().is_some()
}

/// Asks the Windows user with the Windows Hello dialog and waits for the answer
/// (`RequestVerification`); a stop request on `cancel` closes the dialog. Blocks.
#[must_use]
pub fn request_verification(prompt: &str, cancel: &StopToken) -> VerifyResult {
    if cancel.is_stopped() {
        return VerifyResult::Canceled;
    }
    if is_elevated()
        && let Some(result) = verify_as_user(prompt, cancel)
    {
        return result;
    }
    verify_here(prompt, cancel)
}

/// The helper's side (`RunVerifyHelper`; `WSA-Rust.exe hello-verify <event> <prompt>`): shows the
/// dialog in this process, closes it when the event `cancel_event` is set, and returns the process's
/// exit code, to be passed on as it is.
#[must_use]
pub fn run_verify_helper(cancel_event: &str, prompt: &str) -> i32 {
    let stop = StopSource::new();
    let result = match (Event::named(cancel_event), Event::new()) {
        (Ok(canceled), Ok(finished)) => std::thread::scope(|scope| {
            scope.spawn(|| {
                if wait_any(&[canceled.raw(), finished.raw()], None) == Some(0) {
                    stop.request_stop();
                }
            });
            let result = verify_here(prompt, &stop.token());
            finished.set();
            result
        }),
        // A dialog that the host cannot close is not shown.
        _ => VerifyResult::Failed,
    };
    helper_exit_code(result).cast_signed()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    /// A process that stands in for the helper: `cmd /c <what>`.
    fn helper(what: &str) -> (Child, OwnedHandle) {
        process("cmd.exe", &["/d", "/c", what])
    }

    fn process(exe: &str, args: &[&str]) -> (Child, OwnedHandle) {
        let child = Command::new(exe)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        // SAFETY: no pointers; our child, which `child` keeps from going away.
        let raw = unsafe { OpenProcess(0x1F_FFFF, 0, child.id()) };
        // SAFETY: a process handle that we own.
        let handle = unsafe { owned_handle(raw) }.unwrap();
        (child, handle)
    }

    fn answer(what: &str) -> VerifyResult {
        let (mut child, handle) = helper(what);
        let canceled = Arc::new(Event::new().unwrap());
        let result = wait_for_helper(&handle, &canceled, &StopToken::never(), &|| false);
        child.wait().unwrap();
        result
    }

    #[test]
    fn only_the_helpers_own_code_is_verified() {
        assert_eq!(answer("exit 0"), VerifyResult::Failed, "the C++'s code for verified");
        assert_eq!(answer("exit 1"), VerifyResult::Failed);
        let code = helper_exit_code(VerifyResult::Verified);
        assert_eq!(answer(&format!("exit {code}")), VerifyResult::Verified);
        let code = helper_exit_code(VerifyResult::NotAvailable);
        assert_eq!(answer(&format!("exit {code}")), VerifyResult::NotAvailable);
    }

    #[test]
    fn a_canceled_helper_is_ended_and_its_code_ignored() {
        let (mut child, handle) = process("ping.exe", &["-n", "60", "127.0.0.1"]);
        let canceled = Arc::new(Event::new().unwrap());
        let stop = StopSource::new();
        let token = stop.token();
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                stop.request_stop();
            });
            // It has no event yet: ended at once.
            assert_eq!(
                wait_for_helper(&handle, &canceled, &token, &|| false),
                VerifyResult::Canceled
            );
        });
        assert!(started.elapsed() < Duration::from_secs(30));
        child.wait().unwrap();
        // A helper that says "verified" in the instant it is canceled.
        let code = helper_exit_code(VerifyResult::Verified);
        let (mut child, handle) = helper(&format!("ping -n 2 127.0.0.1 >nul & exit {code}"));
        let canceled = Arc::new(Event::new().unwrap());
        assert_eq!(
            wait_for_helper(&handle, &canceled, &token, &|| true),
            VerifyResult::Canceled
        );
        child.wait().unwrap();
    }

    #[test]
    fn nothing_is_shown_for_a_canceled_request() {
        let stop = StopSource::new();
        stop.request_stop();
        assert_eq!(
            request_verification("never shown", &stop.token()),
            VerifyResult::Canceled
        );
        assert_eq!(verify_here("never shown", &stop.token()), VerifyResult::Canceled);
    }

    #[test]
    fn consent_results_map_to_refusals() {
        use UserConsentVerificationResult as R;
        assert_eq!(map_consent(R::Verified), VerifyResult::Verified);
        assert_eq!(map_consent(R::Canceled), VerifyResult::Canceled);
        assert_eq!(map_consent(R::NotConfiguredForUser), VerifyResult::NotAvailable);
        assert_eq!(map_consent(R::DeviceBusy), VerifyResult::Busy);
        for unknown in [R::RetriesExhausted, R(7), R(-1), R(i32::MAX)] {
            assert_eq!(map_consent(unknown), VerifyResult::Failed);
        }
    }

    #[test]
    fn wsa_client_is_matched_by_its_whole_name() {
        assert!(is_wsa_client_path(r"C:\Program Files\WSA\WsaClient\WSACLIENT.EXE"));
        assert!(!is_wsa_client_path(r"C:\x\NotWsaClient.exe"));
        assert!(!is_wsa_client_path("WsaClient.exe"));
    }

    #[test]
    fn availability_and_tokens_can_be_asked_without_a_dialog() {
        println!("Windows Hello: {:?}", check_availability());
        println!("through the helper: {}", verifies_through_helper());
        // SAFETY: the pseudo handle of this process.
        let own = token_of(unsafe { GetCurrentProcess() }, TOKEN_QUERY).unwrap();
        assert!(same_user(&own, &own));
        assert_eq!(token_is_elevated(&own), Some(is_elevated()));
    }

    #[test]
    #[ignore = "shows a Windows Hello dialog; run by hand, also from an elevated prompt"]
    fn asks_windows_hello() {
        println!("{:?}", request_verification("WSA-Rust test", &StopToken::never()));
    }

    #[test]
    #[ignore = "shows a Windows Hello dialog for two seconds; it must close by itself"]
    fn a_cancel_closes_the_dialog() {
        let stop = StopSource::new();
        let token = stop.token();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_secs(2));
                stop.request_stop();
            });
            assert_eq!(
                request_verification("This dialog closes by itself", &token),
                VerifyResult::Canceled
            );
        });
    }
}
