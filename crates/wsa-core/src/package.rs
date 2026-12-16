// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The WSA package in Windows through `Windows.Management.Deployment`: finding it, its dependency
//! packages, registering the unpacked folder in development mode, removing the registration, and
//! WSA's defaults for a new installation (port of the package part of
//! `legacy/src/install/Package.{h,cpp}`). Calls block; run them on a worker thread. Each one enters
//! the multithreaded apartment for its duration unless the thread already runs COM.
use crate::config::{ARCH, PACKAGE_FAMILY, PACKAGE_MANIFEST};
use crate::text::{Message, Result, msg};
use std::path::{Path, PathBuf};
use windows::ApplicationModel::{Package, PackageVersion};
use windows::Foundation::Collections::IIterable;
use windows::Foundation::{IAsyncOperationWithProgress, Uri};
use windows::Management::Deployment::{
    DeploymentOptions, DeploymentProgress, DeploymentResult, PackageManager, RemovalOptions,
};
use windows::System::ProcessorArchitecture;
use windows_core::HSTRING;
use wsa_lang::ids::{
    IDS_CTX_REGISTER, IDS_CTX_UNREGISTER, IDS_DEP_MISSING, IDS_LOG_DEP_INSTALL, IDS_LOG_DEP_OK, IDS_LOG_REGISTER,
};
use wsa_win::com::ComApartment;

/// The WSA package of the current user (`PackageInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageInfo {
    pub full_name: String,
    /// "2407.40000.4.0".
    pub version: String,
    /// The folder the package was registered from; empty: that folder is gone.
    pub location: PathBuf,
    /// Registered from a folder (ours or another unpacked build).
    pub development_mode: bool,
}

/// WSA registered for another Windows user of this PC and not for the current one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OtherRegistration {
    pub user: String,
    pub location: PathBuf,
}

/// The architecture of the dependency packages (VCLibs, UI.Xaml): that of this build.
const DEPENDENCY_ARCH: ProcessorArchitecture = if cfg!(target_arch = "aarch64") {
    ProcessorArchitecture::Arm64
} else {
    ProcessorArchitecture::X64
};

/// "1.2.3.4".
#[must_use]
pub fn version_text(major: u16, minor: u16, build: u16, revision: u16) -> String {
    format!("{major}.{minor}.{build}.{revision}")
}

fn package_version(v: PackageVersion) -> String {
    version_text(v.Major, v.Minor, v.Build, v.Revision)
}

/// "1.2.3.4" as a comparable 64-bit value (`VersionKey`): four 16-bit fields, missing ones 0,
/// digits only (anything else ends a field).
#[must_use]
pub fn version_key(text: &str) -> u64 {
    let bytes = text.as_bytes();
    let (mut key, mut parts, mut pos) = (0u64, 0u32, 0usize);
    while parts < 4 {
        let mut n = 0u64;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            n = n.wrapping_mul(10).wrapping_add(u64::from(bytes[pos] - b'0'));
            pos += 1;
        }
        key = (key << 16) | (n & 0xFFFF);
        parts += 1;
        if pos >= bytes.len() || bytes[pos] != b'.' {
            break;
        }
        pos += 1;
    }
    key << (16 * (4 - parts))
}

/// A dependency of the package manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    pub name: String,
    pub min_version: String,
}

/// The `<PackageDependency ... Name="..." ... MinVersion="...">` elements of an AppxManifest.xml
/// (`ReadDependencies`: the C++ regex `<PackageDependency\s+[^>]*Name="([^"]+)"[^>]*MinVersion="([^"]+)"`).
#[must_use]
pub fn read_dependencies(xml: &str) -> Vec<Dependency> {
    const TAG: &str = "<PackageDependency";
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(at) = rest.find(TAG) {
        let after = &rest[at + TAG.len()..];
        rest = after;
        // \s+ right after the name.
        if !after.starts_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let tag = &after[..after.find('>').unwrap_or(after.len())];
        if let Some((name, min)) = attributes(tag) {
            out.push(Dependency { name, min_version: min });
        }
    }
    out
}

