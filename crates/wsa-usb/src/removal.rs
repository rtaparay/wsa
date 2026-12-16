// WSA-Next © 2026 Marek Wesołowski - wesmar
//! PnP removal of an open device (`Removal` of `legacy/src/usb/Exporter.cpp`). It must end even an
//! idle serial session with no reads outstanding.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::Arc;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICEQUERYREMOVE, CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE,
    CM_NOTIFY_ACTION_DEVICEREMOVEPENDING, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE,
    CM_Register_Notification, CM_Unregister_Notification, CR_SUCCESS, HCMNOTIFICATION,
};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};

use crate::sys::Event;

/// A registration that sets `event` when the device is being removed. Deregistered on drop, which
/// waits for a running callback.
#[derive(Debug)]
pub(crate) struct Removal {
    registration: HCMNOTIFICATION,
    /// Alive until the registration is gone: the callback's context.
    event: Arc<Event>,
}

/// Whether `action` announces the end of the device.
fn ends(action: CM_NOTIFY_ACTION) -> bool {
    matches!(
        action,
        CM_NOTIFY_ACTION_DEVICEQUERYREMOVE
            | CM_NOTIFY_ACTION_DEVICEREMOVEPENDING
            | CM_NOTIFY_ACTION_DEVICEREMOVECOMPLETE
    )
}

unsafe extern "system" fn changed(
    _: HCMNOTIFICATION,
    context: *const c_void,
    action: CM_NOTIFY_ACTION,
    _: *const CM_NOTIFY_EVENT_DATA,
    _: u32,
) -> u32 {
    if ends(action) {
        // SAFETY: `context` points to the `Event` in the registration's `Arc`, which outlives it.
        unsafe { &*context.cast::<Event>() }.set();
    }
    ERROR_SUCCESS
}

impl Removal {
    /// Watches the device open as `file`.
    pub(crate) fn watch(file: HANDLE, event: Arc<Event>) -> Option<Self> {
        let mut filter = CM_NOTIFY_FILTER {
            cbSize: size_of::<CM_NOTIFY_FILTER>() as u32,
            FilterType: CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE,
            ..Default::default()
        };
        filter.u.DeviceHandle.hTarget = file;
        let mut registration: HCMNOTIFICATION = std::ptr::null_mut();
        // SAFETY: a complete filter; the context is the event kept alive by the returned value,
        // whose drop deregisters the callback first.
        let rc =
            unsafe { CM_Register_Notification(&filter, Arc::as_ptr(&event).cast(), Some(changed), &mut registration) };
        (rc == CR_SUCCESS).then_some(Self { registration, event })
    }
}

impl Drop for Removal {
    fn drop(&mut self) {
        // SAFETY: registered in `watch`, deregistered once, never from the callback itself.
        unsafe { CM_Unregister_Notification(self.registration) };
        debug_assert!(Arc::strong_count(&self.event) >= 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::wait_any;

    #[test]
    fn only_removal_sets_the_event() {
        let event = Event::manual().unwrap();
        let context = (&raw const event).cast();
        let set = || wait_any(&[event.raw()], 0).is_some();
        // 3: DEVICEQUERYREMOVEFAILED, 6: DEVICECUSTOMEVENT.
        for action in [0, 1, 3, 6] {
            // SAFETY: the context is a live `Event`.
            unsafe { changed(std::ptr::null_mut(), context, action, std::ptr::null(), 0) };
            assert!(!set(), "{action}");
        }
        for action in [2, 4, 5] {
            // SAFETY: as above.
            unsafe { changed(std::ptr::null_mut(), context, action, std::ptr::null(), 0) };
            assert!(set(), "{action}");
            event.reset();
        }
    }

    #[test]
    fn a_handle_that_is_no_device_is_refused() {
        let event = Arc::new(Event::manual().unwrap());
        assert!(Removal::watch(event.raw(), Arc::clone(&event)).is_none());
        assert_eq!(Arc::strong_count(&event), 1);
    }
}
