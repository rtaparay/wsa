// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Splits the Microsoft classes of a WSA app into "binary" and "port" sets (port of
//! `scripts/android/split_ms_classes.py`).
//!
//! - binary: com.microsoft.* (and WSA glue) classes that only use the public/hidden framework. They keep
//!   working on a newer Android as compiled bytecode and are copied into `<out>-binary.jar` (taken from
//!   a dex2jar conversion of the same APK).
//! - port: classes that extend or call SystemUI / WM Shell / Dagger internals. These must be recompiled
//!   from source against the new SystemUI-core; they are only listed.

use super::model::{Class, Ref, file_name, load_classes, zip_error};
use crate::error::{At, Result, fail};
use std::collections::{BTreeSet, HashSet};
use std::fs::File;
use std::path::Path;
use wsa_apk::ZipArchive;

const MS: [&str; 3] = [
    "Lcom/microsoft/",
    "Lcom/android/systemui/wsa/",
    "Lcom/android/wm/shell/dagger/Wsa",
];
const INTERNAL: [&str; 7] = [
    "Lcom/android/systemui/",
    "Lcom/android/wm/shell/",
    "Lcom/android/keyguard/",
    "Lcom/android/settingslib/",
    "Lcom/android/launcher3/",
    "Ldagger/",
    "Ljavax/inject/",
];

fn starts_with_any(name: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| name.starts_with(p))
}

/// Whether the class extends or uses code of the app that is not Microsoft's.
fn coupled(class: &Class) -> bool {
    let internal = |name: &str| starts_with_any(name, &INTERNAL) && !starts_with_any(name, &MS);
    let inherited = class.superclass.iter().chain(&class.interfaces);
    let used = class.methods.values().flat_map(|m| &m.refs).filter_map(|r| match r {
        Ref::Method(class, _) | Ref::Field(class, _) | Ref::Type(class) => Some(class),
        Ref::Const(_) => None,
    });
    inherited.chain(used).any(|name| internal(name.trim_start_matches('[')))
}

/// The class an inner or synthetic class belongs to: `La/B;` for `La/B$C;`.
fn outer(name: &str) -> &str {
    name.split('$').next().unwrap_or_default().trim_end_matches(';')
}

/// `La/B;` as `a/B`.
fn inner_text(name: &str) -> &str {
    let name = name.strip_prefix('L').unwrap_or(name);
    name.strip_suffix(';').unwrap_or(name)
}

/// Writes `<prefix>-binary.jar` and `<prefix>-port.txt`; what it did, in a line. `support`: more
/// class-name prefixes copied as they are into the jar, for runtime libraries the Microsoft classes need
/// and the target app does not provide (`com/google/protobuf/` for protobuf-lite, `windows/` for AIDL
/// stubs).
pub fn run(apk: &Path, dex2jar: &Path, prefix: &str, support: &[String]) -> Result<String> {
    let mut microsoft = load_classes(&[apk], true)?;
    microsoft.retain(|name, _| starts_with_any(name, &MS));
    // Inner/synthetic classes follow their outer class
    let port_outer: HashSet<&str> = microsoft
        .values()
        .filter(|class| coupled(class))
        .map(|class| outer(&class.name))
        .collect();
    let (port, binary): (Vec<&str>, Vec<&str>) = microsoft
        .keys()
        .map(|name| &**name)
        .partition(|name| port_outer.contains(outer(name)));

    // dex2jar renames D8 synthetic classes "Foo-IA" to "Foo_IA" (and all references to them)
    let wanted: HashSet<String> = binary
        .iter()
        .map(|name| inner_text(name).replace('-', "_") + ".class")
        .collect();
    let mut input = ZipArchive::new(File::open(dex2jar).at(dex2jar)?).map_err(|e| zip_error(dex2jar, &e))?;
    let mut jar = Jar::default();
    let (mut written, mut supported) = (0, 0);
    for entry in input.entries().to_vec() {
        let name = &entry.name;
        if wanted.contains(name) {
            written += 1;
        } else if name.ends_with(".class") && support.iter().any(|p| name.starts_with(p.as_str())) {
            supported += 1;
        } else {
            continue;
        }
        let data = input.read(&entry, u64::MAX).map_err(|e| zip_error(dex2jar, &e))?;
        jar.add(name, entry.crc32, &data)?;
    }
    let jar_path = format!("{prefix}-binary.jar");
    std::fs::write(&jar_path, jar.finish()?).at(Path::new(&jar_path))?;
    let names: BTreeSet<String> = port.iter().map(|name| inner_text(name).replace('/', ".")).collect();
    let names: Vec<String> = names.into_iter().collect();
    let list_path = format!("{prefix}-port.txt");
    std::fs::write(&list_path, names.join("\n") + "\n").at(Path::new(&list_path))?;
    Ok(format!(
        "{}: microsoft={} binary={} (jar entries {written}, missing {}) support={supported} port={} \
         -> {jar_path}, {list_path}",
        file_name(apk),
        microsoft.len(),
        binary.len(),
        wanted.len() - written,
        port.len()
    ))
}

