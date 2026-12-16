// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What an APK says about itself: `AndroidManifest.xml` in Android's binary XML (AXML), and the
//! app's name from `resources.arsc` when the manifest names a string resource. Port of
//! `legacy/src/apk/AppManifest.{h,cpp}`.
//!
//! Android's binary formats (`frameworks/base/libs/androidfw/include/androidfw/ResourceTypes.h`):
//! every chunk starts with a type (u16), its header size (u16) and its size (u32).
//!
//! Like the C++, reads are bounds-checked and lenient: a field that points outside the data reads
//! as 0 or as an empty string. Unlike the C++, the work is bounded whatever the counts say:
//! attribute and element names are compared without decoding them, values are decoded once at
//! the end, decoded strings are capped at [`MAX_STRING`], and the `resources.arsc` lookup
//! decodes only candidates that would win and has a work budget.

use crate::bytes::{Bytes, at};

const STRING_POOL: u16 = 0x0001;
const TABLE: u16 = 0x0002;
const XML: u16 = 0x0003;
const XML_START_ELEMENT: u16 = 0x0102;
const XML_END_ELEMENT: u16 = 0x0103;
const XML_RESOURCE_MAP: u16 = 0x0180;
const TABLE_PACKAGE: u16 = 0x0200;
const TABLE_TYPE: u16 = 0x0201;
const TYPE_REFERENCE: u8 = 0x01;
const TYPE_STRING: u8 = 0x03;
const TYPE_INT_FIRST: u8 = 0x10;
const TYPE_INT_LAST: u8 = 0x1f;
const ATTR_LABEL: u32 = 0x0101_0001;
const ATTR_VERSION_CODE: u32 = 0x0101_021b;
const ATTR_VERSION_NAME: u32 = 0x0101_021c;
const ATTR_VERSION_CODE_MAJOR: u32 = 0x0101_0576;
const ATTR_MIN_SDK_VERSION: u32 = 0x0101_020c;
const ATTR_TARGET_SDK_VERSION: u32 = 0x0101_0270;
const NONE: u32 = 0xFFFF_FFFF;

/// Longest string decoded from a string pool, in UTF-16 units or UTF-8 bytes; a longer one reads
/// as empty. New (the C++ decoded any length): package names, version names and labels are far
/// shorter, and the cap keeps a hostile pool from costing more than this per lookup.
pub const MAX_STRING: usize = 64 * 1024;

/// What `AndroidManifest.xml` says about the app.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ManifestInfo {
    /// `<manifest package>`.
    pub package: String,
    /// `<manifest split>`: empty for the base APK.
    pub split: String,
    /// `android:versionName`.
    pub version_name: String,
    /// `android:versionCode`, with `android:versionCodeMajor` above 32 bits.
    pub version_code: u64,
    /// `<application android:label>`, when it is text.
    pub label: String,
    /// Or the string resource that holds it (0 when none).
    pub label_resource: u32,
    /// `<uses-sdk android:minSdkVersion>` when it is a number (not in the C++).
    pub min_sdk: Option<u32>,
    /// `<uses-sdk android:targetSdkVersion>` when it is a number (not in the C++).
    pub target_sdk: Option<u32>,
}

/// `ResStringPool`: UTF-16, or UTF-8 with flag 0x100. Lengths take one unit, or two with the high
/// bit set.
#[derive(Debug, Clone, Copy)]
struct StringPool<'a> {
    bytes: Bytes<'a>,
    count: u32,
    utf8: bool,
    strings: u32,
    offsets: usize,
}

impl<'a> StringPool<'a> {
    const EMPTY: Self = Self {
        bytes: Bytes(&[]),
        count: 0,
        utf8: false,
        strings: 0,
        offsets: 0,
    };

    /// The pool chunk at `chunk` (`size` bytes, which the caller checked are there).
    fn load(b: Bytes<'a>, chunk: usize, size: usize) -> Self {
        let bytes = Bytes(b.slice(chunk, size).unwrap_or(&[]));
        let mut count = bytes.u32(8);
        let offsets = usize::from(bytes.u16(2));
        if !bytes.has(offsets, usize::try_from(u64::from(count) * 4).unwrap_or(usize::MAX)) {
            count = 0;
        }
        Self {
            bytes,
            count,
            utf8: bytes.u32(16) & 0x100 != 0,
            strings: bytes.u32(20),
            offsets,
        }
    }

