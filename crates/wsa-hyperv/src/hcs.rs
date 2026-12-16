// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Host Compute Service (`computecore.dll`, Windows SDK `computecore.h`): the compute system
//! list and the watch on the end of WSA's VM (`ComputeSystemsJson` and `VmExitWatch` of
//! `legacy/src/host/Guest.cpp`).
#![allow(unsafe_code)]

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use windows_sys::Win32::Foundation::GENERIC_ALL;
use windows_sys::Win32::System::HostComputeSystem::{
    HCS_EVENT, HCS_SYSTEM, HcsCloseComputeSystem, HcsCloseOperation, HcsCreateOperation, HcsEnumerateComputeSystems,
    HcsEventOptionNone, HcsEventServiceDisconnect, HcsEventSystemExited, HcsOpenComputeSystem,
    HcsSetComputeSystemCallback, HcsTerminateComputeSystem, HcsWaitForOperationResult,
};
use wsa_proto::vsock::Guid;

use crate::sys::{Event, LocalWide, from_wide_ptr, wide};

/// A failed Host Compute Service call: the `HRESULT` it returned (`E_ACCESSDENIED` 0x80070005
/// without administrator rights), or 0 when no operation could be created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HcsError {
    /// The failing `HRESULT` (as unsigned), 0 when `HcsCreateOperation` returned nothing.
    pub hresult: u32,
}

impl fmt::Display for HcsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.hresult == 0 {
            f.write_str("Host Compute Service: no operation could be created")
        } else {
            write!(f, "Host Compute Service: error 0x{:08X}", self.hresult)
        }
    }
}

impl std::error::Error for HcsError {}

/// An HCS operation handle, closed on drop.
struct Operation(windows_sys::Win32::System::HostComputeSystem::HCS_OPERATION);

impl Operation {
    fn new() -> Result<Self, HcsError> {
        // SAFETY: no context, no completion callback: a synchronous operation.
        let op = unsafe { HcsCreateOperation(std::ptr::null(), None) };
        if op.is_null() {
            Err(HcsError { hresult: 0 })
        } else {
            Ok(Self(op))
        }
    }

    /// `HcsWaitForOperationResult`: the result document, or the failing HRESULT.
    fn wait(&self, timeout_ms: u32) -> Result<String, HcsError> {
        let mut result = LocalWide::null();
        // SAFETY: a live operation; `result.0` receives a LocalAlloc'd string that `result` frees.
        let hr = unsafe { HcsWaitForOperationResult(self.0, timeout_ms, &raw mut result.0) };
        if hr < 0 {
            Err(HcsError { hresult: hr as u32 })
        } else {
            Ok(result.text())
        }
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        // SAFETY: the operation is owned here and closed once.
        unsafe { HcsCloseOperation(self.0) };
    }
}

/// Raw summary of all compute systems (`HcsEnumerateComputeSystems`, 10 s at most): a JSON array.
/// Needs administrator rights; diagnostics (`WSA-Rust.exe` CLI) and [`crate::find_wsa_vm`].
///
/// The C++ returned an empty string on any failure; this returns the HRESULT instead.
pub fn compute_systems_json() -> Result<String, HcsError> {
    let op = Operation::new()?;
    // SAFETY: no query (all systems); a live operation.
    let hr = unsafe { HcsEnumerateComputeSystems(std::ptr::null(), op.0) };
    if hr < 0 {
        return Err(HcsError { hresult: hr as u32 });
    }
    op.wait(10_000)
}

/// What the HCS callback shares with the watch: kept in a `Box` whose address is the context.
struct Shared {
    event: Arc<Event>,
    detail: Mutex<String>,
}

/// Signals `event` when the compute system ends (HCS notification). Without access to the system
/// ([`VmExitWatch::watching`] false) the caller looks at the VM list instead.
pub(crate) struct VmExitWatch {
    system: HCS_SYSTEM,
    shared: Box<Shared>,
}

