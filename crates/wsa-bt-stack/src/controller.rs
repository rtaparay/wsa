// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A Bluetooth controller as Android's stack sees it, ported from
//! `legacy/src/bluetooth/Controller.{h,cpp}` without its threads and WinRT.
//!
//! It answers HCI commands the way a dual-mode Bluetooth 4.2 controller does (identity: the PC's
//! adapter address) and turns platform results into HCI events: advertisements become LE
//! Advertising Reports; LE Create Connection asks the platform for a link whose L2CAP traffic -
//! ATT for GATT - travels as ACL data. On the classic side an inquiry becomes Windows' own device
//! search, and Create Connection a classic link: SDP, RFCOMM and pairing carried by Windows.
//! Commands it does not implement are not in its Read Local Supported Commands mask and are
//! answered with "Unknown HCI Command".
//!
//! Sans-IO: the controller never blocks and owns no thread. Packets for the host are queued and
//! collected with [`Controller::take_output`]; requests to the platform go through [`Backend`],
//! whose results come back through the `on_*` methods. Where the C++ ran a connection attempt on
//! a thread and checked a generation counter afterwards, the attempt here stays pending until the
//! platform reports it, with the same generation check. The platform serializes all calls (the
//! C++ guarded the same state with mutexes).

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::backend::{Backend, SecurityCommand};
use crate::bytes::{Reader, Truncated, Writer, build};
use crate::crypto::{Block, RngUnavailable, security_e};
use crate::hci::{self, PacketType};
use crate::inquiry::DiscoveredDevice;
use crate::l2cap::{AclReassembler, acl_handle, acl_packets};
use crate::le_link::LinkAddresses;
use crate::log::{HEX_LIMIT, hex};
use crate::scanner::{Advertisement, LEGACY_ADV_DATA, advertised_name};

// Identity: a dual-mode Bluetooth 4.2 controller. LMP feature page 0 is the one of a real 4.2
// dual-mode controller as recorded in RootCanal's CSR_RCK_PTS_DONGLE preset (Apache 2.0); LE
// features: encryption, connection parameters request, extended reject, peripheral-initiated
// feature exchange, LE ping (no extended advertising: legacy scanning and reports).
pub const HCI_VERSION: u8 = 0x08; // 4.2
pub const HCI_REVISION: u16 = 0x0001;
pub const LMP_VERSION: u8 = 0x08;
/// "For internal use": not a real chip vendor.
pub const COMPANY: u16 = 0xFFFF;
pub const LMP_SUBVERSION: u16 = 0x0001;
pub const LMP_FEATURES_PAGE0: u64 = 0x875b_1fd8_7e8f_ffff;
/// Secure connections (controller), ping.
pub const LMP_FEATURES_PAGE2: u64 = 0x0300;
pub const LE_FEATURES: u64 = 0x1F;
pub const LE_SUPPORTED_STATES: u64 = 0x3ff_ffff_ffff;
pub const ACL_LENGTH: u16 = 1021;
pub const ACL_COUNT: u16 = 8;
pub const SCO_LENGTH: u8 = 64;
pub const SCO_COUNT: u16 = 8;
pub const LE_ACL_LENGTH: u16 = 251;
pub const LE_ACL_COUNT: u8 = 8;
pub const ACCEPT_LIST_SIZE: u8 = 16;
/// LE Create Connection through the accept list with a scan interval up to this is a direct
/// connection (Android: 0x0060 fast); background connections scan slowly (0x0800).
const DIRECT_CONNECT_SCAN_INTERVAL: u16 = 0x0100;
/// The remote device's host features (LMP page 1): Secure Simple Pairing.
const REMOTE_HOST_FEATURES: u64 = 0x01;
/// RSSI of a link whose device was never heard advertising.
const DEFAULT_RSSI: i8 = -60;
/// Addresses in one presence event (an event holds at most 255 parameter bytes).
const PRESENCE_MOST: usize = 40;

// Opcodes handled outside the command table.
pub const INQUIRY: u16 = 0x0401;
pub const INQUIRY_CANCEL: u16 = 0x0402;
pub const CREATE_CONNECTION: u16 = 0x0405;
pub const DISCONNECT: u16 = 0x0406;
pub const CREATE_CONNECTION_CANCEL: u16 = 0x0408;
pub const LINK_KEY_REPLY: u16 = 0x040B;
pub const LINK_KEY_NEGATIVE_REPLY: u16 = 0x040C;
pub const PIN_CODE_REPLY: u16 = 0x040D;
pub const PIN_CODE_NEGATIVE_REPLY: u16 = 0x040E;
pub const CHANGE_PACKET_TYPE: u16 = 0x040F;
pub const AUTHENTICATION_REQUESTED: u16 = 0x0411;
pub const SET_ENCRYPTION: u16 = 0x0413;
pub const REMOTE_NAME_REQUEST: u16 = 0x0419;
pub const REMOTE_NAME_REQUEST_CANCEL: u16 = 0x041A;
pub const READ_REMOTE_FEATURES: u16 = 0x041B;
pub const READ_REMOTE_EXTENDED_FEATURES: u16 = 0x041C;
pub const READ_REMOTE_VERSION: u16 = 0x041D;
pub const READ_CLOCK_OFFSET: u16 = 0x041F;
pub const IO_CAPABILITY_REPLY: u16 = 0x042B;
pub const USER_CONFIRMATION_REPLY: u16 = 0x042C;
pub const USER_CONFIRMATION_NEGATIVE_REPLY: u16 = 0x042D;
pub const USER_PASSKEY_REPLY: u16 = 0x042E;
pub const USER_PASSKEY_NEGATIVE_REPLY: u16 = 0x042F;
pub const IO_CAPABILITY_NEGATIVE_REPLY: u16 = 0x0434;
pub const SNIFF_MODE: u16 = 0x0803;
pub const EXIT_SNIFF_MODE: u16 = 0x0804;
pub const ROLE_DISCOVERY: u16 = 0x0809;
pub const READ_LINK_POLICY: u16 = 0x080C;
pub const WRITE_LINK_POLICY: u16 = 0x080D;
pub const SNIFF_SUBRATING: u16 = 0x0811;
pub const RESET: u16 = 0x0C03;
pub const WRITE_FLUSH_TIMEOUT: u16 = 0x0C28;
pub const READ_SUPERVISION_TIMEOUT: u16 = 0x0C36;
pub const WRITE_SUPERVISION_TIMEOUT: u16 = 0x0C37;
pub const READ_ENCRYPTION_KEY_SIZE: u16 = 0x1408;
pub const LE_CREATE_CONNECTION: u16 = 0x200D;
pub const LE_CREATE_CONNECTION_CANCEL: u16 = 0x200E;
pub const LE_CONNECTION_UPDATE: u16 = 0x2013;
pub const LE_READ_REMOTE_FEATURES: u16 = 0x2016;
pub const LE_START_ENCRYPTION: u16 = 0x2019;

const CONNECTION_COMMANDS: [u16; 8] = [
    LE_CREATE_CONNECTION,
    DISCONNECT,
    LE_READ_REMOTE_FEATURES,
    READ_REMOTE_VERSION,
    LE_CONNECTION_UPDATE,
    LE_START_ENCRYPTION,
    REMOTE_NAME_REQUEST,
    REMOTE_NAME_REQUEST_CANCEL,
];

