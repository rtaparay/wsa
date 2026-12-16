// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The LE link core against a fake GATT database: ATT discovery, reads, writes (also prepared),
//! subscriptions with notifications and indications, LE signaling and the "Just Works" SMP
//! exchange.

mod common;

use std::collections::BTreeMap;

use common::CountingRng;
use wsa_bt_stack::crypto::c1;
use wsa_bt_stack::gatt::{CharacteristicInfo, DescriptorInfo, GattDatabase, HID_SERVICE, ServiceInfo, Uuid};
use wsa_bt_stack::l2cap::{CID_ATT, CID_LE_SIGNALING, CID_SMP};
use wsa_bt_stack::le_link::{Cccd, GattError, LeDevice, LeLinkCore, LinkAddresses};

const CUSTOM: [u8; 16] = [
    0x6E, 0x40, 0x00, 0x01, 0xB5, 0xA3, 0xF3, 0x93, 0xE0, 0xA9, 0xE5, 0x0E, 0x24, 0xDC, 0xCA, 0x9E,
];

#[derive(Debug, PartialEq, Eq, Clone)]
enum Op {
    WriteValue(u16, Vec<u8>, bool),
    WriteDescriptor(u16, Vec<u8>),
    WriteCccd(u16, Cccd),
    Watch(u16, bool),
}

#[derive(Debug, Default)]
struct FakeDevice {
    values: BTreeMap<u16, Vec<u8>>,
    descriptors: BTreeMap<u16, Vec<u8>>,
    errors: BTreeMap<u16, GattError>,
    ops: Vec<Op>,
    pair_fails: bool,
    log: Vec<String>,
}

impl FakeDevice {
    fn fail(&self, handle: u16) -> Result<(), GattError> {
        self.errors.get(&handle).map_or(Ok(()), |&e| Err(e))
    }
}

impl LeDevice for FakeDevice {
    fn read_value(&mut self, value_handle: u16) -> Result<Vec<u8>, GattError> {
        self.fail(value_handle)?;
        Ok(self.values.get(&value_handle).cloned().unwrap_or_default())
    }
    fn read_descriptor(&mut self, handle: u16) -> Result<Vec<u8>, GattError> {
        self.fail(handle)?;
        Ok(self.descriptors.get(&handle).cloned().unwrap_or_default())
    }
    fn read_cccd(&mut self, value_handle: u16) -> Result<u16, GattError> {
        self.fail(value_handle)?;
        Ok(0x0001)
    }
    fn write_value(&mut self, value_handle: u16, value: &[u8], with_response: bool) -> Result<(), GattError> {
        self.fail(value_handle)?;
        self.ops
            .push(Op::WriteValue(value_handle, value.to_vec(), with_response));
        Ok(())
    }
    fn write_descriptor(&mut self, handle: u16, value: &[u8]) -> Result<(), GattError> {
        self.fail(handle)?;
        self.ops.push(Op::WriteDescriptor(handle, value.to_vec()));
        Ok(())
    }
    fn write_cccd(&mut self, value_handle: u16, config: Cccd) -> Result<(), GattError> {
        self.ops.push(Op::WriteCccd(value_handle, config));
        self.errors.get(&(value_handle + 0x100)).map_or(Ok(()), |&e| Err(e))
    }
    fn watch(&mut self, value_handle: u16, on: bool) {
        self.ops.push(Op::Watch(value_handle, on));
    }
    fn pair_with_windows(&mut self) -> bool {
        !self.pair_fails
    }
    fn log(&mut self, line: &str) {
        self.log.push(line.to_owned());
    }
}

const PEERS: LinkAddresses = LinkAddresses {
    own: 0xA1A2_A3A4_A5A6,
    own_random: true,
    peer: 0xB1B2_B3B4_B5B6,
    peer_random: false,
};

