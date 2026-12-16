// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The functions of Berberis in Google's `libndk_translation.so` that a proxy library uses, by
//! their mangled C++ names: the library has no headers and is not linked against.

use core::ffi::{c_char, c_int, c_ulong, c_void, CStr};
use core::mem::transmute;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use crate::jni::{Env, JavaVm};

/// bionic, LP64 (`dlfcn.h`).
const RTLD_NOW: c_int = 2;
const RTLD_NOLOAD: c_int = 4;

#[cfg_attr(target_os = "android", link(name = "dl"))]
extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// `berberis::ProxyLibraryBuilder`, only passed through.
#[repr(C)]
pub struct ProxyLibraryBuilder {
    _private: [u8; 0],
}

/// `berberis::ThreadState` of the guest thread. It begins with the CPU state, and that with the
/// ARM64 registers x0, x1, ...
#[repr(C)]
pub struct ThreadState {
    _private: [u8; 0],
}

/// The value of register x`n`: an argument of the guest's call.
///
/// # Safety
/// `state` is the one Berberis gave to the trampoline that is running, and `n` is below 31.
pub unsafe fn register(state: *mut ThreadState, n: usize) -> u64 {
    // SAFETY: the caller's promise: x0 to x30 are the first 31 words of the state.
    unsafe { state.cast::<u64>().add(n).read() }
}

/// Sets w0, the result of a function that returns an `int`; the upper half of x0 stays.
///
/// # Safety
/// `state` is the one Berberis gave to the trampoline that is running.
pub unsafe fn set_result(state: *mut ThreadState, result: c_int) {
    // SAFETY: the caller's promise; ARM64 and x86-64 are little-endian, so w0 comes first.
    unsafe { state.cast::<c_int>().write(result) };
}

/// `berberis::TrampolineFunc`: the host's side of a call the guest makes.
pub type Trampoline = unsafe extern "C" fn(callee: *const c_void, state: *mut ThreadState);

/// `ProxyLibraryBuilder::Build`: the trampolines (`KnownTrampoline`) and the variables
/// (`KnownVariable`) of a library.
type Build = unsafe extern "C" fn(
    builder: *mut ProxyLibraryBuilder,
    library_name: *const c_char,
    size_translation: usize,
    translations: *const c_void,
    size_data_symbols: usize,
    variables: *const c_void,
);
/// `ToHostJavaVM(GuestType<JavaVM*>)`.
type ToHostJavaVm = unsafe extern "C" fn(guest_vm: u64) -> *mut JavaVm;
/// `ToHostJNIEnv(GuestType<JNIEnv*>)`.
type ToHostJniEnv = unsafe extern "C" fn(guest_env: u64) -> *mut Env;
/// `MakeTrampolineCallable`: guest calls to the address `pc` run the trampoline.
type MakeTrampolineCallable = unsafe extern "C" fn(
    pc: c_ulong,
    is_host_func: bool,
    trampoline: Trampoline,
    func: *const c_void,
    name: *const c_char,
);
/// `RunGuestCall`, only passed to [`WrapGuestFunctionImpl`].
type RunGuestCall = unsafe extern "C" fn(pc: c_ulong, buffer: *mut c_void);
/// `WrapGuestFunctionImpl`: a host function that runs the guest's one at `pc`.
type WrapGuestFunctionImpl = unsafe extern "C" fn(
    pc: c_ulong,
    signature: *const c_char,
    guest_runner: RunGuestCall,
    name: *const c_char,
) -> *mut c_void;

/// The addresses of Berberis's functions; null for one the translator does not have.
pub struct Berberis {
    resolved: AtomicBool,
    build: AtomicPtr<c_void>,
    do_bad_trampoline: AtomicPtr<c_void>,
    do_bad_thunk: AtomicPtr<c_void>,
    to_host_java_vm: AtomicPtr<c_void>,
    to_host_jni_env: AtomicPtr<c_void>,
    make_trampoline_callable: AtomicPtr<c_void>,
    wrap_guest_function_impl: AtomicPtr<c_void>,
    run_guest_call: AtomicPtr<c_void>,
}

const fn unknown() -> AtomicPtr<c_void> {
    AtomicPtr::new(ptr::null_mut())
}

static BERBERIS: Berberis = Berberis {
    resolved: AtomicBool::new(false),
    build: unknown(),
    do_bad_trampoline: unknown(),
    do_bad_thunk: unknown(),
    to_host_java_vm: unknown(),
    to_host_jni_env: unknown(),
    make_trampoline_callable: unknown(),
    wrap_guest_function_impl: unknown(),
    run_guest_call: unknown(),
};

