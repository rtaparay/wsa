// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the Setup MSI asks the executable to do: port of `legacy/src/app/SetupActions.{h,cpp}`.
//!
//! Windows Installer runs these as LocalSystem (deferred custom actions without impersonation),
//! because its impersonated actions get the user's limited token when Setup was started without
//! elevation, and the background host and the removal of WSA need administrator rights - a second
//! UAC prompt would be the alternative.
//!
//! ```text
//! <exe> msi stop-hosts              stop the background host in every Windows session
//!                                   (each one holds the executable open)
//! <exe> msi uninstall <SID> [--all] run "<exe> uninstall --yes --from-setup [--all]" as the
//!                                   user with that SID, in that user's session, with the user's
//!                                   full (elevated) token, and wait
//! ```
//!
//! No console: the exit code is the result (0-5 as the command line's; Win32 error codes for the
//! failures of `msi uninstall` itself, so that Setup's log tells them apart).
#![allow(unsafe_code)]

use std::os::windows::io::{AsRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{
    ERROR_NO_TOKEN, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, LUID, LocalFree, WAIT_ABANDONED,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, EqualSid, GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, PSID,
    SE_ASSIGNPRIMARYTOKEN_NAME, SE_INCREASE_QUOTA_NAME, SE_PRIVILEGE_ENABLED, SE_TCB_NAME, SECURITY_ATTRIBUTES,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_ELEVATION_TYPE, TOKEN_LINKED_TOKEN, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
    TokenElevationType, TokenElevationTypeLimited, TokenLinkedToken, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::RemoteDesktop::{
    WTS_CONNECTSTATE_CLASS, WTS_CURRENT_SERVER_HANDLE, WTS_SESSION_INFOW, WTSActive, WTSConnectState,
    WTSEnumerateSessionsW, WTSFreeMemory, WTSQuerySessionInformationW, WTSQueryUserToken,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemDirectoryW, GetTickCount64};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, EVENT_MODIFY_STATE, GetCurrentProcess,
    GetExitCodeProcess, INFINITE, OpenEventW, OpenMutexW, OpenProcessToken, PROCESS_INFORMATION, ReleaseMutex,
    STARTF_USESTDHANDLES, STARTUPINFOW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject,
};
use wsa_win::wide::to_wide_z;

/// As the command line's.
const OK: i32 = 0;
const FAILED: i32 = 1;
const USAGE: i32 = 2;
const UNAVAILABLE: i32 = 3;

/// What `msi ...` asks for: `argv` is the whole command line, `argv[1]` is `msi`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `msi stop-hosts`.
    StopHosts,
    /// `msi uninstall <SID> [--all]`.
    Uninstall {
        /// The SID as text (`S-1-5-21-...`).
        sid: String,
        /// `--all`.
        everything: bool,
    },
}

/// `Run`'s reading of the arguments (names case-insensitive, as `_wcsicmp`); `None`: usage.
#[must_use]
pub fn action(argv: &[String]) -> Option<Action> {
    let argc = argv.len();
    if argc == 3 && argv[2].eq_ignore_ascii_case("stop-hosts") {
        return Some(Action::StopHosts);
    }
    if (4..=5).contains(&argc) && argv[2].eq_ignore_ascii_case("uninstall") {
        let everything = argc == 5 && argv[4].eq_ignore_ascii_case("--all");
        if argc == 5 && !everything {
            return None;
        }
        return Some(Action::Uninstall {
            sid: argv[3].clone(),
            everything,
        });
    }
    None
}

/// `SetupActions::Run`: not elevated → 3; then the action, or 2 for anything else.
#[must_use]
pub fn run(argv: &[String]) -> i32 {
    if !wsa_win::system::is_elevated() {
        return UNAVAILABLE;
    }
    match action(argv) {
        Some(Action::StopHosts) => stop_hosts(),
        Some(Action::Uninstall { sid, everything }) => uninstall_as_user(&sid, everything),
        None => USAGE,
    }
}