    /// Where string `index` is (its length prefix), if the pool has it.
    fn locate(&self, index: u32) -> Option<usize> {
        if index >= self.count {
            return None;
        }
        Some(at(
            self.strings as usize,
            self.bytes.u32(self.offsets + index as usize * 4),
        ))
    }

    /// The bytes (UTF-8) or units (UTF-16, 2 bytes each) of string `index`: (start, length).
    fn span(&self, index: u32) -> Option<(usize, usize)> {
        let mut p = self.locate(index)?;
        let b = self.bytes;
        if self.utf8 {
            let mut length8 = || {
                let mut n = usize::from(b.u8(p));
                p = p.saturating_add(1);
                if n & 0x80 != 0 {
                    n = (n & 0x7F) << 8 | usize::from(b.u8(p));
                    p = p.saturating_add(1);
                }
                n
            };
            let _characters = length8();
            let bytes = length8();
            return b.has(p, bytes).then_some((p, bytes));
        }
        let mut length = usize::from(b.u16(p));
        p = p.saturating_add(2);
        if length & 0x8000 != 0 {
            length = (length & 0x7FFF) << 16 | usize::from(b.u16(p));
            p = p.saturating_add(2);
        }
        b.has(p, length.saturating_mul(2)).then_some((p, length))
    }

    /// String `index`; empty when it is missing, out of bounds, or longer than [`MAX_STRING`].
    fn get(&self, index: u32) -> String {
        let Some((p, length)) = self.span(index) else {
            return String::new();
        };
        if length > MAX_STRING {
            return String::new();
        }
        let b = self.bytes;
        if self.utf8 {
            return String::from_utf8_lossy(&b.0[p..p + length]).into_owned();
        }
        let units: Vec<u16> = (0..length).map(|i| b.u16(p + i * 2)).collect();
        String::from_utf16_lossy(&units)
    }

    /// Whether string `index` is `text` (ASCII), without decoding it.
    fn is(&self, index: u32, text: &str) -> bool {
        let Some((p, length)) = self.span(index) else {
            return text.is_empty() && index < self.count;
        };
        if length != text.len() {
            return false;
        }
        if self.utf8 {
            return &self.bytes.0[p..p + length] == text.as_bytes();
        }
        text.bytes()
            .enumerate()
            .all(|(i, c)| self.bytes.u16(p + i * 2) == u16::from(c))
    }
}

/// An attribute's value, kept to be decoded once the elements are read.
#[derive(Debug, Clone, Copy)]
struct Value {
    data_type: u8,
    data: u32,
    raw: u32,
}

impl Value {
    fn text(self, strings: &StringPool<'_>) -> String {
        if self.data_type == TYPE_STRING {
            strings.get(self.data)
        } else if self.raw != NONE {
            strings.get(self.raw)
        } else {
            String::new()
        }
    }

    fn number(self) -> Option<u32> {
        (TYPE_INT_FIRST..=TYPE_INT_LAST)
            .contains(&self.data_type)
            .then_some(self.data)
    }
}

