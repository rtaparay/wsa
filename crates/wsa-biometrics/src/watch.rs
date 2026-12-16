// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What tells the bridges that something changed in Windows, without polling.
//!
//! Port of `HelloChangeWatch`, `SessionLockWatch` and `QuerySessionLocked` of
//! `legacy/src/biometrics/HelloBridge.cpp`.
//!
//! - [`HelloChangeWatch`] sets a [`Signal`] whenever Windows Hello may have become available or not:
//!   the Windows Biometric Service starting or stopping, a biometric reader arriving or leaving.
//! - [`SessionLockWatch`] feeds a [`SessionState`] with this Windows session's notifications. Locking
//!   (Win+L, the lock after sleep), signing out and disconnecting end the locking period.
//!
//! Differences: the first lock state is read **after** registering for the notifications (the C++
//! read it before, so a lock in between was never seen: Android stayed unlocked and a remembered
//! verification lived on), [`SessionLockWatch::start`] returns once it watches, and without
//! notifications the state stays "unknown" instead of the one at the start.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_0, CM_NOTIFY_FILTER_0_0,
    CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification, CM_Unregister_Notification, CR_SUCCESS,
    HCMNOTIFICATION,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    NOTIFY_FOR_THIS_SESSION, WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK,
    WTS_SESSIONSTATE_UNLOCK, WTSFreeMemory, WTSINFOEXW, WTSQuerySessionInformationW, WTSRegisterSessionNotification,
    WTSSessionInfoEx, WTSUnRegisterSessionNotification,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, NotifyServiceStatusChangeW, OpenSCManagerW, OpenServiceW, SC_MANAGER_CONNECT,
    SERVICE_NOTIFY_2W, SERVICE_NOTIFY_RUNNING, SERVICE_NOTIFY_STATUS_CHANGE, SERVICE_NOTIFY_STOPPED,
    SERVICE_QUERY_STATUS,
};
use windows_sys::Win32::System::Threading::{INFINITE, WaitForSingleObjectEx};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetMessageW, GetWindowLongPtrW,
    HWND_MESSAGE, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SetWindowLongPtrW, WM_CLOSE, WM_DESTROY,
    WM_WTSSESSION_CHANGE, WNDCLASSEXW, WTS_CONSOLE_CONNECT, WTS_CONSOLE_DISCONNECT, WTS_REMOTE_CONNECT,
    WTS_REMOTE_DISCONNECT, WTS_SESSION_LOCK, WTS_SESSION_LOGOFF, WTS_SESSION_UNLOCK,
};
use windows_sys::core::GUID;
use wsa_core::config::PRODUCT;
use wsa_win::wide::to_wide_z;

use crate::log;
use crate::session::{SessionState, Signal};
use crate::sys::Event;

/// `GUID_DEVINTERFACE_BIOMETRIC_READER` (winbio_ioctl.h).
const BIOMETRIC_READER: GUID = GUID::from_u128(0xe2b5183a_99ea_4cc3_ad6b_80ca8d715b80);

/// Sets a [`Signal`] on every change that may matter to Windows Hello, until dropped.
#[derive(Debug)]
pub struct HelloChangeWatch {
    device: HCMNOTIFICATION,
    service: Option<(Arc<Event>, JoinHandle<()>)>,
    /// What the callbacks' context points to: dropped after both watches have ended.
    _changed: Arc<Signal>,
}

impl HelloChangeWatch {
    /// Starts watching.
    #[must_use]
    pub fn new(changed: &Arc<Signal>) -> Self {
        let filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
            u: CM_NOTIFY_FILTER_0 {
                DeviceInterface: CM_NOTIFY_FILTER_0_0 {
                    ClassGuid: BIOMETRIC_READER,
                },
            },
            ..CM_NOTIFY_FILTER::default()
        };
        let mut device: HCMNOTIFICATION = HCMNOTIFICATION::default();
        // SAFETY: a filled filter; the context is the Signal that `self` keeps until the callback is
        // unregistered; `device` receives the registration.
        let status = unsafe {
            CM_Register_Notification(
                &raw const filter,
                Arc::as_ptr(changed).cast(),
                Some(on_device),
                &raw mut device,
            )
        };
        if status != CR_SUCCESS {
            device = HCMNOTIFICATION::default();
        }
        let service = Event::new().ok().map(Arc::new).map(|stop| {
            let (stopped, signal) = (Arc::clone(&stop), Arc::clone(changed));
            (stop, std::thread::spawn(move || watch_service(&stopped, &signal)))
        });
        Self {
            device,
            service,
            _changed: Arc::clone(changed),
        }
    }
}

impl Drop for HelloChangeWatch {
    fn drop(&mut self) {
        if self.device != HCMNOTIFICATION::default() {
            // SAFETY: the registration made in `new`; returns once no callback runs any more.
            unsafe { CM_Unregister_Notification(self.device) };
        }
        if let Some((stop, thread)) = self.service.take() {
            stop.set();
            let _ = thread.join();
        }
    }
}

