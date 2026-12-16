// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Win32 pieces of the host (from `legacy/src/host/Host.cpp` and `support/HostEvents.h`): named
//! mutex and events, waits, the session, starting the host's process and Explorer's file types.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use std::path::Path;
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE, SYSTEMTIME, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemDirectoryW};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, CreateEventW, CreateMutexW, CreateProcessW, DETACHED_PROCESS,
    EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenMutexW, PROCESS_INFORMATION, ReleaseMutex, ResetEvent, STARTUPINFOW,
    SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow, SW_SHOWNORMAL};
use wsa_win::error::last_error;
use wsa_win::handle::owned_handle;
use wsa_win::wide::{path_to_wide_z, to_wide_z};

/// Adopts what an API returned: null means "none".
fn adopt(raw: HANDLE) -> Option<OwnedHandle> {
    // SAFETY: every caller passes a handle an API has just created or opened for it, or null.
    unsafe { owned_handle(raw) }
}

/// Waits for one handle; the WAIT_* result.
fn wait(handle: &OwnedHandle, ms: u32) -> u32 {
    // SAFETY: an open handle with SYNCHRONIZE access, borrowed for the call.
    unsafe { WaitForSingleObject(handle.as_raw_handle(), ms) }
}

/// A kernel event.
#[derive(Debug)]
pub(crate) struct Event(OwnedHandle);

impl Event {
    /// Creates an event, or opens the one that exists with this name.
    pub(crate) fn create(manual: bool, name: Option<&str>) -> Option<Self> {
        let wide = name.map(to_wide_z);
        let pointer = wide.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());
        // SAFETY: default security; `pointer` is null or a NUL-terminated name that outlives the call.
        adopt(unsafe { CreateEventW(std::ptr::null(), i32::from(manual), 0, pointer) }).map(Self)
    }

    pub(crate) fn set(&self) {
        // SAFETY: an open event owned here.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }

    pub(crate) fn reset(&self) {
        // SAFETY: an open event owned here.
        unsafe { ResetEvent(self.0.as_raw_handle()) };
    }

    /// Whether it is set now (an auto-reset event is reset by this).
    pub(crate) fn is_set(&self) -> bool {
        self.wait(0)
    }

    pub(crate) fn wait(&self, ms: u32) -> bool {
        wait(&self.0, ms) == WAIT_OBJECT_0
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

/// Waits for the first event set, without end; its index, `None` when the wait failed.
pub(crate) fn wait_any(events: &[&Event]) -> Option<usize> {
    let handles: Vec<HANDLE> = events.iter().map(|e| e.raw()).collect();
    // SAFETY: at most a handful of open event handles, borrowed for the call.
    let r = unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE) };
    let index = r.wrapping_sub(WAIT_OBJECT_0) as usize;
    (index < events.len()).then_some(index)
}

/// Sets the named event when it exists and may be set (`Signal` of Host.cpp); whether it did.
pub(crate) fn signal(name: &str) -> bool {
    let wide = to_wide_z(name);
    // SAFETY: a NUL-terminated name.
    let Some(event) = adopt(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr()) }) else {
        return false;
    };
    // SAFETY: an open event with EVENT_MODIFY_STATE.
    unsafe { SetEvent(event.as_raw_handle()) != 0 }
}

/// Whether the named event exists and is set (for a manual-reset event: nothing changes).
pub(crate) fn event_is_set(name: &str) -> bool {
    let wide = to_wide_z(name);
    // SAFETY: a NUL-terminated name.
    adopt(unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, wide.as_ptr()) })
        .is_some_and(|event| wait(&event, 0) == WAIT_OBJECT_0)
}

/// Whether the named mutex exists, also one this process may not open.
pub(crate) fn mutex_exists(name: &str) -> bool {
    let wide = to_wide_z(name);
    // SAFETY: a NUL-terminated name.
    adopt(unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, wide.as_ptr()) }).is_some()
        || last_error() == ERROR_ACCESS_DENIED
}