/// Parses a binary `AndroidManifest.xml`. Fails with [`Error::BadManifest`](crate::Error::BadManifest)
/// when it is not AXML or names no package, as the C++ does.
pub fn parse_manifest(axml: &[u8]) -> crate::Result<ManifestInfo> {
    let b = Bytes(axml);
    if b.u16(0) != XML || b.u32(4) as usize > axml.len() {
        return Err(crate::Error::BadManifest);
    }
    let mut strings = StringPool::EMPTY;
    let mut resource_ids: Vec<u32> = Vec::new();
    let mut depth = 0i64;
    let mut saw_manifest = false;
    // The last value of each attribute, as the C++ assigns each one it meets.
    let (mut package, mut split, mut version_name, mut label) = (None, None, None, None);
    let (mut version_code, mut version_major, mut min_sdk, mut target_sdk) = (None, None, None, None);
    let mut label_resource = 0u32;

    let mut p = usize::from(b.u16(2));
    while b.has(p, 8) {
        let kind = b.u16(p);
        let header = usize::from(b.u16(p + 2));
        let size = b.u32(p + 4) as usize;
        if size < 8 || !b.has(p, size) {
            break;
        }
        match kind {
            STRING_POOL => strings = StringPool::load(b, p, size),
            XML_RESOURCE_MAP => {
                let mut i = p + header;
                while i + 4 <= p + size {
                    resource_ids.push(b.u32(i));
                    i += 4;
                }
            }
            XML_END_ELEMENT => depth -= 1,
            XML_START_ELEMENT => {
                depth += 1;
                let ext = at(p, header as u64);
                let element = b.u32(ext + 4);
                let manifest = depth == 1 && strings.is(element, "manifest");
                let application = depth == 2 && strings.is(element, "application");
                let uses_sdk = depth == 2 && strings.is(element, "uses-sdk");
                if manifest || application || uses_sdk {
                    let start = at(ext, b.u16(ext + 8));
                    let step = usize::from(b.u16(ext + 10));
                    let count = usize::from(b.u16(ext + 12));
                    for i in 0..count {
                        if step < 20 {
                            break;
                        }
                        let a = at(start, i as u64 * step as u64);
                        let name_index = b.u32(a + 4);
                        let raw = b.u32(a + 8);
                        let data_type = b.u8(a + 15);
                        let data = b.u32(a + 16);
                        let id = resource_ids.get(name_index as usize).copied().unwrap_or(0);
                        let named = |text: &str| id == 0 && strings.is(name_index, text);
                        let value = Value { data_type, data, raw };
                        if manifest {
                            if named("package") {
                                package = Some(value);
                            } else if named("split") {
                                split = Some(value);
                            } else if id == ATTR_VERSION_CODE || named("versionCode") {
                                version_code = Some(value);
                            } else if id == ATTR_VERSION_CODE_MAJOR {
                                version_major = Some(value);
                            } else if id == ATTR_VERSION_NAME || named("versionName") {
                                version_name = Some(value);
                            }
                            saw_manifest = true;
                        } else if application {
                            if id == ATTR_LABEL || named("label") {
                                if data_type == TYPE_REFERENCE {
                                    label_resource = data;
                                } else {
                                    label = Some(value);
                                }
                            }
                        } else if id == ATTR_MIN_SDK_VERSION || named("minSdkVersion") {
                            min_sdk = Some(value);
                        } else if id == ATTR_TARGET_SDK_VERSION || named("targetSdkVersion") {
                            target_sdk = Some(value);
                        }
                    }
                }
                if application {
                    break; // all that is needed
                }
            }
            _ => {}
        }
        p += size;
    }
    let text = |v: Option<Value>| v.map(|v| v.text(&strings)).unwrap_or_default();
    let info = ManifestInfo {
        package: text(package),
        split: text(split),
        version_name: text(version_name),
        version_code: u64::from(version_code.and_then(Value::number).unwrap_or(0))
            | u64::from(version_major.and_then(Value::number).unwrap_or(0)) << 32,
        label: text(label),
        label_resource,
        min_sdk: min_sdk.and_then(Value::number),
        target_sdk: target_sdk.and_then(Value::number),
    };
    if !saw_manifest || info.package.is_empty() {
        return Err(crate::Error::BadManifest);
    }
    Ok(info)
}

/// Work units (chunks visited, sparse pairs scanned) one [`resource_string`] lookup may spend.
const ARSC_WORK: u64 = 1 << 25;
/// Values one lookup may decode or follow (references), all levels together.
const ARSC_RESOLUTIONS: u32 = 256;
/// References followed in a row (the C++ `depth > 4`).
const ARSC_DEPTH: u32 = 4;

struct Search {
    work: u64,
    resolutions: u32,
}

/// A string resource (`0x7fTTEEEE`) from `resources.arsc`: the default configuration, else
/// English, else the first there is; empty when there is none (or the table is damaged).
#[must_use]
pub fn resource_string(arsc: &[u8], id: u32) -> String {
    let mut search = Search {
        work: ARSC_WORK,
        resolutions: ARSC_RESOLUTIONS,
    };
    lookup(Bytes(arsc), id, 0, &mut search)
}

