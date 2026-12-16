// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the settings share now (`WindowsShares`, `WindowsDrivesEnabled` and `WindowsFolders` of
//! `legacy/src/host/{Folders,Host}.cpp`), from the app's settings (`HKCU\Software\KVC\WSA`).
#![allow(unsafe_code)]

use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
use wsa_9p::control::WindowsShare;
use wsa_win::settings::Store;
use wsa_win::wide::to_wide_z;

use super::{WINDOWS_DRIVES_SETTING, WINDOWS_FOLDERS_SETTING};

/// `DRIVE_FIXED` of `GetDriveTypeW`.
const DRIVE_FIXED: u32 = 3;

/// The fixed drives of this PC, by letter.
fn fixed_drives() -> Vec<char> {
    // SAFETY: no arguments.
    let drives = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| drives & (1 << i) != 0)
        .map(|i| char::from(b'A' + i))
        .filter(|&d| {
            let root = to_wide_z(&format!("{d}:\\"));
            // SAFETY: a NUL-terminated root path.
            unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED }
        })
        .collect()
}

/// What the settings in `store` share now: the fixed drives (with "WindowsDrives"), then the
/// folders added, each with a name of its own.
#[must_use]
pub fn windows_shares_in(store: &Store) -> Vec<WindowsShare> {
    let drives = if store.read_dword(WINDOWS_DRIVES_SETTING, 0) != 0 {
        fixed_drives()
    } else {
        Vec::new()
    };
    wsa_9p::control::windows_shares(&drives, &store.read_list(WINDOWS_FOLDERS_SETTING))
}

/// [`windows_shares_in`] the app's settings (`WindowsShares`). Any process.
#[must_use]
pub fn windows_shares() -> Vec<WindowsShare> {
    windows_shares_in(&Store::user())
}
