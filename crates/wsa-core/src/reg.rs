// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Registry operations beyond `wsa_win::settings::Store`: enumerating subkeys and values, strings
//! read without expansion, deleting trees and values with their status, change notifications and
//! raw REG_MULTI_SZ access (the helpers of `legacy/src/install/Traces.cpp`, `Package.cpp`,
//! `Privacy.cpp`, `System.cpp` and `Uninstall.cpp`).
#![allow(unsafe_code)]

use windows_sys::Win32::Foundation::{ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::System::Registry::{
    KEY_ENUMERATE_SUB_KEYS, KEY_NOTIFY, KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE, REG_MULTI_SZ,
    REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, REG_NOTIFY_THREAD_AGNOSTIC, REG_SAM_FLAGS, REG_VALUE_TYPE,
    RRF_NOEXPAND, RRF_RT_REG_DWORD, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteKeyW,
    RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegNotifyChangeKeyValue,
    RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};
use wsa_win::handle::{RegKey, RegRoot};
use wsa_win::wide::{from_wide, from_wide_z, to_wide_z};

/// Opens `root\path` (None when it cannot be opened).
pub(crate) fn open(root: RegRoot, path: &str, access: REG_SAM_FLAGS) -> Option<RegKey> {
    RegKey::open(root, path, access).ok()
}

/// The names of the subkeys of `root\path`.
pub(crate) fn sub_keys(root: RegRoot, path: &str) -> Vec<String> {
    let mut names = Vec::new();
    let Some(key) = open(root, path, KEY_ENUMERATE_SUB_KEYS) else {
        return names;
    };
    let mut name = [0u16; 256]; // registry key names have at most 255 characters
    for i in 0.. {
        let mut length = name.len() as u32;
        // SAFETY: an open key; `name` holds `length` units; the optional out-parameters are null.
        let status = unsafe {
            RegEnumKeyExW(
                key.get(),
                i,
                name.as_mut_ptr(),
                &raw mut length,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_SUCCESS {
            names.push(from_wide(&name[..length as usize]));
        }
        if status != ERROR_SUCCESS && i > 1_000_000 {
            break;
        }
    }
    names
}

/// The value names of `root\path`, collected before anything is deleted (deleting a value shifts
/// the enumeration indexes).
pub(crate) fn value_names(root: RegRoot, path: &str) -> Vec<String> {
    let mut names = Vec::new();
    let Some(key) = open(root, path, KEY_QUERY_VALUE) else {
        return names;
    };
    let mut longest = 0u32;
    // SAFETY: an open key; only the longest value name length is asked for.
    let status = unsafe {
        RegQueryInfoKeyW(
            key.get(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut longest,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        return names;
    }
    let mut name = vec![0u16; longest as usize + 1];
    for i in 0.. {
        let mut length = name.len() as u32;
        // SAFETY: an open key; `name` holds `length` units; type and data are not asked for.
        let status = unsafe {
            RegEnumValueW(
                key.get(),
                i,
                name.as_mut_ptr(),
                &raw mut length,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_SUCCESS {
            names.push(from_wide(&name[..length as usize]));
        }
        if status != ERROR_SUCCESS && i > 1_000_000 {
            break;
        }
    }
    names
}

/// `RegGetValueW` into a byte buffer; `None` on any failure.
fn get_value(root: RegRoot, path: &str, name: Option<&str>, flags: u32) -> Option<Vec<u8>> {
    let path = to_wide_z(path);
    let name = name.map(to_wide_z);
    let name_ptr = name.as_ref().map_or(std::ptr::null(), |n| n.as_ptr());
    let mut bytes = 0u32;
    // SAFETY: NUL-terminated path and name (or null for the default value); a size query.
    let status = unsafe {
        RegGetValueW(
            root.hkey(),
            path.as_ptr(),
            name_ptr,
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let mut data = vec![0u8; bytes as usize];
    // SAFETY: as above, with a buffer of `bytes` bytes.
    let status = unsafe {
        RegGetValueW(
            root.hkey(),
            path.as_ptr(),
            name_ptr,
            flags,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &raw mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    data.truncate(bytes as usize);
    Some(data)
}

fn utf16_of(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect()
}

/// A REG_SZ or REG_EXPAND_SZ (not expanded), up to its first NUL; empty when missing. `name` None:
/// the key's default value (Traces.cpp `StringValue`).
pub(crate) fn string_value(root: RegRoot, path: &str, name: Option<&str>) -> String {
    match get_value(root, path, name, RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND) {
        Some(data) if data.len() >= 2 => from_wide_z(&utf16_of(&data)),
        _ => String::new(),
    }
}

/// A REG_SZ (System.cpp `RegString`, Privacy.cpp `Consent`), up to its first NUL; empty when missing.
pub(crate) fn sz_value(root: RegRoot, path: &str, name: &str) -> String {
    match get_value(root, path, Some(name), RRF_RT_REG_SZ) {
        Some(data) if data.len() >= 2 => from_wide_z(&utf16_of(&data)),
        _ => String::new(),
    }
}

/// A REG_DWORD; `None` when missing or of another type.
pub(crate) fn dword_value(root: RegRoot, path: &str, name: &str) -> Option<u32> {
    let data = get_value(root, path, Some(name), RRF_RT_REG_DWORD)?;
    Some(u32::from_ne_bytes(data.get(..4)?.try_into().ok()?))
}

/// `RegDeleteTreeW` then `RegDeleteKeyW` on `root\path`: the status of the tree deletion.
pub(crate) fn delete_tree(root: RegRoot, path: &str) -> u32 {
    let wide = to_wide_z(path);
    // SAFETY: a NUL-terminated path.
    let status = unsafe { RegDeleteTreeW(root.hkey(), wide.as_ptr()) };
    if status == ERROR_SUCCESS {
        // SAFETY: as above (RegDeleteTree normally takes the key itself too).
        unsafe { RegDeleteKeyW(root.hkey(), wide.as_ptr()) };
    }
    status
}

/// `RegDeleteKeyW` (only a key without subkeys).
pub(crate) fn delete_key(root: RegRoot, path: &str) -> u32 {
    let wide = to_wide_z(path);
    // SAFETY: a NUL-terminated path.
    unsafe { RegDeleteKeyW(root.hkey(), wide.as_ptr()) }
}

/// Deletes the value `name` of `root\path`, opening the key for `KEY_SET_VALUE` first; `None`
/// when the key cannot be opened, else the status of the deletion.
pub(crate) fn delete_value(root: RegRoot, path: &str, name: &str) -> Option<u32> {
    let key = open(root, path, KEY_SET_VALUE)?;
    let wide = to_wide_z(name);
    // SAFETY: an open key and a NUL-terminated name.
    Some(unsafe { RegDeleteValueW(key.get(), wide.as_ptr()) })
}

/// `RegDeleteKeyValueW`.
pub(crate) fn delete_key_value(root: RegRoot, path: &str, name: &str) -> u32 {
    let (path, name) = (to_wide_z(path), to_wide_z(name));
    // SAFETY: NUL-terminated path and name.
    unsafe { RegDeleteKeyValueW(root.hkey(), path.as_ptr(), name.as_ptr()) }
}

/// Subkeys and values of `root\path` (`RegQueryInfoKeyW`); `None` when it cannot be opened.
pub(crate) fn counts(root: RegRoot, path: &str) -> Option<(u32, u32)> {
    let key = open(root, path, KEY_READ)?;
    let (mut keys, mut values) = (1u32, 1u32);
    // SAFETY: an open key; only the counts are asked for.
    unsafe {
        RegQueryInfoKeyW(
            key.get(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            &raw mut keys,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut values,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    Some((keys, values))
}

/// Sets a DWORD in an open key (`RegSetValueExW`); true on success.
pub(crate) fn set_dword_in(key: &RegKey, name: &str, value: u32) -> bool {
    let wide = to_wide_z(name);
    let bytes = value.to_ne_bytes();
    // SAFETY: an open key, a NUL-terminated name and 4 bytes of data.
    unsafe {
        RegSetValueExW(
            key.get(),
            wide.as_ptr(),
            0,
            windows_sys::Win32::System::Registry::REG_DWORD,
            bytes.as_ptr(),
            4,
        ) == ERROR_SUCCESS
    }
}

/// Deletes a value of an open key; the status.
pub(crate) fn delete_value_in(key: &RegKey, name: &str) -> u32 {
    let wide = to_wide_z(name);
    // SAFETY: an open key and a NUL-terminated name.
    unsafe { RegDeleteValueW(key.get(), wide.as_ptr()) }
}

/// The raw UTF-16 data of a REG_MULTI_SZ value of an open key (`RegQueryValueExW`), as stored.
pub(crate) fn multi_sz_raw(key: &RegKey, name: &str) -> Option<Vec<u16>> {
    let wide = to_wide_z(name);
    let mut kind: REG_VALUE_TYPE = 0;
    let mut size = 0u32;
    // SAFETY: an open key, a NUL-terminated name, a size query.
    let status = unsafe {
        RegQueryValueExW(
            key.get(),
            wide.as_ptr(),
            std::ptr::null(),
            &raw mut kind,
            std::ptr::null_mut(),
            &raw mut size,
        )
    };
    if status != ERROR_SUCCESS || kind != REG_MULTI_SZ || size < 2 {
        return None;
    }
    let mut data = vec![0u8; size as usize];
    // SAFETY: as above with a buffer of `size` bytes.
    let status = unsafe {
        RegQueryValueExW(
            key.get(),
            wide.as_ptr(),
            std::ptr::null(),
            &raw mut kind,
            data.as_mut_ptr(),
            &raw mut size,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    data.truncate(size as usize);
    Some(utf16_of(&data))
}

/// Writes raw UTF-16 data as a REG_MULTI_SZ value of an open key.
pub(crate) fn set_multi_sz_raw(key: &RegKey, name: &str, data: &[u16]) -> bool {
    let wide = to_wide_z(name);
    let bytes: Vec<u8> = data.iter().flat_map(|u| u.to_le_bytes()).collect();
    let Ok(size) = u32::try_from(bytes.len()) else {
        return false;
    };
    // SAFETY: an open key, a NUL-terminated name and `size` bytes.
    unsafe { RegSetValueExW(key.get(), wide.as_ptr(), 0, REG_MULTI_SZ, bytes.as_ptr(), size) == ERROR_SUCCESS }
}

/// Arms a change notification of an open key (opened with `KEY_NOTIFY`): `event` is signaled at
/// the next change of names or values (`subtree`: below it too). True when armed.
pub(crate) fn notify_change(key: &RegKey, event: HANDLE, subtree: bool, names: bool) -> bool {
    let mut filter = REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_THREAD_AGNOSTIC;
    if names {
        filter |= REG_NOTIFY_CHANGE_NAME;
    }
    // SAFETY: an open key and an event handle owned by the caller, asynchronous.
    unsafe { RegNotifyChangeKeyValue(key.get(), i32::from(subtree), filter, event, 1) == ERROR_SUCCESS }
}

/// Access rights for [`open`] used by the callers.
pub(crate) const NOTIFY: REG_SAM_FLAGS = KEY_NOTIFY;
pub(crate) const SET_VALUE: REG_SAM_FLAGS = KEY_SET_VALUE;
pub(crate) const QUERY_VALUE: REG_SAM_FLAGS = KEY_QUERY_VALUE;
pub(crate) const QUERY_SET: REG_SAM_FLAGS = KEY_QUERY_VALUE | KEY_SET_VALUE;

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_win::settings::Store;

    fn scratch() -> String {
        format!(r"Software\KVC\WSA-Core-Test-{}-{}", std::process::id(), line!())
    }

    #[test]
    fn enumerates_and_deletes_in_a_throwaway_key() {
        let base = scratch();
        let store = Store::new(RegRoot::CurrentUser, &base);
        store.write("alpha", "one").unwrap();
        store.write_dword("beta", 7).unwrap();
        Store::new(RegRoot::CurrentUser, &format!(r"{base}\Sub"))
            .write("x", "y")
            .unwrap();
        let mut names = value_names(RegRoot::CurrentUser, &base);
        names.sort();
        assert_eq!(names, ["alpha", "beta"]);
        assert_eq!(sub_keys(RegRoot::CurrentUser, &base), ["Sub"]);
        assert_eq!(string_value(RegRoot::CurrentUser, &base, Some("alpha")), "one");
        assert_eq!(dword_value(RegRoot::CurrentUser, &base, "beta"), Some(7));
        assert_eq!(counts(RegRoot::CurrentUser, &base), Some((1, 2)));
        assert_eq!(delete_value(RegRoot::CurrentUser, &base, "alpha"), Some(ERROR_SUCCESS));
        assert_eq!(delete_tree(RegRoot::CurrentUser, &base), ERROR_SUCCESS);
        assert!(open(RegRoot::CurrentUser, &base, KEY_READ).is_none());
    }
}
