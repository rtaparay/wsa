// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The drive letter of Android's storage (`SameUser`, `ShellToken`, `OwnLogonSession`,
//! `AsShellUser`, `SessionUses`, `Map`, `Unmap`, `TellExplorer`, `AndroidDriveSupported` and the
//! mapping half of `Session` in `legacy/src/host/Share.cpp`).
#![allow(unsafe_code)]

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_BAD_NETPATH, ERROR_INVALID_PARAMETER, HANDLE, LPARAM};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    MAX_PREFERRED_LENGTH, NetApiBufferFree, NetUseAdd, NetUseDel, NetUseEnum, USE_DISKDEV, USE_INFO_0, USE_INFO_5,
    USE_LOTS_OF_FORCE, UseTransportType_None, UseTransportType_Wsk,
};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, EqualSid, GetTokenInformation, RevertToSelf, SecurityImpersonation, TOKEN_DUPLICATE,
    TOKEN_ELEVATION, TOKEN_IMPERSONATE, TOKEN_QUERY, TOKEN_STATISTICS, TOKEN_USER, TokenElevation, TokenImpersonation,
    TokenStatistics, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::StationsAndDesktops::{
    BSF_FORCEIFHUNG, BSF_NOHANG, BSF_NOTIMEOUTIFNOTHUNG, BSM_APPLICATIONS, BroadcastSystemMessageW,
};
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, SetThreadToken,
};
use windows_sys::Win32::UI::Shell::{
    SHCNE_DRIVEADD, SHCNE_DRIVEREMOVED, SHCNF_FLUSHNOWAIT, SHCNF_PATHW, SHChangeNotify,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_VOLUME, DBTF_NET, DEV_BROADCAST_VOLUME, GetShellWindow,
    GetWindowThreadProcessId, WM_DEVICECHANGE,
};
use wsa_hyperv::StopToken;
use wsa_win::handle::RegRoot;
use wsa_win::settings::Store;
use wsa_win::wide::{from_wide_z, to_wide_z};

use super::{
    ALTERNATIVE_PORT_BUILD, DRIVE_SETTING, DriveMapper, LABEL_KEY, LAST_DRIVE_SETTING, Mapped, REMOTE, free_letter,
    letter_bit,
};
use crate::crypto::wipe_wide;
use crate::hooks::{host_changed, log};
use crate::sys::Handle;

const NERR_SUCCESS: u32 = 0;
const ERROR_NO_MORE_DEVICES: u32 = 1248;
/// `USE_OPTION_TRANSPORT_PARAMS`: the multi-character constant `'ParT'`.
const USE_OPTION_TRANSPORT_PARAMS: u32 = u32::from_be_bytes(*b"ParT");
/// `TcpPortSetFlag` of `TRANSPORT_INFO_FLAG`.
const TCP_PORT_SET_FLAG: u32 = 1;
/// `GetCurrentProcessToken()`: the pseudo handle -4.
const CURRENT_PROCESS_TOKEN: HANDLE = -4isize as HANDLE;

/// `USE_OPTION_TRANSPORT_PARAMETERS` (LMUse.h).
#[repr(C)]
#[derive(Clone, Copy)]
struct UseOptionTransportParameters {
    tag: u32,
    length: u16,
    reserved: u16,
}

/// `TRANSPORT_INFO` as the Windows SDK 26100 declares it (windows-sys still has the older one
/// without the ports).
#[repr(C)]
#[derive(Clone, Copy)]
struct TransportInfo {
    kind: i32,
    skip_certificate_check: u8,
    tcp_port: u16,
    quic_port: u16,
    rdma_port: u16,
    flags: u32,
}

/// Windows maps SMB shares on a port other than 445 (Windows 11 24H2, build 26100, and later)
/// (`AndroidDriveSupported`; `RtlGetVersion`, which no compatibility shim changes).
#[must_use]
pub fn android_drive_supported() -> bool {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    let ntdll = to_wide_z("ntdll.dll");
    // SAFETY: ntdll is always loaded; RtlGetVersion has the signature declared here and fills the
    // structure whose size is set.
    unsafe {
        let module = GetModuleHandleW(ntdll.as_ptr());
        if !module.is_null()
            && let Some(f) = GetProcAddress(module, c"RtlGetVersion".as_ptr().cast())
        {
            let f: unsafe extern "system" fn(*mut OSVERSIONINFOW) -> i32 = std::mem::transmute(f);
            f(&mut info);
        }
    }
    info.dwBuildNumber >= ALTERNATIVE_PORT_BUILD
}

fn token_user(token: HANDLE, buffer: &mut [u64; 16]) -> bool {
    let mut size = 0u32;
    // SAFETY: `buffer` is 128 bytes, aligned for TOKEN_USER and room for it and the SID.
    unsafe { GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), 128, &mut size) != 0 }
}

