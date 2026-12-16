// WSA-Next © 2026 Marek Wesołowski - wesmar
//! An Android app as a file: an APK, an `.apks` or `.apkm` (split APKs: bundletool, SAI,
//! APKMirror) or an `.xapk` (APKPure: split APKs and expansion files with a `manifest.json`).
//! Recognized by its content, not its extension. Port of `legacy/src/apk/Bundle.{h,cpp}`.
//!
//! The C++ chose the ABIs by the architecture it was compiled for (`_M_ARM64`); here the host is
//! a parameter ([`HostArch`]) so both behaviours can be checked on any machine.

use std::collections::HashSet;
use std::fs::File;
use std::io::{Cursor, Read, Seek, Write};
use std::path::Path;

use crate::error::{Error, Result, ZipDefect};
use crate::json;
use crate::limits::Limits;
use crate::manifest::{ManifestInfo, parse_manifest, resource_string};
use crate::zip::{Method, ZipArchive, ZipEntry};

const MANIFEST: &str = "AndroidManifest.xml";
const RESOURCES: &str = "resources.arsc";
const XAPK_MANIFEST: &str = "manifest.json";

/// The Windows machine Android runs on: it decides which native-code splits go in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostArch {
    /// Android runs x86-64 and x86 natively and translates ARM code.
    X86_64,
    /// The ARM64 product has a 64-bit-only Android userspace.
    Arm64,
}

impl HostArch {
    /// The architecture this code was compiled for (the C++ `_M_ARM64` test).
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_arch = "aarch64") {
            Self::Arm64
        } else {
            Self::X86_64
        }
    }

    /// The ABIs Android runs on this host, best first (C++ `kAbis`).
    #[must_use]
    pub const fn abis(self) -> &'static [&'static str] {
        match self {
            Self::X86_64 => &["x86_64", "x86", "arm64_v8a", "armeabi_v7a", "armeabi"],
            Self::Arm64 => &["arm64_v8a"],
        }
    }
}

/// Every ABI a split name can end in (the C++ `kAbis` and `kOtherAbis` of either host together:
/// the same set on both).
const KNOWN_ABIS: [&str; 9] = [
    "x86_64",
    "x86",
    "arm64_v8a",
    "armeabi_v7a",
    "armeabi",
    "mips",
    "mips64",
    "riscv64",
    "loongarch64",
];

/// One file Android receives.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Part {
    /// An expansion file (`Android/obb/<package>`), else an APK.
    pub obb: bool,
    /// As Android receives it: `base.apk`, `split_config.x86_64.apk`, `main.12.<package>.obb`.
    pub name: String,
    /// Its entry in the container; `None`: the whole file (a plain APK).
    pub entry: Option<String>,
    pub size: u64,
}

/// What a file holds and what of it would be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BundleInfo {
    /// The app's name (its package name when it has none).
    pub label: String,
    pub package: String,
    pub version_name: String,
    pub version_code: u64,
    /// The base APK first, then the splits that go in, then the expansion files.
    pub parts: Vec<Part>,
    /// The base APK's `minSdkVersion`, when a number (not in the C++).
    pub min_sdk: Option<u32>,
    /// The base APK's `targetSdkVersion`, when a number (not in the C++).
    pub target_sdk: Option<u32>,
    /// The `lib/<abi>/` folders with native libraries in the APKs that go in, as the folders
    /// are named (`arm64-v8a`, `x86_64`), in the order found (not in the C++).
    pub native_abis: Vec<String>,
}

impl BundleInfo {
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.parts.iter().map(|p| p.size).sum()
    }

    #[must_use]
    pub fn apk_count(&self) -> usize {
        self.parts.iter().filter(|p| !p.obb).count()
    }

    #[must_use]
    pub fn obb_count(&self) -> usize {
        self.parts.len() - self.apk_count()
    }
}

/// An opened app file: what it holds, and the reader to send its parts from.
#[derive(Debug)]
pub struct Bundle<R> {
    info: BundleInfo,
    zip: ZipArchive<R>,
}