fn database() -> GattDatabase {
    let custom = Uuid::from_be(CUSTOM);
    let mut custom2 = CUSTOM;
    custom2[3] = 2;
    GattDatabase::from_snapshot(vec![
        ServiceInfo {
            handle: 0x0020,
            uuid: custom,
            characteristics: vec![
                CharacteristicInfo {
                    handle: 0x0021,
                    properties: 0x2A,
                    uuid: custom,
                    descriptors: vec![
                        DescriptorInfo {
                            handle: 0x0024,
                            uuid: Uuid::from16(0x2901),
                        },
                        DescriptorInfo {
                            handle: 0x0023,
                            uuid: Uuid::from16(0x2902),
                        },
                    ],
                },
                CharacteristicInfo {
                    handle: 0x0025,
                    properties: 0x04,
                    uuid: Uuid::from_be(custom2),
                    descriptors: vec![],
                },
            ],
        },
        ServiceInfo {
            handle: 0x0030,
            uuid: HID_SERVICE,
            characteristics: vec![],
        },
        ServiceInfo {
            handle: 0x0001,
            uuid: Uuid::from16(0x1800),
            characteristics: vec![CharacteristicInfo {
                handle: 0x0002,
                properties: 0x02,
                uuid: Uuid::from16(0x2A00),
                descriptors: vec![],
            }],
        },
        ServiceInfo {
            handle: 0x0010,
            uuid: Uuid::from16(0x180F),
            characteristics: vec![CharacteristicInfo {
                handle: 0x0011,
                properties: 0x12,
                uuid: Uuid::from16(0x2A19),
                descriptors: vec![],
            }],
        },
    ])
}

struct Harness {
    core: LeLinkCore,
    device: FakeDevice,
    rng: CountingRng,
}

impl Harness {
    fn new() -> Self {
        let mut device = FakeDevice::default();
        device.values.insert(0x0003, b"WSA-Rust keyboard".to_vec());
        device.values.insert(0x0012, vec![85]);
        device.values.insert(0x0022, (0..100).collect());
        device.descriptors.insert(0x0024, b"Data".to_vec());
        Self {
            core: LeLinkCore::new(PEERS, database()),
            device,
            rng: CountingRng::default(),
        }
    }

    fn frame(&mut self, cid: u16, payload: &[u8]) -> Vec<(u16, Vec<u8>)> {
        self.core.on_frame(cid, payload, &mut self.device, &mut self.rng);
        self.core.take_output()
    }

    /// One ATT request, one ATT answer.
    fn att(&mut self, pdu: &[u8]) -> Vec<u8> {
        let out = self.frame(CID_ATT, pdu);
        assert_eq!(out.len(), 1, "one answer to {pdu:02X?}: {out:02X?}");
        assert_eq!(out[0].0, CID_ATT);
        out[0].1.clone()
    }

    fn silent(&mut self, pdu: &[u8]) {
        assert!(self.frame(CID_ATT, pdu).is_empty());
    }
}

fn error(request: u8, handle: u16, code: u8) -> Vec<u8> {
    let [lo, hi] = handle.to_le_bytes();
    vec![0x01, request, lo, hi, code]
}

#[test]
fn mtu_exchange() {
    let mut h = Harness::new();
    assert_eq!(h.att(&[0x02, 0x00, 0x02]), [0x03, 0x05, 0x02]);
    assert_eq!(h.core.mtu(), 512);
    assert_eq!(h.att(&[0x02, 0x0A, 0x00]), [0x03, 0x05, 0x02]);
    assert_eq!(h.core.mtu(), 23);
    assert_eq!(h.att(&[0x02, 0xFF, 0xFF]), [0x03, 0x05, 0x02]);
    assert_eq!(h.core.mtu(), 517);
}

