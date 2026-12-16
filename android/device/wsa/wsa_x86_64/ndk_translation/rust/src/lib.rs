// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Proxy bridge for `libwebviewchromium_plat_support.so` under Google's ndk_translation (port of
//! `../proxy_plat_support.cpp`).
//!
//! It implements `JNI_OnLoad`, `RegisterDrawFunctor`, `RegisterDrawGLFunctor`,
//! `RegisterGraphicsUtils` and `RaiseFileNumberLimit`, and bidirectional trampolines for
//! `AwDrawFnFunctionTable`, so that arm64-only bundled WebViews (e.g. Alipay/Ant mywebview) can
//! initialize and render under Berberis. The translator opens this library when ARM64 code links
//! against the platform's, and calls its only export, [`InitProxyLibrary`].
//!
//! The C++ library has no C++ runtime (`stl: "none"`), and this one has no `std` for the same
//! reason: it is loaded into apps' processes, next to whatever they bring, and needs nothing but
//! `dlopen`, `dlsym` and `abort`. Nothing in it allocates, starts threads or can panic, and all
//! its state is in atomics. `std` linked into it would add a panic hook, thread-local destructors
//! and some 300 KB; as a shared library, one more dependency in the app's linker namespace.
#![cfg_attr(not(test), no_std)]

mod berberis;
mod functor;
mod jni;

use core::ffi::{c_char, c_void, CStr};
use core::ptr;
use core::sync::atomic::{AtomicPtr, Ordering};

use berberis::{Berberis, ProxyLibraryBuilder, ThreadState};

/// Berberis's `KnownTrampoline`: a symbol of the library, what runs for it with the guest's
/// registers, and the host function behind it (null: the symbol of that name in the host library).
#[repr(C)]
struct KnownTrampoline {
    name: *const c_char,
    marshal_and_call: AtomicPtr<c_void>,
    thunk: AtomicPtr<c_void>,
}

// SAFETY: `name` points to a string constant, which nobody writes; the rest is atomic.
unsafe impl Sync for KnownTrampoline {}

impl KnownTrampoline {
    const fn new(name: &'static CStr, marshal_and_call: *mut c_void) -> Self {
        Self {
            name: name.as_ptr(),
            marshal_and_call: AtomicPtr::new(marshal_and_call),
            thunk: AtomicPtr::new(ptr::null_mut()),
        }
    }

    /// A symbol nobody is expected to call: [`InitProxyLibrary`] gives it the translator's
    /// `DoBadTrampoline`, which ends the process with the symbol's name in the log.
    const fn bad(name: &'static CStr) -> Self {
        Self::new(name, ptr::null_mut())
    }
}

/// Sorted by ASCII symbol name (required by Berberis's `ProxyLibraryBuilder`), which keeps the
/// address: the table lives as long as the library.
static KNOWN_TRAMPOLINES: [KnownTrampoline; 18] = [
    KnownTrampoline::new(c"JNI_OnLoad", functor::jni_on_load as *mut c_void),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImpl11UnmapStaticEl"),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImpl15GetStrideStaticEl"),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImpl21GetNativeBufferStaticEl"),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImpl3MapE9AwMapModePPv"),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImpl5UnmapEv"),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImpl6CreateEii"),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImpl7ReleaseEl"),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImpl9MapStaticEl9AwMapModePPv"),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImplC2Ejj"),
    KnownTrampoline::bad(c"_ZN7android17GraphicBufferImplD2Ev"),
    KnownTrampoline::new(
        c"_ZN7android19RegisterDrawFunctorEP7_JNIEnv",
        functor::register_draw_functor as *mut c_void,
    ),
    KnownTrampoline::new(c"_ZN7android20RaiseFileNumberLimitEv", call_void as *mut c_void),
    KnownTrampoline::new(
        c"_ZN7android21RegisterDrawGLFunctorEP7_JNIEnv",
        functor::register_env as *mut c_void,
    ),
    KnownTrampoline::new(
        c"_ZN7android21RegisterGraphicsUtilsEP7_JNIEnv",
        functor::register_env as *mut c_void,
    ),
    KnownTrampoline::bad(c"_ZNK7android17GraphicBufferImpl15GetNativeBufferEv"),
    KnownTrampoline::bad(c"_ZNK7android17GraphicBufferImpl9GetStrideEv"),
    KnownTrampoline::bad(c"_ZNK7android17GraphicBufferImpl9InitCheckEv"),
];

/// Trampoline of a function without arguments or result.
unsafe extern "C" fn call_void(callee: *const c_void, _state: *mut ThreadState) {
    // SAFETY: Berberis passes the host's function of the trampoline's symbol, `void ()` for the one
    // this stands for, or null.
    let callee: Option<unsafe extern "C" fn()> = unsafe { core::mem::transmute(callee) };
    if let Some(callee) = callee {
        // SAFETY: as above.
        unsafe { callee() };
    }
}

/// What Berberis calls once it has opened this library, with its lock held: hands the table of
/// trampolines to `builder`. Without the translator's functions it does nothing.
///
/// # Safety
/// `builder` is Berberis's `ProxyLibraryBuilder` for `libwebviewchromium_plat_support.so`.
#[no_mangle]
#[allow(non_snake_case)] // the name Berberis looks up
pub unsafe extern "C" fn InitProxyLibrary(builder: *mut ProxyLibraryBuilder) {
    let api = Berberis::get();
    let Some(build) = api.build() else { return };
    for entry in &KNOWN_TRAMPOLINES {
        if entry.marshal_and_call.load(Ordering::Relaxed).is_null() {
            entry.marshal_and_call.store(api.do_bad_trampoline(), Ordering::Relaxed);
            entry.thunk.store(api.do_bad_thunk(), Ordering::Relaxed);
        }
    }
    // SAFETY: `build` is ProxyLibraryBuilder::Build and `builder` its object; the table and the
    // name are static, as Build keeps the pointers.
    unsafe {
        build(
            builder,
            c"libwebviewchromium_plat_support.so".as_ptr(),
            KNOWN_TRAMPOLINES.len(),
            KNOWN_TRAMPOLINES.as_ptr().cast(),
            0,
            ptr::null(),
        );
    }
}

/// Nothing here can panic; the compiler asks for this without `std`.
#[cfg(not(test))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    #[cfg_attr(target_os = "android", link(name = "c"))]
    extern "C" {
        fn abort() -> !;
    }
    // SAFETY: abort has no requirements.
    unsafe { abort() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, offset_of, size_of};

    #[test]
    fn the_table_has_berberis_s_layout() {
        assert_eq!(size_of::<KnownTrampoline>(), 24);
        assert_eq!(align_of::<KnownTrampoline>(), 8);
        assert_eq!(offset_of!(KnownTrampoline, name), 0);
        assert_eq!(offset_of!(KnownTrampoline, marshal_and_call), 8);
        assert_eq!(offset_of!(KnownTrampoline, thunk), 16);
    }

    #[test]
    fn names_are_sorted_and_ours_have_a_trampoline() {
        let names: Vec<&CStr> = KNOWN_TRAMPOLINES
            .iter()
            .map(|entry| {
                // SAFETY: every name is a string constant.
                unsafe { CStr::from_ptr(entry.name) }
            })
            .collect();
        assert!(names.windows(2).all(|pair| pair[0].to_bytes() < pair[1].to_bytes()));
        let ours = |entry: &&KnownTrampoline| !entry.marshal_and_call.load(Ordering::Relaxed).is_null();
        assert_eq!(KNOWN_TRAMPOLINES.iter().filter(ours).count(), 5);
    }
}
