// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the linker really made: the security properties of a 64-bit executable, and the version text
//! of its resources, read from the file itself.

use crate::error::{Result, fail};

/// A PE32+ file in memory. Every read is checked against its size.
#[derive(Debug)]
pub struct Pe<'a> {
    bytes: &'a [u8],
    /// Where the PE signature is.
    start: usize,
    sections: Vec<Section>,
}

#[derive(Debug)]
struct Section {
    address: usize,
    size: usize,
    raw: usize,
}

/// The security properties of an executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hardening {
    pub machine: u16,
    pub linker: String,
    /// DYNAMIC_BASE and HIGH_ENTROPY_VA.
    pub aslr: bool,
    pub dep: bool,
    /// Instrumented, with its function table.
    pub control_flow_guard: bool,
    pub cet: bool,
    pub reproducible: bool,
    /// /DEPENDENTLOADFLAG: the import table only loads from System32.
    pub system_dlls_only: bool,
    pub static_crt: bool,
    /// No section that is both writable and executable.
    pub no_writable_code: bool,
    pub imports: Vec<String>,
}

/// The header of a PE file after its signature.
const FILE_HEADER: usize = 4;
const OPTIONAL_HEADER: usize = 24;

impl<'a> Pe<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self> {
        let mut pe = Self {
            bytes,
            start: 0,
            sections: Vec::new(),
        };
        pe.start = pe.u32(0x3C)?;
        if pe.slice(pe.start, 4)? != b"PE\0\0" || pe.u16(pe.start + OPTIONAL_HEADER)? != 0x20B {
            return Err(fail("not a 64-bit executable"));
        }
        let first = pe.start + OPTIONAL_HEADER + pe.u16(pe.start + FILE_HEADER + 16)?;
        for i in 0..pe.u16(pe.start + FILE_HEADER + 2)? {
            let section = Section {
                address: pe.u32(first + 40 * i + 12)?,
                size: pe.u32(first + 40 * i + 16)?,
                raw: pe.u32(first + 40 * i + 20)?,
            };
            pe.sections.push(section);
        }
        Ok(pe)
    }

    fn slice(&self, at: usize, size: usize) -> Result<&'a [u8]> {
        at.checked_add(size)
            .and_then(|end| self.bytes.get(at..end))
            .ok_or_else(|| fail("the executable is cut short or damaged"))
    }

    fn u16(&self, at: usize) -> Result<usize> {
        let b = self.slice(at, 2)?;
        Ok(usize::from(u16::from_le_bytes([b[0], b[1]])))
    }

    fn u32(&self, at: usize) -> Result<usize> {
        let b = self.slice(at, 4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }

    /// The place in the file of an address in memory.
    fn offset(&self, address: usize) -> Result<usize> {
        self.sections
            .iter()
            .find(|s| (s.address..s.address + s.size).contains(&address))
            .map(|s| address - s.address + s.raw)
            .ok_or_else(|| fail("the executable is damaged: an address outside its sections"))
    }

    /// Address and size of a data directory.
    fn directory(&self, n: usize) -> Result<(usize, usize)> {
        let at = self.start + OPTIONAL_HEADER + 112 + 8 * n;
        Ok((self.u32(at)?, self.u32(at + 4)?))
    }

    fn ascii(&self, at: usize) -> Result<String> {
        let rest = self.bytes.get(at..).unwrap_or_default();
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    /// The processor the file is for (`IMAGE_FILE_MACHINE_*`).
    pub fn machine(&self) -> Result<u16> {
        Ok(self.u16(self.start + FILE_HEADER)? as u16)
    }

    pub fn hardening(&self) -> Result<Hardening> {
        let optional = self.start + OPTIONAL_HEADER;
        let characteristics = self.u16(optional + 70)?;
        let config = self.offset(self.directory(10)?.0)?;
        let guard = self.u32(config + 0x90)?;

        let (mut cet, mut reproducible) = (false, false);
        let (debug, size) = self.directory(6)?;
        for entry in (0..size).step_by(28) {
            let entry = self.offset(debug)? + entry;
            match self.u32(entry + 12)? {
                16 => reproducible = true, // IMAGE_DEBUG_TYPE_REPRO
                // EX_DLLCHARACTERISTICS: CET_COMPAT
                20 => cet = self.u32(self.u32(entry + 24)?)? & 1 != 0,
                _ => {}
            }
        }

        let mut imports = Vec::new();
        let mut at = self.offset(self.directory(1)?.0)?;
        loop {
            let name = self.u32(at + 12)?;
            if name == 0 {
                break;
            }
            imports.push(self.ascii(self.offset(name)?)?);
            at += 20;
        }
        imports.sort_by_key(|name| name.to_ascii_lowercase());
        let crt = ["vcruntime", "msvcp", "ucrtbase", "api-ms-win-crt"];
        let static_crt = !imports.iter().any(|name| {
            let name = name.to_ascii_lowercase();
            crt.iter().any(|dll| name.starts_with(dll))
        });

        let first = optional + self.u16(self.start + FILE_HEADER + 16)?;
        let mut no_writable_code = true;
        for i in 0..self.sections.len() {
            // IMAGE_SCN_MEM_EXECUTE and IMAGE_SCN_MEM_WRITE
            no_writable_code &= self.u32(first + 40 * i + 36)? & 0xA000_0000 != 0xA000_0000;
        }
        Ok(Hardening {
            machine: self.machine()?,
            linker: format!(
                "{}.{}",
                self.slice(optional + 2, 1)?[0],
                self.slice(optional + 3, 1)?[0]
            ),
            aslr: characteristics & 0x60 == 0x60,
            dep: characteristics & 0x100 != 0,
            control_flow_guard: characteristics & 0x4000 != 0 && guard & 0x500 == 0x500,
            cet,
            reproducible,
            system_dlls_only: self.u16(config + 0x4E)? == 0x800,
            static_crt,
            no_writable_code,
            imports,
        })
    }

    /// A text of the version resource (`FileVersion`, `CompanyName`), without the spaces around it.
    pub fn version_text(&self, name: &str) -> Result<String> {
        let resources = self.offset(self.directory(2)?.0)?;
        // Type 16 (RT_VERSION), then the first name and the first language.
        let mut at = self.resource_entry(resources, 0, Some(16))?;
        for _ in 0..2 {
            at = self.resource_entry(resources, at & 0x7FFF_FFFF, None)?;
        }
        let data = self.offset(self.u32(resources + at)?)?;
        let block = self.slice(data, self.u32(resources + at + 4)?)?;
        version_value(block, &["VS_VERSION_INFO", "StringFileInfo", "", name])
            .map(|value| value.trim_end_matches('\0').trim().to_owned())
            .ok_or_else(|| fail(format!("the executable's version resource has no {name}")))
    }

    /// What an entry of a resource directory points to: the one with this number, or the first.
    fn resource_entry(&self, resources: usize, directory: usize, id: Option<usize>) -> Result<usize> {
        let directory = resources + directory;
        let entries = self.u16(directory + 12)? + self.u16(directory + 14)?;
        for entry in (0..entries).map(|i| directory + 16 + 8 * i) {
            if id.is_none_or(|id| self.u32(entry).is_ok_and(|found| found == id)) {
                return self.u32(entry + 4);
            }
        }
        Err(fail("the executable has no version resource"))
    }
}

/// Follows `path` through the nested blocks of a VS_VERSIONINFO ("" takes any name) to a text.
/// A block: its length, its value's length and kind (16 bits each), its name, its value, the blocks in
/// it; name, value and blocks each start on a multiple of four.
fn version_value(block: &[u8], path: &[&str]) -> Option<String> {
    let word = |at: usize| Some(usize::from(u16::from_le_bytes([*block.get(at)?, *block.get(at + 1)?])));
    let aligned = |at: usize| at.next_multiple_of(4);
    let text = |from: usize, to: usize| {
        let units: Vec<u16> = block
            .get(from..to)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        Some(String::from_utf16_lossy(&units))
    };
    let (wanted, rest) = path.split_first()?;
    let name_end = (6..).step_by(2).find(|&at| word(at).is_none_or(|unit| unit == 0))?;
    if !wanted.is_empty() && text(6, name_end)? != *wanted {
        return None;
    }
    let value = aligned(name_end + 2);
    let is_text = word(4)? == 1;
    let size = word(2)? * if is_text { 2 } else { 1 }; // a text's length is in characters
    if rest.is_empty() {
        return text(value, (value + size).min(block.len()));
    }
    let end = word(0)?.min(block.len());
    let mut at = aligned(value + size);
    while at + 6 <= end {
        let length = word(at)?.max(6);
        let found = version_value(block.get(at..(at + length).min(end))?, rest);
        if found.is_some() {
            return found;
        }
        at = aligned(at + length);
    }
    None
}