/// The host's mutex, owned by the thread that made this (it is not `Send`). Dropping it closes
/// the handle without releasing the mutex, as the C++: whoever waits for the host's end goes on
/// when the thread has ended, not before.
#[derive(Debug)]
pub(crate) struct OwnedMutex {
    _handle: OwnedHandle,
    _thread_bound: std::marker::PhantomData<*const ()>,
}

impl OwnedMutex {
    /// Takes the mutex. One that exists may only be left open by somebody who looked whether a
    /// host runs, or belong to a host that is ending: `None` when its owner still has it after
    /// `patience_ms`.
    pub(crate) fn acquire(name: &str, patience_ms: u32) -> Option<Self> {
        let wide = to_wide_z(name);
        // SAFETY: default security, a NUL-terminated name.
        let raw = unsafe { CreateMutexW(std::ptr::null(), 1, wide.as_ptr()) };
        let existed = last_error() == ERROR_ALREADY_EXISTS;
        let handle = adopt(raw)?;
        if existed && !matches!(wait(&handle, patience_ms), WAIT_OBJECT_0 | WAIT_ABANDONED) {
            return None;
        }
        Some(Self {
            _handle: handle,
            _thread_bound: std::marker::PhantomData,
        })
    }
}

/// Waits until nobody owns the named mutex, calling `again` every `step_ms`; false when
/// `limit_ms` passed first. A mutex that does not exist has no owner.
pub(crate) fn wait_mutex_free(name: &str, limit_ms: u32, step_ms: u32, mut again: impl FnMut()) -> bool {
    let wide = to_wide_z(name);
    // SAFETY: a NUL-terminated name.
    let Some(mutex) = adopt(unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, wide.as_ptr()) }) else {
        return last_error() != ERROR_ACCESS_DENIED;
    };
    let mut waited = 0;
    loop {
        again();
        let step = step_ms.min(limit_ms - waited);
        if matches!(wait(&mutex, step), WAIT_OBJECT_0 | WAIT_ABANDONED) {
            // Released and closed at once, so that a new host can create it.
            // SAFETY: the wait made this thread the owner.
            unsafe { ReleaseMutex(mutex.as_raw_handle()) };
            return true;
        }
        waited += step;
        if waited >= limit_ms {
            return false;
        }
    }
}

/// Session 0 holds services and ssh logons, not a user's desktop. Its `Local\` namespace is its
/// own, so the host's mutex there does not see the user's host, and a second host would take
/// Android's connections from the first, and the first from it, without end.
pub(crate) fn in_session_zero() -> bool {
    let mut session = 0u32;
    // SAFETY: `session` is a valid out-parameter.
    unsafe { ProcessIdToSessionId(std::process::id(), &raw mut session) != 0 && session == 0 }
}

/// The local time of day: hour, minute, second, millisecond.
pub(crate) fn local_time() -> (u16, u16, u16, u16) {
    let mut t = SYSTEMTIME::default();
    // SAFETY: `t` is a valid out-parameter.
    unsafe { GetLocalTime(&raw mut t) };
    (t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

/// `C:\Windows\System32`, NUL-terminated; `None` when Windows does not say.
fn system_directory() -> Option<Vec<u16>> {
    let mut buffer = vec![0u16; 261];
    // SAFETY: the buffer holds the number of units given.
    let n = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if n == 0 || n >= buffer.len() {
        return None;
    }
    buffer.truncate(n);
    buffer.push(0);
    Some(buffer)
}

/// Starts `"<exe>" <arguments>` without a console or window, outliving whatever starts it. The
/// installer or the window may run in a job object (a terminal's, a launcher's) that ends its
/// processes with it, so the new process leaves that job where the job allows it, and stays in it
/// only where the job refuses. It inherits no handle (a script waiting for the end of our output
/// would wait for the host) and not our working directory (the host would keep that folder from
/// being deleted or its drive from being removed): it works in System32, as from the logon task.
pub(crate) fn start_detached(exe: &Path, arguments: &str) -> Result<(), u32> {
    let application = path_to_wide_z(exe);
    let directory = system_directory();
    let attempt = |flags: u32| -> Result<(), u32> {
        let mut command = to_wide_z(&format!("\"{}\" {arguments}", exe.display()));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        // SAFETY: NUL-terminated strings that outlive the call (the command line writable, as
        // CreateProcessW requires), no inherited handles, our environment, valid structures.
        let started = unsafe {
            CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                flags,
                std::ptr::null(),
                directory.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
                &raw const startup,
                &raw mut process,
            )
        };
        if started == 0 {
            return Err(last_error());
        }
        drop(adopt(process.hThread));
        drop(adopt(process.hProcess));
        Ok(())
    };
    const FLAGS: u32 = CREATE_NO_WINDOW | DETACHED_PROCESS;
    match attempt(FLAGS | CREATE_BREAKAWAY_FROM_JOB) {
        Err(ERROR_ACCESS_DENIED) => attempt(FLAGS),
        result => result,
    }
}

/// Tells Explorer that file types changed (`SHChangeNotify(SHCNE_ASSOCCHANGED)`).
pub(crate) fn notify_associations_changed() {
    // SAFETY: SHCNE_ASSOCCHANGED takes no items.
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        )
    };
}

