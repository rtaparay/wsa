// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Minimal DEX reader: class model and per-method code references (port of `scripts/android/dexmodel.py`).
//!
//! It parses just enough of the DEX format to list classes with superclass, interfaces, access flags,
//! fields and methods, and to walk each method's bytecode and collect the type, field and method
//! references it uses. Every offset and size comes from the file and is checked: a damaged file is an
//! error that names it.

use crate::error::{At, Result, fail};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use std::rc::Rc;
use wsa_apk::{ZipArchive, ZipDefect};

const NO_INDEX: u32 = 0xFFFF_FFFF;

pub const ACC_PRIVATE: u32 = 0x2;
pub const ACC_STATIC: u32 = 0x8;
pub const ACC_INTERFACE: u32 = 0x200;
pub const ACC_ABSTRACT: u32 = 0x400;
pub const ACC_CONSTRUCTOR: u32 = 0x10000;

/// Resource package id whose inlined constants are recorded as [`Ref::Const`]: the framework's
/// (`android:`).
const RES_PACKAGE: u32 = 0x01;

/// Most text in one prototype. A real one has at most 255 parameters.
const MAX_PROTO: usize = 1 << 20;

/// What a method's code refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ref {
    /// The class (or array) and `name(params)return`.
    Method(Rc<str>, Rc<str>),
    /// The class and `name:type`.
    Field(Rc<str>, Rc<str>),
    Type(Rc<str>),
    /// An inlined framework resource id.
    Const(u32),
}

#[derive(Debug)]
pub struct Method {
    pub access: u32,
    /// Empty when the classes were loaded without code.
    pub refs: Vec<Ref>,
}

#[derive(Debug)]
pub struct Class {
    /// `Landroid/app/Activity;`
    pub name: Rc<str>,
    pub access: u32,
    pub superclass: Option<Rc<str>>,
    pub interfaces: Vec<Rc<str>>,
    /// `name:type` and its access flags.
    pub fields: HashMap<Rc<str>, u32>,
    /// `name(params)return`, as in `onCreate(Landroid/os/Bundle;)V`.
    pub methods: HashMap<Rc<str>, Method>,
}

impl Class {
    pub fn is_abstract(&self) -> bool {
        self.access & (ACC_ABSTRACT | ACC_INTERFACE) != 0
    }
}

/// Classes by name.
pub type Classes = HashMap<Rc<str>, Rc<Class>>;

/// The name in a method's signature.
pub fn method_name(signature: &str) -> &str {
    signature.split('(').next().unwrap_or_default()
}

/// What an instruction's index refers to, for the kinds this tool records.
#[derive(Clone, Copy)]
enum Kind {
    None,
    Type,
    Field,
    Method,
}

/// Width in 16-bit code units and reference kind of an opcode.
const fn op(code: u8) -> (usize, Kind) {
    match code {
        0x1C | 0x1F | 0x20 | 0x22 | 0x23 => (2, Kind::Type),
        0x24 | 0x25 => (3, Kind::Type), // filled-new-array
        0x52..=0x6D => (2, Kind::Field),
        0x6E..=0x72 | 0x74..=0x78 => (3, Kind::Method),
        0xFA | 0xFB => (4, Kind::Method), // invoke-polymorphic
        0x02 | 0x05 | 0x08 | 0x13 | 0x15 | 0x16 | 0x19 | 0x1A | 0x29 => (2, Kind::None),
        0x2D..=0x3D | 0x44..=0x51 | 0x90..=0xAF | 0xD0..=0xE2 | 0xFE | 0xFF => (2, Kind::None),
        0x03 | 0x06 | 0x09 | 0x14 | 0x17 | 0x1B | 0x26 | 0x2A..=0x2C | 0xFC | 0xFD => (3, Kind::None),
        0x18 => (5, Kind::None), // const-wide
        _ => (1, Kind::None),
    }
}

/// Width and kind of every opcode, as text.
#[cfg(test)]
pub fn opcodes() -> String {
    let letter = |kind| match kind {
        Kind::None => '.',
        Kind::Type => 't',
        Kind::Field => 'f',
        Kind::Method => 'm',
    };
    (0..=255)
        .map(op)
        .map(|(units, kind)| format!("{units}{}", letter(kind)))
        .collect()
}

