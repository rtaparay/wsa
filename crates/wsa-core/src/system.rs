// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What this Windows offers WSA (port of `legacy/src/core/System.{h,cpp}`): version, the Virtual
//! Machine Platform feature, developer mode, the WSA package already registered, an x64 build on
//! an ARM64 PC (#183), and the switches the installer turns on (developer mode, Virtual Machine
//! Platform through DISM) and a total removal turns off again.
use crate::config::{MIN_WINDOWS_BUILD, PATCH_FROM_BUILD};
use crate::package::{OtherRegistration, PackageInfo, find_wsa, find_wsa_of_other_user};
use crate::text::{Message, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use wsa_lang::ids::{IDS_CTX_DEVMODE, IDS_CTX_VMP, IDS_LOG_DISABLE_VMP, IDS_LOG_ENABLE_VMP};
use wsa_manifest::KernelSuRelease;
use wsa_win::handle::RegRoot;
use wsa_win::settings::Store;

const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
const APP_MODEL_UNLOCK: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock";
const DEV_LICENSE_VALUE: &str = "AllowDevelopmentWithoutDevLicense";
const OPTIONAL_FEATURES: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\Notifications\OptionalFeatures";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const ERROR_SUCCESS_REBOOT_REQUIRED: u32 = 3010;

/// What [`inspect`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemInfo {
    /// 26100.
    pub build: u32,
    /// 4061 (UBR).
    pub revision: u32,
    /// "Windows 11 Pro".
    pub edition: String,
    /// "24H2".
    pub display_version: String,
    /// `None`: could not be read.
    pub virtual_machine_platform: Option<bool>,
    /// The processor's virtualization is off in the BIOS/UEFI.
    pub virtualization_off: bool,
    /// This x64 build runs emulated on an ARM64 PC (#183).
    pub x64_on_arm64: bool,
    pub developer_mode: bool,
    pub package: Option<PackageInfo>,
    /// Without a package of its own: WSA registered for another Windows user.
    pub other_user: Option<OtherRegistration>,
    /// The registered package's WsaClient.exe carries WSAPatch.
    pub client_patched: bool,
    /// The installed release's KernelSU-Next: KernelSU-Next mode is offered only then.
    pub kernelsu: Option<KernelSuRelease>,
}

impl SystemInfo {
    /// Windows 11.
    #[must_use]
    pub fn supported(&self) -> bool {
        self.build >= MIN_WINDOWS_BUILD
    }

    /// Build 28000 or later and the client not patched.
    #[must_use]
    pub fn needs_patch(&self) -> bool {
        self.build >= PATCH_FROM_BUILD && !self.client_patched
    }

    /// "Windows 11 Pro 24H2 (26100.4061)": the registry's "Windows 10" in ProductName is
    /// corrected on Windows 11.
    #[must_use]
    pub fn version(&self) -> String {
        let mut name = if self.edition.is_empty() {
            "Windows".to_owned()
        } else {
            self.edition.clone()
        };
        if self.build >= 22000 && name.starts_with("Windows 10") {
            name.replace_range(8..10, "11");
        }
        if !self.display_version.is_empty() {
            name.push(' ');
            name.push_str(&self.display_version);
        }
        format!("{name} ({}.{})", self.build, self.revision)
    }
}

/// An optional feature's state: component servicing's "Selection" (1 enabled, 0 disabled) when
/// the key exists, else WMI's `Win32_OptionalFeature.InstallState` (1 enabled); `None` when
/// unreadable (`FeatureEnabled`).
fn feature_enabled(name: &str) -> Option<bool> {
    if let Some(selection) = crate::reg::dword_value(
        RegRoot::LocalMachine,
        &format!(r"{OPTIONAL_FEATURES}\{name}"),
        "Selection",
    ) && selection <= 1
    {
        return Some(selection == 1);
    }
    let service = wsa_win::wmi::Service::connect(r"ROOT\CIMV2").ok()?;
    let rows = service
        .query(&format!(
            "SELECT InstallState FROM Win32_OptionalFeature WHERE Name = '{}'",
            wsa_win::wmi::quote(name)
        ))
        .ok()?;
    Some(rows.first()?.get_u32("InstallState")? == 1)
}

/// Reads everything above (`Inspect`). Blocking (WMI, package manager): a worker thread.
#[must_use]
pub fn inspect() -> SystemInfo {
    let mut info = SystemInfo {
        build: crate::sys::real_build(),
        revision: crate::reg::dword_value(RegRoot::LocalMachine, CURRENT_VERSION, "UBR").unwrap_or(0),
        edition: crate::reg::sz_value(RegRoot::LocalMachine, CURRENT_VERSION, "ProductName"),
        display_version: crate::reg::sz_value(RegRoot::LocalMachine, CURRENT_VERSION, "DisplayVersion"),
        virtual_machine_platform: feature_enabled("VirtualMachinePlatform"),
        virtualization_off: crate::processes::virtualization_off_in_firmware(),
        x64_on_arm64: crate::processes::x64_build_on_arm64(),
        developer_mode: crate::reg::dword_value(RegRoot::LocalMachine, APP_MODEL_UNLOCK, DEV_LICENSE_VALUE)
            .unwrap_or(0)
            != 0,
        package: find_wsa(),
        ..SystemInfo::default()
    };
    if info.package.is_none() {
        info.other_user = find_wsa_of_other_user();
    }
    if let Some(package) = &info.package {
        let location = &package.location;
        if info.build >= PATCH_FROM_BUILD && !location.as_os_str().is_empty() {
            info.client_patched = wsa_client_patched(location);
        }
        if let Some(release) = crate::release::installed(location) {
            info.kernelsu = release.kernelsu;
        }
    }
    info
}

