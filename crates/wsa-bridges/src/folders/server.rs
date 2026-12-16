// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Plan9 server's process (`IPlan9FileSystem`, `UserToken`, `FolderServer` and
//! `RunFolderServer` of `legacy/src/host/Folders.cpp`): the host starts its own executable with
//! `folders-server` under the token UAC gives the user's own programs, in a job that ends it with
//! the host, and talks to it over its standard input and output.
#![allow(unsafe_code)]

use std::io::{Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use windows_core::{GUID, PCWSTR};
use windows_sys::Win32::Foundation::{
    GetLastError, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{
    CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, EqualSid, GetTokenInformation, SECURITY_ATTRIBUTES,
    SID_AND_ATTRIBUTES, SetTokenInformation, TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE,
    TOKEN_ELEVATION_TYPE, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_LINKED_TOKEN, TOKEN_OWNER, TOKEN_QUERY,
    TOKEN_USER, TokenDefaultDacl, TokenElevationType, TokenElevationTypeFull, TokenGroups, TokenIntegrityLevel,
    TokenLinkedToken, TokenOwner, TokenUser,
};
use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessAsUserW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess, InitializeProcThreadAttributeList,
    OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};
use wsa_hyperv::{Guid, StopToken};
use wsa_win::wide::to_wide_z;

use super::{BROKEN_PIPE, Op, Plan9, SERVER_ARGUMENT, ShareServer, encode_request, init_payload, texts_payload};
use crate::hooks::log;
use crate::sys::{Event, Handle, wait_any};

/// For the server to tear down before its job ends it.
const SERVER_END_MS: u32 = 5000;
const SE_GROUP_ENABLED: u32 = 0x4;
const SE_GROUP_USE_FOR_DENY_ONLY: u32 = 0x10;
const SE_GROUP_INTEGRITY: u32 = 0x20;
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;

/// Windows' Plan9 file server, declared as WSL's `windowsdefs.idl` does (COM names kept).
mod plan9 {
    #![allow(non_snake_case)]
    use windows_core::{GUID, HRESULT, IUnknown, PCWSTR, interface};

    /// Windows' Plan9 file server (WSL's `windowsdefs.idl`).
    #[interface("7649D52D-D275-4289-901E-EB626C967ECE")]
    pub unsafe trait IPlan9FileSystem: IUnknown {
        pub fn AddShare(&self, name: PCWSTR, handle: *mut core::ffi::c_void, flags: u32) -> HRESULT;
        pub fn RemoveShare(&self, name: PCWSTR) -> HRESULT;
        pub fn Pause(&self) -> HRESULT;
        pub fn Resume(&self) -> HRESULT;
        pub fn Teardown(&self) -> HRESULT;
        pub fn SetAllowedFiles(&self, share: PCWSTR, files: *const PCWSTR, count: i32) -> HRESULT;
        pub fn Init(&self, vm: *const GUID, port: u32) -> HRESULT;
        pub fn AddSharePath(&self, name: PCWSTR, path: PCWSTR, flags: u32) -> HRESULT;
        pub fn CreateVirtioDevice(
            &self,
            vm: PCWSTR,
            device_host_support: *mut core::ffi::c_void,
            tag: PCWSTR,
            instance: *mut GUID,
        ) -> HRESULT;
        pub fn IsRunning(&self) -> HRESULT;
    }
}
use plan9::IPlan9FileSystem;

/// `p9fs::Plan9FileSystem` in `vp9fs.dll`.
const PLAN9_FILE_SYSTEM: GUID = GUID::from_u128(0xAFC7B6DE_D642_41B7_AB0C_A01019510741);

/// The COM server as a [`Plan9`].
struct ComPlan9(IPlan9FileSystem);

impl Plan9 for ComPlan9 {
    fn init(&mut self, vm: &Guid, port: u32) -> i32 {
        let guid = GUID {
            data1: vm.data1,
            data2: vm.data2,
            data3: vm.data3,
            data4: vm.data4,
        };
        // SAFETY: a live interface; `guid` lives through the call.
        unsafe { self.0.Init(&guid, port).0 }
    }
    fn resume(&mut self) -> i32 {
        // SAFETY: a live interface.
        unsafe { self.0.Resume().0 }
    }
    fn add_share_path(&mut self, name: &str, path: &str, flags: u32) -> i32 {
        let (name, path) = (to_wide_z(name), to_wide_z(path));
        // SAFETY: a live interface; NUL-terminated strings that live through the call.
        unsafe {
            self.0
                .AddSharePath(PCWSTR(name.as_ptr()), PCWSTR(path.as_ptr()), flags)
                .0
        }
    }
    fn remove_share(&mut self, name: &str) -> i32 {
        let name = to_wide_z(name);
        // SAFETY: a live interface; a NUL-terminated string that lives through the call.
        unsafe { self.0.RemoveShare(PCWSTR(name.as_ptr())).0 }
    }
    fn teardown(&mut self) -> i32 {
        // SAFETY: a live interface.
        unsafe { self.0.Teardown().0 }
    }
}

/// Body of `folders-server`, the Plan9 server's process (`RunFolderServer`): its exit code (2
/// without standard handles, 3 when COM cannot start, 0 otherwise).
#[must_use]
pub fn run_folder_server() -> i32 {
    // SAFETY: plain calls; the handles are not closed here.
    let (input, output) = unsafe { (GetStdHandle(STD_INPUT_HANDLE), GetStdHandle(STD_OUTPUT_HANDLE)) };
    if input.is_null() || input == INVALID_HANDLE_VALUE || output.is_null() || output == INVALID_HANDLE_VALUE {
        return 2;
    }
    let com = wsa_win::com::ComApartment::mta();
    if !com.usable() {
        return 3;
    }
    {
        // SAFETY: COM is initialized on this thread; in-process server of a known class.
        let created: windows_core::Result<IPlan9FileSystem> = unsafe {
            windows::Win32::System::Com::CoCreateInstance(
                &PLAN9_FILE_SYSTEM,
                None,
                windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
            )
        };
        let mut server = created.map(ComPlan9).map_err(|e| e.code().0);
        let stdin = std::io::stdin().lock();
        let stdout = std::io::stdout().lock();
        super::serve_requests(
            stdin,
            stdout,
            server.as_mut().map(|s| s as &mut dyn Plan9).map_err(|e| *e),
        );
    }
    drop(com);
    0
}

/// Token information as bytes (empty when it cannot be read).
fn info(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Vec<u64> {
    let mut size = 0u32;
    // SAFETY: a size query (no buffer), then a buffer of that size, 8-byte aligned.
    unsafe {
        GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut size);
        if size == 0 {
            return Vec::new();
        }
        let mut data = vec![0u64; (size as usize).div_ceil(8)];
        if GetTokenInformation(token, class, data.as_mut_ptr().cast(), size, &mut size) == 0 {
            return Vec::new();
        }
        data
    }
}

/// The groups of a TOKEN_GROUPS buffer.
fn groups(data: &[u64]) -> &[SID_AND_ATTRIBUTES] {
    if data.is_empty() {
        return &[];
    }
    // SAFETY: `data` holds a TOKEN_GROUPS GetTokenInformation wrote, GroupCount entries long.
    unsafe {
        let g = &*data.as_ptr().cast::<TOKEN_GROUPS>();
        std::slice::from_raw_parts(
            (&raw const g.Groups).cast::<SID_AND_ATTRIBUTES>(),
            g.GroupCount as usize,
        )
    }
}

/// `UserToken`: the token UAC gives the user's own programs, made from this host's (elevated) one:
/// the groups that token holds for deny only (Administrators...) disabled, no privileges, its
/// integrity level and default DACL, the user as the owner of what it creates. A host that is not
/// elevated gives its own rights without privileges.
fn user_token() -> Option<Handle> {
    let mut raw: HANDLE = std::ptr::null_mut();
    // SAFETY: the current process pseudo handle; `raw` receives a token owned by `Handle`.
    let ok = unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT,
            &mut raw,
        )
    };
    let own = if ok != 0 { Handle::new(raw)? } else { return None };
    let mut kind: TOKEN_ELEVATION_TYPE = 0;
    let mut size = 0u32;
    // SAFETY: `kind` is a writable TOKEN_ELEVATION_TYPE.
    unsafe {
        GetTokenInformation(
            own.raw(),
            TokenElevationType,
            (&raw mut kind).cast(),
            size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut size,
        )
    };
    let linked = if kind == TokenElevationTypeFull {
        let mut link = TOKEN_LINKED_TOKEN::default();
        // SAFETY: `link` is a writable TOKEN_LINKED_TOKEN; its token becomes owned by `Handle`.
        let ok = unsafe {
            GetTokenInformation(
                own.raw(),
                TokenLinkedToken,
                (&raw mut link).cast(),
                size_of::<TOKEN_LINKED_TOKEN>() as u32,
                &mut size,
            )
        };
        Some(if ok != 0 {
            Handle::new(link.LinkedToken)?
        } else {
            return None;
        })
    } else {
        None
    };
    let own_groups = info(own.raw(), TokenGroups);
    let user_groups = linked.as_ref().map(|l| info(l.raw(), TokenGroups)).unwrap_or_default();
    if linked.is_some() && (own_groups.is_empty() || user_groups.is_empty()) {
        return None;
    }
    let mut disable: Vec<SID_AND_ATTRIBUTES> = Vec::new();
    if linked.is_some() {
        for group in groups(&own_groups) {
            if group.Attributes & SE_GROUP_ENABLED == 0
                || group.Attributes & (SE_GROUP_INTEGRITY | SE_GROUP_LOGON_ID) != 0
            {
                continue;
            }
            let mut usable = false;
            for theirs in groups(&user_groups) {
                // SAFETY: both SIDs point into live token group buffers.
                if unsafe { EqualSid(group.Sid, theirs.Sid) } != 0 {
                    usable = theirs.Attributes & SE_GROUP_USE_FOR_DENY_ONLY == 0;
                }
            }
            if !usable {
                disable.push(SID_AND_ATTRIBUTES {
                    Sid: group.Sid,
                    Attributes: 0,
                });
            }
        }
    }
    let mut restricted_raw: HANDLE = std::ptr::null_mut();
    // SAFETY: `disable` points at SIDs inside `own_groups`, alive through the call.
    let ok = unsafe {
        CreateRestrictedToken(
            own.raw(),
            DISABLE_MAX_PRIVILEGE,
            disable.len() as u32,
            if disable.is_empty() {
                std::ptr::null()
            } else {
                disable.as_ptr()
            },
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
            &mut restricted_raw,
        )
    };
    let restricted = if ok != 0 {
        Handle::new(restricted_raw)?
    } else {
        return None;
    };
    if let Some(linked) = &linked {
        let level = info(linked.raw(), TokenIntegrityLevel);
        let dacl = info(linked.raw(), TokenDefaultDacl);
        // SAFETY: buffers GetTokenInformation filled for these classes, passed with their sizes.
        unsafe {
            if level.is_empty()
                || SetTokenInformation(
                    restricted.raw(),
                    TokenIntegrityLevel,
                    level.as_ptr().cast(),
                    (level.len() * 8) as u32,
                ) == 0
            {
                return None;
            }
            if !dacl.is_empty() {
                SetTokenInformation(
                    restricted.raw(),
                    TokenDefaultDacl,
                    dacl.as_ptr().cast(),
                    (dacl.len() * 8) as u32,
                );
            }
        }
    }
    let user = info(own.raw(), TokenUser);
    if !user.is_empty() {
        // SAFETY: `user` holds a TOKEN_USER; the owner SID points into it, alive through the call.
        unsafe {
            let owner = TOKEN_OWNER {
                Owner: (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid,
            };
            SetTokenInformation(
                restricted.raw(),
                TokenOwner,
                (&raw const owner).cast(),
                size_of::<TOKEN_OWNER>() as u32,
            );
        }
    }
    Some(restricted)
}

