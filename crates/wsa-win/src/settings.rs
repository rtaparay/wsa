// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Per-user settings in `HKCU\Software\KVC\WSA`, shared by the GUI and the command line
//! (`legacy/src/support/Settings.{h,cpp}`).
//!
//! The free functions use the real key, as the C++ `WN::Settings::*` did. A [`Store`] names any
//! key (tests use a throwaway one). Reads are `RegGetValueW` with the same type restrictions and
//! fallbacks as the C++; writes are `RegSetKeyValueW`, which creates the key when missing. The C++
//! ignored write failures; here they are returned, and a caller that does not care drops them.
#![allow(unsafe_code)]

use crate::error::{Error, Result};
use crate::handle::RegRoot;
use crate::wide::{from_wide_z, to_wide_z};
use windows_sys::Win32::System::Registry::{
    REG_BINARY, REG_DWORD, REG_MULTI_SZ, REG_ROUTINE_FLAGS, REG_SZ, REG_VALUE_TYPE, RRF_RT_ANY, RRF_RT_REG_BINARY,
    RRF_RT_REG_DWORD, RRF_RT_REG_MULTI_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegDeleteKeyW, RegDeleteTreeW,
    RegGetValueW, RegSetKeyValueW,
};

/// `Config::kRegKey`: WSA-Rust's key under HKCU (and HKLM for machine-wide state).
/// The app's own key (2026-12-13: `Software\KVC\WSA`, not the C++ `Software\KVC\WSA-Next`, so the
/// Rust app and the official WSA-Next keep separate settings).
pub const REG_KEY: &str = r"Software\KVC\WSA";
/// `Config::kRegParent`: shared with other KVC tools.
pub const REG_PARENT: &str = r"Software\KVC";

/// A settings key: a root and a path under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    root: RegRoot,
    path: String,
    wide: Vec<u16>,
}

impl Store {
    /// The app's settings: `HKCU\Software\KVC\WSA`.
    #[must_use]
    pub fn user() -> Self {
        Self::new(RegRoot::CurrentUser, REG_KEY)
    }

    /// Any key (tests use a throwaway `HKCU\Software\KVC\WSA-Test-<pid>`).
    #[must_use]
    pub fn new(root: RegRoot, path: &str) -> Self {
        Self {
            root,
            path: path.to_owned(),
            wide: to_wide_z(path),
        }
    }

    /// The root.
    #[must_use]
    pub fn root(&self) -> RegRoot {
        self.root
    }

    /// The path under the root.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// `RegGetValueW` of this key: the value's size in bytes (`data` None) or its data.
    fn get(&self, name: &str, flags: REG_ROUTINE_FLAGS, data: Option<&mut [u8]>) -> std::result::Result<u32, u32> {
        let name = to_wide_z(name);
        let (pointer, mut bytes) = match data {
            Some(buffer) => (
                buffer.as_mut_ptr().cast(),
                u32::try_from(buffer.len()).unwrap_or(u32::MAX),
            ),
            None => (std::ptr::null_mut(), 0),
        };
        let mut kind: REG_VALUE_TYPE = 0;
        // SAFETY: path and name are NUL-terminated; `pointer` is null (size query) or a buffer of
        // `bytes` bytes; `kind` and `bytes` are valid out-parameters.
        let status = unsafe {
            RegGetValueW(
                self.root.hkey(),
                self.wide.as_ptr(),
                name.as_ptr(),
                flags,
                &raw mut kind,
                pointer,
                &raw mut bytes,
            )
        };
        if status == 0 { Ok(bytes) } else { Err(status) }
    }

