// WSA-Next © 2026 Marek Wesołowski - wesmar
//! LE advertisements from the PC's adapter: `legacy/src/bluetooth/Scanner.cpp`
//! (`BluetoothLEAdvertisementWatcher`). Works for any device in range - no pairing, no Windows
//! driver - and delivers the advertising data itself (manufacturer data, service data: what
//! scales, sensors and beacons broadcast).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementType, BluetoothLEAdvertisementWatcher,
    BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::{BluetoothAdapter, BluetoothAddressType};
use windows::Foundation::TypedEventHandler;
use wsa_bt_stack::hci;
use wsa_bt_stack::inquiry::clamp_rssi;
use wsa_bt_stack::scanner::{Advertisement, advertising_data};
use wsa_core::hooks::log;
use wsa_hyperv::StopToken;

use super::{bytes_of, error_text, wait};
use crate::platform::Callback;

/// The HCI legacy report type of an advertisement.
fn event_type(kind: BluetoothLEAdvertisementType, connectable: bool, scannable: bool) -> u8 {
    match kind {
        BluetoothLEAdvertisementType::ConnectableUndirected => hci::ADV_IND,
        BluetoothLEAdvertisementType::ConnectableDirected => hci::ADV_DIRECT_IND,
        BluetoothLEAdvertisementType::ScannableUndirected => hci::ADV_SCAN_IND,
        BluetoothLEAdvertisementType::NonConnectableUndirected => hci::ADV_NONCONN_IND,
        BluetoothLEAdvertisementType::ScanResponse => hci::SCAN_RSP,
        // Extended advertising, reported as the closest legacy type.
        _ if connectable => hci::ADV_IND,
        _ if scannable => hci::ADV_SCAN_IND,
        _ => hci::ADV_NONCONN_IND,
    }
}

fn advertisement(args: &BluetoothLEAdvertisementReceivedEventArgs) -> windows_core::Result<Advertisement> {
    let mut sections = Vec::new();
    for section in args.Advertisement()?.DataSections()? {
        sections.push((section.DataType()?, bytes_of(&section.Data()?)?));
    }
    Ok(Advertisement {
        address: args.BluetoothAddress()?,
        random_address: args.BluetoothAddressType()? == BluetoothAddressType::Random,
        event_type: event_type(args.AdvertisementType()?, args.IsConnectable()?, args.IsScannable()?),
        rssi: clamp_rssi(args.RawSignalStrengthInDBm()?.into()),
        data: advertising_data(sections.iter().map(|(kind, data)| (*kind, data.as_slice()))),
    })
}

struct Running {
    watcher: BluetoothLEAdvertisementWatcher,
    received: i64,
    /// Cleared at the stop: an advertisement on its way then is dropped.
    live: Arc<AtomicBool>,
}

/// The advertisement watcher.
pub(super) struct Scanner {
    report: Callback<Advertisement>,
    running: Option<Running>,
}

impl Scanner {
    pub(super) fn new(report: Callback<Advertisement>) -> Self {
        Self { report, running: None }
    }

    fn watch(&self, active: bool) -> windows_core::Result<Running> {
        let watcher = BluetoothLEAdvertisementWatcher::new()?;
        watcher.SetScanningMode(if active {
            BluetoothLEScanningMode::Active
        } else {
            BluetoothLEScanningMode::Passive
        })?;
        let live = Arc::new(AtomicBool::new(true));
        let (report, alive) = (Arc::clone(&self.report), Arc::clone(&live));
        type Received = TypedEventHandler<BluetoothLEAdvertisementWatcher, BluetoothLEAdvertisementReceivedEventArgs>;
        let received = watcher.Received(&Received::new(move |_, args| {
            let advertisement = advertisement(args.ok()?)?;
            if alive.load(Ordering::SeqCst) {
                report(advertisement);
            }
            Ok(())
        }))?;
        watcher.Start()?;
        Ok(Running {
            watcher,
            received,
            live,
        })
    }

    pub(super) fn start(&mut self, active: bool) {
        if self.running.is_some() {
            return;
        }
        match self.watch(active) {
            Ok(running) => {
                self.running = Some(running);
                log(&format!(
                    "scan: started ({})",
                    if active { "active" } else { "passive" }
                ));
            }
            Err(error) => log(&format!("scan: cannot start: {}", error_text(&error))),
        }
    }

    pub(super) fn stop(&mut self) {
        let Some(running) = self.running.take() else { return };
        running.live.store(false, Ordering::SeqCst);
        let _ = running.watcher.RemoveReceived(running.received);
        let _ = running.watcher.Stop();
        log("scan: stopped");
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The address of the PC's default Bluetooth adapter.
pub(crate) fn adapter_address(stop: &StopToken) -> Option<u64> {
    let adapter = wait(&BluetoothAdapter::GetDefaultAsync().ok()?, stop).ok()?;
    adapter.BluetoothAddress().ok().filter(|&address| address != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use BluetoothLEAdvertisementType as Type;

    #[test]
    fn advertisement_types() {
        assert_eq!(event_type(Type::ConnectableUndirected, false, false), hci::ADV_IND);
        assert_eq!(event_type(Type::ConnectableDirected, true, true), hci::ADV_DIRECT_IND);
        assert_eq!(event_type(Type::ScannableUndirected, false, false), hci::ADV_SCAN_IND);
        assert_eq!(
            event_type(Type::NonConnectableUndirected, true, false),
            hci::ADV_NONCONN_IND
        );
        assert_eq!(event_type(Type::ScanResponse, true, true), hci::SCAN_RSP);
        assert_eq!(event_type(Type::Extended, true, true), hci::ADV_IND);
        assert_eq!(event_type(Type::Extended, false, true), hci::ADV_SCAN_IND);
        assert_eq!(event_type(Type::Extended, false, false), hci::ADV_NONCONN_IND);
    }

    #[test]
    #[ignore = "asks Windows for the PC's Bluetooth adapter"]
    fn the_adapter_has_an_address() {
        let _com = wsa_win::com::ComApartment::mta();
        assert!(adapter_address(&StopToken::never()).is_some());
    }
}
