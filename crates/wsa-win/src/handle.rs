// WSA-Next © 2026 Marek Wesołowski - wesmar
//! RAII owners for Win32 resources (`legacy/src/support/Handle.h`).
//!
//! - Kernel handles (`KernelHandle`, and `FileHandle` for `CreateFile`): `std`'s
//!   [`OwnedHandle`] and [`std::fs::File`]; [`owned_handle`] adopts a raw handle whichever of the
//!   two "no handle" values (null or `INVALID_HANDLE_VALUE`) its API uses.
//! - Registry keys (`RegKey`): [`RegKey`], over the generic [`Unique`] (`WN::Unique<Traits>`).
//! - `ScopeExit`: [`ScopeExit`].
//!
//! The GDI, menu, accelerator, hook, DC and icon owners and the paint/select guards belong to the
//! window and come with the GUI port. `VolumeFind` had no user in the C++ and is not ported.
#![allow(unsafe_code)]

use crate::error::{Error, Result};
use crate::wide::to_wide_z;
use std::fmt;
use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_OPTION_NON_VOLATILE, REG_SAM_FLAGS, RegCloseKey,
    RegCreateKeyExW, RegOpenKeyExW,
};

/// How to close a kind of handle and what "no handle" is for it (the C++ `Traits`).
pub trait HandleTraits {
    /// The raw handle type.
    type Raw: Copy + PartialEq;
    /// The value that means "no handle".
    const INVALID: Self::Raw;
    /// Closes a valid handle.
    ///
    /// # Safety
    /// `raw` is a valid, owned handle of this kind that nothing uses afterwards.
    unsafe fn close(raw: Self::Raw);
}

/// The single owner of a handle; closes it when dropped (`WN::Unique<Traits>`).
pub struct Unique<T: HandleTraits> {
    raw: T::Raw,
}

impl<T: HandleTraits> Unique<T> {
    /// No handle.
    #[must_use]
    pub fn empty() -> Self {
        Self { raw: T::INVALID }
    }

    /// Takes over `raw`.
    ///
    /// # Safety
    /// `raw` is [`HandleTraits::INVALID`] or a valid handle of this kind that the caller owns and
    /// does not close or use after this.
    pub unsafe fn from_raw(raw: T::Raw) -> Self {
        Self { raw }
    }

    /// The handle, still owned (for FFI calls).
    #[must_use]
    pub fn get(&self) -> T::Raw {
        self.raw
    }

    /// Whether there is a handle (`explicit operator bool`).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.raw != T::INVALID
    }

    /// Gives the handle up without closing it (`release`).
    #[must_use]
    pub fn into_raw(mut self) -> T::Raw {
        std::mem::replace(&mut self.raw, T::INVALID)
    }
}

impl<T: HandleTraits> Drop for Unique<T> {
    fn drop(&mut self) {
        if self.raw != T::INVALID {
            // SAFETY: the handle is valid and owned by `self` (from_raw's contract), and this is
            // its only close.
            unsafe { T::close(self.raw) };
        }
    }
}

impl<T: HandleTraits> Default for Unique<T> {
    fn default() -> Self {
        Self::empty()
    }
}

impl<T: HandleTraits> fmt::Debug for Unique<T>
where
    T::Raw: fmt::Debug,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Unique").field(&self.raw).finish()
    }
}

/// Adopts a raw kernel handle, null and `INVALID_HANDLE_VALUE` both meaning "none" (the C++ had
/// `KernelHandle` for the first and `FileHandle` for the second).
///
/// # Safety
/// `raw` is null, `INVALID_HANDLE_VALUE` or a valid kernel handle the caller owns and does not
/// close or use after this.
#[must_use]
pub unsafe fn owned_handle(raw: RawHandle) -> Option<OwnedHandle> {
    if raw.is_null() || raw == INVALID_HANDLE_VALUE {
        None
    } else {
        // SAFETY: a valid, owned handle per this function's contract.
        Some(unsafe { OwnedHandle::from_raw_handle(raw) })
    }
}

/// `RegCloseKey` for [`RegKey`].
#[derive(Debug)]
pub enum RegKeyTraits {}

impl HandleTraits for RegKeyTraits {
    type Raw = HKEY;
    const INVALID: HKEY = std::ptr::null_mut();
    unsafe fn close(raw: HKEY) {
        // SAFETY: an open key owned by the caller (trait contract).
        unsafe { RegCloseKey(raw) };
    }
}

/// An open registry key (`WN::RegKey`).
pub type RegKey = Unique<RegKeyTraits>;

