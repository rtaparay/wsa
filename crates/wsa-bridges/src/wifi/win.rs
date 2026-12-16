// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WlanApi for the Wi-Fi bridge (`ConnectionOf`, `CurrentConnection`, `Frequency`, `AddInterface`,
//! `ScanPayload`, `StartScan` and `OnNotification` of `legacy/src/wifi/WifiBridge.cpp`). Read only.
#![allow(unsafe_code)]

use std::sync::Arc;

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::WiFi::{
    L2_NOTIFICATION_DATA, WLAN_BSS_ENTRY, WLAN_BSS_LIST, WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO,
    WLAN_INTERFACE_INFO_LIST, WLAN_INTF_OPCODE, WLAN_NOTIFICATION_SOURCE_ACM, WLAN_NOTIFICATION_SOURCE_MSM,
    WLAN_NOTIFICATION_SOURCE_NONE, WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanGetNetworkBssList,
    WlanOpenHandle, WlanQueryInterface, WlanRegisterNotification, WlanScan, dot11_BSS_type_any,
    dot11_BSS_type_infrastructure, wlan_interface_state_connected, wlan_intf_opcode_channel_number,
    wlan_intf_opcode_current_connection, wlan_intf_opcode_rssi, wlan_notification_acm_scan_complete,
    wlan_notification_acm_scan_fail, wlan_notification_acm_scan_list_refresh,
};
use windows_sys::core::GUID;
use wsa_proto::wifi::{Bss, Connection};

use super::{
    CHANGED, SCAN_FAILED, SCANNED, ScanList, ScanStart, SessionSignals, WifiSource, add_wired, age_ms,
    channel_frequency, rssi_from_quality, standard, whole_elements,
};

/// Memory WlanApi hands out; freed with `WlanFreeMemory` on drop.
struct WlanMemory<T>(*mut T);

impl<T> Drop for WlanMemory<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: memory WlanApi allocated for the caller, freed once.
            unsafe { WlanFreeMemory(self.0.cast()) };
        }
    }
}

/// WLAN AutoConfig: a client handle, its notifications set the session's signals. Without the
/// service (a PC without Wi-Fi) every query answers "nothing", as the C++ did with a null handle.
#[derive(Debug)]
pub struct Wlan {
    handle: HANDLE,
    /// The notification callback's context; outlives the callbacks (`WlanCloseHandle` waits).
    signals: Arc<SessionSignals>,
}

// SAFETY: a WlanApi client handle may be used from any thread; the context is an Arc.
unsafe impl Send for Wlan {}

/// `OnNotification`: scans (complete, refreshed by Windows' own scans: a new list; failed),
/// otherwise connected, disconnected, signal, interface added or removed: the connection.
unsafe extern "system" fn on_notification(data: *mut L2_NOTIFICATION_DATA, context: *mut core::ffi::c_void) {
    // SAFETY: `context` is the SessionSignals the Arc in `Wlan` keeps alive until the handle is closed.
    let signals = unsafe { &*context.cast::<SessionSignals>() };
    // SAFETY: WlanApi passes a valid notification for the duration of the callback (or null).
    if let Some(data) = unsafe { data.as_ref() }
        && data.NotificationSource == WLAN_NOTIFICATION_SOURCE_ACM
    {
        let code = data.NotificationCode as i32;
        if code == wlan_notification_acm_scan_complete || code == wlan_notification_acm_scan_list_refresh {
            return signals.set(SCANNED);
        }
        if code == wlan_notification_acm_scan_fail {
            return signals.set(SCAN_FAILED);
        }
    }
    signals.set(CHANGED);
}

impl Wlan {
    /// Opens WLAN AutoConfig (client version 2) and registers for its ACM and MSM notifications.
    #[must_use]
    pub fn open(signals: Arc<SessionSignals>) -> Self {
        let mut wlan = Self {
            handle: std::ptr::null_mut(),
            signals,
        };
        let mut version = 0u32;
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: plain out-parameters.
        if unsafe { WlanOpenHandle(2, std::ptr::null(), &mut version, &mut handle) } != ERROR_SUCCESS {
            return wlan;
        }
        wlan.handle = handle;
        let context: *const SessionSignals = Arc::as_ptr(&wlan.signals);
        // SAFETY: an open handle; the callback's context lives in `wlan` until the handle closes.
        unsafe {
            WlanRegisterNotification(
                handle,
                WLAN_NOTIFICATION_SOURCE_ACM | WLAN_NOTIFICATION_SOURCE_MSM,
                1,
                Some(on_notification),
                context.cast(),
                std::ptr::null(),
                std::ptr::null_mut(),
            )
        };
        wlan
    }

