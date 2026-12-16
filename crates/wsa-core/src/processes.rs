// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WSA's processes and the files they hold (from `legacy/src/install/Package.cpp`): `Stop`
//! (WSA shut down the way its settings do it, the VM's end awaited), `ReleaseFolder` (the Restart
//! Manager's holders of the package's files awaited, WSA's own ended after 20 s),
//! `CancelPendingDeletions`, and the processor checks `X64BuildOnArm64`,
//! `VirtualizationOffInFirmware`, `SmartAppControlOn`.
#![allow(unsafe_code)]

use crate::config::{EXE_NAME, PACKAGE_FAMILY};
use crate::package::find_wsa;
use crate::sys::same_name;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_MORE_DATA, ERROR_SUCCESS, HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources, RmStartSession,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForMultipleObjects, WaitForSingleObject,
};
use wsa_hyperv::VmStop;
use wsa_win::handle::RegRoot;
use wsa_win::wide::{from_wide, to_wide_z};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAXIMUM_WAIT_OBJECTS: usize = 64;
const ERROR_PROCESS_ABORTED: u32 = 1067;

/// `%LOCALAPPDATA%\Microsoft\WindowsApps\<family>\WsaClient.exe`, the package's app execution
/// alias, when it exists (`WsaClientAlias`). Started as a plain file, WsaClient runs outside the
/// package and does not find its DLLs; no alias: WSA is not registered.
#[must_use]
pub fn wsa_client_alias() -> Option<PathBuf> {
    let local = crate::sys::known_folder(&crate::sys::FOLDERID_LocalAppData, 0)?;
    let client = local
        .join("Microsoft")
        .join("WindowsApps")
        .join(PACKAGE_FAMILY)
        .join("WsaClient.exe");
    std::fs::symlink_metadata(&client).ok().map(|_| client)
}

/// "WsaClient /shutdown" through the alias, started in the package folder when it exists.
fn start_shutdown(folder: &Path) -> Option<std::process::Child> {
    let client = wsa_client_alias()?;
    let mut command = std::process::Command::new(&client);
    command.raw_arg("/shutdown").creation_flags(CREATE_NO_WINDOW);
    if !folder.as_os_str().is_empty() && folder.is_dir() {
        command.current_dir(folder);
    }
    command.spawn().ok()
}

/// Stops WSA without removing anything (`Install::Stop`): Android shuts down the way WSA's own
/// settings do it, the VM's end is awaited as a notification; a VM still running after 30 s is
/// terminated. Administrator.
pub fn stop() -> VmStop {
    let Some(package) = find_wsa() else {
        return VmStop::NotRunning;
    };
    let mut client = None;
    let result = wsa_hyperv::stop_vm(
        || {
            crate::hooks::adb_forget(); // its reconnection would start Android again at once
            client = start_shutdown(&package.location);
        },
        30_000,
    );
    drop(client);
    result
}

