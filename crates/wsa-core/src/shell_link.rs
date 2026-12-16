// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Shell links (.lnk) through `IShellLinkW`: the reads of `StartsWsa`, `SystemAppShortcuts` and
//! `SendToShortcuts` (`legacy/src/install/Traces.cpp`), `CollectLauncherApps`
//! (`legacy/src/apk/Transfer.cpp`), and the writes of `CreateSystemAppShortcut` and
//! `CreateSendToShortcut`. Each call enters the multithreaded apartment for its duration unless the
//! thread already runs COM (`wsa_win::com::ComApartment`).
#![allow(unsafe_code)]

use std::path::Path;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, SHStrDupW, SLGP_RAWPATH, ShellLink};
use windows_core::{GUID, HSTRING, Interface, PCWSTR};
use wsa_win::com::ComApartment;
use wsa_win::wide::from_wide_z;

/// What a link holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkInfo {
    /// The target as stored (`SLGP_RAWPATH`: an alias that is gone still reads); empty when the
    /// link has no path.
    pub target: String,
    pub arguments: String,
    pub icon: String,
    pub icon_index: i32,
}

/// Reads `lnk`; `None` when it is no readable shell link. Buffers as in the C++: the target
/// `MAX_PATH * 2` characters, the arguments 1024, the icon `MAX_PATH`.
pub fn read(lnk: &Path) -> Option<LinkInfo> {
    let _com = ComApartment::mta();
    // SAFETY: COM is usable on this thread (entered above or already there); ShellLink is an
    // in-process server implementing IShellLinkW.
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let file: IPersistFile = link.cast().ok()?;
    let name = HSTRING::from(lnk.as_os_str());
    // SAFETY: a NUL-terminated path that outlives the call.
    unsafe { file.Load(PCWSTR(name.as_ptr()), STGM_READ) }.ok()?;
    let mut target = [0u16; 520];
    // SAFETY: the buffer's length is passed by the slice; no find data is asked for.
    if unsafe { link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32) }.is_err() {
        target[0] = 0;
    }
    let mut arguments = [0u16; 1024];
    // SAFETY: as above.
    if unsafe { link.GetArguments(&mut arguments) }.is_err() {
        arguments[0] = 0;
    }
    let mut icon = [0u16; 260];
    let mut icon_index = 0i32;
    // SAFETY: as above, and one out-parameter.
    if unsafe { link.GetIconLocation(&mut icon, &raw mut icon_index) }.is_err() {
        icon[0] = 0;
    }
    Some(LinkInfo {
        target: from_wide_z(&target),
        arguments: from_wide_z(&arguments),
        icon: from_wide_z(&icon),
        icon_index,
    })
}

/// A link to write.
#[derive(Debug, Clone)]
pub struct NewLink<'a> {
    pub target: &'a Path,
    pub arguments: &'a str,
    pub icon: &'a Path,
    pub icon_index: i32,
    pub description: &'a str,
    /// `PKEY_AppUserModel_ID`, so that the app's window groups with its entry on the taskbar.
    pub app_user_model_id: Option<&'a str>,
}

/// `PKEY_AppUserModel_ID` ({9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, 5), as the C++ defined it.
const APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

/// Writes `link` to `lnk` (replacing a file there). The failing HRESULT on error.
pub fn create(link: &NewLink<'_>, lnk: &Path) -> Result<(), i32> {
    let _com = ComApartment::mta();
    let hr = |e: windows_core::Error| e.code().0;
    // SAFETY: as in `read`.
    let shell: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.map_err(hr)?;
    let target = HSTRING::from(link.target.as_os_str());
    let arguments = HSTRING::from(link.arguments);
    let icon = HSTRING::from(link.icon.as_os_str());
    let description = HSTRING::from(link.description);
    // SAFETY: NUL-terminated strings that outlive the calls.
    unsafe {
        shell.SetPath(PCWSTR(target.as_ptr())).map_err(hr)?;
        shell.SetArguments(PCWSTR(arguments.as_ptr())).map_err(hr)?;
        shell
            .SetIconLocation(PCWSTR(icon.as_ptr()), link.icon_index)
            .map_err(hr)?;
        shell.SetDescription(PCWSTR(description.as_ptr())).map_err(hr)?;
    }
    if let Some(id) = link.app_user_model_id {
        let store: IPropertyStore = shell.cast().map_err(hr)?;
        let text = HSTRING::from(id);
        // InitPropVariantFromString: a COM copy of the string as VT_LPWSTR, cleared afterwards.
        // SAFETY: a NUL-terminated string; SHStrDupW returns a CoTaskMemAlloc'ed copy.
        let copy = unsafe { SHStrDupW(PCWSTR(text.as_ptr())) }.map_err(hr)?;
        let mut value = PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_LPWSTR,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 { pwszVal: copy },
                }),
            },
        };
        // SAFETY: a valid key and an initialized PROPVARIANT that owns its COM string.
        let set = unsafe {
            store
                .SetValue(&APP_USER_MODEL_ID, &raw const value)
                .and_then(|()| store.Commit())
        };
        // SAFETY: frees the string copied above (PropVariantClear of a VT_LPWSTR).
        let _ = unsafe { PropVariantClear(&raw mut value) };
        set.map_err(hr)?;
    }
    let file: IPersistFile = shell.cast().map_err(hr)?;
    let name = HSTRING::from(lnk.as_os_str());
    // SAFETY: a NUL-terminated path that outlives the call.
    unsafe { file.Save(PCWSTR(name.as_ptr()), true) }.map_err(hr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_reads_a_link_in_a_temporary_folder() {
        let dir = std::env::temp_dir().join(format!("wsa-core-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let lnk = dir.join("Test.lnk");
        let target = dir.join("WsaClient.exe");
        create(
            &NewLink {
                target: &target,
                arguments: "/launch wsa://com.example.app",
                icon: &target,
                icon_index: 2,
                description: "Test",
                app_user_model_id: Some("com.example.app"),
            },
            &lnk,
        )
        .unwrap();
        let info = read(&lnk).unwrap();
        assert_eq!(info.arguments, "/launch wsa://com.example.app");
        assert!(
            info.target.eq_ignore_ascii_case(&target.to_string_lossy()),
            "{}",
            info.target
        );
        assert_eq!(info.icon_index, 2);
        assert!(read(&dir.join("missing.lnk")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
