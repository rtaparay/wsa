// WSA-Next © 2026 Marek Wesołowski - wesmar
//! An LE device through Windows: the WinRT half of `legacy/src/bluetooth/LeLink.cpp`
//! (`BluetoothLEDevice` with a `GattSession` that keeps the connection, the GATT database with the
//! device's own handles, reads, writes, CCCDs and values, and Windows' pairing). Windows performs
//! the radio connection, the MTU exchange and long reads and writes with the device.
//!
//! What the C++ threw out of a request as a WinRT exception is [`GattError::Failed`] here, logged
//! with its code. The steps of the release do not depend on each other, as they did in the C++,
//! where a handler that could not be taken off left the session to the last reference.

use std::collections::HashMap;
use std::sync::Arc;

use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristic, GattClientCharacteristicConfigurationDescriptorValue, GattCommunicationStatus, GattDescriptor,
    GattDeviceService, GattReadResult, GattSession, GattSessionStatus, GattSessionStatusChangedEventArgs,
    GattValueChangedEventArgs, GattWriteOption, GattWriteResult,
};
use windows::Devices::Bluetooth::{
    BluetoothAddressType, BluetoothCacheMode, BluetoothConnectionStatus, BluetoothLEDevice,
};
use windows::Devices::Enumeration::DevicePairingResultStatus;
use windows::Foundation::{IReference, TypedEventHandler};
use windows_core::GUID;
use wsa_bt_stack::gatt::{CharacteristicInfo, DescriptorInfo, HID_SERVICE, ServiceInfo, Uuid};
use wsa_bt_stack::le_link::{Cccd, GattError, LeDevice, LinkAddresses};
use wsa_core::hooks::log;
use wsa_hyperv::StopToken;

use super::{buffer_of, bytes_of, error_text, non_null, wait, wait_or_leave};
use crate::platform::{LeConnection, LeEvents};
use crate::session::LE_FAILED;

/// An ATT UUID from WinRT's.
fn uuid(guid: &GUID) -> Uuid {
    Uuid::from_be(guid.to_u128().to_be_bytes())
}

/// Why a GATT operation was not a success (`AttError`).
fn gatt_error(status: GattCommunicationStatus, protocol: windows_core::Result<IReference<u8>>) -> GattError {
    match status {
        GattCommunicationStatus::ProtocolError => match protocol.and_then(|code| code.Value()) {
            Ok(code) => GattError::Protocol(code),
            Err(_) => GattError::Unreachable,
        },
        GattCommunicationStatus::AccessDenied => GattError::AccessDenied,
        _ => GattError::Unreachable,
    }
}

type Gatt<T> = windows_core::Result<Result<T, GattError>>;

fn value_read(result: &GattReadResult) -> Gatt<Vec<u8>> {
    Ok(match result.Status()? {
        GattCommunicationStatus::Success => match non_null(result.Value())? {
            Some(value) => Ok(bytes_of(&value)?),
            None => Ok(Vec::new()),
        },
        status => Err(gatt_error(status, result.ProtocolError())),
    })
}

fn value_written(result: &GattWriteResult) -> Gatt<()> {
    Ok(match result.Status()? {
        GattCommunicationStatus::Success => Ok(()),
        status => Err(gatt_error(status, result.ProtocolError())),
    })
}

/// The connected device; dropping it releases it.
struct Device {
    address: u64,
    events: LeEvents,
    stop: StopToken,
    device: BluetoothLEDevice,
    session: Option<GattSession>,
    session_changed: Option<i64>,
    services: Vec<GattDeviceService>,
    /// By value handle.
    characteristics: HashMap<u16, GattCharacteristic>,
    /// By handle.
    descriptors: HashMap<u16, GattDescriptor>,
    /// Value-changed handlers by value handle.
    watched: HashMap<u16, i64>,
    /// A handler that could not be registered, until the CCCD write it was for fails.
    unwatched: Option<u16>,
}

