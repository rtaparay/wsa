// WSA-Next © 2026 Marek Wesołowski - wesmar
//! COM for the calling thread: `ComScope` of `legacy/src/support/Wmi.h`, `ComApartment` of
//! `legacy/src/app/main.cpp` and the `CoInitializeEx` / `CoUninitialize` pairs spread over the
//! C++ (host, GUI workers, Browser.cpp).
//!
//! Every one of them follows the same rule, kept here: COM is uninitialized on scope exit only
//! when this call initialized it (`S_OK` or `S_FALSE`). A thread that already runs COM in the other
//! model (`RPC_E_CHANGED_MODE`, e.g. the GUI thread in an STA asking for the MTA) keeps its model
//! and is left alone; COM calls still work there.
#![allow(unsafe_code)]

use std::marker::PhantomData;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    COINIT, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};

/// COM initialized (or found initialized) on this thread until dropped. Not `Send`: COM must be
/// uninitialized on the thread that initialized it.
#[derive(Debug)]
#[must_use = "COM is uninitialized when the apartment is dropped"]
pub struct ComApartment {
    hr: i32,
    _thread_bound: PhantomData<*const ()>,
}

impl ComApartment {
    /// The multithreaded apartment (`COINIT_MULTITHREADED`): workers, the host, WMI.
    pub fn mta() -> Self {
        Self::init(COINIT_MULTITHREADED)
    }

    /// A single-threaded apartment (`COINIT_APARTMENTTHREADED`): the shell (Browser.cpp), the
    /// host's STA threads.
    pub fn sta() -> Self {
        Self::init(COINIT_APARTMENTTHREADED)
    }

    /// The window's STA (`COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE`, main.cpp).
    pub fn sta_gui() -> Self {
        Self::init(COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
    }

    fn init(model: COINIT) -> Self {
        // SAFETY: no reserved pointer; the matching CoUninitialize runs in Drop on this thread
        // (the type is not Send) only when this call succeeded.
        let hr = unsafe { CoInitializeEx(None, model) };
        Self {
            hr: hr.0,
            _thread_bound: PhantomData,
        }
    }

    /// The HRESULT of `CoInitializeEx`.
    #[must_use]
    pub fn hresult(&self) -> i32 {
        self.hr
    }

    /// Whether this guard initialized COM (and will uninitialize it).
    #[must_use]
    pub fn initialized_here(&self) -> bool {
        self.hr >= 0
    }

    /// Whether COM can be used on this thread: initialized here, or already in the other model.
    #[must_use]
    pub fn usable(&self) -> bool {
        self.hr >= 0 || self.hr == RPC_E_CHANGED_MODE.0
    }

    /// Whether the thread already ran COM in the other model.
    #[must_use]
    pub fn changed_mode(&self) -> bool {
        self.hr == RPC_E_CHANGED_MODE.0
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.initialized_here() {
            // SAFETY: balances this guard's successful CoInitializeEx, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nests_and_refuses_the_other_model_gracefully() {
        std::thread::spawn(|| {
            let outer = ComApartment::sta();
            assert!(outer.initialized_here() && outer.usable());
            let inner = ComApartment::sta();
            assert!(inner.initialized_here()); // S_FALSE: counted, uninitialized again
            let other = ComApartment::mta();
            assert!(other.changed_mode() && other.usable() && !other.initialized_here());
            drop(other);
            drop(inner);
            drop(outer);
            let again = ComApartment::mta();
            assert!(again.initialized_here());
        })
        .join()
        .unwrap();
    }
}