#[test]
fn primary_service_discovery() {
    let mut h = Harness::new();
    // Default MTU 23: the 16-bit services, then the 128-bit one, then the end.
    assert_eq!(
        h.att(&[0x10, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x28]),
        [
            0x11, 6, 0x01, 0x00, 0x03, 0x00, 0x00, 0x18, 0x10, 0x00, 0x13, 0x00, 0x0F, 0x18
        ]
    );
    let mut custom = vec![0x11, 20, 0x20, 0x00, 0x26, 0x00];
    custom.extend(CUSTOM.iter().rev());
    assert_eq!(h.att(&[0x10, 0x14, 0x00, 0xFF, 0xFF, 0x00, 0x28]), custom);
    assert_eq!(
        h.att(&[0x10, 0x27, 0x00, 0xFF, 0xFF, 0x00, 0x28]),
        error(0x10, 0x0027, 0x0A)
    );
    // Secondary services: none. Bad ranges and UUID sizes.
    assert_eq!(h.att(&[0x10, 0x01, 0x00, 0xFF, 0xFF, 0x01, 0x28]), error(0x10, 1, 0x0A));
    assert_eq!(h.att(&[0x10, 0x00, 0x00, 0xFF, 0xFF, 0x00, 0x28]), error(0x10, 0, 0x01));
    assert_eq!(h.att(&[0x10, 0x05, 0x00, 0x04, 0x00, 0x00, 0x28]), error(0x10, 5, 0x01));
    assert_eq!(h.att(&[0x10, 0x01, 0x00, 0xFF, 0xFF, 0x00]), error(0x10, 1, 0x04));
    // Find By Type Value: the battery service by UUID.
    assert_eq!(
        h.att(&[0x06, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x28, 0x0F, 0x18]),
        [0x07, 0x10, 0x00, 0x13, 0x00]
    );
    let mut by_custom = vec![0x06, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x28];
    by_custom.extend(CUSTOM.iter().rev());
    assert_eq!(h.att(&by_custom), [0x07, 0x20, 0x00, 0x26, 0x00]);
    assert_eq!(
        h.att(&[0x06, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x28, 0x12, 0x18]),
        error(0x06, 1, 0x0A)
    );
}

#[test]
fn characteristic_and_descriptor_discovery() {
    let mut h = Harness::new();
    assert_eq!(
        h.att(&[0x08, 0x01, 0x00, 0xFF, 0xFF, 0x03, 0x28]),
        [
            0x09, 7, 0x02, 0x00, 0x02, 0x03, 0x00, 0x00, 0x2A, 0x11, 0x00, 0x12, 0x12, 0x00, 0x19, 0x2A
        ]
    );
    let mut custom = vec![0x09, 21, 0x21, 0x00, 0x2A, 0x22, 0x00];
    custom.extend(CUSTOM.iter().rev());
    assert_eq!(h.att(&[0x08, 0x13, 0x00, 0xFF, 0xFF, 0x03, 0x28]), custom);
    assert_eq!(
        h.att(&[0x08, 0x27, 0x00, 0xFF, 0xFF, 0x03, 0x28]),
        error(0x08, 0x27, 0x0A)
    );
    // Includes: none.
    assert_eq!(h.att(&[0x08, 0x01, 0x00, 0xFF, 0xFF, 0x02, 0x28]), error(0x08, 1, 0x0A));
    // Find Information: the CCCD Windows hid, then a 128-bit value alone, then 16-bit ones.
    assert_eq!(
        h.att(&[0x04, 0x13, 0x00, 0x13, 0x00]),
        [0x05, 1, 0x13, 0x00, 0x02, 0x29]
    );
    let mut value = vec![0x05, 2, 0x22, 0x00];
    value.extend(CUSTOM.iter().rev());
    assert_eq!(h.att(&[0x04, 0x22, 0x00, 0x24, 0x00]), value);
    assert_eq!(
        h.att(&[0x04, 0x23, 0x00, 0x24, 0x00]),
        [0x05, 1, 0x23, 0x00, 0x02, 0x29, 0x24, 0x00, 0x01, 0x29]
    );
    assert_eq!(h.att(&[0x04, 0x27, 0x00, 0xFF, 0xFF]), error(0x04, 0x27, 0x0A));
    assert_eq!(h.att(&[0x04, 0x00, 0x00, 0xFF, 0xFF]), error(0x04, 0, 0x01));
}

