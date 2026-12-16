// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The translator's guest `/system/bin/arm64/app_process64` (pull requests #61 and #62 by
//! zoutao212; Rust port of `app_process64_shim.c`).
//!
//! Google's binary does nothing but `native_bridge_post_init()` from the translator's guest vdso.
//! This one does the same and also exports `FindNamespaceByClassLoader`, which arm64 apps that bundle
//! their own Chromium WebView (Alipay's mywebview and other Ant apps) look up to load the platform
//! support library: it answers with the guest's "default" linker namespace, where that library lives.
//!
//! The build of the Android image compiles it with rustc for `aarch64-linux-android` and links it
//! with lld alone, without an NDK or a sysroot. So there is only `core`, the program has its own
//! entry point (what crtbegin_dynamic.o does, as in Google's binary), and the libraries in `stubs/`
//! stand in for the guest's `linux-vdso.so.1`, `libc.so` and `libdl.so` at link time.
#![no_std]
#![no_main]
#![deny(missing_docs, unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

use core::arch::global_asm;
use core::ffi::{c_char, c_int, c_ulong, c_void, CStr};
use core::ptr;

/// bionic, LP64.
const RTLD_NOW: c_int = 2;

/// bionic's `structors_array_t`.
#[repr(C)]
struct Structors {
    preinit_array: Option<extern "C" fn()>,
    init_array: Option<extern "C" fn()>,
    fini_array: Option<extern "C" fn()>,
    /// Static executables only.
    counts: [c_ulong; 3],
}

type Main = extern "C" fn(c_int, *mut *mut c_char, *mut *mut c_char) -> c_int;

extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
    fn native_bridge_post_init();
    fn __libc_init(
        raw_args: *mut c_void,
        onexit: Option<extern "C" fn()>,
        slingshot: Main,
        structors: *const Structors,
    ) -> !;
}

/// `void* FindNamespaceByClassLoader(JNIEnv*, jobject)`: the guest's "default" linker namespace, or
/// null.
#[no_mangle]
pub extern "C" fn FindNamespaceByClassLoader(_env: *mut c_void, _class_loader: *mut c_void) -> *mut c_void {
    const LIBRARY: &CStr = c"libdl_android.so";
    const SYMBOL: &CStr = c"android_get_exported_namespace";
    const NAMESPACE: &CStr = c"default";
    // SAFETY: both names are NUL-terminated and `handle` is the library just opened. The symbol is
    // bionic's `android_namespace_t* android_get_exported_namespace(const char*)`: the type it gets
    // here, where a null address is `None`.
    unsafe {
        let handle = dlopen(LIBRARY.as_ptr(), RTLD_NOW);
        if handle.is_null() {
            return ptr::null_mut();
        }
        let get: Option<extern "C" fn(*const c_char) -> *mut c_void> =
            core::mem::transmute(dlsym(handle, SYMBOL.as_ptr()));
        // The namespace is owned by the linker. The handle is only needed for the lookup.
        let namespace = get.map_or(ptr::null_mut(), |get| get(NAMESPACE.as_ptr()));
        dlclose(handle);
        namespace
    }
}

extern "C" fn shim_main(_argc: c_int, _argv: *mut *mut c_char, _envp: *mut *mut c_char) -> c_int {
    // SAFETY: the translator's guest vdso has it, without arguments; libc is initialised by now.
    unsafe { native_bridge_post_init() };
    0
}

/// Rust's side of [`_start`](self): hands the stack the kernel made to bionic, which calls
/// `shim_main` and exits with its result.
#[no_mangle]
extern "C" fn _start_main(raw_args: *mut c_void) -> ! {
    /// No constructors or destructors of its own.
    static STRUCTORS: Structors = Structors {
        preinit_array: None,
        init_array: None,
        fini_array: None,
        counts: [0; 3],
    };
    // SAFETY: the call of crtbegin_dynamic.o: `raw_args` is the stack pointer at the entry point
    // (argc, argv, envp, auxv) and the structors live as long as the process.
    unsafe { __libc_init(raw_args, None, shim_main, &STRUCTORS) }
}

global_asm!(
    "  .text",
    "  .globl _start",
    "  .type _start, %function",
    "_start:",
    "  mov x29, #0",
    "  mov x30, #0",
    "  mov x0, sp",
    "  b {main}",
    main = sym _start_main,
);

/// Nothing here can panic: this is only what the compiler asks for.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