impl Device {
    /// The session that keeps the connection, the GATT database and the notice of its end.
    fn open(&mut self) -> windows_core::Result<Option<Vec<ServiceInfo>>> {
        let session = wait(
            &GattSession::FromDeviceIdAsync(&self.device.BluetoothDeviceId()?)?,
            &self.stop,
        )?;
        self.session = Some(session.clone());
        session.SetMaintainConnection(true)?;
        let Some(services) = self.load()? else {
            return Ok(None);
        };
        let closed = Arc::clone(&self.events.closed);
        type Changed = TypedEventHandler<GattSession, GattSessionStatusChangedEventArgs>;
        self.session_changed = Some(session.SessionStatusChanged(&Changed::new(move |_, args| {
            if args.ok()?.Status()? == GattSessionStatus::Closed {
                closed(());
            }
            Ok(())
        }))?);
        // The device may have gone during the database snapshot, before the handler existed.
        if session.SessionStatus()? == GattSessionStatus::Closed
            && self.device.ConnectionStatus()? == BluetoothConnectionStatus::Disconnected
        {
            (self.events.closed)(());
        }
        Ok(Some(services))
    }

    /// The GATT database (`LeLink::Impl::Load`); `None` when the device does not give it.
    fn load(&mut self) -> windows_core::Result<Option<Vec<ServiceInfo>>> {
        let mode = BluetoothCacheMode::Uncached;
        let result = wait(&self.device.GetGattServicesWithCacheModeAsync(mode)?, &self.stop)?;
        let status = result.Status()?;
        if status != GattCommunicationStatus::Success {
            log(&format!(
                "gatt {:012X}: services unavailable (status {})",
                self.address, status.0
            ));
            return Ok(None);
        }
        self.services = result.Services()?.into_iter().collect();
        let mut infos = Vec::new();
        for service in self.services.clone() {
            let mut info = ServiceInfo {
                handle: service.AttributeHandle()?,
                uuid: uuid(&service.Uuid()?),
                characteristics: Vec::new(),
            };
            if info.uuid == HID_SERVICE {
                continue; // Windows keeps HID for itself
            }
            let result = wait(&service.GetCharacteristicsWithCacheModeAsync(mode)?, &self.stop)?;
            if result.Status()? == GattCommunicationStatus::Success {
                for characteristic in result.Characteristics()? {
                    info.characteristics.push(self.add(characteristic)?);
                }
            }
            infos.push(info);
        }
        Ok(Some(infos))
    }

    fn add(&mut self, characteristic: GattCharacteristic) -> windows_core::Result<CharacteristicInfo> {
        let operation = characteristic.GetDescriptorsWithCacheModeAsync(BluetoothCacheMode::Uncached)?;
        let result = wait(&operation, &self.stop)?;
        let mut descriptors = Vec::new();
        if result.Status()? == GattCommunicationStatus::Success {
            for descriptor in result.Descriptors()? {
                let handle = descriptor.AttributeHandle()?;
                descriptors.push(DescriptorInfo {
                    handle,
                    uuid: uuid(&descriptor.Uuid()?),
                });
                self.descriptors.insert(handle, descriptor);
            }
        }
        let info = CharacteristicInfo {
            handle: characteristic.AttributeHandle()?,
            properties: (characteristic.CharacteristicProperties()?.0 & 0xFF) as u8,
            uuid: uuid(&characteristic.Uuid()?),
            descriptors,
        };
        // The value follows the declaration, as in the snapshot.
        self.characteristics.insert(info.handle.wrapping_add(1), characteristic);
        Ok(info)
    }

    /// An operation's outcome for the core; what WinRT throws goes to the log.
    fn outcome<T>(&self, result: Gatt<T>) -> Result<T, GattError> {
        result.unwrap_or_else(|error| {
            if !self.stop.is_stopped() {
                log(&format!("gatt {:012X}: {}", self.address, error_text(&error)));
            }
            Err(GattError::Failed)
        })
    }

    fn characteristic(&self, value_handle: u16) -> Result<&GattCharacteristic, GattError> {
        self.characteristics.get(&value_handle).ok_or(GattError::Unreachable)
    }

    fn descriptor(&self, handle: u16) -> Result<&GattDescriptor, GattError> {
        self.descriptors.get(&handle).ok_or(GattError::Unreachable)
    }

