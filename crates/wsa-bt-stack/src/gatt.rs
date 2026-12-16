// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The GATT database snapshot of an LE link, ported from the database part of
//! `legacy/src/bluetooth/LeLink.cpp` (`Uuid`, `LeLink::Impl::Load`, `Find`, `Describe`).
//!
//! The platform reads the device's services, characteristics and descriptors (WinRT, uncached)
//! with the device's own attribute handles and hands them over as [`ServiceInfo`]; the snapshot
//! sorts them, leaves out what Windows keeps (HID), adds the CCCD Windows may hide and builds the
//! attribute table that answers ATT discovery.

use core::fmt::Write as _;

use crate::bytes::Writer;

/// A UUID as ATT carries it (least significant byte first); 16-bit form for Bluetooth base UUIDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Uuid {
    pub le: [u8; 16],
}

impl Uuid {
    /// The Bluetooth base UUID 00000000-0000-1000-8000-00805F9B34FB, least significant byte first.
    pub const BASE: [u8; 16] = [
        0xFB, 0x34, 0x9B, 0x5F, 0x80, 0x00, 0x00, 0x80, 0x00, 0x10, 0x00, 0x00, 0, 0, 0, 0,
    ];

    #[must_use]
    pub const fn from16(value: u16) -> Self {
        let mut le = Self::BASE;
        le[12] = value as u8;
        le[13] = (value >> 8) as u8;
        Self { le }
    }

    /// From the 16 bytes of a GUID in text order (most significant first).
    #[must_use]
    pub fn from_be(be: [u8; 16]) -> Self {
        let mut le = be;
        le.reverse();
        Self { le }
    }

    /// From an ATT UUID field: 2 or 16 bytes.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        match bytes.len() {
            2 => Some(Self::from16(u16::from_le_bytes([bytes[0], bytes[1]]))),
            16 => Some(Self {
                le: bytes.try_into().ok()?,
            }),
            _ => None,
        }
    }

    #[must_use]
    pub fn is16(&self) -> bool {
        self.le
            .iter()
            .zip(Self::BASE)
            .enumerate()
            .all(|(i, (&a, b))| i == 12 || i == 13 || a == b)
    }

    /// Bytes on the wire: 2 for base UUIDs, else 16.
    #[must_use]
    pub fn size(&self) -> usize {
        if self.is16() { 2 } else { 16 }
    }

    pub fn append_to(&self, out: &mut Writer) {
        if self.is16() {
            out.u8(self.le[12]).u8(self.le[13]);
        } else {
            out.raw(&self.le);
        }
    }

    /// For the log: 16-bit UUIDs as "2a19", others as "0000xxxx-0000-1000-8000-00805f9b34fb".
    #[must_use]
    pub fn text(&self) -> String {
        if self.is16() {
            return format!("{:02x}{:02x}", self.le[13], self.le[12]);
        }
        let mut s = String::with_capacity(36);
        for i in (0..16).rev() {
            let _ = write!(s, "{:02x}", self.le[i]);
            if matches!(i, 12 | 10 | 8 | 6) {
                s.push('-');
            }
        }
        s
    }
}

pub const PRIMARY_SERVICE: Uuid = Uuid::from16(0x2800);
pub const INCLUDE: Uuid = Uuid::from16(0x2802);
pub const CHARACTERISTIC: Uuid = Uuid::from16(0x2803);
pub const CCCD: Uuid = Uuid::from16(0x2902);
/// Windows keeps HID over GATT for itself.
pub const HID_SERVICE: Uuid = Uuid::from16(0x1812);

/// A service as the platform read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInfo {
    /// The service's attribute handle.
    pub handle: u16,
    pub uuid: Uuid,
    /// Empty when Windows could not read them.
    pub characteristics: Vec<CharacteristicInfo>,
}

/// A characteristic as the platform read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacteristicInfo {
    /// The declaration's attribute handle (the value follows it).
    pub handle: u16,
    /// The characteristic properties (low 8 bits of WinRT's).
    pub properties: u8,
    pub uuid: Uuid,
    pub descriptors: Vec<DescriptorInfo>,
}