/// The sessions Windows has now (`WTSEnumerateSessions`), as ids.
fn sessions() -> Vec<u32> {
    let mut list: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
    let mut count = 0u32;
    // SAFETY: `list` and `count` are valid output locations; freed with WTSFreeMemory below.
    if unsafe { WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &raw mut list, &raw mut count) } == 0 {
        return Vec::new();
    }
    // SAFETY: on success `list` points to `count` entries.
    let ids = unsafe { std::slice::from_raw_parts(list, count as usize) }
        .iter()
        .map(|s| s.SessionId)
        .collect();
    // SAFETY: the block WTSEnumerateSessionsW allocated, not used after.
    unsafe { WTSFreeMemory(list.cast()) };
    ids
}

fn adopt(raw: HANDLE) -> Option<OwnedHandle> {
    // SAFETY: `raw` comes straight from an API that returns null (or INVALID_HANDLE_VALUE) or a
    // new handle the caller owns.
    unsafe { wsa_win::handle::owned_handle(raw) }
}

/// The host keeps `Local\WSA-Rust.Host` (a mutex it owns while it runs) and
/// `Local\WSA-Rust.Host.Stop` in its session (`wsa_host::names`); from session 0 they are
/// `Global\Session\<id>\...`. Each host is told to stop, then waited for: its mutex is abandoned
/// when it has ended. The hosts stop together, 10 s at most.
///
/// The official WSA-Next's host has names of its own and is never touched.
fn stop_hosts() -> i32 {
    let mut hosts: Vec<(OwnedHandle, OwnedHandle)> = Vec::new();
    for id in sessions() {
        let prefix = format!(r"Global\Session\{id}\{}.Host", crate::APP_TITLE);
        let name = to_wide_z(&prefix);
        // SAFETY: NUL-terminated name; the result is adopted.
        let Some(mutex) = adopt(unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, name.as_ptr()) }) else {
            continue;
        };
        let stop_name = to_wide_z(&format!("{prefix}.Stop"));
        // SAFETY: as above.
        let Some(stop) = adopt(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, stop_name.as_ptr()) }) else {
            continue;
        };
        // SAFETY: an event handle we own with EVENT_MODIFY_STATE.
        if unsafe { SetEvent(stop.as_raw_handle()) } == 0 {
            continue;
        }
        hosts.push((mutex, stop));
    }
    // SAFETY: no arguments.
    let deadline = unsafe { GetTickCount64() } + 10_000;
    let mut result = OK;
    for (mutex, stop) in &hosts {
        loop {
            // SAFETY: no arguments.
            let now = unsafe { GetTickCount64() };
            let left = deadline.saturating_sub(now);
            // SAFETY: a mutex handle we own with SYNCHRONIZE.
            let r = unsafe { WaitForSingleObject(mutex.as_raw_handle(), left.min(250) as u32) };
            if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
                // SAFETY: the wait made this thread the mutex's owner.
                unsafe { ReleaseMutex(mutex.as_raw_handle()) };
                break;
            }
            if left == 0 {
                result = FAILED; // still running: Windows Installer replaces the file at the next restart
                break;
            }
            // Told again: a host that was only starting resets the event once it has made it.
            // SAFETY: an event handle we own with EVENT_MODIFY_STATE.
            unsafe { SetEvent(stop.as_raw_handle()) };
        }
    }
    result
}

fn enable_privilege(name: *const u16) -> bool {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process; `raw` receives the token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &raw mut raw) } == 0 {
        return false;
    }
    let Some(token) = adopt(raw) else { return false };
    let mut privileges = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES {
            Luid: LUID {
                LowPart: 0,
                HighPart: 0,
            },
            Attributes: SE_PRIVILEGE_ENABLED,
        }],
    };
    // SAFETY: `name` is one of the static SE_* names; the LUID goes into `privileges`.
    if unsafe { LookupPrivilegeValueW(std::ptr::null(), name, &raw mut privileges.Privileges[0].Luid) } == 0 {
        return false;
    }
    // SAFETY: a token handle we own; one privilege in a correctly sized structure.
    let ok = unsafe {
        AdjustTokenPrivileges(
            token.as_raw_handle(),
            0,
            &raw const privileges,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    // SAFETY: no arguments.
    ok != 0 && unsafe { GetLastError() } == ERROR_SUCCESS
}

fn token_is_user(token: HANDLE, user: PSID) -> bool {
    // TOKEN_USER and the SID after it (SECURITY_MAX_SID_SIZE = 68), 8-aligned.
    let mut buffer = [0u64; (size_of::<TOKEN_USER>() + 68).div_ceil(8)];
    let mut size = 0u32;
    // SAFETY: `buffer` has the size given and TOKEN_USER's alignment.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &raw mut size,
        )
    };
    // SAFETY: on success the buffer starts with a TOKEN_USER whose SID points inside it; `user`
    // is a valid SID.
    ok != 0 && unsafe { EqualSid((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid, user) } != 0
}

