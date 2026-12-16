// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Classic (BR/EDR) discovery through Windows: `legacy/src/bluetooth/Inquiry.cpp`. A device
//! watcher on Bluetooth association endpoints makes the adapter run an inquiry, and also lists the
//! devices already paired with Windows that are in reach (connected or seen). Android gets them as
//! inquiry results.

use std::sync::Arc;

use windows::Devices::Bluetooth::BluetoothDevice;
use windows::Devices::Enumeration::DeviceInformation;
use windows_core::HSTRING;
use wsa_bt_stack::inquiry::{DiscoveredDevice, SERVICE_BITS, clamp_rssi, class_of_device};
use wsa_core::hooks::log;

use super::error_text;
use super::watcher::{self, Change, Watcher, flag, number, word};
use crate::platform::Callback;

/// The device as Android sees it; `None` when it has no address or is out of reach.
fn discovered(info: &DeviceInformation) -> windows_core::Result<Option<DiscoveredDevice>> {
    let Some(address) = watcher::address(info) else {
        return Ok(None);
    };
    let name = info.Name()?.to_string_lossy();
    let paired = info.Pairing()?.IsPaired()?;
    let signal = number(info, watcher::SIGNAL);
    // A device paired with Windows is listed whether or not it is in reach; Android sees only the
    // ones Windows reaches (connected, or found by this inquiry).
    if paired && !flag(info, watcher::CONNECTED) && !flag(info, watcher::PRESENT) && signal.is_none() {
        log(&format!(
            "inquiry: {address:012X} \"{name}\" is paired with Windows but not in reach"
        ));
        return Ok(None);
    }
    let services = SERVICE_BITS
        .iter()
        .filter(|(_, name)| flag(info, &watcher::service_property(name)))
        .map(|(bit, _)| *bit);
    let class_of_device = class_of_device(word(info, watcher::MAJOR), word(info, watcher::MINOR), services);
    Ok(Some(DiscoveredDevice {
        address,
        class_of_device,
        rssi: signal.map_or(DiscoveredDevice::default().rssi, clamp_rssi),
        name: name.into_bytes(),
        paired,
    }))
}

/// Paired and unpaired classic devices; the unpaired selector makes Windows run an inquiry.
fn selector() -> windows_core::Result<HSTRING> {
    let paired = BluetoothDevice::GetDeviceSelectorFromPairingState(true)?.to_string_lossy();
    let unpaired = BluetoothDevice::GetDeviceSelectorFromPairingState(false)?.to_string_lossy();
    Ok(format!("({paired}) OR ({unpaired})").into())
}

/// The device search.
pub(super) struct Inquiry {
    found: Callback<DiscoveredDevice>,
    watcher: Option<Watcher>,
}

impl Inquiry {
    pub(super) fn new(found: Callback<DiscoveredDevice>) -> Self {
        Self { found, watcher: None }
    }

    fn watch(&self) -> windows_core::Result<Watcher> {
        let mut properties: Vec<String> = [
            watcher::ADDRESS,
            watcher::CONNECTED,
            watcher::PRESENT,
            watcher::SIGNAL,
            watcher::MAJOR,
            watcher::MINOR,
        ]
        .map(str::to_owned)
        .into();
        properties.extend(SERVICE_BITS.iter().map(|(_, name)| watcher::service_property(name)));
        let found = Arc::clone(&self.found);
        Watcher::start(&selector()?, &properties, move |change, _| {
            if let Change::Device(info) = change
                && let Ok(Some(device)) = discovered(info)
            {
                found(device);
            }
        })
    }

    pub(super) fn start(&mut self) {
        if self.watcher.is_some() {
            return;
        }
        match self.watch() {
            Ok(watcher) => {
                self.watcher = Some(watcher);
                log("inquiry: started");
            }
            Err(error) => log(&format!("inquiry: cannot start: {}", error_text(&error))),
        }
    }

    pub(super) fn stop(&mut self) {
        if self.watcher.take().is_some() {
            log("inquiry: stopped");
        }
    }
}
