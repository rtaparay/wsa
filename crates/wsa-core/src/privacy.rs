// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Windows' privacy switches for WSA's microphone and camera (port of
//! `legacy/src/install/Privacy.{h,cpp}`). Windows keeps the consent in its CapabilityAccessManager
//! store and mirrors it in the registry (ConsentStore), which is read here; a write there changes
//! nothing.
#![allow(unsafe_code)]

use crate::config::PACKAGE_FAMILY;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};
use wsa_hyperv::StopToken;
use wsa_win::handle::{RegKey, RegRoot};

const CONSENT_STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Device {
    Microphone,
    Camera,
}

const DEVICES: [Device; 2] = [Device::Microphone, Device::Camera];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Access {
    Allowed,
    /// Windows asks when WSA first uses it.
    Ask,
    /// The switch for WSA is off.
    BlockedForWsa,
    /// "Let apps access your microphone" (camera) is off for this user.
    BlockedForApps,
    /// Off for every user of this PC, or by a policy.
    BlockedOnPc,
    /// WSA was never registered for this user.
    Unknown,
}

/// Blocked one way or another.
#[must_use]
pub fn blocked(access: Access) -> bool {
    matches!(
        access,
        Access::BlockedForWsa | Access::BlockedForApps | Access::BlockedOnPc
    )
}

fn consent_key(device: Device) -> String {
    format!(
        "{CONSENT_STORE}{}",
        match device {
            Device::Microphone => "microphone",
            Device::Camera => "webcam",
        }
    )
}

/// The decision of `DeviceAccess` from what the registry says: the policy (1 force allow, 2 force
/// deny), the machine's and the user's consent for apps, and the consent for WSA ("Allow", "Deny",
/// "Prompt" or empty).
#[must_use]
pub fn decide(policy: u32, machine: &str, user: &str, wsa: &str) -> Access {
    if policy == 1 {
        return Access::Allowed;
    }
    if policy == 2 || machine == "Deny" {
        return Access::BlockedOnPc;
    }
    if user == "Deny" {
        return Access::BlockedForApps;
    }
    match wsa {
        "Allow" => Access::Allowed,
        "Deny" => Access::BlockedForWsa,
        "Prompt" => Access::Ask,
        _ => Access::Unknown,
    }
}

/// The access WSA has to `device` (`DeviceAccess`).
#[must_use]
pub fn device_access(device: Device) -> Access {
    let policy = crate::reg::dword_value(
        RegRoot::LocalMachine,
        r"Software\Policies\Microsoft\Windows\AppPrivacy",
        match device {
            Device::Microphone => "LetAppsAccessMicrophone",
            Device::Camera => "LetAppsAccessCamera",
        },
    )
    .unwrap_or(0);
    let key = consent_key(device);
    let consent = |root, path: &str| crate::reg::sz_value(root, path, "Value");
    decide(
        policy,
        &consent(RegRoot::LocalMachine, &key),
        &consent(RegRoot::CurrentUser, &key),
        &consent(RegRoot::CurrentUser, &format!(r"{key}\{PACKAGE_FAMILY}")),
    )
}

/// The page of Windows' Settings with the device's switches (`SettingsPage`).
#[must_use]
pub fn settings_page(device: Device) -> &'static str {
    match device {
        Device::Microphone => "ms-settings:privacy-microphone",
        Device::Camera => "ms-settings:privacy-webcam",
    }
}

struct Event(HANDLE);

impl Event {
    fn new(manual: bool) -> Option<Self> {
        // SAFETY: an unnamed event with default security.
        let handle = unsafe { CreateEventW(std::ptr::null(), i32::from(manual), 0, std::ptr::null()) };
        (!handle.is_null()).then_some(Self(handle))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: an event created above and owned here.
        unsafe { CloseHandle(self.0) };
    }
}

/// Until `stop`: calls the host's change notice (`hooks::set_host_changed`) whenever Windows changes
/// this user's consent for the microphone or camera (`WatchDeviceAccess`).
pub fn watch_device_access(stop: &StopToken) {
    let Some(stopped) = Event::new(true) else { return };
    let raw = stopped.0 as usize;
    let _on_stop = stop.on_stop(move || {
        // SAFETY: the event outlives the guard, which is dropped (and the callback deregistered)
        // before the event is closed.
        unsafe { SetEvent(raw as HANDLE) };
    });
    let mut keys: Vec<(RegKey, Event)> = Vec::new();
    for device in DEVICES {
        let Some(changed) = Event::new(false) else { continue };
        let Some(key) = crate::reg::open(RegRoot::CurrentUser, &consent_key(device), crate::reg::NOTIFY) else {
            continue;
        };
        if crate::reg::notify_change(&key, changed.0, true, true) {
            keys.push((key, changed));
        }
    }
    if keys.is_empty() {
        return; // nothing to watch: no consent store for this user
    }
    let mut waits = vec![stopped.0];
    waits.extend(keys.iter().map(|(_, e)| e.0));
    loop {
        // SAFETY: up to three open event handles.
        let r = unsafe { WaitForMultipleObjects(waits.len() as u32, waits.as_ptr(), 0, INFINITE) };
        if r == WAIT_OBJECT_0 || r >= WAIT_OBJECT_0 + waits.len() as u32 {
            break; // stopped, or the wait failed
        }
        let (key, event) = &keys[(r - WAIT_OBJECT_0 - 1) as usize];
        let _ = crate::reg::notify_change(key, event.0, true, true); // again before reading
        crate::hooks::host_changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decisions_in_order() {
        assert_eq!(decide(1, "Deny", "Deny", "Deny"), Access::Allowed);
        assert_eq!(decide(2, "", "", "Allow"), Access::BlockedOnPc);
        assert_eq!(decide(0, "Deny", "", "Allow"), Access::BlockedOnPc);
        assert_eq!(decide(0, "Allow", "Deny", "Allow"), Access::BlockedForApps);
        assert_eq!(decide(0, "", "", "Allow"), Access::Allowed);
        assert_eq!(decide(0, "", "", "Deny"), Access::BlockedForWsa);
        assert_eq!(decide(0, "", "", "Prompt"), Access::Ask);
        assert_eq!(decide(0, "", "", ""), Access::Unknown);
        assert!(blocked(Access::BlockedForWsa) && !blocked(Access::Ask));
        assert_eq!(settings_page(Device::Camera), "ms-settings:privacy-webcam");
    }

    #[test]
    fn watch_ends_on_stop() {
        let source = wsa_hyperv::StopSource::new();
        let token = source.token();
        let worker = std::thread::spawn(move || watch_device_access(&token));
        std::thread::sleep(std::time::Duration::from_millis(100));
        source.request_stop();
        worker.join().unwrap();
        let _ = device_access(Device::Microphone);
    }
}