/// Any process may bring its window to the front next (the browser the host opens).
pub(crate) fn allow_set_foreground() {
    // SAFETY: no pointers.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// Opens a file or program the way a double click does.
pub(crate) fn shell_open(path: &Path) {
    let verb = to_wide_z("open");
    let file = path_to_wide_z(path);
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

/// A callback context: the event as a pointer, for C callbacks that only set it.
pub(crate) fn event_context(event: &Event) -> *const c_void {
    event.raw()
}

/// Sets the event a context of [`event_context`] names.
///
/// # Safety
/// `context` comes from [`event_context`] and that event is still open.
pub(crate) unsafe fn set_event_of(context: *const c_void) {
    // SAFETY: an open event per this function's contract.
    unsafe { SetEvent(context.cast_mut()) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::names::tests::unique;

    #[test]
    fn mutex_is_taken_once_and_free_again_after_its_thread() {
        let names = unique();
        assert!(!mutex_exists(&names.mutex));
        assert!(wait_mutex_free(&names.mutex, 0, 100, || {}));
        let (ready_tx, ready) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel::<()>();
        let name = names.mutex.clone();
        let owner = std::thread::spawn(move || {
            let mutex = OwnedMutex::acquire(&name, 0);
            ready_tx.send(mutex.is_some()).unwrap();
            let _ = go_rx.recv();
        });
        assert!(ready.recv().unwrap());
        assert!(mutex_exists(&names.mutex));
        assert!(OwnedMutex::acquire(&names.mutex, 50).is_none());
        let mut calls = 0;
        assert!(!wait_mutex_free(&names.mutex, 100, 30, || calls += 1));
        assert!(calls >= 4, "{calls}");
        go.send(()).unwrap();
        assert!(wait_mutex_free(&names.mutex, 10_000, 100, || {}));
        owner.join().unwrap();
        assert!(!mutex_exists(&names.mutex));
    }

    #[test]
    fn a_mutex_only_left_open_does_not_keep_a_host_from_starting() {
        // Somebody who looked whether a host runs holds a handle, nobody owns the mutex.
        let names = unique();
        let name = names.mutex.clone();
        let left_open = std::thread::spawn(move || OwnedMutex::acquire(&name, 0).unwrap()._handle)
            .join()
            .unwrap();
        assert!(mutex_exists(&names.mutex));
        assert!(OwnedMutex::acquire(&names.mutex, 0).is_some());
        drop(left_open);
    }

    #[test]
    fn named_events() {
        let names = unique();
        assert!(!signal(&names.stop) && !event_is_set(&names.stop));
        let stop = Event::create(true, Some(&names.stop)).unwrap();
        assert!(!event_is_set(&names.stop));
        assert!(signal(&names.stop) && event_is_set(&names.stop) && stop.is_set());
        stop.reset();
        assert!(!stop.is_set());
        let other = Event::create(false, None).unwrap();
        other.set();
        assert_eq!(wait_any(&[&stop, &other]), Some(1));
        assert!(!other.is_set()); // auto-reset
    }

    #[test]
    fn a_missing_program_is_an_error() {
        assert_eq!(
            start_detached(Path::new(r"C:\does-not-exist\WSA-Rust.exe"), "host"),
            Err(3)
        );
    }
}