/// Which pending file operations to keep (`CancelPendingDeletions`): the value is pairs of strings
/// (the file, then where it goes; empty = deleted) ending with an empty name. A deletion of a file
/// inside `folder` (`inside`) that exists now (`exists`) goes. `None` when nothing changes; else
/// the new value (empty: delete the value).
#[must_use]
pub fn filter_pending_deletions(
    data: &[u16],
    inside: impl Fn(&str) -> bool,
    exists: impl Fn(&str) -> bool,
) -> Option<Vec<u16>> {
    let mut kept: Vec<u16> = Vec::new();
    let mut changed = false;
    let mut pos = 0usize;
    let find = |from: usize| data[from..].iter().position(|&c| c == 0).map(|i| from + i);
    while pos < data.len() {
        let Some(source_end) = find(pos) else { break };
        if source_end == pos {
            break;
        }
        let Some(target_end) = find(source_end + 1) else { break };
        let source = &data[pos..source_end];
        let target = &data[source_end + 1..target_end];
        pos = target_end + 1;
        let text = from_wide(source);
        let path = text.strip_prefix(r"\??\").unwrap_or(&text);
        if target.is_empty() && inside(path) && exists(path) {
            changed = true; // a file of ours that is there now: it stays
            continue;
        }
        kept.extend_from_slice(source);
        kept.push(0);
        kept.extend_from_slice(target);
        kept.push(0);
    }
    if !changed {
        return None;
    }
    if !kept.is_empty() {
        kept.push(0);
    }
    Some(kept)
}

/// The `<folder>\` prefix for comparisons (absolute, lexically normal, one trailing separator).
fn folder_prefix(folder: &Path) -> String {
    let mut prefix = crate::paths::normalized(folder).to_string_lossy().into_owned();
    while prefix.ends_with(['\\', '/']) {
        prefix.pop();
    }
    prefix.push('\\');
    prefix
}

/// A path strictly inside `prefix`, compared the way Windows compares names.
fn inside_prefix(path: &str, prefix: &str) -> bool {
    path.len() > prefix.len() && path.is_char_boundary(prefix.len()) && same_name(&path[..prefix.len()], prefix)
}

/// Windows deletes files at the next start by their names (`PendingFileRenameOperations`): a
/// deletion of a file of `folder` that exists now would take the program installed since; such
/// entries go (`CancelPendingDeletions`). Administrator.
pub fn cancel_pending_deletions(folder: &Path) {
    const KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager";
    const VALUE: &str = "PendingFileRenameOperations";
    let Some(key) = crate::reg::open(RegRoot::LocalMachine, KEY, crate::reg::QUERY_SET) else {
        return;
    };
    let Some(data) = crate::reg::multi_sz_raw(&key, VALUE) else {
        return;
    };
    let prefix = folder_prefix(folder);
    let Some(kept) = filter_pending_deletions(&data, |p| inside_prefix(p, &prefix), |p| Path::new(p).exists()) else {
        return;
    };
    if kept.is_empty() {
        crate::reg::delete_value_in(&key, VALUE);
    } else {
        crate::reg::set_multi_sz_raw(&key, VALUE, &kept);
    }
}

/// The package's programs, libraries and disks below `root` (what a process can hold so that it
/// cannot be replaced), without `self_exe`.
fn held_files(root: &Path, self_exe: &str) -> Vec<String> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                let extension = path
                    .extension()
                    .map(|e| e.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let text = path.to_string_lossy().into_owned();
                if ["dll", "exe", "vhdx"].iter().any(|e| same_name(&extension, e)) && !same_name(&text, self_exe) {
                    files.push(text);
                }
            }
        }
    }
    files
}

/// The processes holding any of `files` (Restart Manager).
fn holders(files: &[String]) -> Vec<u32> {
    let mut ids = Vec::new();
    if files.is_empty() {
        return ids;
    }
    let mut session = 0u32;
    let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
    // SAFETY: `session` and the key buffer (CCH_RM_SESSION_KEY + 1 units) are out-parameters.
    if unsafe { RmStartSession(&raw mut session, 0, key.as_mut_ptr()) } != ERROR_SUCCESS {
        return ids;
    }
    let wide: Vec<Vec<u16>> = files.iter().map(|f| to_wide_z(f)).collect();
    let names: Vec<*const u16> = wide.iter().map(|w| w.as_ptr()).collect();
    let (mut needed, mut count, mut reasons) = (0u32, 0u32, 0u32);
    // SAFETY: an open session; `names` points to NUL-terminated strings alive for the call.
    let registered = unsafe {
        RmRegisterResources(
            session,
            names.len() as u32,
            names.as_ptr(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        )
    } == ERROR_SUCCESS;
    if registered
        // SAFETY: a size query with no buffer.
        && unsafe { RmGetList(session, &raw mut needed, &raw mut count, std::ptr::null_mut(), &raw mut reasons) }
            == ERROR_MORE_DATA
        && needed > 0
    {
        // SAFETY: RM_PROCESS_INFO is plain data; zeroed is a valid value.
        let mut info: Vec<RM_PROCESS_INFO> = vec![unsafe { std::mem::zeroed() }; needed as usize];
        count = needed;
        // SAFETY: `info` holds `count` entries.
        if unsafe {
            RmGetList(
                session,
                &raw mut needed,
                &raw mut count,
                info.as_mut_ptr(),
                &raw mut reasons,
            )
        } == ERROR_SUCCESS
        {
            ids.extend(info[..count as usize].iter().map(|i| i.Process.dwProcessId));
        }
    }
    // SAFETY: ends the session started above.
    unsafe { RmEndSession(session) };
    ids
}

struct Holder {
    process: HANDLE,
    ours: bool,
}

impl Drop for Holder {
    fn drop(&mut self) {
        // SAFETY: a handle opened by OpenProcess and owned here.
        unsafe { CloseHandle(self.process) };
    }
}

/// The image path of a process (`QueryFullProcessImageNameW`).
fn image_of(process: HANDLE) -> Option<String> {
    let mut image = vec![0u16; 32768];
    let mut size = image.len() as u32;
    // SAFETY: an open process handle and a buffer of `size` units.
    let ok = unsafe { QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, image.as_mut_ptr(), &raw mut size) };
    (ok != 0).then(|| from_wide(&image[..size as usize]))
}

