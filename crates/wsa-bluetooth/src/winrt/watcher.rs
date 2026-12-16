// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A device watcher on Bluetooth association endpoints, what
//! `legacy/src/bluetooth/Inquiry.cpp` and `Presence.cpp` had in common: the devices by ID, kept up
//! to date, and their properties.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use windows::Devices::Enumeration::{
    DeviceInformation, DeviceInformationKind, DeviceInformationUpdate, DeviceWatcher, DeviceWatcherStatus,
};
use windows::Foundation::Collections::IIterable;
use windows::Foundation::{IPropertyValue, TypedEventHandler};
use windows_core::{HSTRING, IInspectable, Interface as _};
use wsa_bt_stack::inquiry::parse_address;

pub(super) const ADDRESS: &str = "System.Devices.Aep.DeviceAddress";
pub(super) const CONNECTED: &str = "System.Devices.Aep.IsConnected";
pub(super) const PRESENT: &str = "System.Devices.Aep.IsPresent";
pub(super) const SIGNAL: &str = "System.Devices.Aep.SignalStrength";
pub(super) const MAJOR: &str = "System.Devices.Aep.Bluetooth.Cod.Major";
pub(super) const MINOR: &str = "System.Devices.Aep.Bluetooth.Cod.Minor";

/// The property with a service bit of the class of device.
pub(super) fn service_property(name: &str) -> String {
    format!("System.Devices.Aep.Bluetooth.Cod.Services.{name}")
}

fn property(info: &DeviceInformation, name: &str) -> Option<IPropertyValue> {
    info.Properties().ok()?.Lookup(&name.into()).ok()?.cast().ok()
}

/// A true boolean property.
pub(super) fn flag(info: &DeviceInformation, name: &str) -> bool {
    property(info, name).is_some_and(|v| v.GetBoolean().unwrap_or(false))
}

/// A `UInt16` property, 0 when there is none.
pub(super) fn word(info: &DeviceInformation, name: &str) -> u16 {
    property(info, name).and_then(|v| v.GetUInt16().ok()).unwrap_or(0)
}

/// An `Int32` property.
pub(super) fn number(info: &DeviceInformation, name: &str) -> Option<i32> {
    property(info, name)?.GetInt32().ok()
}

/// The device's address.
pub(super) fn address(info: &DeviceInformation) -> Option<u64> {
    parse_address(&property(info, ADDRESS)?.GetString().ok()?.to_string_lossy())
}

/// The devices Windows has listed, by ID.
pub(super) type Devices = BTreeMap<String, DeviceInformation>;

/// What a change was.
pub(super) enum Change<'a> {
    /// Added or updated.
    Device(&'a DeviceInformation),
    Removed,
    /// The first full list is in.
    Enumerated,
}

struct State<F> {
    /// Held while a change is reported, so reports come one after the other.
    devices: Mutex<Devices>,
    report: F,
    /// Cleared at the end: nothing is reported after it.
    live: Arc<AtomicBool>,
}

impl<F: Fn(Change<'_>, &Devices)> State<F> {
    fn change(&self, f: impl FnOnce(&mut Devices, &F) -> windows_core::Result<()>) -> windows_core::Result<()> {
        let mut devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        if self.live.load(Ordering::SeqCst) {
            f(&mut devices, &self.report)
        } else {
            Ok(())
        }
    }
}

#[derive(Default)]
struct Tokens {
    added: i64,
    updated: i64,
    removed: i64,
    enumerated: i64,
}

/// A running watcher; dropping it stops it.
pub(super) struct Watcher {
    watcher: DeviceWatcher,
    tokens: Tokens,
    live: Arc<AtomicBool>,
}

type Updates = TypedEventHandler<DeviceWatcher, DeviceInformationUpdate>;