fn lookup(b: Bytes<'_>, id: u32, depth: u32, search: &mut Search) -> String {
    if depth > ARSC_DEPTH || b.u16(0) != TABLE {
        return String::new();
    }
    let mut values = StringPool::EMPTY;
    let package_id = id >> 24;
    let type_id = (id >> 16) & 0xFF;
    let entry_index = id & 0xFFFF;
    let mut best = String::new();
    let mut best_score = 0;
    let mut p = usize::from(b.u16(2));
    while b.has(p, 8) {
        let kind = b.u16(p);
        let size = b.u32(p + 4) as usize;
        if size < 8 || !b.has(p, size) || !spend(search, 1) {
            break;
        }
        if kind == STRING_POOL {
            values = StringPool::load(b, p, size);
        }
        if kind == TABLE_PACKAGE && b.u32(p + 8) == package_id {
            let package_end = p + size;
            let mut q = at(p, b.u16(p + 2));
            while q.saturating_add(8) <= package_end {
                let chunk_size = b.u32(q + 4) as usize;
                if chunk_size < 8 || q.saturating_add(chunk_size) > package_end || !spend(search, 1) {
                    break;
                }
                if b.u16(q) == TABLE_TYPE
                    && u32::from(b.u8(q + 8)) == type_id
                    && let Some(offset) = entry_offset(b, q, chunk_size, entry_index, search)
                {
                    // The configuration's language: none (the default) first, then English.
                    let config = q + 20;
                    let (l0, l1) = (b.u8(config + 8), b.u8(config + 9));
                    let score = if l0 == 0 && l1 == 0 {
                        3
                    } else if l0 == b'e' && l1 == b'n' {
                        2
                    } else {
                        1
                    };
                    // Only a value that would win is decoded (the C++ decoded every one).
                    if score > best_score && search.resolutions > 0 {
                        search.resolutions -= 1;
                        let entry = at(at(q, b.u32(q + 16)), offset);
                        let text = entry_text(b, entry, id, &values, depth, search);
                        if !text.is_empty() {
                            best = text;
                            best_score = score;
                            if score == 3 {
                                return best;
                            }
                        }
                    }
                }
                q += chunk_size;
            }
        }
        p += size;
    }
    best
}

fn spend(search: &mut Search, units: u64) -> bool {
    if search.work < units {
        search.work = 0;
        return false;
    }
    search.work -= units;
    true
}

/// The offset of entry `index` in the type chunk at `q`, from its entries start.
fn entry_offset(b: Bytes<'_>, q: usize, chunk_size: usize, index: u32, search: &mut Search) -> Option<u32> {
    let flags = b.u8(q + 9);
    let count = b.u32(q + 12);
    let offsets = at(q, b.u16(q + 2));
    if flags & 0x01 != 0 {
        // Sparse: (index, offset / 4) pairs, sorted. As many pairs as the chunk holds, whatever
        // its count says.
        let end = q + chunk_size;
        let pairs = if offsets < end {
            (count as usize).min((end - offsets) / 4)
        } else {
            0
        };
        if !spend(search, pairs as u64) {
            return None;
        }
        return (0..pairs)
            .find(|&i| u32::from(b.u16(offsets + i * 4)) == index)
            .map(|i| u32::from(b.u16(offsets + i * 4 + 2)) * 4);
    }
    if index >= count {
        return None;
    }
    if flags & 0x02 != 0 {
        // 16-bit offsets / 4.
        let v = b.u16(offsets + index as usize * 2);
        return (v != 0xFFFF).then_some(u32::from(v) * 4);
    }
    let offset = b.u32(offsets + index as usize * 4);
    (offset != NONE).then_some(offset)
}

fn entry_text(b: Bytes<'_>, entry: usize, id: u32, values: &StringPool<'_>, depth: u32, search: &mut Search) -> String {
    let entry_flags = b.u16(entry + 2);
    let (data_type, data) = if entry_flags & 0x0008 != 0 {
        // Compact: the value is in the entry.
        ((entry_flags >> 8) as u8, b.u32(entry + 4))
    } else if entry_flags & 0x0001 == 0 {
        // Not a bag.
        let value = at(entry, b.u16(entry));
        (b.u8(value + 3), b.u32(value + 4))
    } else {
        (0, 0)
    };
    if data_type == TYPE_STRING {
        values.get(data)
    } else if data_type == TYPE_REFERENCE && data != id {
        lookup(b, data, depth + 1, search)
    } else {
        String::new()
    }
}