fn session_active(id: u32) -> bool {
    let mut state: *mut WTS_CONNECTSTATE_CLASS = std::ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: output locations are valid; the buffer is freed with WTSFreeMemory below.
    if unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            id,
            WTSConnectState,
            (&raw mut state).cast(),
            &raw mut bytes,
        )
    } == 0
    {
        return false;
    }
    // SAFETY: on success `state` points to a WTS_CONNECTSTATE_CLASS.
    let active = !state.is_null() && unsafe { *state } == WTSActive;
    // SAFETY: the block WTSQuerySessionInformationW allocated, not used after.
    unsafe { WTSFreeMemory(state.cast()) };
    active
}

/// The token of the user with `sid` in one of the user's sessions (an active one first), the
/// full one when UAC filtered it: the removal changes `%ProgramFiles%`, HKLM and Windows features.
fn user_token(sid: PSID) -> Option<OwnedHandle> {
    let mut found = None;
    'search: for active_only in [true, false] {
        for id in sessions() {
            if active_only && !session_active(id) {
                continue;
            }
            let mut raw: HANDLE = std::ptr::null_mut();
            // SAFETY: `raw` receives a primary token we own.
            if unsafe { WTSQueryUserToken(id, &raw mut raw) } == 0 {
                continue;
            }
            let Some(token) = adopt(raw) else { continue };
            if !token_is_user(token.as_raw_handle(), sid) {
                continue;
            }
            found = Some(token);
            break 'search;
        }
    }
    let found = found?;
    let mut kind: TOKEN_ELEVATION_TYPE = 0;
    let mut size = 0u32;
    // SAFETY: `kind` has the size given.
    let ok = unsafe {
        GetTokenInformation(
            found.as_raw_handle(),
            TokenElevationType,
            (&raw mut kind).cast(),
            size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &raw mut size,
        )
    };
    if ok != 0 && kind == TokenElevationTypeLimited {
        let mut linked = TOKEN_LINKED_TOKEN {
            LinkedToken: std::ptr::null_mut(),
        };
        // SAFETY: `linked` has the size given; the linked token is a new handle we own.
        if unsafe {
            GetTokenInformation(
                found.as_raw_handle(),
                TokenLinkedToken,
                (&raw mut linked).cast(),
                size_of::<TOKEN_LINKED_TOKEN>() as u32,
                &raw mut size,
            )
        } != 0
        {
            return adopt(linked.LinkedToken);
        }
    }
    Some(found)
}