const CLASSIC_COMMANDS: [u16; 28] = [
    CREATE_CONNECTION,
    CREATE_CONNECTION_CANCEL,
    LINK_KEY_REPLY,
    LINK_KEY_NEGATIVE_REPLY,
    PIN_CODE_REPLY,
    PIN_CODE_NEGATIVE_REPLY,
    CHANGE_PACKET_TYPE,
    AUTHENTICATION_REQUESTED,
    SET_ENCRYPTION,
    READ_REMOTE_FEATURES,
    READ_REMOTE_EXTENDED_FEATURES,
    READ_CLOCK_OFFSET,
    IO_CAPABILITY_REPLY,
    USER_CONFIRMATION_REPLY,
    USER_CONFIRMATION_NEGATIVE_REPLY,
    USER_PASSKEY_REPLY,
    USER_PASSKEY_NEGATIVE_REPLY,
    IO_CAPABILITY_NEGATIVE_REPLY,
    SNIFF_MODE,
    EXIT_SNIFF_MODE,
    ROLE_DISCOVERY,
    READ_LINK_POLICY,
    WRITE_LINK_POLICY,
    SNIFF_SUBRATING,
    WRITE_FLUSH_TIMEOUT,
    READ_SUPERVISION_TIMEOUT,
    WRITE_SUPERVISION_TIMEOUT,
    READ_ENCRYPTION_KEY_SIZE,
];

/// Commands answered with Command Status (the result follows as its own event).
#[must_use]
pub fn expects_status(opcode: u16) -> bool {
    if opcode >> 10 == 0x01 {
        // Link control: all but the "cancel" and "reply" commands.
        const COMPLETE: [u16; 16] = [
            0x0402, 0x0404, 0x0408, 0x040B, 0x040C, 0x040D, 0x040E, 0x0412, 0x041A, 0x041B, 0x042B, 0x042C, 0x042D,
            0x042E, 0x0434, 0x0443,
        ];
        return !COMPLETE.contains(&opcode);
    }
    const LE_STATUS: [u16; 9] = [0x200D, 0x2013, 0x2016, 0x2019, 0x2025, 0x2026, 0x2032, 0x2043, 0x2044];
    LE_STATUS.contains(&opcode)
}

/// A command handler's failure: the HCI status of its Command Complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fail(u8);

impl From<Truncated> for Fail {
    fn from(_: Truncated) -> Self {
        Self(hci::INVALID_PARAMETERS)
    }
}

impl From<RngUnavailable> for Fail {
    fn from(_: RngUnavailable) -> Self {
        Self(hci::HARDWARE_FAILURE)
    }
}

/// The Command Complete parameters after the status byte.
type Handled = Result<Vec<u8>, Fail>;
type Handler<B> = fn(&mut Controller<B>, &[u8]) -> Handled;

/// Which radio a link uses (its ACL buffer size differs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Le,
    BrEdr,
}

impl Transport {
    /// The largest ACL data the controller sends on this transport.
    #[must_use]
    pub fn max_acl_data(self) -> usize {
        usize::from(match self {
            Self::Le => LE_ACL_LENGTH,
            Self::BrEdr => ACL_LENGTH,
        })
    }
}

/// How a link the platform was asked for came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectResult {
    Connected,
    /// The HCI status of the failure (the C++ used 0x3E for LE, 0x04 for classic).
    Failed(u8),
}

#[derive(Debug)]
struct Link {
    transport: Transport,
    reassembler: AclReassembler,
    address: u64,
}

#[derive(Debug, Clone, Copy)]
struct LeAttempt {
    /// `None`: a background connection through the accept list, waiting for its cancellation.
    handle: Option<u16>,
    generation: u32,
    cancel: bool,
    /// The device disconnected before the link was listed.
    lost: bool,
    peer_type: u8,
    peer: u64,
    interval: u16,
    latency: u16,
    timeout: u16,
}

#[derive(Debug, Clone, Copy)]
struct ClassicAttempt {
    handle: u16,
    peer: u64,
    generation: u32,
    cancel: bool,
}

/// The emulated controller. See the module documentation.
#[derive(Debug)]
pub struct Controller<B: Backend> {
    backend: B,
    address: u64,
    commands: BTreeMap<u16, Handler<B>>,
    supported_commands: [u8; 64],
    output: Vec<(PacketType, Vec<u8>)>,

    local_name: Vec<u8>,
    active_scan: bool,
    scanning: bool,
    filter_duplicates: bool,
    /// Duplicate filter: the last data reported per address and report type.
    reported: HashMap<(u64, u8), Vec<u8>>,
    /// Advertising (and inquiry) RSSI per address (Read RSSI of a link).
    last_rssi: HashMap<u64, i8>,
    /// Advertised and inquired names (Remote Name Request).
    names: HashMap<u64, Vec<u8>>,
    /// LE Filter Accept List: address type, address.
    accept_list: Vec<(u8, u64)>,

    /// 0 standard, 1 with RSSI, 2 extended (with the name).
    inquiry_mode: u8,
    inquiring: bool,
    inquirer_running: bool,
    inquiry_limit: usize,
    inquiry_reported: HashSet<u64>,
    /// When the running inquiry ends ([`Clock::now_ms`](crate::Clock::now_ms) time).
    inquiry_deadline: Option<u64>,

    links: BTreeMap<u16, Link>,
    next_handle: u16,
    le_connecting: bool,
    le_attempt: Option<LeAttempt>,
    classic_connecting: bool,
    classic_attempt: Option<ClassicAttempt>,
    /// Advanced by HCI Reset.
    generation: u32,
    /// LE Set Random Address (own address type 1).
    random_address: u64,
}

impl<B: Backend> Controller<B> {
    /// A controller with the PC adapter's `address` as BD_ADDR.
    pub fn new(backend: B, address: u64) -> Self {
        let mut controller = Self {
            backend,
            address,
            commands: BTreeMap::new(),
            supported_commands: [0; 64],
            output: Vec::new(),
            local_name: b"Android".to_vec(),
            active_scan: true,
            scanning: false,
            filter_duplicates: false,
            reported: HashMap::new(),
            last_rssi: HashMap::new(),
            names: HashMap::new(),
            accept_list: Vec::new(),
            inquiry_mode: 0,
            inquiring: false,
            inquirer_running: false,
            inquiry_limit: 0,
            inquiry_reported: HashSet::new(),
            inquiry_deadline: None,
            links: BTreeMap::new(),
            next_handle: 0x0040,
            le_connecting: false,
            le_attempt: None,
            classic_connecting: false,
            classic_attempt: None,
            generation: 0,
            random_address: 0,
        };
        controller.build_command_table();
        controller
    }

    #[must_use]
    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// The packets for the host queued so far (H4 packet type and HCI packet), oldest first.
    pub fn take_output(&mut self) -> Vec<(PacketType, Vec<u8>)> {
        core::mem::take(&mut self.output)
    }

    /// The Read Local Supported Commands mask.
    #[must_use]
    pub fn supported_commands(&self) -> &[u8; 64] {
        &self.supported_commands
    }

    /// Whether the controller lists a link for `handle`.
    #[must_use]
    pub fn has_link(&self, handle: u16) -> bool {
        self.links.contains_key(&(handle & 0x0FFF))
    }

    fn log(&mut self, line: &str) {
        self.backend.log(line);
    }