/// Little-endian reads at any offset; `None` outside the data.
#[derive(Clone, Copy)]
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn int<const N: usize>(self, off: usize) -> Option<[u8; N]> {
        self.0.get(off..)?.first_chunk().copied()
    }

    fn u16(self, off: usize) -> Option<u16> {
        self.int(off).map(u16::from_le_bytes)
    }

    fn u32(self, off: usize) -> Option<u32> {
        self.int(off).map(u32::from_le_bytes)
    }

    /// Entry `index` of a table of `size`-byte items.
    fn item<const N: usize>(self, table: u32, index: u32, size: usize) -> Option<[u8; N]> {
        self.int((table as usize).checked_add((index as usize).checked_mul(size)?)?)
    }

    /// A ULEB128 number (at most 5 bytes in a DEX file) and where the next item starts.
    fn uleb(self, off: &mut usize) -> Option<u32> {
        let mut value = 0u64;
        for i in 0..5 {
            let b = *self.0.get(*off)?;
            *off += 1;
            value |= u64::from(b & 0x7F) << (7 * i);
            if b < 0x80 {
                return u32::try_from(value).ok();
            }
        }
        None
    }
}

/// The class of a field or a method, and its signature.
type Member = (Rc<str>, Rc<str>);

/// One DEX file.
pub struct Dex<'a> {
    data: Bytes<'a>,
    origin: String,
    with_code: bool,
    string_ids: u32,
    type_ids: u32,
    proto_ids: u32,
    field_ids: u32,
    method_ids: u32,
    class_defs: u32,
    class_count: u32,
    strings: RefCell<HashMap<u32, Rc<str>>>,
    protos: RefCell<HashMap<u32, Rc<str>>>,
    /// By whether it is a method, and its index.
    members: RefCell<HashMap<(bool, u32), Member>>,
}

impl<'a> Dex<'a> {
    /// Reads the header. `origin` names the file in errors.
    pub fn new(data: &'a [u8], origin: String, with_code: bool) -> Result<Self> {
        if !data.starts_with(b"dex") {
            return Err(fail(format!("{origin}: not a dex file")));
        }
        let data = Bytes(data);
        let header = |off| {
            data.u32(off)
                .ok_or_else(|| fail(format!("{origin}: damaged dex file (header)")))
        };
        // Version 041 (Android 16) can put several DEX files in one; only the first would be read.
        let version = data.0.get(4..7).unwrap_or_default();
        if version >= b"041" && header(0x70)? > header(0x20)? {
            return Err(fail(format!(
                "{origin}: a container of several dex files is not supported"
            )));
        }
        Ok(Self {
            data,
            string_ids: header(60)?,
            type_ids: header(68)?,
            proto_ids: header(76)?,
            field_ids: header(84)?,
            method_ids: header(92)?,
            class_count: header(96)?,
            class_defs: header(100)?,
            origin,
            with_code,
            strings: RefCell::default(),
            protos: RefCell::default(),
            members: RefCell::default(),
        })
    }