fn pipe(inheritable: &SECURITY_ATTRIBUTES) -> Option<(Handle, Handle)> {
    let (mut read, mut write): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: out-parameters; the handles become owned by `Handle`.
    if unsafe { CreatePipe(&mut read, &mut write, inheritable, 0) } == 0 {
        return None;
    }
    Some((Handle::new(read)?, Handle::new(write)?))
}

/// The folders-server process: "<this executable>" folders-server with the user's token, in a job
/// that ends it with this host (`FolderServer`).
#[derive(Debug)]
pub struct FolderServer {
    process: Handle,
    job: Mutex<Option<Handle>>,
    /// `job` for [`ShareServer::terminate`], which runs on another thread.
    kill_job: AtomicPtr<core::ffi::c_void>,
    pipes: Mutex<(Option<std::fs::File>, std::fs::File)>, // (its input, its output)
}

impl FolderServer {
    /// Starts the process (`Start`); `None` when it could not (logged).
    #[must_use]
    pub fn start() -> Option<Self> {
        let Some(token) = user_token() else {
            log!(
                "windows folders: no token without administrator rights (error {})",
                crate::sys::last_error()
            );
            return None;
        };
        let inheritable = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };
        let (child_input, input) = pipe(&inheritable)?;
        let (output, child_output) = pipe(&inheritable)?;
        // SAFETY: our own ends are not inherited.
        unsafe {
            SetHandleInformation(input.raw(), HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(output.raw(), HANDLE_FLAG_INHERIT, 0);
        }
        // It inherits its two pipe ends and nothing else.
        let inherited = [child_input.raw(), child_output.raw()];
        let mut size = 0usize;
        // SAFETY: a size query.
        unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size) };
        let mut attributes = vec![0u64; size.div_ceil(8)];
        let list = attributes.as_mut_ptr().cast::<core::ffi::c_void>();
        // SAFETY: a buffer of the size asked for.
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
            return None;
        }
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = child_input.raw();
        startup.StartupInfo.hStdOutput = child_output.raw();
        startup.lpAttributeList = list;
        let exe = wsa_win::system::module_path();
        let exe_wide = wsa_win::wide::path_to_wide_z(&exe);
        let mut command = to_wide_z(&format!("\"{}\" {SERVER_ARGUMENT}", exe.display()));
        let mut process = PROCESS_INFORMATION::default();
        // SAFETY: the attribute list and every buffer live through the calls; the handle list holds
        // two inheritable handles that live until the process is created.
        let (created, error) = unsafe {
            let created = UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                inherited.as_ptr().cast(),
                size_of_val(&inherited),
                std::ptr::null_mut(),
                std::ptr::null(),
            ) != 0
                && CreateProcessAsUserW(
                    token.raw(),
                    exe_wide.as_ptr(),
                    command.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    CREATE_SUSPENDED | CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                    std::ptr::null(),
                    std::ptr::null(),
                    &startup.StartupInfo,
                    &mut process,
                ) != 0;
            let error = GetLastError();
            DeleteProcThreadAttributeList(list);
            (created, error)
        };
        drop((child_input, child_output));
        if !created {
            log!("windows folders: cannot start the file server's process (error {error})");
            return None;
        }
        let process_handle = Handle::new(process.hProcess)?;
        let thread = Handle::new(process.hThread)?;
        let job = assign_job(&process_handle);
        let Some(job) = job else {
            log!(
                "windows folders: no job for the file server's process (error {})",
                crate::sys::last_error()
            );
            // SAFETY: the suspended process created above.
            unsafe { TerminateProcess(process_handle.raw(), 1) };
            return None;
        };
        let kill = job.raw();
        // SAFETY: the suspended main thread of the process created above.
        unsafe { ResumeThread(thread.raw()) };
        // SAFETY: pipe handles owned here, handed over to files.
        let (input, output) = unsafe {
            (
                std::fs::File::from(OwnedHandle::from_raw_handle(input.into_raw())),
                std::fs::File::from(OwnedHandle::from_raw_handle(output.into_raw())),
            )
        };
        Some(Self {
            process: process_handle,
            job: Mutex::new(Some(job)),
            kill_job: AtomicPtr::new(kill),
            pipes: Mutex::new((Some(input), output)),
        })
    }

    /// One request: its HRESULT, or [`BROKEN_PIPE`] when the process is gone.
    fn call(&self, op: Op, data: &[u8]) -> i32 {
        let mut pipes = self.pipes.lock().unwrap_or_else(PoisonError::into_inner);
        let (input, output) = &mut *pipes;
        let Some(input) = input else { return BROKEN_PIPE };
        let mut result = [0u8; 4];
        if input.write_all(&encode_request(op, data)).is_err() || output.read_exact(&mut result).is_err() {
            return BROKEN_PIPE;
        }
        i32::from_le_bytes(result)
    }
}