const PE_MACHINE_AMD64: u16 = 0x8664;
const PE_MACHINE_ARM64: u16 = 0xAA64;
/// WSAPatch for WSA 2407.40000.4.0, x64: jne -> jmp at 0xC943, js -> nop nop at 0x81EE7.
const PATCH_X64: [(u64, u8); 3] = [(0xC943, 0xEB), (0x81EE7, 0x90), (0x81EE8, 0x90)];
/// ARM64: b.ne +0x1c -> b +0x1c at 0x5614, tbnz w0,#31 -> nop at 0x8B1D4.
const PATCH_ARM64: [(u64, u8); 8] = [
    (0x5614, 0x07),
    (0x5615, 0x00),
    (0x5616, 0x00),
    (0x5617, 0x14),
    (0x8B1D4, 0x1F),
    (0x8B1D5, 0x20),
    (0x8B1D6, 0x03),
    (0x8B1D7, 0xD5),
];

/// Whether a WsaClient.exe (read through `read_at(offset, buffer)`, true when the buffer was
/// filled) is a PE for x64 or ARM64 carrying the 26H1 WSAPatch bytes. Any other client counts as
/// not patched.
pub fn client_patched(mut read_at: impl FnMut(u64, &mut [u8]) -> bool) -> bool {
    let mut dos = [0u8; 64];
    if !read_at(0, &mut dos) || &dos[..2] != b"MZ" {
        return false;
    }
    let lfanew = i32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]);
    let Ok(lfanew) = u64::try_from(lfanew) else {
        return false;
    };
    let mut signature = [0u8; 4];
    if !read_at(lfanew, &mut signature) || signature != *b"PE\0\0" {
        return false;
    }
    let mut machine = [0u8; 2];
    if !read_at(lfanew + 4, &mut machine) {
        return false;
    }
    let patch: &[(u64, u8)] = match u16::from_le_bytes(machine) {
        PE_MACHINE_AMD64 => &PATCH_X64,
        PE_MACHINE_ARM64 => &PATCH_ARM64,
        _ => return false,
    };
    patch.iter().all(|&(offset, value)| {
        let mut byte = [0u8; 1];
        read_at(offset, &mut byte) && byte[0] == value
    })
}

/// Whether `<folder>\WsaClient\WsaClient.exe` carries WSAPatch (`WsaClientPatched`).
#[must_use]
pub fn wsa_client_patched(folder: &Path) -> bool {
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(7)
        .open(folder.join("WsaClient").join("WsaClient.exe"))
    else {
        return false;
    };
    client_patched(|offset, buffer| read_exact_at(&mut file, offset, buffer))
}

fn read_exact_at(file: &mut File, offset: u64, buffer: &mut [u8]) -> bool {
    // SetFilePointer took a LONG: offsets past 2 GiB fail.
    offset <= i32::MAX as u64 && file.seek(SeekFrom::Start(offset)).is_ok() && file.read_exact(buffer).is_ok()
}

fn set_developer_mode(on: bool) -> Result<()> {
    Store::new(RegRoot::LocalMachine, APP_MODEL_UNLOCK)
        .write_dword(DEV_LICENSE_VALUE, u32::from(on))
        .map_err(|e| Message::error(Message::Id(IDS_CTX_DEVMODE), e.code()))
}

/// Turns developer mode on (HKLM AppModelUnlock, administrator).
pub fn enable_developer_mode() -> Result<()> {
    set_developer_mode(true)
}

/// Turns developer mode off.
pub fn disable_developer_mode() -> Result<()> {
    set_developer_mode(false)
}

/// The DISM arguments for Virtual Machine Platform.
#[must_use]
pub fn dism_arguments(enable: bool) -> String {
    format!(
        "/online /{}-feature /featurename:VirtualMachinePlatform{} /norestart /quiet",
        if enable { "enable" } else { "disable" },
        if enable { " /all" } else { "" }
    )
}

/// DISM's exit code: Ok(true) when Windows must restart (3010), Ok(false) on success.
pub fn dism_outcome(code: u32) -> Result<bool> {
    match code {
        ERROR_SUCCESS_REBOOT_REQUIRED => Ok(true),
        0 => Ok(false),
        code => Err(Message::error(Message::Id(IDS_CTX_VMP), code)),
    }
}