/// A descriptor as the platform read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DescriptorInfo {
    pub handle: u16,
    pub uuid: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Characteristic {
    pub declaration: u16,
    pub value: u16,
    pub properties: u8,
    pub uuid: Uuid,
    /// Sorted by handle; a CCCD (also one the snapshot added) is written through the
    /// characteristic.
    pub descriptors: Vec<DescriptorInfo>,
    /// A value-changed subscription is on.
    pub subscribed: bool,
    /// The mode of the current subscription.
    pub indicate: bool,
}

impl Characteristic {
    /// Whether the characteristic notifies or indicates.
    #[must_use]
    pub fn notifies(&self) -> bool {
        self.properties & 0x30 != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub start: u16,
    pub end: u16,
    pub uuid: Uuid,
    pub characteristics: Vec<Characteristic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Service,
    Declaration,
    Value,
    Descriptor,
}

/// One row of the attribute table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attribute {
    pub handle: u16,
    pub kind: Kind,
    /// The attribute type (0x2800, 0x2803, the characteristic's or the descriptor's UUID).
    pub ty: Uuid,
    pub service: usize,
    pub characteristic: usize,
    pub descriptor: usize,
}

/// The device's GATT database with its own handles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GattDatabase {
    pub services: Vec<Service>,
    /// Sorted by handle.
    pub attributes: Vec<Attribute>,
}

impl GattDatabase {
    /// The snapshot of what the platform read (`LeLink::Impl::Load`).
    #[must_use]
    pub fn from_snapshot(mut list: Vec<ServiceInfo>) -> Self {
        list.sort_by_key(|s| s.handle);
        let mut services = Vec::with_capacity(list.len());
        for info in list {
            if info.uuid == HID_SERVICE {
                continue; // Windows keeps HID for itself
            }
            let mut service = Service {
                start: info.handle,
                end: info.handle,
                uuid: info.uuid,
                characteristics: Vec::new(),
            };
            for c in info.characteristics {
                let mut descriptors = c.descriptors;
                descriptors.sort_by_key(|d| d.handle);
                service.characteristics.push(Characteristic {
                    declaration: c.handle,
                    value: c.handle.wrapping_add(1),
                    properties: c.properties,
                    uuid: c.uuid,
                    descriptors,
                    subscribed: false,
                    indicate: false,
                });
            }
            service.characteristics.sort_by_key(|c| c.declaration);
            // Windows may hide the CCCD of a notifying characteristic: it follows the value handle.
            let count = service.characteristics.len();
            for i in 0..count {
                let next = if i + 1 < count {
                    service.characteristics[i + 1].declaration
                } else {
                    0xFFFF
                };
                let ch = &mut service.characteristics[i];
                let has_cccd = ch.descriptors.iter().any(|d| d.uuid == CCCD);
                let candidate = ch.value.wrapping_add(1);
                let unused = candidate < next && ch.descriptors.iter().all(|d| d.handle != candidate);
                if ch.notifies() && !has_cccd && unused {
                    ch.descriptors.insert(
                        0,
                        DescriptorInfo {
                            handle: candidate,
                            uuid: CCCD,
                        },
                    );
                }
                let last = ch.descriptors.last().map_or(ch.value, |d| d.handle);
                service.end = service.end.max(ch.value).max(last);
            }
            services.push(service);
        }
        let mut attributes = Vec::new();
        for (s, service) in services.iter().enumerate() {
            attributes.push(Attribute {
                handle: service.start,
                kind: Kind::Service,
                ty: PRIMARY_SERVICE,
                service: s,
                characteristic: 0,
                descriptor: 0,
            });
            for (c, ch) in service.characteristics.iter().enumerate() {
                let row = |handle, kind, ty, descriptor| Attribute {
                    handle,
                    kind,
                    ty,
                    service: s,
                    characteristic: c,
                    descriptor,
                };
                attributes.push(row(ch.declaration, Kind::Declaration, CHARACTERISTIC, 0));
                attributes.push(row(ch.value, Kind::Value, ch.uuid, 0));
                for (d, descriptor) in ch.descriptors.iter().enumerate() {
                    attributes.push(row(descriptor.handle, Kind::Descriptor, descriptor.uuid, d));
                }
            }
        }
        attributes.sort_by_key(|a| a.handle);
        Self { services, attributes }
    }

    #[must_use]
    pub fn find(&self, handle: u16) -> Option<&Attribute> {
        let i = self.attributes.partition_point(|a| a.handle < handle);
        self.attributes.get(i).filter(|a| a.handle == handle)
    }