/// `Name="x"` followed later by `MinVersion="y"` inside one tag (greedy like the regex: the last
/// `Name=` that still has a `MinVersion=` after it, and the last `MinVersion=`).
fn attributes(tag: &str) -> Option<(String, String)> {
    let value = |s: &str| -> Option<String> {
        let end = s.find('"')?;
        (end > 0).then(|| s[..end].to_owned())
    };
    let min_at = tag.rfind("MinVersion=\"")?;
    let min = value(&tag[min_at + 12..])?;
    let before = &tag[..min_at];
    let mut search = before;
    while let Some(at) = search.rfind("Name=\"") {
        let candidate = &before[at + 6..];
        if let Some(end) = candidate.find('"')
            && end > 0
            && at + 6 + end < min_at
        {
            return Some((candidate[..end].to_owned(), min));
        }
        search = &before[..at];
    }
    None
}

fn hstring(text: &str) -> HSTRING {
    HSTRING::from(text)
}

fn location_of(package: &Package) -> PathBuf {
    // Registered from a folder that is gone: Windows keeps such a registration with an empty
    // install location (the call fails).
    package
        .InstalledLocation()
        .and_then(|folder| folder.Path())
        .map(|p| PathBuf::from(p.to_string_lossy()))
        .unwrap_or_default()
}

fn user_packages(manager: &PackageManager) -> windows_core::Result<IIterable<Package>> {
    manager.FindPackagesByUserSecurityId(&HSTRING::new())
}

/// The WSA package of the current user, if any (`FindWsa`).
#[must_use]
pub fn find_wsa() -> Option<PackageInfo> {
    let _com = ComApartment::mta();
    let manager = PackageManager::new().ok()?;
    for package in user_packages(&manager).ok()? {
        let Ok(id) = package.Id() else { continue };
        if id.FamilyName().ok()?.to_string_lossy() != PACKAGE_FAMILY {
            continue;
        }
        return Some(PackageInfo {
            full_name: id.FullName().map(|n| n.to_string_lossy()).unwrap_or_default(),
            version: id.Version().map(package_version).unwrap_or_default(),
            location: location_of(&package),
            development_mode: package.IsDevelopmentMode().unwrap_or(false),
        });
    }
    None
}

/// WSA registered for another Windows user and not for this one (`FindWsaOfOtherUser`);
/// administrator, `None` without the right (Windows then lists only this user's packages).
#[must_use]
pub fn find_wsa_of_other_user() -> Option<OtherRegistration> {
    let _com = ComApartment::mta();
    let manager = PackageManager::new().ok()?;
    let me = crate::sys::current_user_sid();
    let mut other: Option<OtherRegistration> = None;
    for package in manager.FindPackagesByPackageFamilyName(&hstring(PACKAGE_FAMILY)).ok()? {
        let full_name = package.Id().ok()?.FullName().ok()?;
        for user in manager.FindUsers(&full_name).ok()? {
            let sid = user.UserSecurityId().ok()?.to_string_lossy();
            if sid.eq_ignore_ascii_case(&me) {
                return None; // the current user's too
            }
            if other.is_none() {
                other = Some(OtherRegistration {
                    user: crate::sys::account_name(&sid),
                    location: location_of(&package),
                });
            }
        }
    }
    other
}

/// Waits for a deployment operation (`Await`): its failure as "<what>: <system text> (0x...)".
fn wait(
    operation: windows_core::Result<IAsyncOperationWithProgress<DeploymentResult, DeploymentProgress>>,
    what: Message,
) -> Result<()> {
    let fail = |text: String, code: i32| {
        Message::Concat(vec![
            what.clone(),
            Message::Plain(format!(": {text} (0x{:08X})", code as u32)),
        ])
    };
    let result = operation
        .and_then(|op| op.join())
        .map_err(|e| fail(e.message(), e.code().0))?;
    match result.ExtendedErrorCode() {
        Ok(code) if code.is_err() => Err(fail(
            result.ErrorText().map(|t| t.to_string_lossy()).unwrap_or_default(),
            code.0,
        )),
        _ => Ok(()),
    }
}