fn virtual_machine_platform(enable: bool, log: &mut dyn FnMut(Message)) -> Result<bool> {
    let dism = crate::sys::system_directory().join("dism.exe");
    log(Message::Id(if enable {
        IDS_LOG_ENABLE_VMP
    } else {
        IDS_LOG_DISABLE_VMP
    }));
    let status = std::process::Command::new(&dism)
        .raw_arg(dism_arguments(enable))
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| Message::error(Message::Id(IDS_CTX_VMP), e.raw_os_error().unwrap_or(0) as u32))?;
    dism_outcome(status.code().map_or(0, |c| c as u32))
}

/// Enables Virtual Machine Platform with DISM; true = Windows must restart.
pub fn enable_virtual_machine_platform(log: &mut dyn FnMut(Message)) -> Result<bool> {
    virtual_machine_platform(true, log)
}

/// Disables it (a total removal of what WSA-Rust turned on).
pub fn disable_virtual_machine_platform(log: &mut dyn FnMut(Message)) -> Result<bool> {
    virtual_machine_platform(false, log)
}

/// Bit 0x8 of a WSL distribution's "Flags": it runs in a VM (WSL 2). Without "Flags": WSL 2.
#[must_use]
pub fn wsl2_flags(flags: Option<u32>) -> bool {
    flags.unwrap_or(0x8) & 0x8 != 0
}

/// WSL 2 distributions registered for the current user: they need Virtual Machine Platform
/// (`Wsl2Distributions`).
#[must_use]
pub fn wsl2_distributions() -> u32 {
    const LXSS: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    crate::reg::sub_keys(RegRoot::CurrentUser, LXSS)
        .iter()
        .filter(|name| {
            wsl2_flags(crate::reg::dword_value(
                RegRoot::CurrentUser,
                &format!(r"{LXSS}\{name}"),
                "Flags",
            ))
        })
        .count() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pe(machine: u16, patch: &[(u64, u8)]) -> Vec<u8> {
        let mut image = vec![0u8; 0x8B200];
        image[..2].copy_from_slice(b"MZ");
        image[60..64].copy_from_slice(&0x80i32.to_le_bytes());
        image[0x80..0x84].copy_from_slice(b"PE\0\0");
        image[0x84..0x86].copy_from_slice(&machine.to_le_bytes());
        for &(offset, value) in patch {
            image[offset as usize] = value;
        }
        image
    }

    fn check(image: &[u8]) -> bool {
        client_patched(|offset, buffer| {
            let start = offset as usize;
            match image.get(start..start + buffer.len()) {
                Some(bytes) => {
                    buffer.copy_from_slice(bytes);
                    true
                }
                None => false,
            }
        })
    }

    #[test]
    fn wsapatch_bytes() {
        assert!(check(&pe(PE_MACHINE_AMD64, &PATCH_X64)));
        assert!(check(&pe(PE_MACHINE_ARM64, &PATCH_ARM64)));
        assert!(!check(&pe(PE_MACHINE_AMD64, &PATCH_X64[..2])));
        assert!(!check(&pe(PE_MACHINE_ARM64, &PATCH_X64)));
        assert!(!check(&pe(0x14C, &PATCH_X64)));
        let mut bad = pe(PE_MACHINE_AMD64, &PATCH_X64);
        bad[0] = b'X';
        assert!(!check(&bad));
        assert!(!check(&[]));
        assert!(!wsa_client_patched(Path::new(r"C:\no\such\folder")));
    }

    #[test]
    fn version_text() {
        let mut info = SystemInfo {
            build: 26100,
            revision: 4061,
            edition: "Windows 10 Pro".into(),
            display_version: "24H2".into(),
            ..SystemInfo::default()
        };
        assert_eq!(info.version(), "Windows 11 Pro 24H2 (26100.4061)");
        info.build = 19045;
        assert_eq!(info.version(), "Windows 10 Pro 24H2 (19045.4061)");
        info.edition.clear();
        info.display_version.clear();
        assert_eq!(info.version(), "Windows (19045.4061)");
        assert!(!info.supported());
        info.build = 28000;
        assert!(info.needs_patch());
        info.client_patched = true;
        assert!(!info.needs_patch());
    }

    #[test]
    fn dism_and_wsl() {
        assert_eq!(
            dism_arguments(true),
            "/online /enable-feature /featurename:VirtualMachinePlatform /all /norestart /quiet"
        );
        assert_eq!(
            dism_arguments(false),
            "/online /disable-feature /featurename:VirtualMachinePlatform /norestart /quiet"
        );
        assert_eq!(dism_outcome(3010), Ok(true));
        assert_eq!(dism_outcome(0), Ok(false));
        assert!(dism_outcome(5).is_err());
        assert!(wsl2_flags(None) && wsl2_flags(Some(15)) && !wsl2_flags(Some(7)));
    }

    #[test]
    fn inspect_reads_this_windows() {
        let info = inspect();
        assert!(info.build >= 10240, "{info:?}");
        let _ = wsl2_distributions();
    }
}