impl Berberis {
    /// The functions, looked up the first time (a second thread that comes meanwhile looks them up
    /// as well, with the same result).
    pub fn get() -> &'static Self {
        if !BERBERIS.resolved.load(Ordering::Acquire) {
            BERBERIS.resolve();
            BERBERIS.resolved.store(true, Ordering::Release);
        }
        &BERBERIS
    }

    fn resolve(&self) {
        const LIBRARY: &CStr = c"libndk_translation.so";
        // SAFETY: the name is NUL-terminated. The translator is loaded already: it is what opened
        // this library.
        let mut handle = unsafe { dlopen(LIBRARY.as_ptr(), RTLD_NOLOAD | RTLD_NOW) };
        if handle.is_null() {
            // SAFETY: as above.
            handle = unsafe { dlopen(LIBRARY.as_ptr(), RTLD_NOW) };
        }
        if handle.is_null() {
            return;
        }
        let symbols: [(&AtomicPtr<c_void>, &CStr); 8] = [
            (
                &self.build,
                c"_ZN8berberis19ProxyLibraryBuilder5BuildEPKcmPKNS_15KnownTrampolineEmPKNS_13KnownVariableE",
            ),
            (
                &self.do_bad_trampoline,
                c"_ZN8berberis15DoBadTrampolineEPKvPNS_11ThreadStateE",
            ),
            (&self.do_bad_thunk, c"_ZN8berberis10DoBadThunkEv"),
            (
                &self.to_host_java_vm,
                c"_ZN8berberis12ToHostJavaVMENS_9GuestTypeIP7_JavaVMvEE",
            ),
            (
                &self.to_host_jni_env,
                c"_ZN8berberis12ToHostJNIEnvENS_9GuestTypeIP7_JNIEnvvEE",
            ),
            (
                &self.make_trampoline_callable,
                c"_ZN8berberis22MakeTrampolineCallableEmbPFvPKvPNS_11ThreadStateEES1_PKc",
            ),
            (
                &self.wrap_guest_function_impl,
                c"_ZN8berberis21WrapGuestFunctionImplEmPKcPFvmPNS_19GuestArgumentBufferEES1_",
            ),
            (
                &self.run_guest_call,
                c"_ZN8berberis12RunGuestCallEmPNS_19GuestArgumentBufferE",
            ),
        ];
        for (address, name) in symbols {
            // SAFETY: `handle` is open and stays open, and the name is NUL-terminated.
            address.store(unsafe { dlsym(handle, name.as_ptr()) }, Ordering::Relaxed);
        }
    }

    pub fn build(&self) -> Option<Build> {
        // SAFETY: the address of that function (its C++ parameters are in its name), or null.
        unsafe { transmute(self.build.load(Ordering::Relaxed)) }
    }

    pub fn do_bad_trampoline(&self) -> *mut c_void {
        self.do_bad_trampoline.load(Ordering::Relaxed)
    }

    pub fn do_bad_thunk(&self) -> *mut c_void {
        self.do_bad_thunk.load(Ordering::Relaxed)
    }

    pub fn to_host_java_vm(&self) -> Option<ToHostJavaVm> {
        // SAFETY: as in `build`. GuestType<T*> is one 64-bit word, passed as such.
        unsafe { transmute(self.to_host_java_vm.load(Ordering::Relaxed)) }
    }

    pub fn to_host_jni_env(&self) -> Option<ToHostJniEnv> {
        // SAFETY: as in `to_host_java_vm`.
        unsafe { transmute(self.to_host_jni_env.load(Ordering::Relaxed)) }
    }

    pub fn make_trampoline_callable(&self) -> Option<MakeTrampolineCallable> {
        // SAFETY: as in `build`.
        unsafe { transmute(self.make_trampoline_callable.load(Ordering::Relaxed)) }
    }

    /// A host function that runs the guest's `function` with the signature `signature` (Berberis's
    /// letters: v void, i int, p pointer; the result first). Null without a function, or when the
    /// translator cannot do it.
    ///
    /// # Safety
    /// `function` is null or the address of guest code with that signature.
    pub unsafe fn wrap(&self, function: *mut c_void, signature: &'static CStr, name: &'static CStr) -> *mut c_void {
        // SAFETY: as in `build`.
        let wrap: Option<WrapGuestFunctionImpl> =
            unsafe { transmute(self.wrap_guest_function_impl.load(Ordering::Relaxed)) };
        // SAFETY: as in `build`.
        let runner: Option<RunGuestCall> = unsafe { transmute(self.run_guest_call.load(Ordering::Relaxed)) };
        let (false, Some(wrap), Some(runner)) = (function.is_null(), wrap, runner) else {
            return ptr::null_mut();
        };
        // SAFETY: the caller's promise; both strings are static.
        unsafe { wrap(function as c_ulong, signature.as_ptr(), runner, name.as_ptr()) }
    }
}