// SAFETY: a registry key handle is a kernel object handle usable from any thread; `Unique` only
// closes it once.
unsafe impl Send for Unique<RegKeyTraits> {}
// SAFETY: the shared operations (`get`, `is_valid`) only read the handle value.
unsafe impl Sync for Unique<RegKeyTraits> {}

/// A predefined registry root (HKEY is a pointer, which cannot live in a `static`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegRoot {
    /// `HKEY_CURRENT_USER`.
    CurrentUser,
    /// `HKEY_LOCAL_MACHINE`.
    LocalMachine,
}

impl RegRoot {
    /// The predefined handle (never closed).
    #[must_use]
    pub fn hkey(self) -> HKEY {
        match self {
            Self::CurrentUser => HKEY_CURRENT_USER,
            Self::LocalMachine => HKEY_LOCAL_MACHINE,
        }
    }

    /// The root's name for messages.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::CurrentUser => "HKEY_CURRENT_USER",
            Self::LocalMachine => "HKEY_LOCAL_MACHINE",
        }
    }
}

impl RegKey {
    /// Opens `root\path` with `access` (`RegOpenKeyExW`).
    pub fn open(root: RegRoot, path: &str, access: REG_SAM_FLAGS) -> Result<Self> {
        let wide = to_wide_z(path);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated and `key` receives the opened handle.
        let status = unsafe { RegOpenKeyExW(root.hkey(), wide.as_ptr(), 0, access, &raw mut key) };
        if status != 0 {
            return Err(Error::new(format!("{}\\{path}", root.name()), status));
        }
        // SAFETY: RegOpenKeyExW succeeded: `key` is an open key that we now own.
        Ok(unsafe { Self::from_raw(key) })
    }

    /// Opens `root\path` for reading.
    pub fn open_read(root: RegRoot, path: &str) -> Result<Self> {
        Self::open(root, path, KEY_READ)
    }

    /// Creates or opens `root\path` with `access` (`RegCreateKeyExW`, non-volatile).
    pub fn create(root: RegRoot, path: &str, access: REG_SAM_FLAGS) -> Result<Self> {
        let wide = to_wide_z(path);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `wide` is NUL-terminated; class and security attributes are optional (null);
        // `key` receives the handle and the disposition is not asked for.
        let status = unsafe {
            RegCreateKeyExW(
                root.hkey(),
                wide.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                access,
                std::ptr::null(),
                &raw mut key,
                std::ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(Error::new(format!("{}\\{path}", root.name()), status));
        }
        // SAFETY: RegCreateKeyExW succeeded: `key` is an open key that we now own.
        Ok(unsafe { Self::from_raw(key) })
    }
}

/// Runs a closure when it goes out of scope, unless dismissed (`WN::ScopeExit`).
#[must_use = "the closure runs when the guard is dropped"]
pub struct ScopeExit<F: FnOnce()> {
    f: Option<F>,
}

impl<F: FnOnce()> ScopeExit<F> {
    /// Arms the guard.
    pub fn new(f: F) -> Self {
        Self { f: Some(f) }
    }

    /// The closure will not run.
    pub fn dismiss(&mut self) {
        self.f = None;
    }
}

impl<F: FnOnce()> Drop for ScopeExit<F> {
    fn drop(&mut self) {
        if let Some(f) = self.f.take() {
            f();
        }
    }
}

impl<F: FnOnce()> fmt::Debug for ScopeExit<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScopeExit").field("armed", &self.f.is_some()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn scope_exit_runs_unless_dismissed() {
        let ran = Cell::new(0);
        {
            let _guard = ScopeExit::new(|| ran.set(ran.get() + 1));
        }
        assert_eq!(ran.get(), 1);
        {
            let mut guard = ScopeExit::new(|| ran.set(ran.get() + 1));
            guard.dismiss();
        }
        assert_eq!(ran.get(), 1);
    }

    #[test]
    fn invalid_values_are_not_owned() {
        // SAFETY: neither value is a handle.
        assert!(unsafe { owned_handle(std::ptr::null_mut()) }.is_none());
        // SAFETY: as above.
        assert!(unsafe { owned_handle(INVALID_HANDLE_VALUE) }.is_none());
        let key = RegKey::empty();
        assert!(!key.is_valid());
    }

    #[test]
    fn opens_a_key() {
        let key = RegKey::open_read(RegRoot::LocalMachine, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").unwrap();
        assert!(key.is_valid());
        let missing = RegKey::open_read(RegRoot::CurrentUser, r"Software\KVC\WSA-no-such-key\x").unwrap_err();
        assert_eq!(missing.code(), 2);
    }
}