    fn build_command_table(&mut self) {
        let rows: [(u16, Handler<B>); 59] = [
            // Link policy
            (0x080E, Self::read_default_link_policy),
            (0x080F, Self::ok), // write default link policy settings
            // Controller and baseband
            (0x0C01, Self::ok), // set event mask
            (RESET, Self::reset),
            (0x0C05, Self::ok), // set event filter
            (0x0C12, Self::delete_stored_link_key),
            (0x0C13, Self::write_local_name),
            (0x0C14, Self::read_local_name),
            (0x0C16, Self::ok), // write connection accept timeout
            (0x0C18, Self::ok), // write page timeout
            (0x0C19, Self::read_scan_enable),
            (0x0C1A, Self::ok), // write scan enable
            (0x0C1C, Self::ok), // write page scan activity
            (0x0C1E, Self::ok), // write inquiry scan activity
            (0x0C20, Self::ok), // write authentication enable (Windows authenticates the real link)
            (0x0C23, Self::read_class_of_device),
            (0x0C24, Self::ok), // write class of device
            (0x0C25, Self::read_voice_setting),
            (0x0C26, Self::ok), // write voice setting
            (0x0C33, Self::ok), // host buffer size
            (0x0C38, Self::read_number_of_supported_iac),
            (0x0C39, Self::read_current_iac_lap),
            (0x0C3A, Self::ok), // write current IAC LAP
            (0x0C43, Self::ok), // write inquiry scan type
            (0x0C44, Self::read_inquiry_mode),
            (0x0C45, Self::write_inquiry_mode),
            (0x0C47, Self::ok), // write page scan type
            (0x0C52, Self::ok), // write extended inquiry response
            (0x0C56, Self::ok), // write simple pairing mode
            (0x0C58, Self::read_inquiry_response_tx_power),
            (0x0C63, Self::ok), // set event mask page 2
            (0x0C6C, Self::read_le_host_support),
            (0x0C6D, Self::ok), // write LE host support
            (0x0C7A, Self::ok), // write secure connections host support
            // Informational
            (0x1001, Self::read_local_version),
            (0x1002, Self::read_local_commands),
            (0x1003, Self::read_local_features),
            (0x1004, Self::read_local_extended_features),
            (0x1005, Self::read_buffer_size),
            (0x1009, Self::read_bd_addr),
            // LE
            (0x2001, Self::ok), // LE set event mask
            (0x2002, Self::le_read_buffer_size),
            (0x2003, Self::le_read_local_features),
            (0x2005, Self::le_set_random_address),
            (0x2006, Self::ok), // LE set advertising parameters
            (0x2007, Self::le_read_advertising_tx_power),
            (0x2008, Self::ok), // LE set advertising data
            (0x2009, Self::ok), // LE set scan response data
            (0x200A, Self::ok), // LE set advertising enable
            (0x200B, Self::le_set_scan_parameters),
            (0x200C, Self::le_set_scan_enable),
            (0x200F, Self::le_read_accept_list_size),
            (0x2010, Self::le_clear_accept_list),
            (0x2011, Self::le_add_to_accept_list),
            (0x2012, Self::le_remove_from_accept_list),
            (0x2017, Self::le_encrypt),
            (0x2018, Self::le_rand),
            (0x201C, Self::le_read_supported_states),
            (LE_CREATE_CONNECTION_CANCEL, Self::le_create_connection_cancel),
        ];
        let rows_with_rssi = rows.into_iter().chain([(0x1405, Self::read_rssi as Handler<B>)]);
        for (opcode, handler) in rows_with_rssi {
            self.commands.insert(opcode, handler);
            self.mark(opcode);
        }
        for opcode in [INQUIRY, INQUIRY_CANCEL]
            .into_iter()
            .chain(CONNECTION_COMMANDS)
            .chain(CLASSIC_COMMANDS)
        {
            self.mark(opcode);
        }
    }

    fn mark(&mut self, opcode: u16) {
        if let Some(info) = hci::find_opcode(opcode) {
            self.supported_commands[usize::from(info.octet)] |= 1 << info.bit;
        }
    }

    // -----------------------------------------------------------------------------------------
    // Packets from the host
    // -----------------------------------------------------------------------------------------

    /// One HCI command packet (without its H4 indicator). As in the C++, a parameter length
    /// beyond the packet is cut to what the packet holds; a packet shorter than 3 bytes is
    /// ignored.
    pub fn on_command(&mut self, packet: &[u8]) {
        if packet.len() < 3 {
            return;
        }
        let opcode = u16::from_le_bytes([packet[0], packet[1]]);
        let params = &packet[3..3 + usize::from(packet[2]).min(packet.len() - 3)];

        if opcode == INQUIRY {
            self.command_status(opcode, hci::SUCCESS);
            self.start_inquiry(params);
            return;
        }
        if opcode == INQUIRY_CANCEL {
            self.stop_inquiry();
            self.command_complete(opcode, hci::SUCCESS, &[]);
            return;
        }

        let special = match self.on_classic_command(opcode, params) {
            Ok(false) => self.on_connection_command(opcode, params),
            other => other,
        };
        match special {
            Ok(true) => return,
            Ok(false) => {}
            Err(Truncated) => {
                self.command_status(opcode, hci::INVALID_PARAMETERS);
                return;
            }
        }

        let Some(&handler) = self.commands.get(&opcode) else {
            let line = format!(
                "hci: unsupported command 0x{opcode:04X} {} params {}",
                hci::opcode_name(opcode),
                hex(params, HEX_LIMIT)
            );
            self.log(&line);
            if expects_status(opcode) {
                self.command_status(opcode, hci::UNKNOWN_COMMAND);
            } else {
                self.command_complete(opcode, hci::UNKNOWN_COMMAND, &[]);
            }
            return;
        };
        match handler(self, params) {
            Ok(result) => {
                self.command_complete(opcode, hci::SUCCESS, &result);
                if opcode == LE_CREATE_CONNECTION_CANCEL {
                    self.cancel_connect();
                }
            }
            Err(Fail(status)) => {
                if status == hci::HARDWARE_FAILURE {
                    self.log(&format!("hci: command 0x{opcode:04X} failed"));
                }
                self.command_complete(opcode, status, &[]);
            }
        }
        // A reset starts Android's stack (again): it learns what Windows has connected right away.
        if opcode == RESET {
            let connected = self.backend.connected_audio_devices();
            self.send_presence(&connected);
        }
    }

    /// One HCI ACL packet from the host (without its H4 indicator).
    pub fn on_acl(&mut self, packet: &[u8]) {
        let Some(handle) = acl_handle(packet) else { return };
        // The packet is "transmitted" at once: give the host its buffer credit back.
        self.event(
            hci::EVT_NUMBER_OF_COMPLETED_PACKETS,
            &build(|w| {
                w.u8(1).u16(handle).u16(1);
            }),
        );
        let Some(link) = self.links.get_mut(&handle) else {
            return;
        };
        let transport = link.transport;
        if let Some(frame) = link.reassembler.feed(packet) {
            match transport {
                Transport::Le => self.backend.le_frame(handle, frame.cid, frame.payload),
                Transport::BrEdr => self.backend.classic_frame(handle, frame.cid, frame.payload),
            }
        }
    }

    /// An L2CAP frame from a link to the host, fragmented into ACL packets of the transport's
    /// size (the C++ links' send functions).
    pub fn send_l2cap(&mut self, transport: Transport, handle: u16, cid: u16, payload: &[u8]) {
        for packet in acl_packets(handle, cid, payload, transport.max_acl_data()) {
            self.output.push((PacketType::Acl, packet));
        }
    }

    /// The audio devices Windows has connected (Presence), handed to Android's HAL in a vendor
    /// event of WSA-Rust's own: 0xFF, "WSAC", version 1, count, the addresses.
    pub fn send_presence(&mut self, connected: &[u64]) {
        let count = connected.len().min(PRESENCE_MOST);
        let params = build(|w| {
            w.raw(b"WSAC").u8(1).u8(count as u8);
            for &address in &connected[..count] {
                w.le(address, 6);
            }
        });
        self.event(hci::EVT_VENDOR, &params);
    }