#[test]
fn reads() {
    let mut h = Harness::new();
    assert_eq!(h.att(&[0x0A, 0x03, 0x00]), [&[0x0B][..], b"WSA-Rust keyboard"].concat());
    // Long value: MTU - 1 bytes, the rest with Read Blob.
    assert_eq!(h.att(&[0x0A, 0x22, 0x00]), [vec![0x0B], (0..22).collect()].concat());
    assert_eq!(
        h.att(&[0x0C, 0x22, 0x00, 90, 0]),
        [vec![0x0D], (90..100).collect()].concat()
    );
    assert_eq!(h.att(&[0x0C, 0x22, 0x00, 100, 0]), [0x0D]);
    assert_eq!(h.att(&[0x0C, 0x22, 0x00, 101, 0]), error(0x0C, 0x22, 0x07));
    // Declarations and services from the snapshot; descriptors and CCCDs from the device.
    assert_eq!(h.att(&[0x0A, 0x11, 0x00]), [0x0B, 0x12, 0x12, 0x00, 0x19, 0x2A]);
    assert_eq!(h.att(&[0x0A, 0x10, 0x00]), [0x0B, 0x0F, 0x18]);
    assert_eq!(h.att(&[0x0A, 0x24, 0x00]), [&[0x0B][..], b"Data"].concat());
    assert_eq!(h.att(&[0x0A, 0x13, 0x00]), [0x0B, 0x01, 0x00]);
    assert_eq!(h.att(&[0x0A, 0x99, 0x00]), error(0x0A, 0x99, 0x01));
    // Read by UUID.
    assert_eq!(
        h.att(&[0x08, 0x01, 0x00, 0xFF, 0xFF, 0x19, 0x2A]),
        [0x09, 3, 0x12, 0x00, 85]
    );
    assert_eq!(
        h.att(&[0x08, 0x01, 0x00, 0xFF, 0xFF, 0x02, 0x29]),
        [0x09, 4, 0x13, 0x00, 0x01, 0x00, 0x23, 0x00, 0x01, 0x00]
    );
    // Device errors.
    h.device.errors.insert(0x12, GattError::Protocol(0x05));
    assert_eq!(h.att(&[0x0A, 0x12, 0x00]), error(0x0A, 0x12, 0x05));
    assert_eq!(
        h.att(&[0x08, 0x01, 0x00, 0xFF, 0xFF, 0x19, 0x2A]),
        error(0x08, 0x12, 0x05)
    );
    h.device.errors.insert(0x12, GattError::AccessDenied);
    assert_eq!(h.att(&[0x0A, 0x12, 0x00]), error(0x0A, 0x12, 0x02));
    h.device.errors.insert(0x12, GattError::Unreachable);
    assert_eq!(h.att(&[0x0A, 0x12, 0x00]), error(0x0A, 0x12, 0x0E));
    // A failing platform call answers "unlikely error" for handle 0, as the C++ worker did.
    h.device.errors.insert(0x12, GattError::Failed);
    assert_eq!(h.att(&[0x0A, 0x12, 0x00]), error(0x0A, 0, 0x0E));
}

#[test]
fn malformed_and_unsupported_pdus() {
    let mut h = Harness::new();
    assert_eq!(h.att(&[0x0A, 0x03]), error(0x0A, 0, 0x04));
    assert_eq!(h.att(&[0x04, 0x01, 0x00]), error(0x04, 0, 0x04));
    assert_eq!(
        h.att(&[0x08, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x28, 0x00]),
        error(0x08, 1, 0x04)
    );
    assert_eq!(h.att(&[0x20, 0x01]), error(0x20, 0, 0x06));
    h.silent(&[0x60, 0x01]); // an unknown command: no answer
    h.silent(&[0x52, 0x03]); // a short Write Command: no answer
    h.silent(&[0xD2, 0x22, 0x00, 1, 2, 3]); // signed writes are ignored
    h.silent(&[]);
}

