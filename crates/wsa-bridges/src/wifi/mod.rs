// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The PC's Wi-Fi for Android. Port of `legacy/src/wifi/WifiBridge.{h,cpp}` (namespace
//! `WN::Wifi`); the wire format is [`wsa_proto::wifi`].
//!
//! WSA's VM has no Wi-Fi adapter (its network is eth0), so Android's WifiManager said Wi-Fi was
//! off, and apps that check it before they go online, or read the SSID to set up a device, stopped
//! there. This bridge sends wsa-wifi in Android the connection Windows reports through WlanApi
//! (SSID, BSSID, signal, frequency, link speed, Wi-Fi standard), again whenever WLAN AutoConfig
//! reports a change, and the access points of each scan. A PC without a Wi-Fi connection (on a
//! cable) is reported as the network "VirtWifi", as Android's emulator does, since Android still
//! reaches the Internet over eth0. Read only: nothing changes a network, on either side.
//!
//! | C++ | Rust |
//! |---|---|
//! | `WiredConnection`, `AddWired` | [`wired_connection`], [`add_wired`] |
//! | `Standard`, the channel part of `Frequency` | [`standard`], [`channel_frequency`] |
//! | `Changed`, `ScanList`, `WholeElements`, `AgeMs` | [`changed`], [`ScanList`], [`whole_elements`], [`age_ms`] |
//! | `ConnectionOf`, `CurrentConnection`, `ScanPayload`, `StartScan`, `OnNotification` | [`Wlan`] |
//! | `RunSession`, `ReadRequests` | [`session`] over a [`WifiSource`] |
//! | `RunBridge` | [`run`] |
use std::sync::Arc;

use wsa_hyperv::StopToken;
use wsa_proto::wifi::{Bss, Connection, Header, MAX_BSS, MAX_IE_LENGTH, MAX_PAYLOAD, Type, VERSION};

use crate::io::{Duplex, Signals, read_exact, write_all};

mod win;

pub use win::Wlan;

/// The network a PC without a Wi-Fi connection reads as (Android's emulator's name).
pub const WIRED_NAME: &[u8] = b"VirtWifi";
/// Its access point's address.
pub const WIRED_BSSID: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x01, 0x00];
/// Its frequency: channel 6.
pub const WIRED_FREQUENCY: u32 = 2437;

/// `WiredConnection`: VirtWifi, -50 dBm, 1000 Mbit/s, legacy standard.
#[must_use]
pub fn wired_connection() -> Connection {
    let mut ssid = [0u8; 32];
    ssid[..WIRED_NAME.len()].copy_from_slice(WIRED_NAME);
    Connection {
        rssi: -50,
        frequency: WIRED_FREQUENCY,
        link_mbps: 1000,
        standard: 1,
        ssid_length: WIRED_NAME.len() as u8,
        ssid,
        bssid: WIRED_BSSID,
        reserved: 0,
    }
}

/// Windows' PHY type (`DOT11_PHY_TYPE`) as Android's `ScanResult.WIFI_STANDARD_*` (`Standard`).
#[must_use]
pub fn standard(phy: i32) -> u32 {
    match phy {
        7 => 4,         // HT, 802.11n
        8 => 5,         // VHT, 802.11ac
        9 => 7,         // DMG, 802.11ad
        10 => 6,        // HE, 802.11ax
        11 => 8,        // EHT, 802.11be
        2 | 4..=6 => 1, // DSSS, OFDM (a), HR-DSSS (b), ERP (g)
        _ => 0,
    }
}

/// The centre frequency of a channel number (2.4 and 5 GHz; 6 GHz channel numbers overlap, only
/// WLAN AutoConfig's list knows them); 0 when unknown (the fallback of `Frequency`).
#[must_use]
pub fn channel_frequency(channel: u32) -> u32 {
    match channel {
        1..=13 => 2407 + 5 * channel,
        14 => 2484,
        32..=177 => 5000 + 5 * channel,
        _ => 0,
    }
}

/// WLAN AutoConfig's signal quality (0..=100) as dBm (-100..=-50), when the RSSI query fails.
#[must_use]
pub fn rssi_from_quality(quality: u32) -> i32 {
    (quality as i32) / 2 - 100
}