impl Bundle<File> {
    /// Opens a file on disk.
    pub fn open_path(path: impl AsRef<Path>, arch: HostArch) -> Result<Self> {
        Self::open(File::open(path)?, arch)
    }
}

impl<R: Read + Seek> Bundle<R> {
    /// Opens an app file with [`Limits::DEFAULT`].
    pub fn open(reader: R, arch: HostArch) -> Result<Self> {
        Self::open_with_limits(reader, arch, Limits::DEFAULT)
    }

    pub fn open_with_limits(reader: R, arch: HostArch, limits: Limits) -> Result<Self> {
        let mut zip = ZipArchive::with_limits(reader, limits)?;
        let mut budget = limits.max_total_inflated;
        let mut apks: Vec<Candidate> = Vec::new();
        let mut json_label = String::new();
        let mut expansions: Vec<Part> = Vec::new();

        if zip.find(MANIFEST).is_some() {
            // A plain APK.
            let size = zip.len();
            apks.push(read_apk(&mut zip, None, size, &mut budget)?);
        } else {
            // A container: the APKs its manifest.json lists (.xapk), else those it holds (.apks).
            let mut inner: Vec<ZipEntry> = Vec::new();
            if let Some(entry) = zip.find(XAPK_MANIFEST).cloned() {
                let text = read_counted(&mut zip, &entry, limits.max_json, &mut budget)?;
                let parsed = json::parse(&String::from_utf8_lossy(&text));
                if let Some(parsed @ json::Value::Object(_)) = parsed {
                    json_label = parsed.string_or("name", "");
                    for split in parsed.get("split_apks").items() {
                        if let Some(e) = zip.find(&split.string_or("file", "")) {
                            inner.push(e.clone());
                        }
                    }
                    for expansion in parsed.get("expansions").items() {
                        let path = expansion.string_or("file", "");
                        let target = expansion.string_or("install_path", &path);
                        let Some(e) = zip.find(&path) else { continue };
                        let file = target.rfind(['/', '\\']).map_or(target.as_str(), |i| &target[i + 1..]);
                        expansions.push(Part {
                            obb: true,
                            name: safe_name(file),
                            entry: Some(e.name.clone()),
                            size: e.size,
                        });
                    }
                }
            }
            if inner.is_empty() {
                let bundletool = zip.entries().iter().any(|e| e.name.starts_with("splits/"));
                for e in zip.entries() {
                    if !ends_with_no_case(&e.name, ".apk") {
                        continue;
                    }
                    // bundletool: splits/ only (not standalones/ or universal.apk); else the
                    // top folder only.
                    if bundletool && !e.name.starts_with("splits/") {
                        continue;
                    }
                    if !bundletool && e.name.contains('/') {
                        continue;
                    }
                    inner.push(e.clone());
                }
            }
            for e in inner {
                let name = Some(e.name.clone());
                let wrap = |source: Error| Error::InnerApk {
                    entry: e.name.clone(),
                    source: Box::new(source),
                };
                let candidate = match e.method {
                    Method::Stored => {
                        let mut apk = zip.open_stored(&e)?;
                        read_apk(&mut apk, name, e.size, &mut budget).map_err(wrap)?
                    }
                    Method::Deflated => {
                        let data = read_counted(&mut zip, &e, limits.max_inflated, &mut budget)?;
                        let mut apk = ZipArchive::with_limits(Cursor::new(data), limits)?;
                        read_apk(&mut apk, name, e.size, &mut budget).map_err(wrap)?
                    }
                };
                apks.push(candidate);
            }
        }

        let info = choose(apks, arch, json_label, expansions)?;
        Ok(Self { info, zip })
    }

    #[must_use]
    pub fn info(&self) -> &BundleInfo {
        &self.info
    }

    #[must_use]
    pub fn into_info(self) -> BundleInfo {
        self.info
    }

    /// The part's bytes, in order, to `out`; returns how many. A plain APK is the file itself.
    pub fn copy_part<W: Write + ?Sized>(&mut self, part: &Part, out: &mut W) -> Result<u64> {
        match &part.entry {
            None => {
                self.zip.copy_range(0, part.size, out)?;
                Ok(part.size)
            }
            Some(name) => {
                let entry = self.zip.find(name).cloned().ok_or(ZipDefect::MissingEntry)?;
                self.zip.copy(&entry, out)
            }
        }
    }
}