    /// The classes, in the file's order.
    pub fn classes(&self) -> impl Iterator<Item = Result<Class>> + '_ {
        (0..self.class_count).map(|i| {
            self.class(i)
                .ok_or_else(|| fail(format!("{}: damaged dex file (class {i})", self.origin)))
        })
    }

    fn string(&self, index: u32) -> Option<Rc<str>> {
        if let Some(s) = self.strings.borrow().get(&index) {
            return Some(s.clone());
        }
        let mut off = u32::from_le_bytes(self.data.item(self.string_ids, index, 4)?) as usize;
        self.data.uleb(&mut off)?; // the length in UTF-16 units
        let text = self.data.0.get(off..)?;
        let text = &text[..text.iter().position(|b| *b == 0)?];
        let s: Rc<str> = match std::str::from_utf8(text) {
            Ok(s) => s.into(),
            Err(_) => modified_utf8(text).into(),
        };
        self.strings.borrow_mut().insert(index, s.clone());
        Some(s)
    }

    fn type_name(&self, index: u32) -> Option<Rc<str>> {
        self.string(u32::from_le_bytes(self.data.item(self.type_ids, index, 4)?))
    }

    fn type_list(&self, off: u32) -> Option<Vec<Rc<str>>> {
        if off == 0 {
            return Some(Vec::new());
        }
        let off = off as usize;
        let count = self.data.u32(off)? as usize;
        // The whole list must be in the file before anything is read from it.
        let list = self.data.0.get(off + 4..)?.get(..count.checked_mul(2)?)?;
        let (types, _) = list.as_chunks();
        types
            .iter()
            .map(|t| self.type_name(u16::from_le_bytes(*t).into()))
            .collect()
    }

    fn proto(&self, index: u32) -> Option<Rc<str>> {
        if let Some(p) = self.protos.borrow().get(&index) {
            return Some(p.clone());
        }
        let item: [u8; 12] = self.data.item(self.proto_ids, index, 12)?;
        let item = Bytes(&item);
        let parameters = self.type_list(item.u32(8)?)?;
        if parameters.iter().map(|p| p.len()).sum::<usize>() > MAX_PROTO {
            return None;
        }
        let p: Rc<str> = format!("({}){}", parameters.concat(), self.type_name(item.u32(4)?)?).into();
        self.protos.borrow_mut().insert(index, p.clone());
        Some(p)
    }

    fn member(&self, method: bool, index: u32) -> Option<Member> {
        if let Some(m) = self.members.borrow().get(&(method, index)) {
            return Some(m.clone());
        }
        let table = if method { self.method_ids } else { self.field_ids };
        let item: [u8; 8] = self.data.item(table, index, 8)?;
        let item = Bytes(&item);
        let (class, kind) = (u32::from(item.u16(0)?), u32::from(item.u16(2)?));
        let name = self.string(item.u32(4)?)?;
        let signature = if method {
            format!("{name}{}", self.proto(kind)?)
        } else {
            format!("{name}:{}", self.type_name(kind)?)
        };
        let m: Member = (self.type_name(class)?, signature.into());
        self.members.borrow_mut().insert((method, index), m.clone());
        Some(m)
    }

    fn code_refs(&self, code: u32) -> Option<Vec<Ref>> {
        let d = self.data;
        let code = code as usize;
        let mut pos = code.checked_add(16)?;
        let end = pos.checked_add((d.u32(code.checked_add(12)?)? as usize).checked_mul(2)?)?;
        let mut refs = Vec::new();
        let constant = |refs: &mut Vec<Ref>, value: u32| {
            if value >> 24 == RES_PACKAGE {
                refs.push(Ref::Const(value));
            }
        };
        while pos < end {
            let unit = d.u16(pos)?;
            // What is not an instruction: the tables of switches and array constants.
            let units = match unit {
                0x0100 => 4 + usize::from(d.u16(pos + 2)?) * 2,
                0x0200 => 2 + usize::from(d.u16(pos + 2)?) * 4,
                0x0300 => {
                    let (width, size) = (usize::from(d.u16(pos + 2)?), d.u32(pos + 4)? as usize);
                    let bytes = size.checked_mul(width)?;
                    if width == 4 {
                        // int arrays: styleable attr id tables
                        for value in d.0.get(pos + 8..)?.get(..bytes)?.as_chunks().0 {
                            constant(&mut refs, u32::from_le_bytes(*value));
                        }
                    }
                    bytes.div_ceil(2).checked_add(4)?
                }
                _ if unit & 0xFF == 0 => 1, // nop, or a payload this reader does not know
                _ => {
                    let code = unit as u8;
                    let (units, kind) = op(code);
                    match kind {
                        Kind::Method => {
                            let (class, signature) = self.member(true, d.u16(pos + 2)?.into())?;
                            refs.push(Ref::Method(class, signature));
                        }
                        Kind::Field => {
                            let (class, signature) = self.member(false, d.u16(pos + 2)?.into())?;
                            refs.push(Ref::Field(class, signature));
                        }
                        Kind::Type => refs.push(Ref::Type(self.type_name(d.u16(pos + 2)?.into())?)),
                        // const vAA, #+BBBBBBBB
                        Kind::None if code == 0x14 => constant(&mut refs, d.u32(pos + 2)?),
                        // const/high16 vAA, #+BBBB0000
                        Kind::None if code == 0x15 => constant(&mut refs, u32::from(d.u16(pos + 2)?) << 16),
                        Kind::None => {}
                    }
                    units
                }
            };
            pos = pos.checked_add(units.checked_mul(2)?)?;
        }
        Some(refs)
    }

    fn class(&self, index: u32) -> Option<Class> {
        let item: [u8; 32] = self.data.item(self.class_defs, index, 32)?;
        let item = Bytes(&item);
        let superclass = match item.u32(8)? {
            NO_INDEX => None,
            index => Some(self.type_name(index)?),
        };
        let mut class = Class {
            name: self.type_name(item.u32(0)?)?,
            access: item.u32(4)?,
            superclass,
            interfaces: self.type_list(item.u32(12)?)?,
            fields: HashMap::new(),
            methods: HashMap::new(),
        };
        let mut off = item.u32(24)? as usize;
        if off == 0 {
            return Some(class);
        }
        let d = self.data;
        let mut counts = [0; 4]; // static and instance fields, direct and virtual methods
        for count in &mut counts {
            *count = d.uleb(&mut off)?;
        }
        for count in &counts[..2] {
            let mut index = 0u32;
            for _ in 0..*count {
                index = index.checked_add(d.uleb(&mut off)?)?;
                let access = d.uleb(&mut off)?;
                class.fields.insert(self.member(false, index)?.1, access);
            }
        }
        for count in &counts[2..] {
            let mut index = 0u32;
            for _ in 0..*count {
                index = index.checked_add(d.uleb(&mut off)?)?;
                let access = d.uleb(&mut off)?;
                let code = d.uleb(&mut off)?;
                let refs = if self.with_code && code != 0 {
                    self.code_refs(code)?
                } else {
                    Vec::new()
                };
                class
                    .methods
                    .insert(self.member(true, index)?.1, Method { access, refs });
            }
        }
        Some(class)
    }
}