#[test]
fn writes() {
    let mut h = Harness::new();
    assert_eq!(h.att(&[0x12, 0x22, 0x00, 1, 2, 3]), [0x13]);
    h.silent(&[0x52, 0x26, 0x00, 4, 5]);
    assert_eq!(h.att(&[0x12, 0x24, 0x00, b'x']), [0x13]);
    assert_eq!(
        h.device.ops,
        vec![
            Op::WriteValue(0x22, vec![1, 2, 3], true),
            Op::WriteValue(0x26, vec![4, 5], false),
            Op::WriteDescriptor(0x24, b"x".to_vec()),
        ]
    );
    assert_eq!(h.att(&[0x12, 0x21, 0x00, 1]), error(0x12, 0x21, 0x03));
    assert_eq!(h.att(&[0x12, 0x20, 0x00, 1]), error(0x12, 0x20, 0x03));
    assert_eq!(h.att(&[0x12, 0x99, 0x00, 1]), error(0x12, 0x99, 0x01));
    h.silent(&[0x52, 0x99, 0x00, 1]);
    h.device.errors.insert(0x22, GattError::Protocol(0x80));
    assert_eq!(h.att(&[0x12, 0x22, 0x00, 1]), error(0x12, 0x22, 0x80));
    h.device.errors.insert(0x22, GattError::AccessDenied);
    assert_eq!(h.att(&[0x12, 0x22, 0x00, 1]), error(0x12, 0x22, 0x03));
    assert!(
        h.device
            .log
            .iter()
            .any(|l| l.contains("write 0x0022 value 6e400001") && l.contains("010203"))
    );
}

#[test]
fn prepared_writes() {
    let mut h = Harness::new();
    assert_eq!(
        h.att(&[0x16, 0x22, 0x00, 0, 0, b'H', b'e', b'l', b'l', b'o', b' ']),
        [0x17, 0x22, 0x00, 0, 0, b'H', b'e', b'l', b'l', b'o', b' ']
    );
    assert_eq!(h.att(&[0x16, 0x24, 0x00, 0, 0, b'D']), [0x17, 0x24, 0x00, 0, 0, b'D']);
    assert_eq!(
        h.att(&[0x16, 0x22, 0x00, 6, 0, b'W', b'o', b'r', b'l', b'd']),
        [0x17, 0x22, 0x00, 6, 0, b'W', b'o', b'r', b'l', b'd']
    );
    assert_eq!(h.att(&[0x18, 0x01]), [0x19]);
    assert_eq!(
        h.device.ops,
        vec![
            Op::WriteValue(0x22, b"Hello World".to_vec(), true),
            Op::WriteDescriptor(0x24, b"D".to_vec()),
        ]
    );
    // Cancelled.
    h.device.ops.clear();
    h.att(&[0x16, 0x22, 0x00, 0, 0, 1]);
    assert_eq!(h.att(&[0x18, 0x00]), [0x19]);
    assert!(h.device.ops.is_empty());
    // Limits: unknown handle, longer than 512, the queue full.
    assert_eq!(h.att(&[0x16, 0x99, 0x00, 0, 0, 1]), error(0x16, 0x99, 0x01));
    assert_eq!(h.att(&[0x16, 0x22, 0x00, 0x00, 0x02, 1]), error(0x16, 0x22, 0x0D));
    let mut pdu = vec![0x16, 0x22, 0x00, 0, 0];
    pdu.extend(vec![7u8; 500]);
    h.core.on_frame(CID_ATT, &[0x02, 0x05, 0x02], &mut h.device, &mut h.rng); // MTU 517
    h.core.take_output();
    for _ in 0..116 {
        assert_eq!(h.att(&pdu)[0], 0x17);
    }
    assert_eq!(h.att(&pdu), error(0x16, 0x22, 0x09));
    // An execute whose write fails answers with the error, not Execute Write Response.
    h.att(&[0x18, 0x00]);
    h.att(&[0x16, 0x21, 0x00, 0, 0, 1]);
    assert_eq!(h.att(&[0x18, 0x01]), error(0x18, 0x21, 0x03));
}