/// A job that kills the process when it closes or when the process fails unhandled.
fn assign_job(process: &Handle) -> Option<Handle> {
    // SAFETY: no attributes, no name.
    let job = Handle::new(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    // SAFETY: a live job and process; `limits` is the structure of the class, with its size.
    let ok = unsafe {
        SetInformationJobObject(
            job.raw(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        ) != 0
            && AssignProcessToJobObject(job.raw(), process.raw()) != 0
    };
    ok.then_some(job)
}

impl ShareServer for FolderServer {
    fn init(&self, vm: &Guid) -> i32 {
        self.call(Op::Init, &init_payload(vm, wsa_9p::control::PLAN9_PORT))
    }

    fn add(&self, name: &str, path: &str) -> i32 {
        self.call(Op::Add, &texts_payload(&[name, path]))
    }

    fn remove(&self, name: &str) -> i32 {
        self.call(Op::Remove, &texts_payload(&[name]))
    }

    fn terminate(&self) {
        let job = self.kill_job.load(Ordering::SeqCst);
        if !job.is_null() {
            // SAFETY: the job stays open while `kill_job` holds it (cleared before it closes).
            unsafe { TerminateJobObject(job, 1) };
        }
    }

    fn wait_exit(&self, cancel: &StopToken) -> bool {
        let Ok(event) = Event::new(true, false).map(Arc::new) else {
            return false;
        };
        let _wake = {
            let e = Arc::clone(&event);
            cancel.on_stop(move || e.set())
        };
        wait_any(&[self.process.raw(), event.raw()], None) == Some(0)
    }

    fn exit_code(&self) -> u32 {
        let mut code = 0u32;
        // SAFETY: a live process handle; `code` is writable.
        unsafe { GetExitCodeProcess(self.process.raw(), &mut code) };
        code
    }
}

impl Drop for FolderServer {
    /// `Stop`: its input ends, it tears the server down and exits; the job ends it if it does not.
    fn drop(&mut self) {
        self.pipes.lock().unwrap_or_else(PoisonError::into_inner).0 = None;
        // SAFETY: a live process handle.
        let _ = unsafe { WaitForSingleObject(self.process.raw(), SERVER_END_MS) } == WAIT_OBJECT_0;
        self.kill_job.store(std::ptr::null_mut(), Ordering::SeqCst);
        self.job.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}