    /// Presence changed in Windows.
    pub fn on_presence_changed(&mut self, connected: &[u64]) {
        let list = if connected.is_empty() {
            "no audio device".to_owned()
        } else {
            connected
                .iter()
                .map(|a| format!("{a:012X}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        self.log(&format!("presence: Windows has connected {list}"));
        self.send_presence(connected);
    }

    // -----------------------------------------------------------------------------------------
    // Events to the host
    // -----------------------------------------------------------------------------------------

    /// An event with any parameters (a classic link's security events). Parameters beyond 255
    /// bytes are cut.
    pub fn send_event(&mut self, code: u8, params: &[u8]) {
        self.event(code, params);
    }

    fn event(&mut self, code: u8, params: &[u8]) {
        let params = &params[..params.len().min(255)];
        let mut packet = Vec::with_capacity(2 + params.len());
        packet.push(code);
        packet.push(params.len() as u8);
        packet.extend_from_slice(params);
        self.output.push((PacketType::Event, packet));
    }

    fn le_meta(&mut self, subevent: u8, params: &[u8]) {
        let mut all = Vec::with_capacity(1 + params.len());
        all.push(subevent);
        all.extend_from_slice(params);
        self.event(hci::EVT_LE_META, &all);
    }

    fn command_complete(&mut self, opcode: u16, status: u8, params: &[u8]) {
        // Unsuccessful commands return only the status; "unknown command" has nothing else to say.
        let params = if status == hci::SUCCESS { params } else { &[] };
        let mut all = build(|w| {
            w.u8(1).u16(opcode).u8(status);
        });
        all.extend_from_slice(params);
        self.event(hci::EVT_COMMAND_COMPLETE, &all);
    }

    /// Command Complete whose parameters stay even when the status is not success.
    fn command_complete_raw(&mut self, opcode: u16, status: u8, params: &[u8]) {
        let mut all = build(|w| {
            w.u8(1).u16(opcode).u8(status);
        });
        all.extend_from_slice(params);
        self.event(hci::EVT_COMMAND_COMPLETE, &all);
    }

    fn command_status(&mut self, opcode: u16, status: u8) {
        self.event(
            hci::EVT_COMMAND_STATUS,
            &build(|w| {
                w.u8(status).u8(1).u16(opcode);
            }),
        );
    }

    // -----------------------------------------------------------------------------------------
    // Scanning
    // -----------------------------------------------------------------------------------------

    /// An advertisement the platform's watcher received.
    pub fn on_advertisement(&mut self, report: &Advertisement) {
        self.last_rssi.insert(report.address, report.rssi);
        let name = advertised_name(&report.data);
        if !name.is_empty() {
            self.names.insert(report.address, name);
        }
        if !self.scanning || (!self.active_scan && report.event_type == hci::SCAN_RSP) {
            return;
        }
        if report.data.len() > LEGACY_ADV_DATA {
            return; // not a legacy report
        }
        if self.filter_duplicates {
            let last = self.reported.entry((report.address, report.event_type)).or_default();
            if *last == report.data && !last.is_empty() {
                return;
            }
            last.clone_from(&report.data);
        }
        let params = build(|w| {
            w.u8(1) // one report
                .u8(report.event_type)
                .u8(u8::from(report.random_address))
                .le(report.address, 6)
                .u8(report.data.len() as u8)
                .raw(&report.data)
                .u8(report.rssi as u8);
        });
        self.le_meta(hci::LE_ADVERTISING_REPORT, &params);
    }

    // -----------------------------------------------------------------------------------------
    // Connections
    // -----------------------------------------------------------------------------------------

    fn on_connection_command(&mut self, opcode: u16, params: &[u8]) -> Result<bool, Truncated> {
        let mut r = Reader::new(params);
        match opcode {
            LE_CREATE_CONNECTION => self.le_create_connection(params)?,
            DISCONNECT => self.disconnect(params)?,
            LE_READ_REMOTE_FEATURES => {
                let handle = r.u16()? & 0x0FFF; // 12-bit connection handle
                if !self.has_link(handle) {
                    self.command_status(opcode, hci::UNKNOWN_CONNECTION);
                    return Ok(true);
                }
                self.command_status(opcode, hci::SUCCESS);
                self.le_meta(
                    hci::LE_READ_REMOTE_FEATURES_COMPLETE,
                    &build(|w| {
                        w.u8(hci::SUCCESS).u16(handle).le(LE_FEATURES, 8);
                    }),
                );
            }
            READ_REMOTE_VERSION => {
                let handle = r.u16()? & 0x0FFF;
                if !self.has_link(handle) {
                    self.command_status(opcode, hci::UNKNOWN_CONNECTION);
                    return Ok(true);
                }
                self.command_status(opcode, hci::SUCCESS);
                self.event(
                    hci::EVT_READ_REMOTE_VERSION_COMPLETE,
                    &build(|w| {
                        w.u8(hci::SUCCESS).u16(handle).u8(LMP_VERSION).u16(COMPANY).u16(0);
                    }),
                );
            }
            REMOTE_NAME_REQUEST => {
                // Answered from what the devices advertise or the inquiry found, else from what
                // Windows knows of the device (a paired one).
                let peer = r.le(6)?;
                self.command_status(opcode, hci::SUCCESS);
                match self.names.get(&peer).filter(|n| !n.is_empty()).cloned() {
                    Some(name) => self.answer_name(peer, &name),
                    None => self.backend.request_name(peer),
                }
            }
            REMOTE_NAME_REQUEST_CANCEL => {
                let peer = r.le(6)?;
                self.command_complete(
                    opcode,
                    hci::SUCCESS,
                    &build(|w| {
                        w.le(peer, 6);
                    }),
                );
            }
            LE_START_ENCRYPTION => {
                // Android encrypts with the key of its bond (or the pairing's STK). The radio link
                // is Windows' and is encrypted by Windows when the device needs it: report success.
                let handle = r.u16()? & 0x0FFF;
                if !self.links.get(&handle).is_some_and(|l| l.transport == Transport::Le) {
                    self.command_status(opcode, hci::UNKNOWN_CONNECTION);
                    return Ok(true);
                }
                self.command_status(opcode, hci::SUCCESS);
                self.event(
                    hci::EVT_ENCRYPTION_CHANGE,
                    &build(|w| {
                        w.u8(hci::SUCCESS).u16(handle).u8(0x01);
                    }),
                );
                self.backend.le_encrypted(handle);
            }
            LE_CONNECTION_UPDATE => {
                // Windows chooses the connection parameters with the device; report the request
                // as done.
                let handle = r.u16()? & 0x0FFF;
                let _min_interval = r.u16()?;
                let max_interval = r.u16()?;
                let latency = r.u16()?;
                let timeout = r.u16()?;
                if !self.has_link(handle) {
                    self.command_status(opcode, hci::UNKNOWN_CONNECTION);
                    return Ok(true);
                }
                self.command_status(opcode, hci::SUCCESS);
                self.le_meta(
                    hci::LE_CONNECTION_UPDATE_COMPLETE,
                    &build(|w| {
                        w.u8(hci::SUCCESS)
                            .u16(handle)
                            .u16(max_interval)
                            .u16(latency)
                            .u16(timeout);
                    }),
                );
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The answer to a Remote Name Request: what the controller knew, or what Windows knows
    /// (empty: it knows none).
    pub fn on_windows_name(&mut self, peer: u64, name: &[u8]) {
        if !name.is_empty() {
            self.names.insert(peer, name.to_vec());
        }
        self.answer_name(peer, name);
    }

    fn answer_name(&mut self, peer: u64, found: &[u8]) {
        // A name request pages the device over BR/EDR, which tells the host its host features
        // (Secure Simple Pairing): without them Android falls back to legacy PIN pairing. This
        // holds for a dual-mode device Android saw only over LE as well.
        if !found.is_empty() {
            self.event(
                hci::EVT_REMOTE_HOST_FEATURES_NOTIFICATION,
                &build(|w| {
                    w.le(peer, 6).le(REMOTE_HOST_FEATURES, 8);
                }),
            );
        }
        let mut field = [0u8; 248];
        let n = found.len().min(247);
        field[..n].copy_from_slice(&found[..n]);
        let status = if found.is_empty() {
            hci::PAGE_TIMEOUT
        } else {
            hci::SUCCESS
        };
        self.event(
            hci::EVT_REMOTE_NAME_REQUEST_COMPLETE,
            &build(|w| {
                w.u8(status).le(peer, 6).raw(&field);
            }),
        );
    }

    fn le_create_connection(&mut self, params: &[u8]) -> Result<(), Truncated> {
        let mut r = Reader::new(params);
        let scan_interval = r.u16()?;
        let _scan_window = r.u16()?;
        let filter_policy = r.u8()?;
        let mut peer_type = r.u8()?;
        let mut peer = r.le(6)?;
        let own_type = r.u8()?; // 0 public, 1 random (2/3: controller-generated RPAs, not offered)
        let interval = r.u16()?;
        let _max_interval = r.u16()?;
        let latency = r.u16()?;
        let timeout = r.u16()?;

        if self.le_connecting {
            self.command_status(LE_CREATE_CONNECTION, hci::COMMAND_DISALLOWED);
            return Ok(());
        }
        self.le_connecting = true;
        self.command_status(LE_CREATE_CONNECTION, hci::SUCCESS);
        let mut accept_list = filter_policy != 0;
        if accept_list && scan_interval <= DIRECT_CONNECT_SCAN_INTERVAL {
            // Android 15 makes even an app's direct GATT connection (BluetoothDevice.connectGatt)
            // through the Filter Accept List, with the peer address left empty and fast scan
            // parameters. A controller connects to the first listed device it hears; the bridge
            // takes the listed one Windows has seen advertising, or the only one listed.
            // Background connections (slow scan, to bonded devices) keep waiting: Windows connects
            // those itself.
            let seen = self
                .accept_list
                .iter()
                .find(|entry| self.last_rssi.contains_key(&entry.1));
            let chosen = seen.or(if self.accept_list.len() == 1 {
                self.accept_list.first()
            } else {
                None
            });
            if let Some(&(kind, address)) = chosen {
                peer_type = kind;
                peer = address;
                accept_list = false;
                let line = format!(
                    "le: direct connection through the accept list ({} listed): {peer:012X}",
                    self.accept_list.len()
                );
                self.log(&line);
            }
        }
        let mut attempt = LeAttempt {
            handle: None,
            generation: self.generation,
            cancel: false,
            lost: false,
            peer_type,
            peer,
            interval,
            latency,
            timeout,
        };
        if !accept_list {
            // Background connections to bonded devices come with pairing; until then the request
            // waits for its cancellation.
            let handle = self.new_handle();
            attempt.handle = Some(handle);
            self.log(&format!("le: connecting to {peer:012X}"));
            let addresses = LinkAddresses {
                own: if own_type & 0x01 != 0 {
                    self.random_address
                } else {
                    self.address
                },
                own_random: own_type & 0x01 != 0,
                peer,
                peer_random: peer_type & 0x01 != 0,
            };
            self.le_attempt = Some(attempt);
            self.backend.le_connect(handle, addresses);
        } else {
            self.le_attempt = Some(attempt);
        }
        Ok(())
    }

    /// The platform's outcome of [`LeBackend::le_connect`](crate::LeBackend::le_connect).
    pub fn on_le_connect_result(&mut self, handle: u16, result: ConnectResult) {
        let attempt = match self.le_attempt {
            Some(a) if a.handle == Some(handle) => a,
            _ => {
                // Nobody asked for this link (any more).
                if result == ConnectResult::Connected {
                    self.backend.close_link(handle);
                }
                return;
            }
        };
        self.le_attempt = None;
        let mut status = match result {
            ConnectResult::Connected => hci::SUCCESS,
            ConnectResult::Failed(status) => status,
        };
        let mut connected = result == ConnectResult::Connected;
        if connected && attempt.cancel {
            self.backend.close_link(handle);
            connected = false;
            status = hci::UNKNOWN_CONNECTION;
        }
        if attempt.generation != self.generation {
            // A reset came in between: nobody waits for this.
            if connected {
                self.backend.close_link(handle);
            }
            self.le_connecting = false;
            return;
        }
        self.finish_le_attempt(&attempt, status, connected.then_some(handle));
    }

    fn finish_le_attempt(&mut self, attempt: &LeAttempt, status: u8, handle: Option<u16>) {
        let link = handle.is_some();
        let complete = build(|w| {
            w.u8(status)
                .u16(handle.unwrap_or(0))
                .u8(0x00) // central
                .u8(attempt.peer_type & 0x01)
                .le(attempt.peer, 6)
                .u16(if link { attempt.interval } else { 0 })
                .u16(if link { attempt.latency } else { 0 })
                .u16(if link { attempt.timeout } else { 0 })
                .u8(0x00);
        });
        let mut lost = None;
        if let Some(handle) = handle {
            if attempt.lost {
                lost = Some(handle);
            } else {
                self.links.insert(
                    handle,
                    Link {
                        transport: Transport::Le,
                        reassembler: AclReassembler::new(),
                        address: attempt.peer,
                    },
                );
            }
            self.log(&format!(
                "le: connected to {:012X} as handle 0x{handle:04X}",
                attempt.peer
            ));
        } else {
            self.log(&format!(
                "le: connection to {:012X} not established (status 0x{status:02X})",
                attempt.peer
            ));
        }
        self.le_meta(hci::LE_CONNECTION_COMPLETE, &complete);
        if let Some(handle) = lost {
            // The device left before the link was listed.
            self.backend.close_link(handle);
            self.event(
                hci::EVT_DISCONNECTION_COMPLETE,
                &build(|w| {
                    w.u8(hci::SUCCESS).u16(handle).u8(hci::CONNECTION_TIMEOUT);
                }),
            );
        }
        self.le_connecting = false;
    }

    fn cancel_connect(&mut self) {
        let Some(attempt) = self.le_attempt.as_mut() else {
            return;
        };
        attempt.cancel = true;
        if attempt.handle.is_none() {
            // The accept list wait ends with the cancellation.
            let attempt = *attempt;
            self.le_attempt = None;
            if attempt.generation != self.generation {
                self.le_connecting = false;
                return;
            }
            self.finish_le_attempt(&attempt, hci::UNKNOWN_CONNECTION, None);
        }
    }

    /// The link `handle` closed on its own (the device disconnected); `reason` is the HCI
    /// disconnect reason (the C++ LE link used 0x08, connection timeout).
    pub fn on_link_closed(&mut self, handle: u16, reason: u8) {
        if self.links.remove(&handle).is_none() {
            // Not listed yet: the attempt reports the loss; otherwise the host disconnected first.
            if let Some(attempt) = self.le_attempt.as_mut().filter(|a| a.handle == Some(handle)) {
                attempt.lost = true;
            }
            return;
        }
        self.backend.close_link(handle);
        self.event(
            hci::EVT_DISCONNECTION_COMPLETE,
            &build(|w| {
                w.u8(hci::SUCCESS).u16(handle).u8(reason);
            }),
        );
    }

    fn disconnect(&mut self, params: &[u8]) -> Result<(), Truncated> {
        let handle = Reader::new(params).u16()? & 0x0FFF;
        let reason = params.get(2).copied().unwrap_or(0);
        if self.links.remove(&handle).is_none() {
            self.command_status(DISCONNECT, hci::UNKNOWN_CONNECTION);
            return Ok(());
        }
        self.command_status(DISCONNECT, hci::SUCCESS);
        self.log(&format!(
            "hci: disconnecting handle 0x{handle:04X} (reason 0x{reason:02X})"
        ));
        self.backend.close_link(handle);
        self.event(
            hci::EVT_DISCONNECTION_COMPLETE,
            &build(|w| {
                w.u8(hci::SUCCESS).u16(handle).u8(hci::LOCAL_HOST_TERMINATED);
            }),
        );
        Ok(())
    }

    fn handle_in_use(&self, handle: u16) -> bool {
        self.links.contains_key(&handle)
            || self.le_attempt.is_some_and(|a| a.handle == Some(handle))
            || self.classic_attempt.is_some_and(|a| a.handle == handle)
    }

    fn new_handle(&mut self) -> u16 {
        let next = |h: u16| if h >= 0x0EFF { 0x0040 } else { h + 1 };
        let mut handle = self.next_handle;
        while self.handle_in_use(handle) {
            handle = next(handle);
        }
        self.next_handle = next(handle);
        handle
    }

    // -----------------------------------------------------------------------------------------
    // Classic (BR/EDR)
    // -----------------------------------------------------------------------------------------

    fn start_inquiry(&mut self, params: &[u8]) {
        // LAP (3), length in 1.28 s units, the number of responses (0: unlimited).
        let length = params.get(3).copied().unwrap_or(8);
        let limit = params.get(4).copied().map_or(0, usize::from);
        self.stop_inquiry(); // a new inquiry replaces one still running
        self.inquiring = true;
        self.inquiry_limit = limit;
        self.inquiry_reported.clear();
        self.inquirer_running = true;
        self.backend.start_inquiry();
        // The inquiry length is the protocol's own timeout.
        let duration = u64::from(length.clamp(1, 0x30)) * 1280;
        self.inquiry_deadline = Some(self.backend.now_ms() + duration);
    }

    fn stop_inquiry(&mut self) {
        self.inquiry_deadline = None;
        if self.inquirer_running {
            self.inquirer_running = false;
            self.backend.stop_inquiry();
        }
        self.inquiring = false;
    }

    /// When [`on_timer`](Self::on_timer) has something to do next (clock milliseconds).
    #[must_use]
    pub fn next_deadline(&self) -> Option<u64> {
        self.inquiry_deadline
    }

    /// Runs what is due by the backend's clock: the end of an inquiry.
    pub fn on_timer(&mut self) {
        let Some(deadline) = self.inquiry_deadline else { return };
        if self.backend.now_ms() < deadline {
            return;
        }
        self.inquiry_deadline = None;
        if self.inquirer_running {
            self.inquirer_running = false;
            self.backend.stop_inquiry();
        }
        self.inquiring = false;
        self.event(hci::EVT_INQUIRY_COMPLETE, &[hci::SUCCESS]);
    }

    /// A classic device Windows' search reported.
    pub fn on_inquiry_device(&mut self, device: &DiscoveredDevice) {
        self.last_rssi.insert(device.address, device.rssi);
        if !device.name.is_empty() {
            self.names.insert(device.address, device.name.clone());
        }
        if !self.inquiring || !self.inquiry_reported.insert(device.address) {
            return;
        }
        if self.inquiry_limit != 0 && self.inquiry_reported.len() > self.inquiry_limit {
            return;
        }
        let mode = self.inquiry_mode;
        let line = format!(
            "inquiry: {:012X} \"{}\" class 0x{:06X}{}",
            device.address,
            String::from_utf8_lossy(&device.name),
            device.class_of_device,
            if device.paired { " (paired with Windows)" } else { "" }
        );
        self.log(&line);
        const PAGE_SCAN_R1: u8 = 0x01;
        let mut result = Writer::new();
        result.u8(1).le(device.address, 6).u8(PAGE_SCAN_R1);
        if mode == 0 {
            result.u8(0).u8(0).le(u64::from(device.class_of_device), 3).u16(0);
            self.event(hci::EVT_INQUIRY_RESULT, result.data());
            return;
        }
        result
            .u8(0)
            .le(u64::from(device.class_of_device), 3)
            .u16(0)
            .u8(device.rssi as u8);
        if mode == 1 {
            self.event(hci::EVT_INQUIRY_RESULT_WITH_RSSI, result.data());
            return;
        }
        // Extended inquiry response: the complete local name, zero-padded to 240 bytes.
        let mut eir = [0u8; 240];
        let n = device.name.len().min(238);
        if n > 0 {
            eir[0] = (n + 1) as u8;
            eir[1] = 0x09;
            eir[2..2 + n].copy_from_slice(&device.name[..n]);
        }
        result.raw(&eir);
        self.event(hci::EVT_EXTENDED_INQUIRY_RESULT, result.data());
    }

    fn create_connection(&mut self, params: &[u8]) -> Result<(), Truncated> {
        // The packet types, page scan mode and clock offset do not matter to Windows.
        let peer = Reader::new(params).le(6)?;
        if self
            .links
            .values()
            .any(|l| l.transport == Transport::BrEdr && l.address == peer)
        {
            self.command_status(CREATE_CONNECTION, hci::CONNECTION_EXISTS);
            return Ok(());
        }
        if self.classic_connecting {
            self.command_status(CREATE_CONNECTION, hci::COMMAND_DISALLOWED);
            return Ok(());
        }
        self.classic_connecting = true;
        self.command_status(CREATE_CONNECTION, hci::SUCCESS);
        let handle = self.new_handle();
        self.classic_attempt = Some(ClassicAttempt {
            handle,
            peer,
            generation: self.generation,
            cancel: false,
        });
        self.log(&format!("classic: connecting to {peer:012X}"));
        self.backend.classic_connect(handle, peer);
        Ok(())
    }

    /// The platform's outcome of
    /// [`ClassicBackend::classic_connect`](crate::ClassicBackend::classic_connect).
    pub fn on_classic_connect_result(&mut self, handle: u16, result: ConnectResult) {
        let attempt = match self.classic_attempt {
            Some(a) if a.handle == handle => a,
            _ => {
                if result == ConnectResult::Connected {
                    self.backend.close_link(handle);
                }
                return;
            }
        };
        self.classic_attempt = None;
        let mut status = match result {
            ConnectResult::Connected => hci::SUCCESS,
            ConnectResult::Failed(status) => status,
        };
        let mut connected = result == ConnectResult::Connected;
        if connected && attempt.cancel {
            self.backend.close_link(handle);
            connected = false;
            status = hci::UNKNOWN_CONNECTION;
        }
        if attempt.generation != self.generation {
            // A reset came in between: nobody waits for this.
            if connected {
                self.backend.close_link(handle);
            }
            self.classic_connecting = false;
            return;
        }
        let peer = attempt.peer;
        if connected {
            self.links.insert(
                handle,
                Link {
                    transport: Transport::BrEdr,
                    reassembler: AclReassembler::new(),
                    address: peer,
                },
            );
            self.log(&format!("classic: connected to {peer:012X} as handle 0x{handle:04X}"));
        } else {
            self.log(&format!(
                "classic: connection to {peer:012X} not established (status 0x{status:02X})"
            ));
        }
        self.event(
            hci::EVT_CONNECTION_COMPLETE,
            &build(|w| {
                w.u8(status)
                    .u16(if connected { handle } else { 0 })
                    .le(peer, 6)
                    .u8(0x01 /* ACL */)
                    .u8(0x00);
            }),
        );
        self.classic_connecting = false;
    }

    fn classic_by_handle(&self, handle: u16) -> bool {
        self.links
            .get(&(handle & 0x0FFF))
            .is_some_and(|l| l.transport == Transport::BrEdr)
    }

    fn classic_by_address(&self, address: u64) -> Option<u16> {
        self.links
            .iter()
            .find(|(_, l)| l.transport == Transport::BrEdr && l.address == address)
            .map(|(&h, _)| h)
    }

    /// Replies to the controller's security questions: Command Complete with the address, then
    /// the link carries on.
    fn reply(&mut self, opcode: u16, r: &mut Reader<'_>, command: Option<SecurityCommand>) -> Result<bool, Truncated> {
        let peer = r.le(6)?;
        self.command_complete(
            opcode,
            hci::SUCCESS,
            &build(|w| {
                w.le(peer, 6);
            }),
        );
        if let (Some(handle), Some(command)) = (self.classic_by_address(peer), command) {
            self.backend.classic_security(handle, command);
        }
        Ok(true)
    }

    /// A command answered with Command Status and then its own event, for a classic handle.
    fn with_link(&mut self, opcode: u16, handle: u16, code: u8, params: Vec<u8>) -> Result<bool, Truncated> {
        let known = self.classic_by_handle(handle);
        self.command_status(opcode, if known { hci::SUCCESS } else { hci::UNKNOWN_CONNECTION });
        if known {
            self.event(code, &params);
        }
        Ok(true)
    }

    /// A per-connection setting answered with Command Complete: status, handle (and `extra`).
    fn setting(&mut self, opcode: u16, handle: u16, extra: &[u8]) -> Result<bool, Truncated> {
        let known = self.links.contains_key(&(handle & 0x0FFF));
        let mut answer = build(|w| {
            w.u16(handle);
        });
        if known {
            answer.extend_from_slice(extra);
        }
        self.command_complete_raw(
            opcode,
            if known { hci::SUCCESS } else { hci::UNKNOWN_CONNECTION },
            &answer,
        );
        Ok(true)
    }

    fn on_classic_command(&mut self, opcode: u16, params: &[u8]) -> Result<bool, Truncated> {
        let mut r = Reader::new(params);
        match opcode {
            CREATE_CONNECTION => {
                self.create_connection(params)?;
                Ok(true)
            }
            CREATE_CONNECTION_CANCEL => {
                let peer = r.le(6)?;
                let pending = self.classic_connecting && self.classic_attempt.is_some_and(|a| a.peer == peer);
                if pending && let Some(attempt) = self.classic_attempt.as_mut() {
                    attempt.cancel = true;
                }
                let status = if pending { hci::SUCCESS } else { hci::UNKNOWN_CONNECTION };
                self.command_complete_raw(
                    opcode,
                    status,
                    &build(|w| {
                        w.le(peer, 6);
                    }),
                );
                Ok(true)
            }
            AUTHENTICATION_REQUESTED => {
                let handle = r.u16()?;
                let known = self.classic_by_handle(handle);
                self.command_status(opcode, if known { hci::SUCCESS } else { hci::UNKNOWN_CONNECTION });
                if known {
                    self.backend
                        .classic_security(handle & 0x0FFF, SecurityCommand::Authenticate);
                }
                Ok(true)
            }
            SET_ENCRYPTION => {
                // The radio link is Windows'; Windows encrypts it with the device. Report what
                // Android asked.
                let handle = r.u16()?;
                let enable = r.u8()?;
                let params = build(|w| {
                    w.u8(hci::SUCCESS).u16(handle & 0x0FFF).u8(u8::from(enable != 0));
                });
                self.with_link(opcode, handle, hci::EVT_ENCRYPTION_CHANGE, params)
            }
            LINK_KEY_REPLY => self.reply(opcode, &mut r, Some(SecurityCommand::LinkKeyReply(true))),
            LINK_KEY_NEGATIVE_REPLY => self.reply(opcode, &mut r, Some(SecurityCommand::LinkKeyReply(false))),
            IO_CAPABILITY_REPLY => self.reply(opcode, &mut r, Some(SecurityCommand::IoCapabilityReply(true))),
            IO_CAPABILITY_NEGATIVE_REPLY => self.reply(opcode, &mut r, Some(SecurityCommand::IoCapabilityReply(false))),
            USER_CONFIRMATION_REPLY => self.reply(opcode, &mut r, Some(SecurityCommand::UserConfirmation(true))),
            USER_CONFIRMATION_NEGATIVE_REPLY => {
                self.reply(opcode, &mut r, Some(SecurityCommand::UserConfirmation(false)))
            }
            // Never asked: Windows' passkeys come as PIN requests.
            USER_PASSKEY_REPLY | USER_PASSKEY_NEGATIVE_REPLY => self.reply(opcode, &mut r, None),
            PIN_CODE_REPLY => {
                let peer = r.le(6)?;
                let length = usize::from(r.u8()?).min(16);
                let pin = r.bytes(16)?;
                self.command_complete(
                    opcode,
                    hci::SUCCESS,
                    &build(|w| {
                        w.le(peer, 6);
                    }),
                );
                if let Some(handle) = self.classic_by_address(peer) {
                    self.backend
                        .classic_security(handle, SecurityCommand::PinCode(Some(pin[..length].to_vec())));
                }
                Ok(true)
            }
            PIN_CODE_NEGATIVE_REPLY => self.reply(opcode, &mut r, Some(SecurityCommand::PinCode(None))),
            READ_REMOTE_FEATURES => {
                let handle = r.u16()?;
                let params = build(|w| {
                    w.u8(hci::SUCCESS).u16(handle & 0x0FFF).le(LMP_FEATURES_PAGE0, 8);
                });
                self.with_link(opcode, handle, hci::EVT_READ_REMOTE_FEATURES_COMPLETE, params)
            }
            READ_REMOTE_EXTENDED_FEATURES => {
                let handle = r.u16()?;
                let page = r.u8()?;
                let features = match page {
                    0 => LMP_FEATURES_PAGE0,
                    1 => REMOTE_HOST_FEATURES,
                    _ => 0,
                };
                let params = build(|w| {
                    w.u8(hci::SUCCESS).u16(handle & 0x0FFF).u8(page).u8(1).le(features, 8);
                });
                self.with_link(opcode, handle, hci::EVT_READ_REMOTE_EXTENDED_FEATURES_COMPLETE, params)
            }
            READ_CLOCK_OFFSET => {
                let handle = r.u16()?;
                let params = build(|w| {
                    w.u8(hci::SUCCESS).u16(handle & 0x0FFF).u16(0);
                });
                self.with_link(opcode, handle, hci::EVT_READ_CLOCK_OFFSET_COMPLETE, params)
            }
            CHANGE_PACKET_TYPE => {
                let handle = r.u16()?;
                let types = r.u16()?;
                let params = build(|w| {
                    w.u8(hci::SUCCESS).u16(handle & 0x0FFF).u16(types);
                });
                self.with_link(opcode, handle, hci::EVT_PACKET_TYPE_CHANGED, params)
            }
            SNIFF_MODE => {
                let handle = r.u16()?;
                let max_interval = r.u16()?;
                let params = build(|w| {
                    w.u8(hci::SUCCESS).u16(handle & 0x0FFF).u8(0x02).u16(max_interval);
                });
                self.with_link(opcode, handle, hci::EVT_MODE_CHANGE, params)
            }
            EXIT_SNIFF_MODE => {
                let handle = r.u16()?;
                let params = build(|w| {
                    w.u8(hci::SUCCESS).u16(handle & 0x0FFF).u8(0x00).u16(0);
                });
                self.with_link(opcode, handle, hci::EVT_MODE_CHANGE, params)
            }
            ROLE_DISCOVERY => self.setting(opcode, r.u16()?, &[0x00]), // central
            READ_LINK_POLICY => self.setting(opcode, r.u16()?, &0x0005u16.to_le_bytes()), // role switch, sniff
            READ_SUPERVISION_TIMEOUT => self.setting(opcode, r.u16()?, &0x7D00u16.to_le_bytes()),
            READ_ENCRYPTION_KEY_SIZE => self.setting(opcode, r.u16()?, &[16]),
            WRITE_LINK_POLICY | SNIFF_SUBRATING | WRITE_FLUSH_TIMEOUT | WRITE_SUPERVISION_TIMEOUT => {
                self.setting(opcode, r.u16()?, &[])
            }
            _ => Ok(false),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Command handlers: the Command Complete parameters after the status
    // -----------------------------------------------------------------------------------------

    fn ok(&mut self, _: &[u8]) -> Handled {
        Ok(Vec::new())
    }

    fn reset(&mut self, _: &[u8]) -> Handled {
        self.backend.stop_scan();
        self.stop_inquiry();
        // Connections end with a reset (the HAL sends one when Bluetooth is turned off); a
        // connection attempt in progress is dropped without an event (its generation is gone).
        self.generation = self.generation.wrapping_add(1);
        self.cancel_connect();
        if let Some(attempt) = self.classic_attempt.as_mut() {
            attempt.cancel = true;
        }
        for handle in core::mem::take(&mut self.links).into_keys() {
            self.backend.close_link(handle);
        }
        self.scanning = false;
        self.filter_duplicates = false;
        self.active_scan = true;
        self.reported.clear();
        self.inquiry_mode = 0;
        self.log("hci: reset");
        Ok(Vec::new())
    }

    fn read_local_name(&mut self, _: &[u8]) -> Handled {
        let mut name = vec![0u8; 248];
        let n = self.local_name.len().min(247);
        name[..n].copy_from_slice(&self.local_name[..n]);
        Ok(name)
    }

    fn write_local_name(&mut self, params: &[u8]) -> Handled {
        let bytes = &params[..params.len().min(248)];
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        self.local_name = bytes[..end].to_vec();
        let line = format!("hci: local name \"{}\"", String::from_utf8_lossy(&self.local_name));
        self.log(&line);
        Ok(Vec::new())
    }

    fn read_scan_enable(&mut self, _: &[u8]) -> Handled {
        Ok(vec![0x00])
    }

    fn read_class_of_device(&mut self, _: &[u8]) -> Handled {
        Ok(build(|w| {
            w.le(0x0C010C, 3); // computer, laptop
        }))
    }

    fn read_voice_setting(&mut self, _: &[u8]) -> Handled {
        Ok(0x0060u16.to_le_bytes().to_vec())
    }

    fn read_number_of_supported_iac(&mut self, _: &[u8]) -> Handled {
        Ok(vec![0x01])
    }

    fn read_current_iac_lap(&mut self, _: &[u8]) -> Handled {
        Ok(build(|w| {
            w.u8(1).le(0x9E8B33, 3); // general inquiry access code
        }))
    }

    fn read_inquiry_response_tx_power(&mut self, _: &[u8]) -> Handled {
        Ok(vec![0x00])
    }

    fn read_le_host_support(&mut self, _: &[u8]) -> Handled {
        Ok(vec![0x01, 0x00])
    }

    fn read_default_link_policy(&mut self, _: &[u8]) -> Handled {
        Ok(0x0005u16.to_le_bytes().to_vec())
    }

    fn read_local_version(&mut self, _: &[u8]) -> Handled {
        Ok(build(|w| {
            w.u8(HCI_VERSION)
                .u16(HCI_REVISION)
                .u8(LMP_VERSION)
                .u16(COMPANY)
                .u16(LMP_SUBVERSION);
        }))
    }

    fn read_local_commands(&mut self, _: &[u8]) -> Handled {
        Ok(self.supported_commands.to_vec())
    }

    fn read_local_features(&mut self, _: &[u8]) -> Handled {
        Ok(LMP_FEATURES_PAGE0.to_le_bytes().to_vec())
    }

    fn read_local_extended_features(&mut self, params: &[u8]) -> Handled {
        let page = Reader::new(params).u8()?;
        // Page 1 holds the host's features (the host sets them through its own commands).
        let features = match page {
            0 => LMP_FEATURES_PAGE0,
            1 => 0x0F,
            2 => LMP_FEATURES_PAGE2,
            _ => 0,
        };
        Ok(build(|w| {
            w.u8(page).u8(2).le(features, 8);
        }))
    }

    fn read_buffer_size(&mut self, _: &[u8]) -> Handled {
        Ok(build(|w| {
            w.u16(ACL_LENGTH).u8(SCO_LENGTH).u16(ACL_COUNT).u16(SCO_COUNT);
        }))
    }

    fn read_bd_addr(&mut self, _: &[u8]) -> Handled {
        Ok(build(|w| {
            w.le(self.address, 6);
        }))
    }

    fn le_read_buffer_size(&mut self, _: &[u8]) -> Handled {
        Ok(build(|w| {
            w.u16(LE_ACL_LENGTH).u8(LE_ACL_COUNT);
        }))
    }

    fn le_read_local_features(&mut self, _: &[u8]) -> Handled {
        Ok(LE_FEATURES.to_le_bytes().to_vec())
    }

    fn le_read_advertising_tx_power(&mut self, _: &[u8]) -> Handled {
        Ok(vec![0x00])
    }

    fn le_set_scan_parameters(&mut self, params: &[u8]) -> Handled {
        let kind = Reader::new(params).u8()?;
        self.active_scan = kind == 0x01;
        Ok(Vec::new())
    }

    fn le_set_scan_enable(&mut self, params: &[u8]) -> Handled {
        let mut r = Reader::new(params);
        let enable = r.u8()? != 0;
        let filter = r.u8()? != 0;
        self.scanning = enable;
        self.filter_duplicates = filter;
        self.reported.clear();
        if enable {
            self.backend.start_scan(self.active_scan);
        } else {
            self.backend.stop_scan();
        }
        Ok(Vec::new())
    }

    fn le_read_accept_list_size(&mut self, _: &[u8]) -> Handled {
        Ok(vec![ACCEPT_LIST_SIZE])
    }

    // LE Filter Accept List: address type (0 public, 1 random; 0xFF anonymous advertisers) and
    // address.
    fn le_clear_accept_list(&mut self, _: &[u8]) -> Handled {
        self.accept_list.clear();
        Ok(Vec::new())
    }

    fn le_add_to_accept_list(&mut self, params: &[u8]) -> Handled {
        let mut r = Reader::new(params);
        let kind = r.u8()?;
        let address = r.le(6)?;
        if kind > 1 || self.accept_list.contains(&(kind, address)) {
            return Ok(Vec::new()); // anonymous advertisers: nobody to connect to
        }
        if self.accept_list.len() >= usize::from(ACCEPT_LIST_SIZE) {
            return Err(Fail(hci::MEMORY_CAPACITY_EXCEEDED));
        }
        self.accept_list.push((kind, address));
        self.log(&format!(
            "le: accept list + {address:012X}{}",
            if kind != 0 { " (random)" } else { "" }
        ));
        Ok(Vec::new())
    }

    fn le_remove_from_accept_list(&mut self, params: &[u8]) -> Handled {
        let mut r = Reader::new(params);
        let kind = r.u8()?;
        let address = r.le(6)?;
        let before = self.accept_list.len();
        self.accept_list.retain(|&entry| entry != (kind, address));
        if self.accept_list.len() != before {
            self.log(&format!("le: accept list - {address:012X}"));
        }
        Ok(Vec::new())
    }

    fn le_create_connection_cancel(&mut self, _: &[u8]) -> Handled {
        if !self.le_connecting {
            return Err(Fail(hci::COMMAND_DISALLOWED));
        }
        // The cancellation itself follows this command's Command Complete (`on_command`): an
        // accept list wait ends with its LE Connection Complete after it, as the C++ thread did.
        Ok(Vec::new())
    }

    fn read_rssi(&mut self, params: &[u8]) -> Handled {
        let handle = Reader::new(params).u16()? & 0x0FFF;
        let address = self
            .links
            .get(&handle)
            .map(|l| l.address)
            .ok_or(Fail(hci::UNKNOWN_CONNECTION))?;
        let rssi = self.last_rssi.get(&address).copied().unwrap_or(DEFAULT_RSSI);
        Ok(build(|w| {
            w.u16(handle).u8(rssi as u8);
        }))
    }

    fn le_encrypt(&mut self, params: &[u8]) -> Handled {
        let mut r = Reader::new(params);
        let key: Block = r.bytes(16)?.try_into().map_err(|_| Fail(hci::INVALID_PARAMETERS))?;
        let plaintext: Block = r.bytes(16)?.try_into().map_err(|_| Fail(hci::INVALID_PARAMETERS))?;
        Ok(security_e(&key, &plaintext).to_vec())
    }

    fn le_rand(&mut self, _: &[u8]) -> Handled {
        let mut random = vec![0u8; 8];
        self.backend.fill(&mut random)?;
        Ok(random)
    }

    fn le_set_random_address(&mut self, params: &[u8]) -> Handled {
        self.random_address = Reader::new(params).le(6)?;
        Ok(Vec::new())
    }

    fn le_read_supported_states(&mut self, _: &[u8]) -> Handled {
        Ok(LE_SUPPORTED_STATES.to_le_bytes().to_vec())
    }

    fn delete_stored_link_key(&mut self, _: &[u8]) -> Handled {
        // The controller keeps no link keys (Android's stack holds them): nothing to delete.
        Ok(vec![0, 0])
    }

    fn read_inquiry_mode(&mut self, _: &[u8]) -> Handled {
        Ok(vec![self.inquiry_mode])
    }

    fn write_inquiry_mode(&mut self, params: &[u8]) -> Handled {
        let mode = Reader::new(params).u8()?;
        if mode > 2 {
            return Err(Fail(hci::INVALID_PARAMETERS));
        }
        self.inquiry_mode = mode;
        Ok(Vec::new())
    }
}
