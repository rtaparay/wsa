// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Hyper-V socket service registration of early test builds (`RemoveLegacyServiceRegistration`
//! of `legacy/src/host/Guest.cpp`).
#![allow(unsafe_code)]

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RegDeleteKeyW, RegDeleteTreeW};
use wsa_proto::vsock::service_guid;

use crate::sys::wide;

/// Where Windows keeps the registration of the Hyper-V socket service of vsock `port` (under
/// `HKEY_LOCAL_MACHINE`; the GUID in braces as `StringFromGUID2` writes it).
#[must_use]
pub fn legacy_service_key(port: u32) -> String {
    format!(
        "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Virtualization\\GuestCommunicationServices\\{{{}}}",
        service_guid(port)
    )
}

/// Removes the Hyper-V socket service registration that test builds of 2026-11-20 made for
/// listening on the host (total removal of WSA-Rust); true when there was one. Administrator.
pub fn remove_legacy_service_registration(port: u32) -> bool {
    let key = wide(&legacy_service_key(port));
    // SAFETY: a predefined root key and a NUL-terminated subkey path that outlives the call.
    if unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, key.as_ptr()) } != ERROR_SUCCESS {
        return false;
    }
    // SAFETY: as above; RegDeleteTreeW leaves the key itself, which goes here.
    unsafe { RegDeleteKeyW(HKEY_LOCAL_MACHINE, key.as_ptr()) };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_of_the_bluetooth_port() {
        assert_eq!(
            legacy_service_key(0x5753_4254),
            "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Virtualization\\GuestCommunicationServices\\{57534254-FACB-11E6-BD58-64006A7986D3}"
        );
    }

    #[test]
    fn nothing_to_remove() {
        // A port no build ever registered: nothing there (or no rights), false.
        assert!(!remove_legacy_service_registration(0x7E57_0001));
    }
}