fn uninstall_as_user(sid_text: &str, everything: bool) -> i32 {
    let sid_wide = to_wide_z(sid_text);
    let mut sid: PSID = std::ptr::null_mut();
    // SAFETY: NUL-terminated text; the SID is LocalFree'd below.
    if unsafe { ConvertStringSidToSidW(sid_wide.as_ptr(), &raw mut sid) } == 0 {
        return USAGE;
    }
    enable_privilege(SE_TCB_NAME); // WTSQueryUserToken
    enable_privilege(SE_ASSIGNPRIMARYTOKEN_NAME);
    enable_privilege(SE_INCREASE_QUOTA_NAME);
    // Failures from here on exit with a Win32 error code, so that Setup's log tells them from the
    // exit codes (0-5) of the removal itself.
    let token = user_token(sid);
    // SAFETY: the SID ConvertStringSidToSidW allocated, not used after.
    unsafe { LocalFree(sid.cast()) };
    let Some(token) = token else {
        return ERROR_NO_TOKEN as i32; // not signed in (or not running as LocalSystem)
    };

    let mut environment: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: a primary token we own; the block is destroyed below.
    if unsafe { CreateEnvironmentBlock(&raw mut environment, token.as_raw_handle(), 0) } == 0 {
        environment = std::ptr::null_mut();
    }
    // Output nowhere: no console window appears in the user's session.
    let inherit = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let nul_name = to_wide_z("NUL");
    // SAFETY: NUL-terminated name, valid security attributes; the handle is adopted.
    let nul = adopt(unsafe {
        CreateFileW(
            nul_name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &raw const inherit,
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    });
    let nul_raw = nul.as_ref().map_or(std::ptr::null_mut(), AsRawHandle::as_raw_handle);
    let mut desktop = to_wide_z(r"winsta0\default");
    // SAFETY: STARTUPINFOW is plain data; all zeros is valid before the fields are set.
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = size_of::<STARTUPINFOW>() as u32;
    si.lpDesktop = desktop.as_mut_ptr();
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdInput = nul_raw;
    si.hStdOutput = nul_raw;
    si.hStdError = nul_raw;
    let exe = wsa_win::system::module_path();
    let exe_text = exe.to_string_lossy();
    let mut command = to_wide_z(&format!(
        "\"{exe_text}\" uninstall --yes --from-setup{}",
        if everything { " --all" } else { "" }
    ));
    let exe_wide = wsa_win::wide::path_to_wide_z(&exe);
    let mut system = [0u16; 260];
    // SAFETY: the buffer holds 260 units.
    unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) };
    // SAFETY: plain data; all zeros is valid.
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every string is NUL-terminated and outlives the call; `command` is writable as the
    // API requires; the environment block (or null) matches CREATE_UNICODE_ENVIRONMENT.
    let started = unsafe {
        CreateProcessAsUserW(
            token.as_raw_handle(),
            exe_wide.as_ptr(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            environment,
            system.as_ptr(),
            &raw const si,
            &raw mut pi,
        )
    };
    // SAFETY: no arguments.
    let error = unsafe { GetLastError() };
    if !environment.is_null() {
        // SAFETY: the block CreateEnvironmentBlock made, not used after.
        unsafe { DestroyEnvironmentBlock(environment) };
    }
    if started == 0 {
        return error as i32;
    }
    drop(adopt(pi.hThread));
    let Some(process) = adopt(pi.hProcess) else {
        return FAILED;
    };
    // SAFETY: a process handle we own.
    unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
    let mut code = FAILED as u32;
    // SAFETY: a process handle we own; `code` is a valid output location.
    unsafe { GetExitCodeProcess(process.as_raw_handle(), &raw mut code) };
    code as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn actions() {
        assert_eq!(action(&argv(&["x", "msi", "stop-hosts"])), Some(Action::StopHosts));
        assert_eq!(action(&argv(&["x", "MSI", "Stop-Hosts"])), Some(Action::StopHosts));
        assert_eq!(action(&argv(&["x", "msi", "stop-hosts", "extra"])), None);
        assert_eq!(
            action(&argv(&["x", "msi", "uninstall", "S-1-5-21-1"])),
            Some(Action::Uninstall {
                sid: "S-1-5-21-1".into(),
                everything: false
            })
        );
        assert_eq!(
            action(&argv(&["x", "msi", "UNINSTALL", "S-1-5-21-1", "--ALL"])),
            Some(Action::Uninstall {
                sid: "S-1-5-21-1".into(),
                everything: true
            })
        );
        assert_eq!(action(&argv(&["x", "msi", "uninstall", "S-1", "--yes"])), None);
        assert_eq!(action(&argv(&["x", "msi", "uninstall"])), None);
        assert_eq!(action(&argv(&["x", "msi", "uninstall", "a", "b", "c"])), None);
        assert_eq!(action(&argv(&["x", "msi", "other"])), None);
    }

    /// Needs administrator rights and stops real background hosts: run by hand only.
    #[test]
    #[ignore = "needs administrator rights; stops the background hosts of every session"]
    fn stop_hosts_as_admin() {
        assert_eq!(run(&argv(&["x", "msi", "stop-hosts"])), OK);
    }

    #[test]
    fn unelevated_or_bad_sid() {
        let code = run(&argv(&["x", "msi", "uninstall", "not-a-sid"]));
        // Without elevation 3; elevated, the SID does not parse: 2. Never runs anything.
        assert!(code == UNAVAILABLE || code == USAGE, "{code}");
    }
}