/// A jar in memory, deflated. Every entry has the ZIP format's first date, so the same classes give the
/// same file.
#[derive(Default)]
pub(super) struct Jar {
    bytes: Vec<u8>,
    directory: Vec<u8>,
    count: u16,
}

impl Jar {
    const VERSION: u16 = 20;
    /// 1980-01-01.
    const DATE: u16 = 1 << 5 | 1;
    /// Names are UTF-8.
    const UTF8: u16 = 1 << 11;
    const DEFLATED: u16 = 8;

    pub(super) fn add(&mut self, name: &str, crc32: u32, data: &[u8]) -> Result<()> {
        // Without ZIP64; a jar of class files is far from its limits.
        let too_big = || fail(format!("{name}: the jar would be too large"));
        let packed = miniz_oxide::deflate::compress_to_vec(data, 6);
        let offset = u32::try_from(self.bytes.len()).map_err(|_| too_big())?;
        let mut common = Vec::new(); // what the local header and the directory both have
        for value in [
            Self::VERSION,
            if name.is_ascii() { 0 } else { Self::UTF8 },
            Self::DEFLATED,
            0, // time
            Self::DATE,
        ] {
            common.extend(value.to_le_bytes());
        }
        common.extend(crc32.to_le_bytes());
        for size in [packed.len(), data.len()] {
            common.extend(u32::try_from(size).map_err(|_| too_big())?.to_le_bytes());
        }
        common.extend(u16::try_from(name.len()).map_err(|_| too_big())?.to_le_bytes());
        common.extend([0; 2]); // no extra field

        self.bytes.extend(b"PK\x03\x04");
        self.bytes.extend(&common);
        self.bytes.extend(name.as_bytes());
        self.bytes.extend(packed);

        self.directory.extend(b"PK\x01\x02");
        self.directory.extend(Self::VERSION.to_le_bytes());
        self.directory.extend(&common);
        self.directory.extend([0; 10]); // comment, disk, attributes
        self.directory.extend(offset.to_le_bytes());
        self.directory.extend(name.as_bytes());
        self.count = self.count.checked_add(1).ok_or_else(too_big)?;
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Vec<u8>> {
        let too_big = |_| fail("the jar would be too large");
        let offset = u32::try_from(self.bytes.len()).map_err(too_big)?;
        let size = u32::try_from(self.directory.len()).map_err(too_big)?;
        self.bytes.extend(self.directory);
        self.bytes.extend(b"PK\x05\x06\0\0\0\0");
        self.bytes.extend(self.count.to_le_bytes());
        self.bytes.extend(self.count.to_le_bytes());
        self.bytes.extend(size.to_le_bytes());
        self.bytes.extend(offset.to_le_bytes());
        self.bytes.extend([0; 2]); // no comment
        Ok(self.bytes)
    }
}