    fn interfaces(&self) -> Option<(WlanMemory<WLAN_INTERFACE_INFO_LIST>, Vec<WLAN_INTERFACE_INFO>)> {
        if self.handle.is_null() {
            return None;
        }
        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        // SAFETY: an open handle; `list` receives memory freed by WlanMemory.
        if unsafe { WlanEnumInterfaces(self.handle, std::ptr::null(), &mut list) } != ERROR_SUCCESS {
            return None;
        }
        let memory = WlanMemory(list);
        // SAFETY: WlanApi returned a list of dwNumberOfItems entries starting at InterfaceInfo.
        let items = unsafe {
            let count = (*list).dwNumberOfItems as usize;
            std::slice::from_raw_parts((&raw const (*list).InterfaceInfo).cast::<WLAN_INTERFACE_INFO>(), count).to_vec()
        };
        Some((memory, items))
    }

    fn query<T: Copy>(&self, iface: &GUID, opcode: WLAN_INTF_OPCODE) -> Option<WlanMemory<T>> {
        let mut size = 0u32;
        let mut data: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: an open handle; `data` receives memory freed by WlanMemory.
        let r = unsafe {
            WlanQueryInterface(
                self.handle,
                iface,
                opcode,
                std::ptr::null(),
                &mut size,
                &mut data,
                std::ptr::null_mut(),
            )
        };
        (r == ERROR_SUCCESS && size as usize >= size_of::<T>() && !data.is_null()).then(|| WlanMemory(data.cast()))
    }

    /// The access points of `iface` (`WlanGetNetworkBssList`), with each entry's information
    /// elements.
    fn bss_list(&self, iface: &GUID, mut each: impl FnMut(&WLAN_BSS_ENTRY, &[u8]) -> bool) {
        let mut list: *mut WLAN_BSS_LIST = std::ptr::null_mut();
        // SAFETY: an open handle; `list` receives memory freed by WlanMemory.
        let r = unsafe {
            WlanGetNetworkBssList(
                self.handle,
                iface,
                std::ptr::null(),
                dot11_BSS_type_any,
                0,
                std::ptr::null(),
                &mut list,
            )
        };
        if r != ERROR_SUCCESS {
            return;
        }
        let _memory = WlanMemory(list);
        // SAFETY: WlanApi returned dwNumberOfItems entries; each entry's elements are ulIeSize bytes
        // at ulIeOffset from the entry, inside the list's memory.
        unsafe {
            let count = (*list).dwNumberOfItems as usize;
            let first = (&raw const (*list).wlanBssEntries).cast::<WLAN_BSS_ENTRY>();
            for i in 0..count {
                let entry = &*first.add(i);
                let ies = std::slice::from_raw_parts(
                    std::ptr::from_ref(entry).cast::<u8>().add(entry.ulIeOffset as usize),
                    entry.ulIeSize as usize,
                );
                if !each(entry, ies) {
                    break;
                }
            }
        }
    }

    /// `Frequency`: from WLAN AutoConfig's list, else from the channel.
    fn frequency(&self, iface: &GUID, bssid: &[u8; 6]) -> u32 {
        let mut mhz = 0;
        self.bss_list(iface, |entry, _| {
            if entry.dot11Bssid == *bssid {
                mhz = entry.ulChCenterFrequency / 1000; // kHz
                return false;
            }
            true
        });
        if mhz != 0 {
            return mhz;
        }
        self.query::<u32>(iface, wlan_intf_opcode_channel_number)
            // SAFETY: the query returned at least a ULONG.
            .map_or(0, |channel| channel_frequency(unsafe { *channel.0 }))
    }

