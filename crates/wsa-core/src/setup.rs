// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WSA-Rust Setup (the MSI) as the app finds it (port of `legacy/src/install/Setup.{h,cpp}`):
//! when Setup is installed, Windows Installer owns the program in the host folder and removing the
//! app is handed to it.
#![allow(unsafe_code)]

use crate::config::SETUP_UPGRADE_CODE;
use crate::text::{Message, Result};
use std::process::Command;
use windows_sys::Win32::System::ApplicationInstallationAndServicing::{
    INSTALLSTATE_DEFAULT, INSTALLSTATE_LOCAL, MsiEnumRelatedProductsW, MsiQueryProductStateW,
};
use wsa_lang::ids::IDS_CTX_SETUP;
use wsa_win::wide::{from_wide_z, to_wide_z};

const ERROR_SUCCESS_REBOOT_REQUIRED: u32 = 3010;

/// The product code of the installed Setup, if any (`SetupProduct`).
#[must_use]
pub fn setup_product() -> Option<String> {
    let code = to_wide_z(SETUP_UPGRADE_CODE);
    let mut product = [0u16; 39]; // a GUID in braces
    for i in 0.. {
        // SAFETY: a NUL-terminated upgrade code and a 39-unit buffer, as the API requires.
        if unsafe { MsiEnumRelatedProductsW(code.as_ptr(), 0, i, product.as_mut_ptr()) } != 0 {
            break;
        }
        // SAFETY: `product` holds the NUL-terminated product code just enumerated.
        let state = unsafe { MsiQueryProductStateW(product.as_ptr()) };
        if state == INSTALLSTATE_DEFAULT || state == INSTALLSTATE_LOCAL {
            return Some(from_wide_z(&product));
        }
    }
    None
}

/// The arguments of `msiexec /x` (without the program).
#[must_use]
pub fn removal_arguments(product: &str, everything: bool) -> String {
    format!("/x {product} /passive{}", if everything { " REMOVEDATA=1" } else { "" })
}

/// An exit code of Windows Installer that counts as removed (3010: Virtual Machine Platform ends
/// with the next restart).
#[must_use]
pub fn removal_succeeded(code: u32) -> bool {
    code == 0 || code == ERROR_SUCCESS_REBOOT_REQUIRED
}

/// Removal through Windows Installer (`RemoveThroughSetup`): `wait` false returns at once (the
/// caller ends so that its executable is not in use); `everything` also removes the Android data.
pub fn remove_through_setup(product: &str, everything: bool, wait: bool) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let system = crate::sys::system_directory();
    let mut child = Command::new(system.join("msiexec.exe"))
        .raw_arg(removal_arguments(product, everything))
        .current_dir(&system)
        .spawn()
        .map_err(|e| Message::error(Message::Id(IDS_CTX_SETUP), e.raw_os_error().unwrap_or(0) as u32))?;
    let code = if wait {
        child.wait().ok().and_then(|s| s.code()).map_or(0, |c| c as u32)
    } else {
        0
    };
    if !removal_succeeded(code) {
        return Err(Message::error(Message::Id(IDS_CTX_SETUP), code));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_command() {
        assert_eq!(removal_arguments("{A}", false), "/x {A} /passive");
        assert_eq!(removal_arguments("{A}", true), "/x {A} /passive REMOVEDATA=1");
        assert!(removal_succeeded(0) && removal_succeeded(3010) && !removal_succeeded(1603));
    }

    #[test]
    fn finding_setup_reads_only() {
        if let Some(product) = setup_product() {
            assert!(product.starts_with('{') && product.ends_with('}'));
        }
    }
}