/// `SameUser`: `token` is this process's user.
fn same_user(token: HANDLE) -> bool {
    let (mut mine, mut theirs) = ([0u64; 16], [0u64; 16]);
    if !token_user(CURRENT_PROCESS_TOKEN, &mut mine) || !token_user(token, &mut theirs) {
        return false;
    }
    // SAFETY: both buffers hold a TOKEN_USER whose SID points inside the buffer.
    unsafe {
        let a = &*mine.as_ptr().cast::<TOKEN_USER>();
        let b = &*theirs.as_ptr().cast::<TOKEN_USER>();
        EqualSid(a.User.Sid, b.User.Sid) != 0
    }
}

/// `ShellToken`: the user's shell (Explorer) token, to impersonate: drive letters belong to a
/// logon session, and this elevated host has another one than the desktop. `None` when the shell
/// is not this user's or is elevated too (UAC off): this process' own session is then the desktop's.
fn shell_token() -> Option<Handle> {
    // SAFETY: plain calls; every handle is owned by a `Handle` and every out-parameter is local.
    unsafe {
        let shell = GetShellWindow();
        let mut pid = 0u32;
        if shell.is_null() || GetWindowThreadProcessId(shell, &mut pid) == 0 || pid == 0 {
            return None;
        }
        let process = Handle::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))?;
        let mut raw: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process.raw(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut raw) == 0 {
            return None;
        }
        let token = Handle::new(raw)?;
        if !same_user(token.raw()) {
            return None;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut size = 0u32;
        if GetTokenInformation(
            token.raw(),
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        ) == 0
            || elevation.TokenIsElevated != 0
        {
            return None;
        }
        let mut impersonation: HANDLE = std::ptr::null_mut();
        if DuplicateTokenEx(
            token.raw(),
            TOKEN_IMPERSONATE | TOKEN_QUERY,
            std::ptr::null(),
            SecurityImpersonation,
            TokenImpersonation,
            &mut impersonation,
        ) == 0
        {
            return None;
        }
        Handle::new(impersonation)
    }
}

fn statistics(token: HANDLE) -> Option<TOKEN_STATISTICS> {
    let mut stats = TOKEN_STATISTICS::default();
    let mut size = 0u32;
    // SAFETY: `stats` is a writable TOKEN_STATISTICS of the size passed.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenStatistics,
            (&raw mut stats).cast(),
            size_of::<TOKEN_STATISTICS>() as u32,
            &mut size,
        )
    };
    (ok != 0).then_some(stats)
}

/// `OwnLogonSession`: `token` is in this process's logon session (a standard user's host).
fn own_logon_session(token: HANDLE) -> bool {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: the current process pseudo handle; `raw` receives a token owned by `Handle`.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return false;
    }
    let Some(own) = Handle::new(raw) else { return false };
    match (statistics(token), statistics(own.raw())) {
        (Some(a), Some(b)) => {
            a.AuthenticationId.LowPart == b.AuthenticationId.LowPart
                && a.AuthenticationId.HighPart == b.AuthenticationId.HighPart
        }
        _ => false,
    }
}

/// `AsShellUser`: runs this thread as the shell's user while it lives (nothing for `None`).
struct AsShellUser(bool);

impl AsShellUser {
    fn new(token: Option<&Handle>) -> Self {
        // SAFETY: an impersonation token for this thread (null thread pointer: the calling thread).
        Self(token.is_some_and(|t| unsafe { SetThreadToken(std::ptr::null(), t.raw()) } != 0))
    }
}

impl Drop for AsShellUser {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: ends the impersonation started in `new` on this thread.
            unsafe { RevertToSelf() };
        }
    }
}

/// `SessionUses`: the letters mapped in the current logon session, and the mappings of the share.
fn session_uses() -> (u32, Vec<String>) {
    let (mut letters, mut ours) = (0u32, Vec::new());
    let mut list: *mut u8 = std::ptr::null_mut();
    let (mut read, mut total) = (0u32, 0u32);
    // SAFETY: level 0; `list` receives a buffer freed with NetApiBufferFree.
    let status = unsafe {
        NetUseEnum(
            std::ptr::null(),
            0,
            &mut list,
            MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            std::ptr::null_mut(),
        )
    };
    if status == NERR_SUCCESS && !list.is_null() {
        // SAFETY: NetUseEnum returned `read` USE_INFO_0 records with NUL-terminated strings.
        let uses = unsafe { std::slice::from_raw_parts(list.cast::<USE_INFO_0>(), read as usize) };
        for u in uses {
            let local = wide_text(u.ui0_local);
            let remote = wide_text(u.ui0_remote);
            let mut chars = local.chars();
            let (Some(c), Some(':')) = (chars.next(), chars.next()) else {
                continue;
            };
            letters |= letter_bit(c);
            if remote.to_lowercase() == REMOTE.to_lowercase() {
                ours.push(local);
            }
        }
    }
    if !list.is_null() {
        // SAFETY: the buffer NetUseEnum allocated.
        unsafe { NetApiBufferFree(list.cast()) };
    }
    (letters, ours)
}