unsafe extern "system" fn on_device(
    _: HCMNOTIFICATION,
    context: *const c_void,
    _: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    // SAFETY: the Signal given to CM_Register_Notification, alive until it is unregistered.
    unsafe { &*context.cast::<Signal>() }.set();
    0 // ERROR_SUCCESS
}

unsafe extern "system" fn on_service(parameter: *const c_void) {
    // SAFETY: the SERVICE_NOTIFY_2W of `watch_service`, whose context is its live Signal; the call
    // runs on that thread, inside its alertable wait.
    unsafe { &*(*parameter.cast::<SERVICE_NOTIFY_2W>()).pContext.cast::<Signal>() }.set();
}

/// The Windows Biometric Service, until `stop` is set. Opening it can fail (a Windows without it):
/// then only the readers are watched.
fn watch_service(stop: &Event, changed: &Signal) {
    let name = to_wide_z("WbioSrvc");
    // SAFETY: the local computer and its active database.
    let manager = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return;
    }
    // SAFETY: a live manager handle and a NUL-terminated name.
    let service = unsafe { OpenServiceW(manager, name.as_ptr(), SERVICE_QUERY_STATUS) };
    // Outside the loop: a pending notification keeps its address until it runs or the service's
    // handle is closed.
    let mut notify = Box::new(SERVICE_NOTIFY_2W::default());
    while !service.is_null() {
        *notify = SERVICE_NOTIFY_2W {
            dwVersion: SERVICE_NOTIFY_STATUS_CHANGE,
            pfnNotifyCallback: Some(on_service),
            pContext: std::ptr::from_ref(changed).cast_mut().cast(),
            ..SERVICE_NOTIFY_2W::default()
        };
        // SAFETY: a live service handle; `notify` outlives the registration (see above).
        let status = unsafe {
            NotifyServiceStatusChangeW(
                service,
                SERVICE_NOTIFY_RUNNING | SERVICE_NOTIFY_STOPPED,
                &raw const *notify,
            )
        };
        if status != 0 {
            break;
        }
        // SAFETY: a live event handle; alertable, so the notification can run.
        if unsafe { WaitForSingleObjectEx(stop.raw(), INFINITE, 1) } == 0 {
            break; // WAIT_OBJECT_0: stop. Otherwise the notification ran: register again.
        }
    }
    // SAFETY: handles opened above, closed once; closing the service's cancels its notification,
    // and this thread does not wait alertably any more.
    unsafe {
        if !service.is_null() {
            CloseServiceHandle(service);
        }
        CloseServiceHandle(manager);
    }
}

/// Whether this Windows session is locked now (`QuerySessionLocked`, `WTSSessionInfoEx`); `None` when
/// Windows does not tell.
#[must_use]
pub fn query_session_locked() -> Option<bool> {
    let mut info: *mut WTSINFOEXW = std::ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: this server and session; `info` receives a block that WTSFreeMemory frees.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            (&raw mut info).cast(),
            &raw mut bytes,
        )
    };
    if ok == 0 || info.is_null() {
        return None;
    }
    let mut locked = None;
    if bytes as usize >= size_of::<WTSINFOEXW>() {
        // SAFETY: `info` is a WTSINFOEXW (its size was checked); the union's only member is level 1.
        let (level, flags) = unsafe { ((*info).Level, (*info).Data.WTSInfoExLevel1.SessionFlags) };
        if level == 1 {
            locked = match flags.cast_unsigned() {
                WTS_SESSIONSTATE_LOCK => Some(true),
                WTS_SESSIONSTATE_UNLOCK => Some(false),
                _ => None,
            };
        }
    }
    // SAFETY: the block from WTSQuerySessionInformationW, not used any more.
    unsafe { WTSFreeMemory(info.cast()) };
    locked
}

/// Watches this Windows session on a thread with a message-only window, until dropped.
#[derive(Debug)]
pub struct SessionLockWatch {
    /// The window, 0 once it is gone.
    window: Arc<AtomicIsize>,
    thread: Option<JoinHandle<()>>,
}

impl SessionLockWatch {
    /// Starts watching for `state`; returns once the notifications arrive, or cannot.
    #[must_use]
    pub fn start(state: &Arc<SessionState>) -> Self {
        let window = Arc::new(AtomicIsize::new(0));
        let (ready, started) = mpsc::channel();
        let thread = {
            let (state, window) = (Arc::clone(state), Arc::clone(&window));
            std::thread::spawn(move || run_session_window(&state, &window, &ready))
        };
        let _ = started.recv(); // an error: the thread ended without a window
        Self {
            window,
            thread: Some(thread),
        }
    }
}