fn uri(path: &Path) -> Result<Uri> {
    Uri::CreateUri(&HSTRING::from(path.as_os_str()))
        .map_err(|e| Message::error(path.display().to_string(), e.code().0 as u32))
}

/// Installs the dependency packages named in `<folder>\AppxManifest.xml` from the
/// `<Name>_<arch>.appx` files next to it, when the installed version is older than required
/// (`InstallDependencies`).
pub fn install_dependencies(folder: &Path, log: &mut dyn FnMut(Message)) -> Result<()> {
    let _com = ComApartment::mta();
    let manager = PackageManager::new().map_err(|e| Message::error("PackageManager", e.code().0 as u32))?;
    let xml = std::fs::read(folder.join(PACKAGE_MANIFEST)).unwrap_or_default();
    for dep in read_dependencies(&String::from_utf8_lossy(&xml)) {
        let mut installed = String::new();
        if let Ok(packages) = user_packages(&manager) {
            for p in packages {
                let Ok(id) = p.Id() else { continue };
                if id.Name().map(|n| n.to_string_lossy()).as_deref() != Ok(dep.name.as_str())
                    || id.Architecture().ok() != Some(DEPENDENCY_ARCH)
                {
                    continue;
                }
                let v = id.Version().map(package_version).unwrap_or_default();
                if version_key(&v) > version_key(&installed) {
                    installed = v;
                }
            }
        }
        if !installed.is_empty() && version_key(&installed) >= version_key(&dep.min_version) {
            log(msg!(IDS_LOG_DEP_OK, &dep.name, installed));
            continue;
        }
        let appx = folder.join(format!("{}_{ARCH}.appx", dep.name));
        if !appx.exists() {
            return Err(msg!(IDS_DEP_MISSING, &dep.name, &dep.min_version));
        }
        log(msg!(IDS_LOG_DEP_INSTALL, &dep.name, &dep.min_version));
        let options = DeploymentOptions::ForceApplicationShutdown | DeploymentOptions::ForceUpdateFromAnyVersion;
        wait(
            manager.AddPackageAsync(&uri(&appx)?, None::<&IIterable<Uri>>, options),
            Message::Plain(dep.name.clone()),
        )?;
    }
    Ok(())
}

/// Registers `<folder>\AppxManifest.xml` in development mode (`Register`): the package keeps
/// Microsoft's identity; an existing registration is updated in place and the user's data stays.
pub fn register(folder: &Path, log: &mut dyn FnMut(Message)) -> Result<()> {
    let _com = ComApartment::mta();
    let manager = PackageManager::new().map_err(|e| Message::error("PackageManager", e.code().0 as u32))?;
    let manifest = folder.join(PACKAGE_MANIFEST);
    log(msg!(IDS_LOG_REGISTER, manifest.display().to_string()));
    let options = DeploymentOptions::DevelopmentMode
        | DeploymentOptions::ForceApplicationShutdown
        | DeploymentOptions::ForceUpdateFromAnyVersion;
    wait(
        manager.RegisterPackageAsync(&uri(&manifest)?, None::<&IIterable<Uri>>, options),
        Message::Id(IDS_CTX_REGISTER),
    )
}

/// Removes the package registration (`keep_data`: the Android data disk in LocalCache stays).
pub fn unregister(package: &PackageInfo, keep_data: bool) -> Result<()> {
    let _com = ComApartment::mta();
    let manager = PackageManager::new().map_err(|e| Message::error("PackageManager", e.code().0 as u32))?;
    let options = if keep_data {
        RemovalOptions::PreserveApplicationData
    } else {
        RemovalOptions::None
    };
    wait(
        manager.RemovePackageWithOptionsAsync(&hstring(&package.full_name), options),
        Message::Id(IDS_CTX_UNREGISTER),
    )
}