    fn add_handler(&self, value_handle: u16) -> windows_core::Result<i64> {
        let Some(characteristic) = self.characteristics.get(&value_handle) else {
            return Err(windows_core::Error::empty());
        };
        let value = Arc::clone(&self.events.value);
        type Changed = TypedEventHandler<GattCharacteristic, GattValueChangedEventArgs>;
        characteristic.ValueChanged(&Changed::new(move |_, args| {
            let bytes = match non_null(args.ok()?.CharacteristicValue())? {
                Some(buffer) => bytes_of(&buffer)?,
                None => Vec::new(),
            };
            value((value_handle, bytes));
            Ok(())
        }))
    }

    fn pair(&self) -> windows_core::Result<bool> {
        let pairing = self.device.DeviceInformation()?.Pairing()?;
        if pairing.IsPaired()? || !pairing.CanPair()? {
            return Ok(true);
        }
        log(&format!("smp {:012X}: pairing in Windows", self.address));
        // The user may still be typing a PIN when Android gives up: Windows finishes by itself, and
        // Android's next attempt finds the device paired.
        let status = wait_or_leave(&pairing.PairAsync()?, &self.stop)?.Status()?;
        log(&format!(
            "smp {:012X}: Windows pairing result {}",
            self.address, status.0
        ));
        Ok(matches!(
            status,
            DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired
        ))
    }
}

impl LeDevice for Device {
    fn read_value(&mut self, value_handle: u16) -> Result<Vec<u8>, GattError> {
        let characteristic = self.characteristic(value_handle)?;
        self.outcome((|| {
            let operation = characteristic.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)?;
            value_read(&wait(&operation, &self.stop)?)
        })())
    }

    fn read_descriptor(&mut self, handle: u16) -> Result<Vec<u8>, GattError> {
        let descriptor = self.descriptor(handle)?;
        self.outcome((|| {
            let operation = descriptor.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)?;
            value_read(&wait(&operation, &self.stop)?)
        })())
    }

    fn read_cccd(&mut self, value_handle: u16) -> Result<u16, GattError> {
        let characteristic = self.characteristic(value_handle)?;
        self.outcome((|| {
            let operation = characteristic.ReadClientCharacteristicConfigurationDescriptorAsync()?;
            let result = wait(&operation, &self.stop)?;
            Ok(match result.Status()? {
                GattCommunicationStatus::Success => Ok(result.ClientCharacteristicConfigurationDescriptor()?.0 as u16),
                status => Err(gatt_error(status, result.ProtocolError())),
            })
        })())
    }

    fn write_value(&mut self, value_handle: u16, value: &[u8], with_response: bool) -> Result<(), GattError> {
        let characteristic = self.characteristic(value_handle)?;
        self.outcome((|| {
            let option = if with_response {
                GattWriteOption::WriteWithResponse
            } else {
                GattWriteOption::WriteWithoutResponse
            };
            let operation = characteristic.WriteValueWithResultAndOptionAsync(&buffer_of(value)?, option)?;
            value_written(&wait(&operation, &self.stop)?)
        })())
    }

    fn write_descriptor(&mut self, handle: u16, value: &[u8]) -> Result<(), GattError> {
        let descriptor = self.descriptor(handle)?;
        self.outcome((|| {
            let operation = descriptor.WriteValueWithResultAsync(&buffer_of(value)?)?;
            value_written(&wait(&operation, &self.stop)?)
        })())
    }

    fn write_cccd(&mut self, value_handle: u16, config: Cccd) -> Result<(), GattError> {
        if self.unwatched.take() == Some(value_handle) && config != Cccd::None {
            return Err(GattError::Unreachable); // Android would wait for values nobody hands on
        }
        let characteristic = self.characteristic(value_handle)?;
        self.outcome((|| {
            let config = match config {
                Cccd::None => GattClientCharacteristicConfigurationDescriptorValue::None,
                Cccd::Notify => GattClientCharacteristicConfigurationDescriptorValue::Notify,
                Cccd::Indicate => GattClientCharacteristicConfigurationDescriptorValue::Indicate,
            };
            let operation = characteristic.WriteClientCharacteristicConfigurationDescriptorWithResultAsync(config)?;
            value_written(&wait(&operation, &self.stop)?)
        })())
    }

    fn watch(&mut self, value_handle: u16, on: bool) {
        self.unwatched = None;
        if let (Some(token), Some(characteristic)) = (
            self.watched.remove(&value_handle),
            self.characteristics.get(&value_handle),
        ) {
            let _ = characteristic.RemoveValueChanged(token);
        }
        if on {
            match self.add_handler(value_handle) {
                Ok(token) => {
                    self.watched.insert(value_handle, token);
                }
                Err(error) => {
                    log(&format!("gatt {:012X}: {}", self.address, error_text(&error)));
                    self.unwatched = Some(value_handle);
                }
            }
        }
    }

    fn pair_with_windows(&mut self) -> bool {
        self.pair().unwrap_or_else(|error| {
            log(&format!(
                "smp {:012X}: Windows pairing failed: {}",
                self.address,
                error_text(&error)
            ));
            false
        })
    }

    fn log(&mut self, line: &str) {
        log(line);
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        for (handle, token) in &self.watched {
            if let Some(characteristic) = self.characteristics.get(handle) {
                let _ = characteristic.RemoveValueChanged(*token);
            }
        }
        if let Some(session) = &self.session {
            if let Some(token) = self.session_changed {
                let _ = session.RemoveSessionStatusChanged(token);
            }
            let _ = session.Close();
        }
        for service in &self.services {
            let _ = service.Close();
        }
        // Windows drops the connection when nobody else uses it.
        let _ = self.device.Close();
    }
}