    /// `RegGetValueW` into a UTF-16 buffer: (status, units the value needs/has).
    fn get_wide(&self, name: &str, flags: REG_ROUTINE_FLAGS, extra: usize) -> Option<Vec<u16>> {
        let bytes = self.get(name, flags, None).ok()?;
        if (bytes as usize) < size_of::<u16>() {
            return None;
        }
        let mut buffer = vec![0u16; bytes as usize / size_of::<u16>() + extra];
        // SAFETY: a u16 buffer viewed as bytes (u8 has no alignment or validity requirements).
        let raw = unsafe { std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), buffer.len() * 2) };
        self.get(name, flags, Some(raw)).ok()?;
        Some(buffer)
    }

    /// `RegSetKeyValueW` of this key (creates the key when missing).
    fn set(&self, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<()> {
        let wide_name = to_wide_z(name);
        let size = u32::try_from(data.len()).map_err(|_| Error::new(self.context(name), 87))?;
        // SAFETY: path and name are NUL-terminated; `data` is `size` readable bytes.
        let status = unsafe {
            RegSetKeyValueW(
                self.root.hkey(),
                self.wide.as_ptr(),
                wide_name.as_ptr(),
                kind,
                data.as_ptr().cast(),
                size,
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(Error::new(self.context(name), status))
        }
    }

    fn context(&self, name: &str) -> String {
        format!("{}\\{}\\{name}", self.root.name(), self.path)
    }

    /// A string (REG_SZ; RegGetValueW also hands a REG_EXPAND_SZ over expanded), up to its first
    /// NUL; `fallback` when it is missing, of another type or has no character at all.
    #[must_use]
    pub fn read(&self, name: &str, fallback: &str) -> String {
        self.get_wide(name, RRF_RT_REG_SZ, 1)
            .map_or_else(|| fallback.to_owned(), |buffer| from_wide_z(&buffer))
    }

    /// Writes a REG_SZ.
    pub fn write(&self, name: &str, value: &str) -> Result<()> {
        self.set(name, REG_SZ, &wide_bytes(&to_wide_z(value)))
    }

    /// A REG_DWORD; `fallback` when missing or of another type.
    #[must_use]
    pub fn read_dword(&self, name: &str, fallback: u32) -> u32 {
        let mut value = [0u8; 4];
        match self.get(name, RRF_RT_REG_DWORD, Some(&mut value)) {
            Ok(_) => u32::from_ne_bytes(value),
            Err(_) => fallback,
        }
    }

    /// Writes a REG_DWORD.
    pub fn write_dword(&self, name: &str, value: u32) -> Result<()> {
        self.set(name, REG_DWORD, &value.to_ne_bytes())
    }

    /// A list (REG_MULTI_SZ): the items up to the first empty one; empty when missing.
    #[must_use]
    pub fn read_list(&self, name: &str) -> Vec<String> {
        let Some(buffer) = self.get_wide(name, RRF_RT_REG_MULTI_SZ, 2) else {
            return Vec::new();
        };
        buffer
            .split(|&c| c == 0)
            .take_while(|item| !item.is_empty())
            .map(String::from_utf16_lossy)
            .collect()
    }

    /// Writes a REG_MULTI_SZ of the non-empty items (an empty list is two NULs).
    pub fn write_list<S: AsRef<str>>(&self, name: &str, items: &[S]) -> Result<()> {
        self.set(name, REG_MULTI_SZ, &wide_bytes(&multi_sz(items)))
    }

    /// A REG_BINARY value; `None` when missing, of another type or empty.
    #[must_use]
    pub fn read_binary(&self, name: &str) -> Option<Vec<u8>> {
        let bytes = self.get(name, RRF_RT_REG_BINARY, None).ok()?;
        if bytes == 0 {
            return None;
        }
        let mut data = vec![0u8; bytes as usize];
        let got = self.get(name, RRF_RT_REG_BINARY, Some(&mut data)).ok()?;
        data.truncate(got as usize);
        Some(data)
    }

    /// Writes a REG_BINARY value.
    pub fn write_binary(&self, name: &str, data: &[u8]) -> Result<()> {
        self.set(name, REG_BINARY, data)
    }

    /// Whether the value exists, of any type.
    #[must_use]
    pub fn exists(&self, name: &str) -> bool {
        let name = to_wide_z(name);
        // SAFETY: path and name are NUL-terminated; no data, type or size is asked for.
        let status = unsafe {
            RegGetValueW(
                self.root.hkey(),
                self.wide.as_ptr(),
                name.as_ptr(),
                RRF_RT_ANY,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        status == 0
    }

    /// Deletes one value (`RegDeleteKeyValueW`).
    pub fn delete_value(&self, name: &str) -> Result<()> {
        let wide_name = to_wide_z(name);
        // SAFETY: path and name are NUL-terminated.
        let status = unsafe { RegDeleteKeyValueW(self.root.hkey(), self.wide.as_ptr(), wide_name.as_ptr()) };
        if status == 0 {
            Ok(())
        } else {
            Err(Error::new(self.context(name), status))
        }
    }

    /// Deletes the key with everything under it (`RegDeleteTreeW` then `RegDeleteKeyW`, as
    /// Uninstall.cpp does). True when the tree was deleted.
    pub fn remove_key(&self) -> bool {
        // SAFETY: the path is NUL-terminated.
        let removed = unsafe { RegDeleteTreeW(self.root.hkey(), self.wide.as_ptr()) } == 0;
        // SAFETY: as above.
        unsafe { RegDeleteKeyW(self.root.hkey(), self.wide.as_ptr()) };
        removed
    }
}

/// The REG_MULTI_SZ data of `items`: each non-empty item and a NUL, then a final NUL; an empty
/// list is two NULs (Settings.cpp `WriteList`).
#[must_use]
pub fn multi_sz<S: AsRef<str>>(items: &[S]) -> Vec<u16> {
    let mut value: Vec<u16> = Vec::new();
    for item in items.iter().map(AsRef::as_ref).filter(|item| !item.is_empty()) {
        value.extend(item.encode_utf16());
        value.push(0);
    }
    if value.is_empty() {
        value.push(0);
    }
    value.push(0);
    value
}

fn wide_bytes(text: &[u16]) -> Vec<u8> {
    text.iter().flat_map(|c| c.to_ne_bytes()).collect()
}

/// `Settings::Read` of the real key.
#[must_use]
pub fn read(name: &str, fallback: &str) -> String {
    Store::user().read(name, fallback)
}

/// `Settings::Write` of the real key.
pub fn write(name: &str, value: &str) -> Result<()> {
    Store::user().write(name, value)
}

/// `Settings::ReadDword` of the real key.
#[must_use]
pub fn read_dword(name: &str, fallback: u32) -> u32 {
    Store::user().read_dword(name, fallback)
}

/// `Settings::WriteDword` of the real key.
pub fn write_dword(name: &str, value: u32) -> Result<()> {
    Store::user().write_dword(name, value)
}

/// `Settings::ReadList` of the real key.
#[must_use]
pub fn read_list(name: &str) -> Vec<String> {
    Store::user().read_list(name)
}

/// `Settings::WriteList` of the real key.
pub fn write_list<S: AsRef<str>>(name: &str, items: &[S]) -> Result<()> {
    Store::user().write_list(name, items)
}

/// `Settings::Exists` of the real key.
#[must_use]
pub fn exists(name: &str) -> bool {
    Store::user().exists(name)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::handle::RegRoot;

    /// A throwaway key `HKCU\Software\KVC\WSA-Test-<pid>-<tag>`, deleted when dropped (also
    /// when the test panics). Never the real key.
    pub(crate) struct TestKey(pub(crate) Store);

    impl TestKey {
        pub(crate) fn new(tag: &str) -> Self {
            let path = format!(r"{REG_PARENT}\WSA-Test-{}-{tag}", std::process::id());
            assert_ne!(path, REG_KEY);
            assert!(
                !path.starts_with(&format!(r"{REG_KEY}\")),
                "a test key inside the real key"
            );
            let store = Store::new(RegRoot::CurrentUser, &path);
            store.remove_key();
            Self(store)
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            self.0.remove_key();
        }
    }

    #[test]
    fn strings_round_trip() {
        let key = TestKey::new("strings");
        let s = &key.0;
        assert_eq!(s.read("Missing", "fallback"), "fallback");
        assert!(!s.exists("Name"));
        s.write("Name", "Wesołowski ✓").unwrap();
        assert!(s.exists("Name"));
        assert_eq!(s.read("Name", "x"), "Wesołowski ✓");
        s.write("Empty", "").unwrap();
        assert_eq!(s.read("Empty", "x"), "");
        // Up to the first NUL, as the C++ `std::wstring(buffer.data())`.
        s.write("Nul", "a\0b").unwrap();
        assert_eq!(s.read("Nul", "x"), "a");
        // Another type: the fallback.
        s.write_dword("Number", 7).unwrap();
        assert_eq!(s.read("Number", "fallback"), "fallback");
        s.delete_value("Name").unwrap();
        assert!(!s.exists("Name"));
    }

    #[test]
    fn dwords_round_trip() {
        let key = TestKey::new("dwords");
        let s = &key.0;
        assert_eq!(s.read_dword("Missing", 42), 42);
        s.write_dword("Value", 0xDEAD_BEEF).unwrap();
        assert_eq!(s.read_dword("Value", 0), 0xDEAD_BEEF);
        s.write("Text", "1").unwrap();
        assert_eq!(s.read_dword("Text", 9), 9);
    }

    #[test]
    fn lists_round_trip() {
        let key = TestKey::new("lists");
        let s = &key.0;
        assert!(s.read_list("Missing").is_empty());
        s.write_list("List", &["one", "", "dwa ✓", "three"]).unwrap();
        assert_eq!(s.read_list("List"), vec!["one", "dwa ✓", "three"]);
        s.write_list::<&str>("Empty", &[]).unwrap();
        assert!(s.exists("Empty"));
        assert!(s.read_list("Empty").is_empty());
        s.write_list("OnlyEmpty", &[""]).unwrap();
        assert!(s.read_list("OnlyEmpty").is_empty());
    }

    #[test]
    fn binary_round_trip() {
        let key = TestKey::new("binary");
        let s = &key.0;
        assert_eq!(s.read_binary("Missing"), None);
        s.write_binary("Blob", &[1, 2, 3, 0, 255]).unwrap();
        assert_eq!(s.read_binary("Blob"), Some(vec![1, 2, 3, 0, 255]));
    }

    #[test]
    fn key_is_removed() {
        let key = TestKey::new("remove");
        key.0.write("A", "b").unwrap();
        assert!(key.0.remove_key());
        assert!(!key.0.exists("A"));
        assert!(!key.0.remove_key());
    }

    #[test]
    fn multi_sz_layout() {
        assert_eq!(multi_sz::<&str>(&[]), vec![0, 0]);
        assert_eq!(multi_sz(&["", ""]), vec![0, 0]);
        assert_eq!(multi_sz(&["a", "", "bc"]), vec![97, 0, 98, 99, 0, 0]);
    }
}