/// What install-apk would install from a file: [`Bundle::open`] without keeping the reader.
pub fn inspect<R: Read + Seek>(reader: R, arch: HostArch) -> Result<BundleInfo> {
    Bundle::open(reader, arch).map(Bundle::into_info)
}

/// An APK that may go in.
#[derive(Debug)]
struct Candidate {
    entry: Option<String>,
    manifest: ManifestInfo,
    size: u64,
    arsc_label: String,
    native_abis: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeAbi {
    None,
    Other,
    Arm64,
}

impl Candidate {
    fn native(&self) -> NativeAbi {
        if self.native_abis.iter().any(|a| a == "arm64-v8a") {
            NativeAbi::Arm64
        } else if self.native_abis.is_empty() {
            NativeAbi::None
        } else {
            NativeAbi::Other
        }
    }
}

/// An entry read whole, counted against the unpack budget.
fn read_counted<R: Read + Seek>(
    zip: &mut ZipArchive<R>,
    e: &ZipEntry,
    limit: u64,
    budget: &mut u64,
) -> Result<Vec<u8>> {
    if e.size > limit {
        return Err(Error::TooBig { entry: e.name.clone() });
    }
    if e.size > *budget {
        return Err(Error::BudgetExceeded { entry: e.name.clone() });
    }
    *budget -= e.size;
    zip.read(e, limit)
}

fn read_apk<R: Read + Seek>(
    apk: &mut ZipArchive<R>,
    entry: Option<String>,
    size: u64,
    budget: &mut u64,
) -> Result<Candidate> {
    let limits = *apk.limits();
    let manifest = apk.find(MANIFEST).cloned().ok_or(Error::NoManifest)?;
    let bytes = read_counted(apk, &manifest, limits.max_manifest, budget)?;
    let manifest = parse_manifest(&bytes)?;
    let native_abis = native_abis(apk.entries());
    // The app's name is the base APK's: a split's resources are not read. A table that cannot
    // be read leaves the name to the fallbacks, as in the C++.
    let mut arsc_label = String::new();
    if manifest.split.is_empty()
        && manifest.label.is_empty()
        && manifest.label_resource != 0
        && let Some(resources) = apk.find(RESOURCES).cloned()
        && let Ok(table) = read_counted(apk, &resources, limits.max_resources, budget)
    {
        arsc_label = resource_string(&table, manifest.label_resource);
    }
    Ok(Candidate {
        entry,
        manifest,
        size,
        arsc_label,
        native_abis,
    })
}

/// The ABI folders of `lib/<abi>/lib*.so` entries, in order, each once. Standalone and base
/// APKs can carry native code without an ABI split name (C++ `FindNativeAbi`).
#[must_use]
pub fn native_abis(entries: &[ZipEntry]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for entry in entries {
        let Some(path) = entry.name.strip_prefix("lib/") else {
            continue;
        };
        let Some((abi, file)) = path.split_once('/') else {
            continue;
        };
        if abi.is_empty() || !file.starts_with("lib") || !file.ends_with(".so") || file.contains('/') {
            continue;
        }
        if !found.iter().any(|a| a == abi) {
            found.push(abi.to_owned());
        }
    }
    found
}

/// The ABI of a configuration split (`config.x86_64`, `feature.config.arm64_v8a`).
fn split_abi(split: &str) -> Option<&'static str> {
    let at = split.rfind("config.")?;
    let tail = &split[at + 7..];
    KNOWN_ABIS.iter().copied().find(|abi| *abi == tail)
}