/// Text in the DEX format's "modified UTF-8": a character outside the BMP is two surrogates of three
/// bytes each, and NUL two bytes. A byte that fits nothing is written as `\xNN`, so that two different
/// names stay different.
fn modified_utf8(text: &[u8]) -> String {
    let unit = |at: usize| -> Option<(u32, usize)> {
        let tail = |i: usize| Some(u32::from(*text.get(at + i)?)).filter(|b| b & 0xC0 == 0x80);
        match *text.get(at)? {
            b @ 0..0x80 => Some((b.into(), 1)),
            b @ 0xC0..0xE0 => Some(((u32::from(b) & 0x1F) << 6 | (tail(1)? & 0x3F), 2)),
            b @ 0xE0..0xF0 => {
                let high = (u32::from(b) & 0x0F) << 12 | (tail(1)? & 0x3F) << 6;
                Some((high | (tail(2)? & 0x3F), 3))
            }
            _ => None,
        }
    };
    let mut out = String::new();
    let mut at = 0;
    while let Some(first) = text.get(at) {
        let decoded = match unit(at) {
            Some((high @ 0xD800..0xDC00, n)) => match unit(at + n) {
                Some((low @ 0xDC00..0xE000, m)) => {
                    char::from_u32(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)).map(|c| (c, n + m))
                }
                _ => None,
            },
            Some((c, n)) => char::from_u32(c).map(|c| (c, n)),
            None => None,
        };
        let (c, n) = match decoded {
            Some(found) => found,
            None => {
                out.push_str(&format!("\\x{first:02x}"));
                at += 1;
                continue;
            }
        };
        out.push(c);
        at += n;
    }
    out
}

/// Calls `found` with the name and the bytes of every `classes*.dex` inside a jar or apk, in the order
/// Android reads them, or of a bare `.dex`. A file that is no ZIP archive has none.
pub fn dex_blobs(path: &Path, mut found: impl FnMut(String, &[u8]) -> Result<()>) -> Result<()> {
    if path.extension().is_some_and(|e| e == "dex") {
        return found(path.display().to_string(), &std::fs::read(path).at(path)?);
    }
    let mut zip = match ZipArchive::new(File::open(path).at(path)?) {
        Ok(zip) => zip,
        Err(e) if matches!(e.zip_defect(), Some(ZipDefect::TooSmall | ZipDefect::NoEndRecord)) => return Ok(()),
        Err(e) => return Err(zip_error(path, &e)),
    };
    let is_dex = |name: &str| name.starts_with("classes") && name.ends_with(".dex");
    let mut entries: Vec<_> = zip.entries().iter().filter(|e| is_dex(&e.name)).cloned().collect();
    entries.sort_by(|a, b| (a.name.chars().count(), &a.name).cmp(&(b.name.chars().count(), &b.name)));
    let jar = file_name(path);
    for entry in entries {
        let data = zip.read(&entry, u64::MAX).map_err(|e| zip_error(path, &e))?;
        found(format!("{jar}!{}", entry.name), &data)?;
    }
    Ok(())
}

pub fn zip_error(path: &Path, e: &wsa_apk::Error) -> crate::error::Error {
    match e.zip_defect() {
        Some(defect) => fail(format!("{}: damaged ZIP archive ({defect:?})", path.display())),
        None => fail(format!("{}: {e}", path.display())),
    }
}

/// The last part of a path, as text.
pub fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Loads classes from several containers. The first definition wins (classpath order).
pub fn load_classes<P: AsRef<Path>>(paths: &[P], with_code: bool) -> Result<Classes> {
    let mut out = Classes::new();
    for path in paths {
        dex_blobs(path.as_ref(), |origin, blob| {
            for class in Dex::new(blob, origin, with_code)?.classes() {
                let class = class?;
                out.entry(class.name.clone()).or_insert_with(|| Rc::new(class));
            }
            Ok(())
        })?;
    }
    Ok(out)
}