/// Other packages of the current user registered in development mode (they need developer mode).
#[must_use]
pub fn other_development_packages() -> Vec<String> {
    let _com = ComApartment::mta();
    let mut names = Vec::new();
    let Ok(manager) = PackageManager::new() else {
        return names;
    };
    let Ok(packages) = user_packages(&manager) else {
        return names;
    };
    for package in packages {
        let Ok(id) = package.Id() else { continue };
        if package.IsDevelopmentMode().unwrap_or(false)
            && id.FamilyName().map(|f| f.to_string_lossy()).as_deref() != Ok(PACKAGE_FAMILY)
            && let Ok(name) = id.Name()
        {
            names.push(name.to_string_lossy());
        }
    }
    names
}

/// WSA Settings' own names in the package's LocalSettings that a new WSA-Rust installation turns
/// off when WSA has no value yet (`DefaultWsaSettings`).
pub const OFF_BY_DEFAULT: [&str; 2] = ["DeveloperModeEnabled", "OptionalDiagnosticDataEnabled"];

/// Defaults for a WSA that has no settings yet: developer mode off, optional diagnostic data off
/// (WSA waits at its first start until that question is answered). A choice already made stays.
pub fn default_wsa_settings() {
    let _com = ComApartment::mta();
    let Ok(values) = crate::wsa_settings::local_settings() else {
        return; // no data store yet: WSA keeps its own defaults
    };
    for name in OFF_BY_DEFAULT {
        let key = hstring(name);
        if values.HasKey(&key) == Ok(false)
            && let Ok(value) = windows::Foundation::PropertyValue::CreateBoolean(false)
        {
            let _ = values.Insert(&key, &value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_keys_compare_field_by_field() {
        assert!(version_key("14.0.33519.0") > version_key("14.0.30704.0"));
        assert!(version_key("8.2310.30001.0") > version_key("8.2")); // "8.2" = 8.2.0.0
        assert_eq!(version_key("1.2"), version_key("1.2.0.0"));
        assert_eq!(version_key(""), 0);
        assert_eq!(version_key("1.70000"), version_key("1.4464")); // 16 bits per field
        assert_eq!(version_text(2407, 40000, 4, 0), "2407.40000.4.0");
    }

    #[test]
    fn dependencies_from_the_manifest() {
        let xml = r#"<Dependencies>
            <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.22000.0" />
            <PackageDependency Name="Microsoft.VCLibs.140.00.UWPDesktop" MinVersion="14.0.30704.0" Publisher="CN=Microsoft" />
            <PackageDependency Publisher="CN=Microsoft" Name="Microsoft.UI.Xaml.2.6" MinVersion="2.62112.3002.0"/>
            <PackageDependency MinVersion="1.0.0.0" Name="Backwards" />
            <PackageDependencyX Name="No" MinVersion="1" />
        </Dependencies>"#;
        let deps = read_dependencies(xml);
        assert_eq!(
            deps,
            [
                Dependency {
                    name: "Microsoft.VCLibs.140.00.UWPDesktop".into(),
                    min_version: "14.0.30704.0".into()
                },
                Dependency {
                    name: "Microsoft.UI.Xaml.2.6".into(),
                    min_version: "2.62112.3002.0".into()
                },
            ]
        );
    }

    #[test]
    fn reads_the_package_list_without_changing_anything() {
        // Read-only: the package manager's list of this user's packages.
        if let Some(wsa) = find_wsa() {
            assert!(!wsa.full_name.is_empty());
            assert!(wsa.version.split('.').count() == 4);
        }
        let _ = other_development_packages();
    }
}