/// Connects to the device and reads its GATT database (`LeLink::Connect`).
pub(super) fn connect(addresses: &LinkAddresses, events: LeEvents, stop: &StopToken) -> Result<LeConnection, u8> {
    let address = addresses.peer;
    let failed = |error: &windows_core::Error| {
        log(&format!("gatt {address:012X}: cannot connect: {}", error_text(error)));
        LE_FAILED
    };
    let kind = if addresses.peer_random {
        BluetoothAddressType::Random
    } else {
        BluetoothAddressType::Public
    };
    let found = BluetoothLEDevice::FromBluetoothAddressWithBluetoothAddressTypeAsync(address, kind)
        .and_then(|operation| non_null(wait(&operation, stop)));
    let Some(device) = found.map_err(|error| failed(&error))? else {
        log(&format!("gatt {address:012X}: device not found"));
        return Err(LE_FAILED);
    };
    let mut device = Box::new(Device {
        address,
        events,
        stop: stop.clone(),
        device,
        session: None,
        session_changed: None,
        services: Vec::new(),
        characteristics: HashMap::new(),
        descriptors: HashMap::new(),
        watched: HashMap::new(),
        unwatched: None,
    });
    let services = device.open().map_err(|error| failed(&error))?.ok_or(LE_FAILED)?;
    Ok(LeConnection { services, device })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_from_guids() {
        let battery = GUID::from_u128(0x0000_2A19_0000_1000_8000_0080_5F9B_34FB);
        assert_eq!(uuid(&battery), Uuid::from16(0x2A19));
        let own = GUID::from_u128(0x6E40_0001_B5A3_F393_E0A9_E50E_24DC_CA9E);
        assert_eq!(uuid(&own).text(), "6e400001-b5a3-f393-e0a9-e50e24dcca9e");
    }

    #[test]
    fn gatt_statuses() {
        let none = || Err(windows_core::Error::empty());
        let denied = gatt_error(GattCommunicationStatus::AccessDenied, none());
        assert_eq!((denied.att_code(true), denied.att_code(false)), (0x02, 0x03));
        // Without the device's own error code: "unlikely error", as for a device out of reach.
        for status in [
            GattCommunicationStatus::ProtocolError,
            GattCommunicationStatus::Unreachable,
        ] {
            assert_eq!(gatt_error(status, none()).att_code(true), 0x0E);
        }
        let code = IReference::<u8>::from(0x05);
        let refused = gatt_error(GattCommunicationStatus::ProtocolError, Ok(code));
        assert_eq!(refused, GattError::Protocol(0x05));
    }
}