#[test]
fn notifications_and_indications() {
    let mut h = Harness::new();
    // Notifications on the battery level through the CCCD Windows hid.
    assert_eq!(h.att(&[0x12, 0x13, 0x00, 0x01, 0x00]), [0x13]);
    assert_eq!(
        h.device.ops,
        vec![Op::Watch(0x12, true), Op::WriteCccd(0x12, Cccd::Notify)]
    );
    h.core.on_value_changed(0x12, &[50], &mut h.device);
    h.core.on_value_changed(0x22, &[1], &mut h.device); // not subscribed
    assert_eq!(h.core.take_output(), vec![(CID_ATT, vec![0x1B, 0x12, 0x00, 50])]);
    // A long value is cut to MTU - 3.
    h.core.on_value_changed(0x12, &[9; 40], &mut h.device);
    assert_eq!(h.core.take_output()[0].1.len(), 23);
    h.device.ops.clear();
    assert_eq!(h.att(&[0x12, 0x13, 0x00, 0x00, 0x00]), [0x13]);
    assert_eq!(
        h.device.ops,
        vec![Op::WriteCccd(0x12, Cccd::None), Op::Watch(0x12, false)]
    );
    h.core.on_value_changed(0x12, &[51], &mut h.device);
    assert!(h.core.take_output().is_empty());

    // Indications: one at a time, the next after Android's confirmation.
    h.device.ops.clear();
    assert_eq!(h.att(&[0x12, 0x23, 0x00, 0x02, 0x00]), [0x13]);
    assert_eq!(
        h.device.ops,
        vec![Op::Watch(0x22, true), Op::WriteCccd(0x22, Cccd::Indicate)]
    );
    for v in 1..=3u8 {
        h.core.on_value_changed(0x22, &[v], &mut h.device);
    }
    assert_eq!(h.core.take_output(), vec![(CID_ATT, vec![0x1D, 0x22, 0x00, 1])]);
    assert_eq!(h.frame(CID_ATT, &[0x1E]), vec![(CID_ATT, vec![0x1D, 0x22, 0x00, 2])]);
    assert_eq!(h.frame(CID_ATT, &[0x1E]), vec![(CID_ATT, vec![0x1D, 0x22, 0x00, 3])]);
    assert!(h.frame(CID_ATT, &[0x1E]).is_empty());
    h.core.on_value_changed(0x22, &[4], &mut h.device);
    assert_eq!(h.core.take_output(), vec![(CID_ATT, vec![0x1D, 0x22, 0x00, 4])]);
    // Switching to notifications re-registers the handler.
    h.device.ops.clear();
    h.att(&[0x12, 0x23, 0x00, 0x01, 0x00]);
    assert_eq!(
        h.device.ops,
        vec![
            Op::Watch(0x22, false),
            Op::Watch(0x22, true),
            Op::WriteCccd(0x22, Cccd::Notify)
        ]
    );
    // A failing CCCD write restores the subscription as it was.
    h.device.ops.clear();
    h.device.errors.insert(0x22 + 0x100, GattError::Protocol(0xFD));
    assert_eq!(h.att(&[0x12, 0x23, 0x00, 0x02, 0x00]), error(0x12, 0x23, 0xFD));
    assert_eq!(
        h.device.ops,
        vec![
            Op::Watch(0x22, false),
            Op::Watch(0x22, true),
            Op::WriteCccd(0x22, Cccd::Indicate),
            Op::Watch(0x22, false),
            Op::Watch(0x22, true),
        ]
    );
    h.core.on_value_changed(0x22, &[5], &mut h.device);
    assert_eq!(h.core.take_output(), vec![(CID_ATT, vec![0x1B, 0x22, 0x00, 5])]);
    // Closing removes the handlers.
    h.device.ops.clear();
    h.core.close(&mut h.device);
    assert_eq!(h.device.ops, vec![Op::Watch(0x22, false)]);
}