/// Waits until no program holds the package's files in `folder` any more, and ends WSA's own
/// programs (in the folder) still running after 20 s (`ReleaseFolder`). This program and the
/// background host (`WSA-Rust.exe`) are left alone.
pub fn release_folder(folder: &Path) {
    let prefix = folder_prefix(folder);
    let root = PathBuf::from(prefix.trim_end_matches('\\'));
    let self_exe = format!("{prefix}{EXE_NAME}");
    let ids = holders(&held_files(&root, &self_exe));
    // SAFETY: no arguments.
    let me = unsafe { GetCurrentProcessId() };
    let mut list: Vec<Holder> = Vec::new();
    for id in ids {
        if id == me || list.len() >= MAXIMUM_WAIT_OBJECTS {
            continue;
        }
        // SAFETY: opening a process by id; a null handle is checked.
        let mut process = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
                0,
                id,
            )
        };
        if process.is_null() {
            // SAFETY: as above; a system process is awaited only.
            process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, id) };
        }
        if process.is_null() {
            continue;
        }
        let mut holder = Holder { process, ours: false };
        let image = image_of(process);
        if let Some(path) = &image
            && Path::new(path)
                .file_name()
                .is_some_and(|n| same_name(&n.to_string_lossy(), EXE_NAME))
        {
            continue; // this program, the host
        }
        holder.ours = image.as_deref().is_some_and(|p| inside_prefix(p, &prefix));
        list.push(holder);
    }
    if list.is_empty() {
        return;
    }
    let handles: Vec<HANDLE> = list.iter().map(|h| h.process).collect();
    let count = handles.len() as u32;
    // SAFETY: up to 64 open process handles.
    if unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 1, 20_000) } != WAIT_TIMEOUT {
        return;
    }
    for holder in &list {
        // SAFETY: open process handles (with PROCESS_TERMINATE for ours, else the call fails).
        if holder.ours && unsafe { WaitForSingleObject(holder.process, 0) } == WAIT_TIMEOUT {
            // SAFETY: as above.
            unsafe { TerminateProcess(holder.process, ERROR_PROCESS_ABORTED) };
        }
    }
    // SAFETY: as above.
    unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 1, 10_000) };
}

/// Smart App Control enforces (`SmartAppControlOn`: `VerifiedAndReputablePolicyState` = 1).
#[must_use]
pub fn smart_app_control_on() -> bool {
    crate::reg::dword_value(
        RegRoot::LocalMachine,
        r"SYSTEM\CurrentControlSet\Control\CI\Policy",
        "VerifiedAndReputablePolicyState",
    ) == Some(1)
}

/// This x64 build runs emulated on an ARM64 PC, where an x64 Android cannot run (#183).
#[must_use]
pub fn x64_build_on_arm64() -> bool {
    if cfg!(target_arch = "x86_64") {
        crate::sys::native_machine() == Some(windows_sys::Win32::System::SystemInformation::IMAGE_FILE_MACHINE_ARM64)
    } else {
        false
    }
}

/// What the CPUID leaves say (pure part of `VirtualizationOffInFirmware`): Windows runs on a
/// hypervisor (leaf 1, ECX bit 31), it is Hyper-V ("Microsoft Hv" in leaf 0x40000000) with leaf
/// 0x40000003, and that leaf's `CreatePartitions` (EBX bit 0) makes this the root partition.
#[must_use]
pub fn root_partition(leaf1_ecx: u32, hv: Option<(u32, u32, u32, u32)>, leaf3_ebx: Option<u32>) -> bool {
    if leaf1_ecx & 0x8000_0000 == 0 {
        return false;
    }
    let Some((max, ebx, ecx, edx)) = hv else { return false };
    let hyper_v = ebx == 0x7263_694D && ecx == 0x666F_736F && edx == 0x7648_2074;
    hyper_v && max >= 0x4000_0003 && leaf3_ebx.is_some_and(|b| b & 1 != 0)
}