impl VmExitWatch {
    pub(crate) fn new(id: &Guid, event: Arc<Event>) -> Self {
        let shared = Box::new(Shared {
            event,
            detail: Mutex::new(String::new()),
        });
        let bare = wide(&id.to_string()); // HCS ids have no braces
        let mut system: HCS_SYSTEM = std::ptr::null_mut();
        // SAFETY: `bare` is a NUL-terminated id; `system` receives the handle.
        if unsafe { HcsOpenComputeSystem(bare.as_ptr(), GENERIC_ALL, &raw mut system) } < 0 {
            return Self {
                system: std::ptr::null_mut(),
                shared,
            };
        }
        let context: *const Shared = &raw const *shared;
        // SAFETY: `system` is open; `context` points into a Box that outlives the handle (Drop
        // closes the system, which ends the callbacks, before the Box is freed).
        if unsafe { HcsSetComputeSystemCallback(system, HcsEventOptionNone, context.cast(), Some(on_event)) } < 0 {
            // SAFETY: opened above, closed once.
            unsafe { HcsCloseComputeSystem(system) };
            system = std::ptr::null_mut();
        }
        Self { system, shared }
    }

    pub(crate) fn watching(&self) -> bool {
        !self.system.is_null()
    }

    /// What HCS said about the end, once the event is set: "exited" with the notification's
    /// SystemExitStatus document, or the compute service's disconnection; empty before that.
    pub(crate) fn exit_detail(&self) -> String {
        self.shared
            .detail
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Ends the compute system at once (like a power cut); its end is then notified as usual.
    pub(crate) fn terminate(&self) -> bool {
        let Ok(op) = Operation::new() else { return false };
        // SAFETY: a live system handle and operation; no options document.
        let hr = unsafe { HcsTerminateComputeSystem(self.system, op.0, std::ptr::null()) };
        hr >= 0 && op.wait(15_000).is_ok()
    }
}

impl Drop for VmExitWatch {
    fn drop(&mut self) {
        if !self.system.is_null() {
            // SAFETY: opened in `new`, closed once; this also ends the callbacks, so `shared` may go.
            unsafe { HcsCloseComputeSystem(self.system) };
        }
    }
}

/// The text a notification leaves in the watch (`OnEvent`): only the first one counts.
pub(crate) fn exit_text(exited: bool, data: &str) -> String {
    let mut detail = String::from(if exited {
        "exited"
    } else {
        "lost: the compute service disconnected"
    });
    if !data.is_empty() {
        detail.push_str(", ");
        detail.push_str(data);
    }
    detail
}

unsafe extern "system" fn on_event(event: *const HCS_EVENT, context: *const core::ffi::c_void) {
    // SAFETY: HCS passes a valid event for the duration of the call (or null, checked).
    let Some(event) = (unsafe { event.as_ref() }) else {
        return;
    };
    if event.Type != HcsEventSystemExited && event.Type != HcsEventServiceDisconnect {
        return;
    }
    // SAFETY: `context` is the `Shared` registered in `VmExitWatch::new`, alive until the system
    // handle is closed, which waits for running callbacks.
    let shared = unsafe { &*context.cast::<Shared>() };
    {
        let mut detail = shared.detail.lock().unwrap_or_else(PoisonError::into_inner);
        if detail.is_empty() {
            // SAFETY: EventData is null or a NUL-terminated string valid during the callback.
            let data = unsafe { from_wide_ptr(event.EventData) };
            *detail = exit_text(event.Type == HcsEventSystemExited, &data);
        }
    }
    shared.event.set();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_text_as_the_cpp() {
        assert_eq!(exit_text(true, ""), "exited");
        assert_eq!(
            exit_text(true, r#"{"Status":-2147023895}"#),
            r#"exited, {"Status":-2147023895}"#
        );
        assert_eq!(exit_text(false, ""), "lost: the compute service disconnected");
    }

    #[test]
    fn enumeration_without_admin_reports_cleanly() {
        // Administrator: a JSON array. Otherwise an HRESULT (E_ACCESSDENIED), never a panic.
        match compute_systems_json() {
            Ok(json) => assert!(json.is_empty() || json.trim_start().starts_with('[')),
            Err(e) => assert!(!e.to_string().is_empty()),
        }
    }

    #[test]
    fn watch_on_a_missing_system_is_not_watching() {
        let event = Arc::new(Event::new().unwrap());
        let nowhere = Guid {
            data1: 0xDEAD_BEEF,
            data2: 1,
            data3: 2,
            data4: [3; 8],
        };
        let watch = VmExitWatch::new(&nowhere, event);
        assert!(!watch.watching());
        assert!(watch.exit_detail().is_empty());
    }
}