/// Worth sending: anything but a signal that moved by less than 3 dB (`Changed`).
#[must_use]
pub fn changed(a: &Connection, b: &Connection) -> bool {
    if (a.rssi - b.rssi).abs() >= 3 {
        return true;
    }
    Connection { rssi: b.rssi, ..*a } != *b
}

/// Whole elements (id, length, body) up to [`MAX_IE_LENGTH`] bytes, so that a long list never ends
/// mid-element: the bytes to keep (`WholeElements`).
#[must_use]
pub fn whole_elements(ies: &[u8]) -> usize {
    let mut used = 0;
    while used + 2 <= ies.len() {
        let next = used + 2 + usize::from(ies[used + 1]);
        if next > ies.len() || next > MAX_IE_LENGTH as usize {
            break;
        }
        used = next;
    }
    used
}

/// How long ago Windows heard an access point: `host_timestamp` and `now` are system time in
/// 100 ns units. A value that does not read as a time within the last hour counts as just now
/// (`AgeMs`).
#[must_use]
pub fn age_ms(host_timestamp: u64, now: u64) -> u32 {
    if host_timestamp == 0 || host_timestamp > now {
        return 0;
    }
    let ms = (now - host_timestamp) / 10_000;
    if ms <= 3600 * 1000 { ms as u32 } else { 0 }
}

/// The access points of one scan, as `Bss` records with their information elements (`ScanList`).
#[derive(Debug, Default, Clone)]
pub struct ScanList {
    payload: Vec<u8>,
    bssids: Vec<[u8; 6]>,
    count: u32,
}

impl ScanList {
    /// An empty list.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an access point; false when the list is full ([`MAX_BSS`] records or [`MAX_PAYLOAD`]
    /// bytes). The same access point heard by two adapters is kept once (true).
    pub fn add(&mut self, bss: &Bss, ies: &[u8]) -> bool {
        if self.count == MAX_BSS || self.payload.len() + Bss::SIZE + ies.len() > MAX_PAYLOAD as usize {
            return false;
        }
        if self.bssids.contains(&bss.bssid) {
            return true;
        }
        self.bssids.push(bss.bssid);
        let record = Bss {
            ie_length: ies.len() as u16,
            ..*bss
        };
        self.payload.extend_from_slice(&record.encode());
        self.payload.extend_from_slice(ies);
        self.count += 1;
        true
    }

    /// The `Scan` payload.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Access points in the list.
    #[must_use]
    pub fn len(&self) -> usize {
        self.count as usize
    }

    /// Whether the list is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

/// `AddWired`: VirtWifi as an open 802.11g access point (SSID, rates, DS channel 6).
pub fn add_wired(scan: &mut ScanList) {
    let mut ssid = [0u8; 32];
    ssid[..WIRED_NAME.len()].copy_from_slice(WIRED_NAME);
    let bss = Bss {
        rssi: -50,
        frequency: WIRED_FREQUENCY,
        age_ms: 0,
        capability: 0x0001, // ESS
        ie_length: 0,
        bssid: WIRED_BSSID,
        ssid_length: WIRED_NAME.len() as u8,
        reserved: 0,
        ssid,
    };
    let mut ies = vec![0, WIRED_NAME.len() as u8];
    ies.extend_from_slice(WIRED_NAME);
    ies.extend_from_slice(&[1, 8, 0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24, 3, 1, 6]);
    scan.add(&bss, &ies);
}

/// How a scan Android asked for started (`ScanStart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanStart {
    /// WLAN AutoConfig reports how it ends.
    Started,
    /// No Wi-Fi interface: the list (VirtWifi) is the answer.
    NoInterface,
    /// Every interface refused (radio off): the scan failed.
    Refused,
}

/// What a session reads from Windows (WlanApi in [`Wlan`]).
pub trait WifiSource {
    /// The first connected Wi-Fi interface's connection.
    fn connection(&mut self) -> Option<Connection>;
    /// The access points Windows knows now, with VirtWifi first when there is no connection.
    fn scan_payload(&mut self) -> Vec<u8>;
    /// Asks every Wi-Fi interface to scan.
    fn start_scan(&mut self) -> ScanStart;
}