    /// `ConnectionOf`: the connection of one interface WLAN AutoConfig calls connected. Since
    /// Windows 11 24H2 the SSID needs the location permission for desktop apps; without it the
    /// query fails and the PC counts as one without a Wi-Fi connection.
    fn connection_of(&self, iface: &GUID) -> Option<Connection> {
        let attributes = self.query::<WLAN_CONNECTION_ATTRIBUTES>(iface, wlan_intf_opcode_current_connection)?;
        // SAFETY: the query returned a whole WLAN_CONNECTION_ATTRIBUTES.
        let association = unsafe { (*attributes.0).wlanAssociationAttributes };
        drop(attributes);
        let length = association.dot11Ssid.uSSIDLength.min(32) as usize;
        if length == 0 {
            return None;
        }
        let mut connection = Connection {
            rssi: rssi_from_quality(association.wlanSignalQuality),
            frequency: 0,
            link_mbps: association.ulRxRate.max(association.ulTxRate) / 1000, // kbps
            standard: standard(association.dot11PhyType),
            ssid_length: length as u8,
            ssid: [0; 32],
            bssid: association.dot11Bssid,
            reserved: 0,
        };
        connection.ssid[..length].copy_from_slice(&association.dot11Ssid.ucSSID[..length]);
        if let Some(rssi) = self.query::<i32>(iface, wlan_intf_opcode_rssi) {
            // SAFETY: the query returned at least a LONG.
            let value = unsafe { *rssi.0 };
            if (-127..0).contains(&value) {
                connection.rssi = value;
            }
        }
        connection.frequency = self.frequency(iface, &connection.bssid);
        Some(connection)
    }

    fn add_interface(&self, scan: &mut ScanList, iface: &GUID) {
        let now = crate::sys::file_time_now();
        self.bss_list(iface, |entry, ies| {
            if entry.dot11BssType != dot11_BSS_type_infrastructure {
                return true;
            }
            let length = entry.dot11Ssid.uSSIDLength.min(32) as usize;
            let mut bss = Bss {
                rssi: entry.lRssi.clamp(-127, 0),
                frequency: entry.ulChCenterFrequency / 1000, // kHz
                age_ms: age_ms(entry.ullHostTimestamp, now),
                capability: entry.usCapabilityInformation,
                ie_length: 0,
                bssid: entry.dot11Bssid,
                ssid_length: length as u8,
                reserved: 0,
                ssid: [0; 32],
            };
            bss.ssid[..length].copy_from_slice(&entry.dot11Ssid.ucSSID[..length]);
            scan.add(&bss, &ies[..whole_elements(ies)])
        });
    }
}

impl WifiSource for Wlan {
    fn connection(&mut self) -> Option<Connection> {
        let (_memory, interfaces) = self.interfaces()?;
        interfaces
            .iter()
            .filter(|i| i.isState == wlan_interface_state_connected)
            .find_map(|i| self.connection_of(&i.InterfaceGuid))
    }

    fn scan_payload(&mut self) -> Vec<u8> {
        let mut scan = ScanList::new();
        if self.connection().is_none() {
            add_wired(&mut scan);
        }
        if let Some((_memory, interfaces)) = self.interfaces() {
            for i in &interfaces {
                self.add_interface(&mut scan, &i.InterfaceGuid);
            }
        }
        scan.payload().to_vec()
    }

    fn start_scan(&mut self) -> ScanStart {
        let Some((_memory, interfaces)) = self.interfaces() else {
            return ScanStart::NoInterface;
        };
        let mut result = if interfaces.is_empty() {
            ScanStart::NoInterface
        } else {
            ScanStart::Refused
        };
        for i in &interfaces {
            // SAFETY: an open handle and an interface GUID from its list; no SSID or IEs.
            let r = unsafe {
                WlanScan(
                    self.handle,
                    &i.InterfaceGuid,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                )
            };
            if r == ERROR_SUCCESS {
                result = ScanStart::Started;
            }
        }
        result
    }
}

impl Drop for Wlan {
    fn drop(&mut self) {
        if self.handle.is_null() {
            return;
        }
        // SAFETY: the open handle; unregistering, then closing waits for running callbacks, so the
        // boxed context outlives them.
        unsafe {
            WlanRegisterNotification(
                self.handle,
                WLAN_NOTIFICATION_SOURCE_NONE,
                1,
                None,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
            );
            WlanCloseHandle(self.handle, std::ptr::null());
        }
    }
}
