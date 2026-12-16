// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The small Win32 calls the C++ made inline across `core/` and `install/` (known folders, the
//! system folder, free space, `MoveFileExW`, `SHChangeNotify`, ordinal comparison, the processor,
//! the real Windows version, local time, rename through a handle, the user's SID).
#![allow(unsafe_code)]

use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{HLOCAL, LocalFree, SYSTEMTIME};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_NORMAL, FILE_RENAME_INFO, FileRenameInfo, GetDiskFreeSpaceExW, MOVE_FILE_FLAGS, MoveFileExW,
    SetFileAttributesW, SetFileInformationByHandle,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::SystemInformation::{
    GetLocalTime, GetSystemDirectoryW, GetTickCount64, IMAGE_FILE_MACHINE_UNKNOWN, OSVERSIONINFOW,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, IsWow64Process2};
use windows_sys::Win32::UI::Shell::{SHCNF_IDLIST, SHCNF_PATHW, SHChangeNotify, SHGetKnownFolderPath};
use windows_sys::core::{GUID, PWSTR};
use wsa_win::wide::{from_wide, from_wide_z, path_to_wide_z, to_wide, to_wide_z};

pub(crate) use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_DELAY_UNTIL_REBOOT, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
pub(crate) use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_ProgramFiles, FOLDERID_Programs,
    FOLDERID_SendTo, FOLDERID_Startup, FOLDERID_UserPinned, KF_FLAG_DONT_VERIFY, SHCNE_ASSOCCHANGED, SHCNE_CREATE,
    SHCNE_DELETE, SHCNE_RMDIR,
};

/// `SHGetKnownFolderPath`; `None` when Windows does not know the folder.
pub(crate) fn known_folder(id: &GUID, flags: i32) -> Option<PathBuf> {
    let mut raw: PWSTR = std::ptr::null_mut();
    // SAFETY: `id` is a valid GUID; `raw` receives a CoTaskMemAlloc'ed string (freed below, also
    // on failure, when it may be null).
    let hr = unsafe { SHGetKnownFolderPath(id, flags as u32, std::ptr::null_mut(), &raw mut raw) };
    let path = if hr >= 0 && !raw.is_null() {
        // SAFETY: on success `raw` is a NUL-terminated UTF-16 string.
        let length = unsafe { (0..).take_while(|&i| *raw.add(i) != 0).count() };
        // SAFETY: `length` units were just read from `raw`.
        let units = unsafe { std::slice::from_raw_parts(raw, length) };
        Some(PathBuf::from(from_wide(units)))
    } else {
        None
    };
    // SAFETY: frees what SHGetKnownFolderPath allocated (null is allowed).
    unsafe { CoTaskMemFree(raw.cast()) };
    path
}

/// `%SystemRoot%\System32` (`GetSystemDirectoryW`).
pub(crate) fn system_directory() -> PathBuf {
    let mut buffer = [0u16; 260];
    // SAFETY: the buffer holds 260 units, its length is passed.
    let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if n == 0 || n >= buffer.len() {
        return PathBuf::from(r"C:\Windows\System32");
    }
    PathBuf::from(from_wide(&buffer[..n]))
}

/// Free bytes for this user on the volume of `path` (`GetDiskFreeSpaceExW`).
pub(crate) fn free_bytes(path: &Path) -> Option<u64> {
    let wide = path_to_wide_z(path);
    let mut free = 0u64;
    // SAFETY: a NUL-terminated path and one out-parameter; the others may be null.
    let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &raw mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

/// `MoveFileExW`; `to` None deletes (with `MOVEFILE_DELAY_UNTIL_REBOOT`). The Win32 error on failure.
pub(crate) fn move_file(from: &Path, to: Option<&Path>, flags: MOVE_FILE_FLAGS) -> Result<(), u32> {
    let from = path_to_wide_z(from);
    let to = to.map(path_to_wide_z);
    let to_ptr = to.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
    // SAFETY: NUL-terminated paths (or null for the new name).
    if unsafe { MoveFileExW(from.as_ptr(), to_ptr, flags) } != 0 {
        Ok(())
    } else {
        Err(wsa_win::error::last_error())
    }
}

/// `SHChangeNotify(event, SHCNF_PATHW, path)`, or with `SHCNF_IDLIST` and no items when `path` is None.
pub(crate) fn notify_shell(event: u32, path: Option<&Path>) {
    let event = event as i32;
    match path {
        Some(path) => {
            let wide = path_to_wide_z(path);
            // SAFETY: a NUL-terminated path, the second item unused.
            unsafe { SHChangeNotify(event, SHCNF_PATHW, wide.as_ptr().cast(), std::ptr::null()) };
        }
        // SAFETY: no items.
        None => unsafe { SHChangeNotify(event, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) },
    }
}

/// `GetTickCount64`.
pub(crate) fn tick_count() -> u64 {
    // SAFETY: no arguments.
    unsafe { GetTickCount64() }
}

/// Windows' comparison of file names: ordinal, ignoring case (`CompareStringOrdinal(..., TRUE)`).
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (to_wide(a), to_wide(b));
    let (Ok(la), Ok(lb)) = (i32::try_from(a.len()), i32::try_from(b.len())) else {
        return false;
    };
    // SAFETY: both buffers hold the lengths passed.
    unsafe { CompareStringOrdinal(a.as_ptr(), la, b.as_ptr(), lb, 1) == CSTR_EQUAL }
}