impl Drop for SessionLockWatch {
    fn drop(&mut self) {
        let window = self.window.load(Ordering::SeqCst);
        if window != 0 {
            // SAFETY: a window of the thread joined below; a message to a window that is gone fails.
            unsafe { PostMessageW(window as HWND, WM_CLOSE, 0, 0) };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

unsafe extern "system" fn session_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_WTSSESSION_CHANGE => {
            // SAFETY: our own window; the value is null or the state below.
            let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const SessionState;
            // SAFETY: null, or the SessionState that `run_session_window` holds while the window lives.
            if let Some(state) = unsafe { state.as_ref() } {
                session_changed(state, u32::try_from(wparam).unwrap_or(0));
            }
            0
        }
        WM_CLOSE => {
            // SAFETY: our own window, on its thread.
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            // SAFETY: our own window, on its thread.
            unsafe {
                WTSUnRegisterSessionNotification(hwnd);
                PostQuitMessage(0);
            }
            0
        }
        // SAFETY: the message as it came.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// One session notification.
fn session_changed(state: &SessionState, change: u32) {
    match change {
        WTS_SESSION_LOCK | WTS_SESSION_LOGOFF | WTS_CONSOLE_DISCONNECT | WTS_REMOTE_DISCONNECT => {
            log!("hello: Windows locked or left, a remembered verification is forgotten");
            state.left();
        }
        WTS_SESSION_UNLOCK => state.set_locked(Some(false)),
        // Back through the lock screen or not.
        WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT => state.set_locked(query_session_locked()),
        _ => {}
    }
}

fn run_session_window(state: &Arc<SessionState>, window: &AtomicIsize, ready: &mpsc::Sender<()>) {
    let name = to_wide_z(&format!("{PRODUCT}.HelloLockWatch"));
    // SAFETY: this executable's module.
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(session_proc),
        hInstance: instance,
        lpszClassName: name.as_ptr(),
        ..WNDCLASSEXW::default()
    };
    // SAFETY: a filled class whose name outlives the call; registered already when the bridge runs
    // again, which fails harmlessly.
    unsafe { RegisterClassExW(&raw const class) };
    // SAFETY: the class above, a message-only window without title, menu or creation data.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            name.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        log!("hello: no window for session notifications, Windows Hello is never remembered");
        return;
    }
    // SAFETY: our own window; the state outlives it, as this function holds it until the loop ends.
    unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, Arc::as_ptr(state) as isize) };
    // SAFETY: our own window.
    if unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } == 0 {
        log!(
            "hello: no session notifications (error {}), Windows Hello is never remembered",
            wsa_win::error::last_error()
        );
        // SAFETY: our own window, on its thread.
        unsafe { DestroyWindow(hwnd) };
        return;
    }
    window.store(hwnd as isize, Ordering::SeqCst);
    // After registering: a change from here on is in this thread's queue, and is seen after this.
    state.set_locked(query_session_locked());
    state.set_watched(true);
    let _ = ready.send(());
    let mut msg = MSG::default();
    // SAFETY: `msg` receives this thread's messages and is handed on unchanged.
    unsafe {
        while GetMessageW(&raw mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&raw const msg);
        }
    }
    window.store(0, Ordering::SeqCst);
    state.set_watched(false); // nothing carries over to the next watch
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_hyperv::StopSource;

    #[test]
    fn notifications_drive_the_state() {
        let state = SessionState::new();
        state.set_locked(Some(false));
        for change in [
            WTS_SESSION_LOCK,
            WTS_SESSION_LOGOFF,
            WTS_CONSOLE_DISCONNECT,
            WTS_REMOTE_DISCONNECT,
        ] {
            let before = state.lock_epoch();
            session_changed(&state, change);
            assert_eq!((state.locked(), state.lock_epoch()), (Some(true), before + 1));
            session_changed(&state, WTS_SESSION_UNLOCK);
            assert_eq!((state.locked(), state.lock_epoch()), (Some(false), before + 1));
        }
        session_changed(&state, 0xFFFF);
        assert_eq!(state.locked(), Some(false));
    }

    #[test]
    fn the_session_watch_starts_and_stops() {
        // Twice: the window class is registered already the second time.
        for _ in 0..2 {
            let state = Arc::new(SessionState::new());
            let watch = SessionLockWatch::start(&state);
            if state.lock_watched() {
                // The window is ours: a lock as Windows posts it.
                let hwnd = watch.window.load(Ordering::SeqCst) as HWND;
                let epoch = state.lock_epoch();
                // SAFETY: the watch's live window; the message carries no pointer.
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
                        hwnd,
                        WM_WTSSESSION_CHANGE,
                        WTS_SESSION_LOCK as WPARAM,
                        0,
                    )
                };
                assert_eq!((state.locked(), state.lock_epoch()), (Some(true), epoch + 1));
            }
            drop(watch);
            assert!(!state.lock_watched());
            assert_eq!(state.locked(), None);
        }
    }

    #[test]
    fn the_hello_watch_starts_and_stops() {
        for _ in 0..5 {
            let changed = Arc::new(Signal::new(false));
            let watch = HelloChangeWatch::new(&changed);
            drop(watch);
            changed.set();
            assert!(changed.wait(&StopSource::new().token()));
        }
    }
}