fn wide_text(p: *mut u16) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string NetUseEnum returned; its length is found first.
    unsafe {
        let mut len = 0;
        while *p.add(len) != 0 {
            len += 1;
        }
        from_wide_z(std::slice::from_raw_parts(p, len))
    }
}

/// `Map`: `net use <letter> \\127.0.0.1\Android /TCPPORT:<port> /user:wsa-next <password>`, not
/// persistent.
fn map(letter: &str, password: &str, port: u16, transport: i32) -> u32 {
    let header = UseOptionTransportParameters {
        tag: USE_OPTION_TRANSPORT_PARAMS,
        length: (size_of::<UseOptionTransportParameters>() + size_of::<TransportInfo>()) as u16,
        reserved: 0,
    };
    let transport = TransportInfo {
        kind: transport,
        skip_certificate_check: 0,
        tcp_port: port,
        quic_port: 0,
        rdma_port: 0,
        flags: TCP_PORT_SET_FLAG,
    };
    #[repr(C)]
    struct Options(UseOptionTransportParameters, TransportInfo);
    let mut options = Options(header, transport);
    let mut local = to_wide_z(letter);
    let mut remote = to_wide_z(REMOTE);
    let mut user = to_wide_z(wsa_proto::smb::ACCOUNT);
    let mut secret = to_wide_z(password);
    let mut info = USE_INFO_5::default();
    let use2 = &mut info.ui4_ui3.ui3_ui2;
    use2.ui2_local = local.as_mut_ptr();
    use2.ui2_remote = remote.as_mut_ptr();
    use2.ui2_password = secret.as_mut_ptr();
    use2.ui2_asg_type = USE_DISKDEV;
    use2.ui2_username = user.as_mut_ptr();
    info.ui5_use_options_length = size_of::<Options>() as u32;
    info.ui5_use_options = (&raw mut options).cast();
    let mut parameter = 0u32;
    // SAFETY: level 5 with every pointer into locals that live through the call.
    let status = unsafe { NetUseAdd(std::ptr::null(), 5, (&raw const info).cast(), &mut parameter) };
    wipe_wide(&mut secret);
    status
}

/// `Unmap`.
fn unmap(letter: &str) {
    let local = to_wide_z(letter);
    // SAFETY: a NUL-terminated local name.
    unsafe { NetUseDel(std::ptr::null(), local.as_ptr(), USE_LOTS_OF_FORCE) };
}

/// The current session's used letters after removing our old mappings.
fn clear_here() -> u32 {
    let (mut letters, ours) = session_uses();
    for old in &ours {
        unmap(old);
        letters &= !old.chars().next().map_or(0, letter_bit);
    }
    // SAFETY: no arguments.
    letters | unsafe { GetLogicalDrives() }
}

fn map_here(letter: &str, password: &str, port: u16) -> u32 {
    let status = map(letter, password, port, UseTransportType_Wsk);
    if status == ERROR_INVALID_PARAMETER {
        map(letter, password, port, UseTransportType_None)
    } else {
        status
    }
}

/// `TellExplorer`: the drive came or went. NetUseAdd, unlike `net use` (MPR), tells nobody:
/// Explorer learns of a network drive from the WM_DEVICECHANGE broadcast MPR sends, and the shell's
/// change notification.
fn tell_explorer(added: bool, letter: &str) {
    let mut volume = DEV_BROADCAST_VOLUME {
        dbcv_size: size_of::<DEV_BROADCAST_VOLUME>() as u32,
        dbcv_devicetype: DBT_DEVTYP_VOLUME,
        dbcv_reserved: 0,
        dbcv_unitmask: letter.chars().next().map_or(0, letter_bit),
        dbcv_flags: DBTF_NET,
    };
    let mut recipients = BSM_APPLICATIONS;
    let root = to_wide_z(&format!("{letter}\\"));
    // SAFETY: the system copies `volume` to every window; `recipients` and `root` live through the
    // calls.
    unsafe {
        BroadcastSystemMessageW(
            BSF_FORCEIFHUNG | BSF_NOHANG | BSF_NOTIMEOUTIFNOTHUNG,
            &mut recipients,
            WM_DEVICECHANGE,
            if added {
                DBT_DEVICEARRIVAL
            } else {
                DBT_DEVICEREMOVECOMPLETE
            } as usize,
            (&raw mut volume) as LPARAM,
        );
        SHChangeNotify(
            if added { SHCNE_DRIVEADD } else { SHCNE_DRIVEREMOVED } as i32,
            SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
            root.as_ptr().cast(),
            std::ptr::null(),
        );
    }
}