/// The machine Windows runs on natively (`IsWow64Process2`), e.g. `IMAGE_FILE_MACHINE_ARM64`.
pub(crate) fn native_machine() -> Option<u16> {
    let (mut process, mut native) = (IMAGE_FILE_MACHINE_UNKNOWN, IMAGE_FILE_MACHINE_UNKNOWN);
    // SAFETY: the pseudo handle of this process and two out-parameters.
    let ok = unsafe { IsWow64Process2(GetCurrentProcess(), &raw mut process, &raw mut native) };
    (ok != 0).then_some(native)
}

/// The real build number (`RtlGetVersion`, not subject to the manifest's version lie).
pub(crate) fn real_build() -> u32 {
    let mut info = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is an OSVERSIONINFOW with its size set.
    unsafe { windows_sys::Wdk::System::SystemServices::RtlGetVersion(&raw mut info) };
    info.dwBuildNumber
}

/// Local time: year, month, day, hour, minute (`GetLocalTime`).
pub(crate) fn local_time() -> (u16, u16, u16, u16, u16) {
    let mut t = SYSTEMTIME::default();
    // SAFETY: one out-parameter.
    unsafe { GetLocalTime(&raw mut t) };
    (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
}

/// `SetFileAttributesW(path, FILE_ATTRIBUTE_NORMAL)`; errors ignored, as in the C++.
pub(crate) fn set_normal_attributes(path: &Path) {
    let wide = path_to_wide_z(path);
    // SAFETY: a NUL-terminated path.
    unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_NORMAL) };
}

/// Renames the open `file` to `target`, replacing it (`SetFileInformationByHandle(FileRenameInfo)`;
/// the handle needs `DELETE` access). The Win32 error on failure.
pub(crate) fn rename_by_handle(file: &File, target: &Path) -> Result<(), u32> {
    let name = to_wide(&target.to_string_lossy());
    let header = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let bytes = header + name.len() * 2 + 2;
    // u64 storage keeps the structure (with its HANDLE member) aligned.
    let mut buffer = vec![0u64; bytes.div_ceil(8)];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    let length = u32::try_from(name.len() * 2).map_err(|_| 206u32)?;
    // SAFETY: `buffer` is zeroed, aligned and large enough for the header and the name plus a NUL;
    // the name is copied into the flexible array that starts at `FileName`.
    unsafe {
        (*info).Anonymous.ReplaceIfExists = 1;
        (*info).RootDirectory = std::ptr::null_mut();
        (*info).FileNameLength = length;
        std::ptr::copy_nonoverlapping(name.as_ptr(), (&raw mut (*info).FileName).cast::<u16>(), name.len());
    }
    let size = u32::try_from(buffer.len() * 8).map_err(|_| 206u32)?;
    // SAFETY: an open handle of `file`, the buffer and its size.
    let ok = unsafe { SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfo, buffer.as_ptr().cast(), size) };
    if ok != 0 {
        Ok(())
    } else {
        Err(wsa_win::error::last_error())
    }
}

/// The volume serial number and 128-bit file ID of an open file (`FileIdInfo`).
pub(crate) fn file_id(file: &File) -> Option<(u64, [u8; 16])> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx};
    let mut info = FILE_ID_INFO::default();
    // SAFETY: an open handle and a FILE_ID_INFO of the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    (ok != 0).then_some((info.VolumeSerialNumber, info.FileId.Identifier))
}

