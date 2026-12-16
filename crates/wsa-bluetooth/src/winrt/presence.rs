// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The classic audio devices that Windows has connected (#12): `legacy/src/bluetooth/Presence.cpp`.
//! A lasting device watcher on the Bluetooth association endpoints paired with Windows reports
//! their set whenever a connection comes or goes (System.Devices.Aep.IsConnected), event-driven.
//! The controller hands the set to Android, whose A2DP service counts the ones bonded with Android
//! as connected, so that companion apps (Sennheiser Smart Control and the like) find their
//! headphones; the audio stays with Windows.

use std::sync::{Mutex, PoisonError};

use windows::Devices::Bluetooth::BluetoothDevice;
use windows::Devices::Enumeration::DeviceInformation;
use wsa_core::hooks::log;

use super::error_text;
use super::watcher::{self, Change, Devices, Watcher, flag, word};
use crate::platform::Callback;

const MAJOR_AUDIO_VIDEO: u16 = 0x04;

/// When the set is worth a report: once after the first full list, then when it changes.
#[derive(Debug, Default)]
struct Reported(Option<Vec<u64>>);

impl Reported {
    /// `now`, sorted, when it has to be reported. `enumerated`: the first full list has just come.
    fn update(&mut self, enumerated: bool, mut now: Vec<u64>) -> Option<Vec<u64>> {
        now.sort_unstable();
        if !enumerated && self.0.as_ref().is_none_or(|last| *last == now) {
            return None;
        }
        self.0 = Some(now.clone());
        Some(now)
    }
}

/// The address of a connected audio device.
fn connected_audio(info: &DeviceInformation) -> Option<u64> {
    let connected = flag(info, watcher::CONNECTED)
        && (word(info, watcher::MAJOR) & 0x1F == MAJOR_AUDIO_VIDEO || flag(info, &watcher::service_property("Audio")));
    if connected { watcher::address(info) } else { None }
}

fn compute(devices: &Devices) -> Vec<u64> {
    devices.values().filter_map(connected_audio).collect()
}

/// Reports the connected audio devices to `changed` until the watcher is dropped.
pub(super) fn start(changed: Callback<Vec<u64>>) -> Option<Watcher> {
    let properties = [
        watcher::ADDRESS.to_owned(),
        watcher::CONNECTED.to_owned(),
        watcher::MAJOR.to_owned(),
        watcher::service_property("Audio"),
    ];
    let reported = Mutex::new(Reported::default());
    let watcher = BluetoothDevice::GetDeviceSelectorFromPairingState(true).and_then(|selector| {
        Watcher::start(&selector, &properties, move |change, devices| {
            let enumerated = matches!(change, Change::Enumerated);
            let report = reported
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .update(enumerated, compute(devices));
            if let Some(now) = report {
                changed(now);
            }
        })
    });
    watcher
        .inspect_err(|error| {
            log(&format!(
                "presence: cannot watch Windows' connections: {}",
                error_text(error)
            ));
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_set_is_reported_once_full_and_when_it_changes() {
        let mut reported = Reported::default();
        assert_eq!(reported.update(false, vec![2]), None); // the first list is still coming
        assert_eq!(reported.update(true, vec![2, 1]), Some(vec![1, 2]));
        assert_eq!(reported.update(false, vec![1, 2]), None);
        assert_eq!(reported.update(false, vec![2]), Some(vec![2]));
        assert_eq!(reported.update(false, vec![]), Some(vec![]));
        assert_eq!(reported.update(false, vec![]), None);
        assert_eq!(Reported::default().update(true, vec![]), Some(vec![]));
    }
}