    #[must_use]
    pub fn characteristic(&self, a: &Attribute) -> &Characteristic {
        &self.services[a.service].characteristics[a.characteristic]
    }

    /// The characteristic whose value has this handle.
    #[must_use]
    pub fn by_value_handle(&self, handle: u16) -> Option<(usize, usize)> {
        let a = self.find(handle)?;
        (a.kind == Kind::Value).then_some((a.service, a.characteristic))
    }

    #[must_use]
    pub fn characteristic_count(&self) -> usize {
        self.services.iter().map(|s| s.characteristics.len()).sum()
    }

    /// "0x002a value 0000fff1-..." for the log.
    #[must_use]
    pub fn describe(&self, handle: u16) -> String {
        let Some(a) = self.find(handle) else {
            return format!("0x{handle:04x} (no such handle)");
        };
        let kind = match a.kind {
            Kind::Value => "value",
            Kind::Descriptor => "descriptor",
            Kind::Declaration => "declaration",
            Kind::Service => "service",
        };
        let owner = if a.kind == Kind::Service {
            self.services[a.service].uuid
        } else {
            self.characteristic(a).uuid
        };
        let tail = if a.kind == Kind::Descriptor {
            format!(" / {}", a.ty.text())
        } else {
            String::new()
        };
        format!("0x{handle:04x} {kind} {}{tail}", owner.text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_forms() {
        let battery = Uuid::from16(0x2A19);
        assert!(battery.is16());
        assert_eq!(battery.size(), 2);
        assert_eq!(battery.text(), "2a19");
        assert_eq!(Uuid::from_bytes(&[0x19, 0x2A]), Some(battery));
        let mut be = [0u8; 16];
        be[..4].copy_from_slice(&[0x00, 0x00, 0x2A, 0x19]);
        be[4..].copy_from_slice(&[0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB]);
        assert_eq!(Uuid::from_be(be), battery);
        let custom = Uuid::from_be([
            0x6E, 0x40, 0, 1, 0xB5, 0xA3, 0xF3, 0x93, 0xE0, 0xA9, 0xE5, 0x0E, 0x24, 0xDC, 0xCA, 0x9E,
        ]);
        assert!(!custom.is16());
        assert_eq!(custom.text(), "6e400001-b5a3-f393-e0a9-e50e24dcca9e");
        let mut w = Writer::new();
        custom.append_to(&mut w);
        assert_eq!(w.len(), 16);
        assert_eq!(Uuid::from_bytes(&[1, 2, 3]), None);
    }

    #[test]
    fn snapshot_sorts_skips_hid_and_adds_hidden_cccd() {
        let db = GattDatabase::from_snapshot(vec![
            ServiceInfo {
                handle: 0x20,
                uuid: HID_SERVICE,
                characteristics: vec![],
            },
            ServiceInfo {
                handle: 0x10,
                uuid: Uuid::from16(0x180F),
                characteristics: vec![
                    CharacteristicInfo {
                        handle: 0x14,
                        properties: 0x02,
                        uuid: Uuid::from16(0x2A1A),
                        descriptors: vec![],
                    },
                    CharacteristicInfo {
                        handle: 0x11,
                        properties: 0x12,
                        uuid: Uuid::from16(0x2A19),
                        descriptors: vec![],
                    },
                ],
            },
        ]);
        assert_eq!(db.services.len(), 1);
        let s = &db.services[0];
        assert_eq!((s.start, s.end), (0x10, 0x15));
        assert_eq!(s.characteristics[0].declaration, 0x11);
        assert_eq!(
            s.characteristics[0].descriptors,
            vec![DescriptorInfo {
                handle: 0x13,
                uuid: CCCD
            }]
        );
        let handles: Vec<u16> = db.attributes.iter().map(|a| a.handle).collect();
        assert_eq!(handles, [0x10, 0x11, 0x12, 0x13, 0x14, 0x15]);
        assert_eq!(db.describe(0x13), "0x0013 descriptor 2a19 / 2902");
        assert_eq!(db.describe(0x99), "0x0099 (no such handle)");
        assert_eq!(db.by_value_handle(0x12), Some((0, 0)));
        assert_eq!(db.by_value_handle(0x11), None);
    }
}