#[test]
fn le_signaling_is_refused() {
    let mut h = Harness::new();
    // Connection Parameter Update Request.
    assert_eq!(
        h.frame(CID_LE_SIGNALING, &[0x12, 7, 8, 0, 6, 0, 12, 0, 0, 0, 0xC8, 0]),
        vec![(CID_LE_SIGNALING, vec![0x01, 7, 2, 0, 0, 0])]
    );
    // An app's LE credit based channel.
    assert_eq!(
        h.frame(
            CID_LE_SIGNALING,
            &[0x14, 9, 10, 0, 0x25, 0, 0x40, 0, 0xF7, 0, 0x40, 0, 1, 0]
        ),
        vec![(CID_LE_SIGNALING, vec![0x01, 9, 2, 0, 0, 0])]
    );
    assert!(h.device.log.iter().any(|l| l.contains("SPSM 0x0025")));
    // Responses and rejects are not answered, nor short PDUs.
    assert!(h.frame(CID_LE_SIGNALING, &[0x13, 7, 2, 0, 0, 0]).is_empty());
    assert!(h.frame(CID_LE_SIGNALING, &[0x01, 7, 2, 0, 0, 0]).is_empty());
    assert!(h.frame(CID_LE_SIGNALING, &[0x12, 7, 0]).is_empty());
    assert!(h.frame(0x0040, &[1, 2, 3]).is_empty());
}

#[test]
fn just_works_pairing_and_key_distribution() {
    let mut h = Harness::new();
    let preq = [0x01, 0x04, 0x00, 0x2D, 0x10, 0x0F, 0x0F]; // Android: keyboard/display, bonding, MITM, SC
    let pres = [0x02, 0x03, 0x00, 0x01, 0x10, 0x00, 0x01];
    assert_eq!(h.frame(CID_SMP, &preq), vec![(CID_SMP, pres.to_vec())]);
    // Android's confirm for its random; the core answers with its own (the counting RNG: 0..16).
    let mrand: [u8; 16] = core::array::from_fn(|i| 0xF0 ^ i as u8);
    let confirm = |r: &[u8; 16]| c1(&[0; 16], r, &preq, &pres, 1, PEERS.own, 0, PEERS.peer);
    let mconfirm = confirm(&mrand);
    let srand: [u8; 16] = core::array::from_fn(|i| i as u8);
    assert_eq!(
        h.frame(CID_SMP, &[[0x03].as_slice(), &mconfirm].concat()),
        vec![(CID_SMP, [[0x03].as_slice(), &confirm(&srand)].concat())]
    );
    assert_eq!(
        h.frame(CID_SMP, &[[0x04].as_slice(), &mrand].concat()),
        vec![(CID_SMP, [[0x04].as_slice(), &srand].concat())]
    );
    // After encryption: the long-term key and its identification.
    h.core.on_encrypted(&mut h.device, &mut h.rng);
    let keys = h.core.take_output();
    assert_eq!(keys.len(), 2);
    assert_eq!(keys[0].1, [vec![0x06], (16..32).collect()].concat());
    assert_eq!(keys[1].1, [vec![0x07], (32..42).collect()].concat());
    h.core.on_encrypted(&mut h.device, &mut h.rng);
    assert!(h.core.take_output().is_empty());
    assert!(h.device.log.iter().any(|l| l.contains("bonded with Android")));
}