/// The current user's SID as text ("S-1-5-21-..."); empty when unknown.
pub(crate) fn current_user_sid() -> String {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process; `token` receives a handle closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return String::new();
    }
    let _close = wsa_win::handle::ScopeExit::new(|| {
        // SAFETY: the token opened above.
        unsafe { CloseHandle(token) };
    });
    let mut size = 0u32;
    // SAFETY: a size query (no buffer).
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &raw mut size) };
    if size == 0 {
        return String::new();
    }
    let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
    // SAFETY: an aligned buffer of at least `size` bytes.
    if unsafe { GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), size, &raw mut size) } == 0 {
        return String::new();
    }
    // SAFETY: the buffer now holds a TOKEN_USER.
    let sid = unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text: PWSTR = std::ptr::null_mut();
    // SAFETY: a valid SID inside `buffer`; `text` receives a LocalAlloc'ed string.
    if unsafe { ConvertSidToStringSidW(sid, &raw mut text) } == 0 {
        return String::new();
    }
    // SAFETY: a NUL-terminated string from ConvertSidToStringSidW.
    let result = unsafe { wide_z_ptr(text) };
    // SAFETY: frees the string allocated above.
    unsafe { LocalFree(text as HLOCAL) };
    result
}

/// The account name of a SID ("Marek"); the SID itself when it has none.
pub(crate) fn account_name(sid_text: &str) -> String {
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{LookupAccountSidW, PSID, SID_NAME_USE};
    let wide = to_wide_z(sid_text);
    let mut sid: PSID = std::ptr::null_mut();
    // SAFETY: a NUL-terminated string; `sid` receives a LocalAlloc'ed SID freed below.
    if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &raw mut sid) } == 0 {
        return sid_text.to_owned();
    }
    let mut name = [0u16; 256];
    let mut domain = [0u16; 256];
    let (mut name_size, mut domain_size) = (256u32, 256u32);
    let mut use_ = SID_NAME_USE::default();
    // SAFETY: the buffers hold the sizes passed; `sid` is valid.
    let found = unsafe {
        LookupAccountSidW(
            std::ptr::null(),
            sid,
            name.as_mut_ptr(),
            &raw mut name_size,
            domain.as_mut_ptr(),
            &raw mut domain_size,
            &raw mut use_,
        )
    } != 0;
    // SAFETY: frees the SID allocated above.
    unsafe { LocalFree(sid as HLOCAL) };
    if found { from_wide_z(&name) } else { sid_text.to_owned() }
}

/// A NUL-terminated UTF-16 string at `p`.
///
/// # Safety
/// `p` must point to a NUL-terminated UTF-16 string.
unsafe fn wide_z_ptr(p: *const u16) -> String {
    // SAFETY: the caller guarantees a terminating NUL.
    let length = unsafe { (0..).take_while(|&i| *p.add(i) != 0).count() };
    // SAFETY: `length` units were just read.
    from_wide(unsafe { std::slice::from_raw_parts(p, length) })
}

/// `CopyFileExW(from, to, ..., COPY_FILE_NO_BUFFERING)` with a progress routine: `progress(bytes
/// copied of this file)` returns false to cancel. The Win32 error on failure
/// (`ERROR_REQUEST_ABORTED` when canceled).
pub(crate) fn copy_file_with_progress(
    from: &Path,
    to: &Path,
    progress: &mut dyn FnMut(u64) -> bool,
) -> Result<(), u32> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        COPY_FILE_NO_BUFFERING, CopyFileExW, LPPROGRESS_ROUTINE_CALLBACK_REASON, PROGRESS_CANCEL, PROGRESS_CONTINUE,
    };

    unsafe extern "system" fn routine(
        _total: i64,
        transferred: i64,
        _stream_size: i64,
        _stream_transferred: i64,
        _stream: u32,
        _reason: LPPROGRESS_ROUTINE_CALLBACK_REASON,
        _source: HANDLE,
        _target: HANDLE,
        data: *const core::ffi::c_void,
    ) -> u32 {
        // SAFETY: `data` is the `&mut &mut dyn FnMut` passed to CopyFileExW below, alive and not
        // otherwise borrowed for the duration of the copy (the routine runs on the calling thread).
        let progress = unsafe { &mut *(data as *mut &mut dyn FnMut(u64) -> bool) };
        if progress(u64::try_from(transferred).unwrap_or(0)) {
            PROGRESS_CONTINUE
        } else {
            PROGRESS_CANCEL
        }
    }

    let (from, to) = (path_to_wide_z(from), path_to_wide_z(to));
    let mut cancel = 0i32;
    let mut data: &mut dyn FnMut(u64) -> bool = progress;
    // SAFETY: NUL-terminated paths; the routine gets a pointer to `data`, which outlives the call.
    let ok = unsafe {
        CopyFileExW(
            from.as_ptr(),
            to.as_ptr(),
            Some(routine),
            (&raw mut data).cast(),
            &raw mut cancel,
            COPY_FILE_NO_BUFFERING,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(wsa_win::error::last_error())
    }
}