/// One base APK; the splits of the same app, each name once; of the ABI splits only those of
/// the best ABI there is; then the expansion files, each name once.
fn choose(apks: Vec<Candidate>, arch: HostArch, json_label: String, expansions: Vec<Part>) -> Result<BundleInfo> {
    let base = apks.iter().find(|c| c.manifest.split.is_empty()).ok_or(Error::NoBase)?;
    let abi = arch
        .abis()
        .iter()
        .copied()
        .find(|preferred| apks.iter().any(|c| split_abi(&c.manifest.split) == Some(*preferred)));
    let m = &base.manifest;
    let mut label = [&m.label, &base.arsc_label, &json_label]
        .into_iter()
        .find(|l| !l.is_empty())
        .cloned()
        .unwrap_or_default();
    if label.is_empty() || label.starts_with('@') {
        label.clone_from(&m.package);
    }
    let mut info = BundleInfo {
        label,
        package: m.package.clone(),
        version_name: m.version_name.clone(),
        version_code: m.version_code,
        parts: vec![Part {
            obb: false,
            name: "base.apk".to_owned(),
            entry: base.entry.clone(),
            size: base.size,
        }],
        min_sdk: m.min_sdk,
        target_sdk: m.target_sdk,
        native_abis: base.native_abis.clone(),
    };
    let mut has_native = base.native() != NativeAbi::None;
    let mut has_arm64 = base.native() == NativeAbi::Arm64;
    let mut splits: HashSet<&str> = HashSet::new();
    for c in &apks {
        if c.manifest.split.is_empty() {
            continue;
        }
        if c.manifest.package != info.package {
            return Err(Error::OtherPackage {
                entry: c.entry.clone().unwrap_or_default(),
                package: c.manifest.package.clone(),
            });
        }
        let split_abi = split_abi(&c.manifest.split);
        let native = c.native();
        has_native |= split_abi.is_some() || native != NativeAbi::None;
        if split_abi.is_some() && split_abi != abi {
            continue;
        }
        if !splits.insert(&c.manifest.split) {
            continue;
        }
        has_arm64 |= native == NativeAbi::Arm64 || (native == NativeAbi::None && split_abi.is_some());
        for a in &c.native_abis {
            if !info.native_abis.contains(a) {
                info.native_abis.push(a.clone());
            }
        }
        info.parts.push(Part {
            obb: false,
            name: safe_name(&format!("split_{}.apk", c.manifest.split)),
            entry: c.entry.clone(),
            size: c.size,
        });
    }
    if arch == HostArch::Arm64 && has_native && !has_arm64 {
        return Err(Error::NoArm64);
    }
    let mut names: HashSet<String> = HashSet::new();
    for e in expansions {
        if e.name.is_empty() || !names.insert(e.name.clone()) {
            continue;
        }
        info.parts.push(e);
    }
    Ok(info)
}

fn ends_with_no_case(text: &str, suffix: &str) -> bool {
    text.len() >= suffix.len() && text.as_bytes()[text.len() - suffix.len()..].eq_ignore_ascii_case(suffix.as_bytes())
}

/// A name Android accepts for a file of the installation: `[A-Za-z0-9._-]`, everything else `_`
/// (per UTF-16 unit, as the C++ did on `wchar_t`), no leading dots, at most 200 characters.
#[must_use]
pub fn safe_name(text: &str) -> String {
    let mapped: String = text
        .encode_utf16()
        .map(|u| match u8::try_from(u) {
            Ok(c) if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-') => char::from(c),
            _ => '_',
        })
        .collect();
    let mut out = mapped.trim_start_matches('.').to_owned();
    out.truncate(200);
    out
}

#[cfg(test)]
mod tests {
    use super::{safe_name, split_abi};

    #[test]
    fn names() {
        assert_eq!(safe_name("split_config.x86_64.apk"), "split_config.x86_64.apk");
        assert_eq!(safe_name("..main.1.com.x.obb"), "main.1.com.x.obb");
        assert_eq!(safe_name("a b/é\u{1F600}"), "a_b____"); // the emoji is two UTF-16 units
        assert_eq!(safe_name(&"x".repeat(300)).len(), 200);
        assert_eq!(safe_name("...."), "");
    }

    #[test]
    fn abis() {
        assert_eq!(split_abi("config.x86_64"), Some("x86_64"));
        assert_eq!(split_abi("feature.config.arm64_v8a"), Some("arm64_v8a"));
        assert_eq!(split_abi("config.xxhdpi"), None);
        assert_eq!(split_abi("config.en"), None);
        assert_eq!(split_abi("x86_64"), None);
    }
}