#[test]
fn pairing_failures() {
    let mut h = Harness::new();
    assert_eq!(h.frame(CID_SMP, &[0x03; 17]), vec![(CID_SMP, vec![0x05, 0x08])]); // confirm before request
    assert_eq!(h.frame(CID_SMP, &[0x01, 0x03, 0x00]), vec![(CID_SMP, vec![0x05, 0x0A])]);
    h.device.pair_fails = true;
    assert_eq!(
        h.frame(CID_SMP, &[0x01, 0x03, 0x00, 0x01, 0x10, 0x00, 0x00]),
        vec![(CID_SMP, vec![0x05, 0x08])]
    );
    h.device.pair_fails = false;
    // Without bonding no keys are distributed; a wrong random fails the confirm check.
    let out = h.frame(CID_SMP, &[0x01, 0x03, 0x00, 0x00, 0x10, 0x00, 0x00]);
    assert_eq!(out, vec![(CID_SMP, vec![0x02, 0x03, 0x00, 0x00, 0x10, 0x00, 0x00])]);
    assert_eq!(h.frame(CID_SMP, &[0x03; 17])[0].1[0], 0x03);
    assert_eq!(h.frame(CID_SMP, &[0x04; 17]), vec![(CID_SMP, vec![0x05, 0x04])]);
    assert_eq!(h.frame(CID_SMP, &[0x04; 17]), vec![(CID_SMP, vec![0x05, 0x08])]); // no pairing any more
    h.core.on_encrypted(&mut h.device, &mut h.rng);
    assert!(h.core.take_output().is_empty());
    // No randomness: the confirm goes unanswered.
    h.frame(CID_SMP, &[0x01, 0x03, 0x00, 0x01, 0x10, 0x00, 0x01]);
    h.rng.fail = true;
    assert!(h.frame(CID_SMP, &[0x03; 17]).is_empty());
    assert!(h.frame(CID_SMP, &[]).is_empty());
}

#[test]
fn discovery_end_to_end_over_hci() {
    use common::{Call, command, controller, events};
    use wsa_bt_stack::hci::{Acl, PacketType};
    use wsa_bt_stack::l2cap::{AclReassembler, acl_packets};
    use wsa_bt_stack::{ConnectResult, Transport};

    let mut c = controller();
    let mut params = vec![0x60, 0x00, 0x30, 0x00, 0x00, 0x00];
    params.extend(&PEERS.peer.to_le_bytes()[..6]);
    params.extend([0x00, 0x18, 0x00, 0x28, 0x00, 0x00, 0x00, 0xF4, 0x01, 0, 0, 0, 0]);
    c.on_command(&command(0x200D, &params));
    let Some(Call::LeConnect(handle, addresses)) = c.backend_mut().take_calls().pop() else {
        panic!("no connect")
    };
    // The platform opens the link: its GATT snapshot drives a core of its own.
    let mut h = Harness::new();
    h.core = LeLinkCore::new(addresses, database());
    c.on_le_connect_result(handle, ConnectResult::Connected);
    events(&mut c);
    // Android discovers the primary services over ACL.
    for packet in acl_packets(handle, CID_ATT, &[0x10, 0x01, 0x00, 0xFF, 0xFF, 0x00, 0x28], 27) {
        c.on_acl(&packet);
    }
    for call in c.backend_mut().take_calls() {
        let Call::LeFrame(link, cid, payload) = call else {
            panic!("unexpected {call:?}")
        };
        h.core.on_frame(cid, &payload, &mut h.device, &mut h.rng);
        for (cid, answer) in h.core.take_output() {
            c.send_l2cap(Transport::Le, link, cid, &answer);
        }
    }
    let mut reassembler = AclReassembler::new();
    let mut frames = Vec::new();
    for (kind, packet) in c.take_output() {
        match kind {
            PacketType::Event => assert_eq!(packet[0], 0x13), // Number of Completed Packets
            PacketType::Acl => {
                assert_eq!(Acl::parse(&packet).unwrap().handle, handle);
                frames.extend(reassembler.feed(&packet));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].cid, CID_ATT);
    assert_eq!(
        frames[0].payload,
        [
            0x11, 6, 0x01, 0x00, 0x03, 0x00, 0x00, 0x18, 0x10, 0x00, 0x13, 0x00, 0x0F, 0x18
        ]
    );
}