/// The real [`DriveMapper`]: `NetUseAdd` in the desktop's logon session (as the shell's user) and
/// in this host's own one, the letter in the app's settings, Explorer told.
#[derive(Debug)]
pub struct NetUseMapper {
    store: Store,
    shell: Mutex<Option<Handle>>,
}

impl NetUseMapper {
    /// With the app's settings (`Store::user()`).
    #[must_use]
    pub fn new(store: Store) -> Self {
        Self {
            store,
            shell: Mutex::new(None),
        }
    }
}

impl DriveMapper for NetUseMapper {
    fn map(&self, password: &str, port: u16, stop: &StopToken) -> Option<Mapped> {
        // Two logon sessions keep drive letters of their own: the desktop's (Explorer and what it
        // starts) and this host's (programs run as administrator). The drive gets one letter free
        // in both and is mapped in both; a mapping a host that did not end cleanly left goes
        // first. With UAC off, or for a standard user, the two are one.
        let mut shell = self.shell.lock().unwrap_or_else(PoisonError::into_inner);
        *shell = shell_token();
        let mut used = clear_here();
        {
            let _as_user = AsShellUser::new(shell.as_ref());
            used |= clear_here();
        }
        let letter = free_letter(used, &self.store.read(LAST_DRIVE_SETTING, ""));
        let mut status = ERROR_NO_MORE_DEVICES;
        if let Some(letter) = &letter {
            let _as_user = AsShellUser::new(shell.as_ref());
            for _ in 0..3 {
                status = map_here(letter, password, port);
                if status == NERR_SUCCESS || status != ERROR_BAD_NETPATH || stop.is_stopped() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        let letter_text = letter.clone().unwrap_or_default();
        if status != NERR_SUCCESS {
            // Legacy bug L11 (fixed in both): with no free letter the C++ logged
            // "mapping  failed" with an empty letter.
            if letter_text.is_empty() {
                log!("android drive: no free drive letter (error {status})");
            } else {
                log!("android drive: mapping {letter_text} failed (error {status})");
            }
            return None;
        }
        let mut elevated = false;
        if let Some(token) = shell.as_ref()
            && !own_logon_session(token.raw())
        {
            let own = map_here(&letter_text, password, port);
            elevated = own == NERR_SUCCESS;
            if !elevated {
                log!("android drive: {letter_text} for programs run as administrator failed (error {own})");
            }
        }
        let _ = self.store.write(DRIVE_SETTING, &letter_text);
        let _ = self.store.write(LAST_DRIVE_SETTING, &letter_text);
        let _ = Store::new(RegRoot::CurrentUser, LABEL_KEY).write("_LabelFromReg", "Android");
        tell_explorer(true, &letter_text);
        host_changed();
        log!("android drive: {letter_text} = {REMOTE} (port {port})");
        Some(Mapped {
            letter: letter_text,
            elevated,
        })
    }

    fn unmap(&self, mapped: &Mapped) {
        let shell = self.shell.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let _as_user = AsShellUser::new(shell.as_ref());
            unmap(&mapped.letter);
        }
        if mapped.elevated {
            unmap(&mapped.letter);
        }
        let _ = self.store.write(DRIVE_SETTING, "");
        tell_explorer(false, &mapped.letter);
        host_changed();
        log!("android drive: {} removed", mapped.letter);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_layouts() {
        assert_eq!(size_of::<UseOptionTransportParameters>(), 8);
        assert_eq!(size_of::<TransportInfo>(), 16);
        assert_eq!(std::mem::offset_of!(TransportInfo, tcp_port), 6);
        assert_eq!(std::mem::offset_of!(TransportInfo, flags), 12);
        assert_eq!(USE_OPTION_TRANSPORT_PARAMS, 0x5061_7254);
    }

    #[test]
    fn reads_the_build_and_the_session_without_changing_anything() {
        let _ = android_drive_supported();
        let (letters, _) = session_uses();
        let _ = letters | clear_here_dry();
        assert!(same_user(CURRENT_PROCESS_TOKEN));
    }

    /// `clear_here` without removing anything: the logical drives only.
    fn clear_here_dry() -> u32 {
        // SAFETY: no arguments.
        unsafe { GetLogicalDrives() }
    }
}