/// The processor's virtualization is switched off in the BIOS/UEFI (`VirtualizationOffInFirmware`).
/// Always false on ARM64 and under emulation on an ARM64 PC (#183).
#[must_use]
pub fn virtualization_off_in_firmware() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::__cpuid;
        use windows_sys::Win32::System::Threading::{IsProcessorFeaturePresent, PF_VIRT_FIRMWARE_ENABLED};
        if x64_build_on_arm64() {
            return false;
        }
        let leaf1 = __cpuid(1);
        let (hv, leaf3) = if leaf1.ecx & 0x8000_0000 != 0 {
            let r = __cpuid(0x4000_0000);
            let leaf3 = (r.eax >= 0x4000_0003).then(|| __cpuid(0x4000_0003).ebx);
            (Some((r.eax, r.ebx, r.ecx, r.edx)), leaf3)
        } else {
            (None, None)
        };
        if root_partition(leaf1.ecx, hv, leaf3) {
            return false;
        }
        // SAFETY: no pointers.
        unsafe { IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED) == 0 }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_win::wide::to_wide;

    fn multi(items: &[&str]) -> Vec<u16> {
        let mut out = Vec::new();
        for item in items {
            out.extend(to_wide(item));
            out.push(0);
        }
        out.push(0);
        out
    }

    #[test]
    fn pending_deletions_of_files_that_exist_go() {
        let data = multi(&[
            r"\??\C:\Program Files\WSA\WSA-Rust.exe.1.old",
            "",
            r"\??\C:\Program Files\WSA\WSA-Rust.exe",
            "",
            r"\??\C:\Other\x",
            "",
            r"\??\C:\Program Files\WSA\a",
            r"\??\C:\Program Files\WSA\b",
        ]);
        let prefix = r"C:\Program Files\WSA\";
        let kept =
            filter_pending_deletions(&data, |p| inside_prefix(p, prefix), |p| p.ends_with("WSA-Rust.exe")).unwrap();
        assert_eq!(
            kept,
            multi(&[
                r"\??\C:\Program Files\WSA\WSA-Rust.exe.1.old",
                "",
                r"\??\C:\Other\x",
                "",
                r"\??\C:\Program Files\WSA\a",
                r"\??\C:\Program Files\WSA\b",
            ])
        );
        assert_eq!(filter_pending_deletions(&data, |_| false, |_| true), None);
        let only = multi(&[r"\??\C:\Program Files\WSA\x", ""]);
        assert_eq!(filter_pending_deletions(&only, |_| true, |_| true), Some(Vec::new()));
    }

    #[test]
    fn prefix_comparison_ignores_case() {
        assert!(inside_prefix(r"c:\program files\wsa\x.dll", r"C:\Program Files\WSA\"));
        assert!(!inside_prefix(r"C:\Program Files\WSA\", r"C:\Program Files\WSA\"));
        assert!(!inside_prefix(r"C:\Program Files\WSA2\x", r"C:\Program Files\WSA\"));
    }

    #[test]
    fn hyper_v_root_partition() {
        let hv = Some((0x4000_000B, 0x7263_694D, 0x666F_736F, 0x7648_2074));
        assert!(root_partition(0x8000_0000, hv, Some(1)));
        assert!(!root_partition(0x8000_0000, hv, Some(0)));
        assert!(!root_partition(0, hv, Some(1)));
        assert!(!root_partition(
            0x8000_0000,
            Some((0x4000_0001, 0x7263_694D, 0x666F_736F, 0x7648_2074)),
            Some(1)
        ));
        assert!(!root_partition(0x8000_0000, Some((0x4000_000B, 1, 2, 3)), Some(1)));
    }

    #[test]
    fn processor_checks_run() {
        let _ = virtualization_off_in_firmware();
        assert!(!x64_build_on_arm64() || cfg!(target_arch = "x86_64"));
        let _ = smart_app_control_on();
    }
}