impl Watcher {
    /// Watches the endpoints that `selector` matches, with `properties`. `report` runs on WinRT's
    /// threads, one call at a time; it must not stop the watcher.
    pub(super) fn start(
        selector: &HSTRING,
        properties: &[String],
        report: impl Fn(Change<'_>, &Devices) + Send + Sync + 'static,
    ) -> windows_core::Result<Self> {
        let properties: IIterable<HSTRING> = properties
            .iter()
            .map(|p| HSTRING::from(p.as_str()))
            .collect::<Vec<_>>()
            .into();
        let watcher = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(
            selector,
            &properties,
            DeviceInformationKind::AssociationEndpoint,
        )?;
        let live = Arc::new(AtomicBool::new(true));
        let state = Arc::new(State {
            devices: Mutex::default(),
            report,
            live: Arc::clone(&live),
        });
        // From here on dropping `this` takes the handlers off again (when a call below fails).
        let mut this = Self {
            watcher,
            tokens: Tokens::default(),
            live,
        };

        let s = Arc::clone(&state);
        let added = TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, info| {
            let info = info.ok()?;
            s.change(|devices, report| {
                devices.insert(info.Id()?.to_string_lossy(), info.clone());
                report(Change::Device(info), devices);
                Ok(())
            })
        });
        this.tokens.added = this.watcher.Added(&added)?;

        let s = Arc::clone(&state);
        let updated = Updates::new(move |_, update| {
            let update = update.ok()?;
            s.change(|devices, report| {
                if let Some(info) = devices.get(&update.Id()?.to_string_lossy()) {
                    info.Update(update)?;
                    report(Change::Device(info), devices);
                }
                Ok(())
            })
        });
        this.tokens.updated = this.watcher.Updated(&updated)?;

        let s = Arc::clone(&state);
        let removed = Updates::new(move |_, update| {
            let update = update.ok()?;
            s.change(|devices, report| {
                if devices.remove(&update.Id()?.to_string_lossy()).is_some() {
                    report(Change::Removed, devices);
                }
                Ok(())
            })
        });
        this.tokens.removed = this.watcher.Removed(&removed)?;

        let enumerated = TypedEventHandler::<DeviceWatcher, IInspectable>::new(move |_, _| {
            state.change(|devices, report| {
                report(Change::Enumerated, devices);
                Ok(())
            })
        });
        this.tokens.enumerated = this.watcher.EnumerationCompleted(&enumerated)?;

        this.watcher.Start()?;
        Ok(this)
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.live.store(false, Ordering::SeqCst);
        let _ = self.watcher.RemoveAdded(self.tokens.added);
        let _ = self.watcher.RemoveUpdated(self.tokens.updated);
        let _ = self.watcher.RemoveRemoved(self.tokens.removed);
        let _ = self.watcher.RemoveEnumerationCompleted(self.tokens.enumerated);
        if matches!(
            self.watcher.Status(),
            Ok(DeviceWatcherStatus::Started | DeviceWatcherStatus::EnumerationCompleted)
        ) {
            let _ = self.watcher.Stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;
    use wsa_win::com::ComApartment;

    /// A protocol nothing speaks: the watcher runs without any radio.
    #[test]
    fn a_watcher_reports_the_end_of_its_first_list() {
        let _com = ComApartment::mta();
        let selector = "System.Devices.Aep.ProtocolId:=\"{6f1c2f0a-5d4b-4c1e-9a43-0d6d2f5b7e11}\"";
        let properties = [ADDRESS.to_owned(), CONNECTED.to_owned(), service_property("Audio")];
        let (sender, changes) = mpsc::channel();
        let watcher = Watcher::start(&selector.into(), &properties, move |change, devices| {
            let _ = sender.send((matches!(change, Change::Enumerated), devices.len()));
        })
        .unwrap();
        assert_eq!(changes.recv_timeout(Duration::from_secs(60)), Ok((true, 0)));
        drop(watcher);
        assert!(changes.try_recv().is_err());
        assert_eq!(
            service_property("Audio"),
            "System.Devices.Aep.Bluetooth.Cod.Services.Audio"
        );
    }
}