/// The events of a session: Android or the host ended it (manual reset).
pub const CLOSED: u32 = 0;
/// The connection may have changed.
pub const CHANGED: u32 = 1;
/// Windows has a new list of access points.
pub const SCANNED: u32 = 2;
/// A scan Android asked for failed.
pub const SCAN_FAILED: u32 = 3;
/// Android asked for a scan.
pub const SCAN_REQUESTED: u32 = 4;

/// The signals of a new session: the connection and the list Windows already has go at once.
#[must_use]
pub fn new_signals() -> Arc<SessionSignals> {
    Arc::new(SessionSignals(Signals::new(
        1 << CLOSED,
        (1 << CHANGED) | (1 << SCANNED),
    )))
}

/// The events a session waits on; WLAN AutoConfig's notifications set [`CHANGED`], [`SCANNED`]
/// and [`SCAN_FAILED`] (`OnNotification`).
#[derive(Debug)]
pub struct SessionSignals(Signals);

impl SessionSignals {
    /// Sets one of [`CLOSED`], [`CHANGED`], [`SCANNED`], [`SCAN_FAILED`], [`SCAN_REQUESTED`].
    pub fn set(&self, signal: u32) {
        self.0.set(signal);
    }
}

fn send_frame<D: Duplex + ?Sized>(host: &D, kind: Type, payload: &[u8]) -> bool {
    let header = Header::new(kind, payload.len() as u32).encode();
    write_all(host, &header) && (payload.is_empty() || write_all(host, payload))
}

/// `ReadRequests`: Android's scan requests, until the stream ends or a frame is not one.
fn read_requests<D: Duplex + ?Sized>(host: &D, signals: &SessionSignals) {
    let mut header = [0u8; Header::SIZE];
    while read_exact(host, &mut header) {
        // The C++ checks magic, version and a zero length (not the payload limit).
        let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let kind = u16::from_le_bytes([header[4], header[5]]);
        let version = u16::from_le_bytes([header[6], header[7]]);
        let length = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
        if magic != wsa_proto::wifi::MAGIC || version != VERSION || length != 0 {
            break;
        }
        if kind == Type::ScanRequest.raw() {
            signals.set(SCAN_REQUESTED);
        }
    }
    signals.set(CLOSED);
}

/// One session with wsa-wifi (`RunSession`): the connection whenever it changes (a signal that
/// moved by less than 3 dB is not sent), each scan's access points, failed scans; Android's scan
/// requests start scans. Ends when Android goes or a send fails.
pub fn session<D: Duplex + ?Sized>(host: &D, source: &mut dyn WifiSource, signals: &SessionSignals) {
    std::thread::scope(|s| {
        s.spawn(|| read_requests(host, signals));
        let mut last: Option<Connection> = None;
        let mut ok = true;
        while ok {
            match signals.0.wait(u32::MAX) {
                CHANGED => {
                    let now = source.connection().unwrap_or_else(wired_connection);
                    if last.is_some_and(|l| !changed(&now, &l)) {
                        continue;
                    }
                    ok = send_frame(host, Type::Connection, &now.encode());
                    last = Some(now);
                }
                SCANNED => ok = send_frame(host, Type::Scan, &source.scan_payload()),
                SCAN_FAILED => ok = send_frame(host, Type::ScanFailed, &[]),
                SCAN_REQUESTED => match source.start_scan() {
                    ScanStart::NoInterface => signals.set(SCANNED),
                    ScanStart::Refused => signals.set(SCAN_FAILED),
                    ScanStart::Started => {}
                },
                _ => ok = false, // CLOSED
            }
        }
        host.abort(); // ends the reader
    });
}

/// Serves Android's wsa-wifi until `stop`: connects whenever WSA runs (`RunBridge`).
/// Administrator (the Host Compute Service).
pub fn run(stop: &StopToken) {
    wsa_hyperv::serve(
        wsa_proto::wifi::PORT,
        "Android Wi-Fi service",
        |socket, _| {
            let signals = new_signals();
            let mut wlan = Wlan::open(Arc::clone(&signals));
            session(socket, &mut wlan, &signals);
        },
        stop,
    );
}

#[cfg(test)]
mod tests;
