// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `AwDrawFnFunctionTable` (frameworks/base/native/webview/plat_support/draw_fn.h) for the guest:
//! the WebView's native code gets a table whose functions are trampolines into the host's, and the
//! callbacks it passes become host functions that run guest code.

use core::arch::global_asm;
use core::ffi::{c_int, c_ulong, c_void, CStr};
use core::mem::{offset_of, size_of, transmute};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, Ordering};

use crate::berberis::{register, set_result, Berberis, ThreadState, Trampoline};
use crate::jni::{self, Class, Env, NativeMethod};

/// `AwDrawFnFunctorCallbacks`.
#[repr(C)]
struct Callbacks {
    on_sync: *mut c_void,
    on_context_destroyed: *mut c_void,
    on_destroyed: *mut c_void,
    draw_gl: *mut c_void,
    init_vk: *mut c_void,
    draw_vk: *mut c_void,
    post_draw_vk: *mut c_void,
    /// Since version 3.
    remove_overlays: *mut c_void,
}

/// `AwDrawFnFunctionTable`, version 4: the host's own.
#[repr(C)]
struct FunctionTable {
    version: c_int,
    query_render_mode: Option<unsafe extern "C" fn() -> c_int>,
    create_functor: Option<unsafe extern "C" fn(*mut c_void, *const Callbacks) -> c_int>,
    release_functor: Option<unsafe extern "C" fn(c_int)>,
    create_functor_v3: Option<unsafe extern "C" fn(*mut c_void, c_int, *const Callbacks) -> c_int>,
    report_rendering_threads: Option<unsafe extern "C" fn(c_int, *const i32, usize)>,
}

/// The same table for the guest, with the addresses of the stubs.
#[repr(C)]
struct GuestTable {
    version: AtomicI32,
    functions: [AtomicPtr<c_void>; 5],
}

const _: () = {
    assert!(size_of::<Callbacks>() == 64);
    assert!(size_of::<FunctionTable>() == 48 && size_of::<GuestTable>() == 48);
    assert!(offset_of!(FunctionTable, query_render_mode) == offset_of!(GuestTable, functions));
    assert!(offset_of!(FunctionTable, report_rendering_threads) == offset_of!(GuestTable, functions) + 32);
};

// What the guest table's entries point to. Guest code that calls one of these addresses runs the
// trampoline registered for it (MakeTrampolineCallable), never the instructions here; they do
// something harmless for a host caller. The addresses must be 16-byte aligned and all different:
// two functions with the same body may be merged into one, by LLVM or by the linker (ICF), so these
// are in assembly, in one section of their own.
#[cfg(target_arch = "x86_64")]
global_asm!(
    ".pushsection .text.wsa_aw_stubs,\"ax\",@progbits",
    ".macro wsa_aw_stub name",
    "  .balign 16, 0xcc",
    "  .hidden \\name",
    "  .globl \\name",
    "  .type \\name, @function",
    "\\name:",
    ".endm",
    "wsa_aw_stub wsa_aw_query_render_mode",
    "  jmp {query}",
    "wsa_aw_stub wsa_aw_create_functor",
    "  mov eax, -1",
    "  ret",
    "wsa_aw_stub wsa_aw_release_functor",
    "  ret",
    "wsa_aw_stub wsa_aw_create_functor_v3",
    "  mov eax, -1",
    "  ret",
    "wsa_aw_stub wsa_aw_report_rendering_threads",
    "  ret",
    ".purgem wsa_aw_stub",
    ".popsection",
    query = sym query_render_mode,
);
// The library is for x86-64 only; this keeps it compiling in the ARM64 tree.
#[cfg(target_arch = "aarch64")]
global_asm!(
    ".pushsection .text.wsa_aw_stubs,\"ax\",%progbits",
    ".macro wsa_aw_stub name",
    "  .balign 16",
    "  .hidden \\name",
    "  .globl \\name",
    "  .type \\name, %function",
    "\\name:",
    ".endm",
    "wsa_aw_stub wsa_aw_query_render_mode",
    "  b {query}",
    "wsa_aw_stub wsa_aw_create_functor",
    "  mov w0, #-1",
    "  ret",
    "wsa_aw_stub wsa_aw_release_functor",
    "  ret",
    "wsa_aw_stub wsa_aw_create_functor_v3",
    "  mov w0, #-1",
    "  ret",
    "wsa_aw_stub wsa_aw_report_rendering_threads",
    "  ret",
    ".purgem wsa_aw_stub",
    ".popsection",
    query = sym query_render_mode,
);

extern "C" {
    fn wsa_aw_query_render_mode() -> c_int;
    fn wsa_aw_create_functor(data: *mut c_void, callbacks: *const c_void) -> c_int;
    fn wsa_aw_release_functor(functor: c_int);
    fn wsa_aw_create_functor_v3(data: *mut c_void, version: c_int, callbacks: *const c_void) -> c_int;
    fn wsa_aw_report_rendering_threads(functor: c_int, threads: *const i32, size: usize);
}

/// The host's table, or null before [`patch_draw_functor_natives`] found it.
static HOST_TABLE: AtomicPtr<FunctionTable> = AtomicPtr::new(ptr::null_mut());
static GUEST_TABLE: GuestTable = GuestTable {
    version: AtomicI32::new(0),
    functions: [
        AtomicPtr::new(wsa_aw_query_render_mode as *mut c_void),
        AtomicPtr::new(wsa_aw_create_functor as *mut c_void),
        AtomicPtr::new(wsa_aw_release_functor as *mut c_void),
        AtomicPtr::new(wsa_aw_create_functor_v3 as *mut c_void),
        AtomicPtr::new(wsa_aw_report_rendering_threads as *mut c_void),
    ],
};
/// The guest's table is complete and its trampolines are registered.
static GUEST_TABLE_READY: AtomicBool = AtomicBool::new(false);

/// The trampolines of [`GUEST_TABLE`]'s functions, in its order.
static TRAMPOLINES: [(Trampoline, &CStr); 5] = [
    (trampoline_query_render_mode, c"AwDrawFn_query_render_mode"),
    (trampoline_create_functor, c"AwDrawFn_create_functor"),
    (trampoline_release_functor, c"AwDrawFn_release_functor"),
    (trampoline_create_functor_v3, c"AwDrawFn_create_functor_v3"),
    (
        trampoline_report_rendering_threads,
        c"AwDrawFn_report_rendering_threads",
    ),
];

fn host_table() -> Option<&'static FunctionTable> {
    // SAFETY: null, or the table that the platform's libwebviewchromium_plat_support.so gives to
    // every WebView: static and constant.
    unsafe { HOST_TABLE.load(Ordering::Acquire).as_ref() }
}

/// The host's callbacks for the guest's, which may be null (then all are). `remove_overlays` is
/// read only from version 3 on: the structure of an older caller ends before it.
///
/// # Safety
/// `guest` is null or the callbacks of `version` the guest passed, in its memory.
unsafe fn wrap_callbacks(version: c_int, guest: *const Callbacks) -> Callbacks {
    let mut host = Callbacks {
        on_sync: ptr::null_mut(),
        on_context_destroyed: ptr::null_mut(),
        on_destroyed: ptr::null_mut(),
        draw_gl: ptr::null_mut(),
        init_vk: ptr::null_mut(),
        draw_vk: ptr::null_mut(),
        post_draw_vk: ptr::null_mut(),
        remove_overlays: ptr::null_mut(),
    };
    if guest.is_null() {
        return host;
    }
    let api = Berberis::get();
    // SAFETY: the caller's promise; guest and host share the address space and this layout, and the
    // signatures are the ones of draw_fn.h.
    unsafe {
        host.on_sync = api.wrap((*guest).on_sync, c"vipp", c"AwDrawFn_on_sync");
        host.on_context_destroyed = api.wrap((*guest).on_context_destroyed, c"vip", c"AwDrawFn_on_context_destroyed");
        host.on_destroyed = api.wrap((*guest).on_destroyed, c"vip", c"AwDrawFn_on_destroyed");
        host.draw_gl = api.wrap((*guest).draw_gl, c"vipp", c"AwDrawFn_draw_gl");
        host.init_vk = api.wrap((*guest).init_vk, c"vipp", c"AwDrawFn_init_vk");
        host.draw_vk = api.wrap((*guest).draw_vk, c"vipp", c"AwDrawFn_draw_vk");
        host.post_draw_vk = api.wrap((*guest).post_draw_vk, c"vipp", c"AwDrawFn_post_draw_vk");
        if version >= 3 {
            host.remove_overlays = api.wrap((*guest).remove_overlays, c"vipp", c"AwDrawFn_remove_overlays");
        }
    }
    host
}

/// The host's render mode; 0 (OpenGL ES) without the host's table.
extern "C" fn query_render_mode() -> c_int {
    match host_table().and_then(|table| table.query_render_mode) {
        // SAFETY: the host's function of that type.
        Some(query) => unsafe { query() },
        None => 0,
    }
}

unsafe extern "C" fn trampoline_query_render_mode(_callee: *const c_void, state: *mut ThreadState) {
    // SAFETY: Berberis's state for this call.
    unsafe { set_result(state, query_render_mode()) };
}

unsafe extern "C" fn trampoline_create_functor(_callee: *const c_void, state: *mut ThreadState) {
    // SAFETY: Berberis's state for a call of `int (void* data, AwDrawFnFunctorCallbacks*)`, whose
    // callbacks are of version 2; the host copies them.
    unsafe {
        let data = register(state, 0) as *mut c_void;
        let callbacks = wrap_callbacks(2, register(state, 1) as *const Callbacks);
        let create = host_table().and_then(|table| table.create_functor);
        set_result(state, create.map_or(-1, |create| create(data, &callbacks)));
    }
}

unsafe extern "C" fn trampoline_release_functor(_callee: *const c_void, state: *mut ThreadState) {
    if let Some(release) = host_table().and_then(|table| table.release_functor) {
        // SAFETY: Berberis's state for a call of `void (int functor)`.
        unsafe { release(register(state, 0) as c_int) };
    }
}

unsafe extern "C" fn trampoline_create_functor_v3(_callee: *const c_void, state: *mut ThreadState) {
    // SAFETY: Berberis's state for a call of `int (void* data, int version,
    // AwDrawFnFunctorCallbacks*)`; the host copies the callbacks.
    unsafe {
        let data = register(state, 0) as *mut c_void;
        let version = register(state, 1) as c_int;
        let callbacks = wrap_callbacks(version, register(state, 2) as *const Callbacks);
        let result = match host_table() {
            Some(FunctionTable {
                create_functor_v3: Some(create),
                ..
            }) => create(data, version, &callbacks),
            Some(FunctionTable {
                create_functor: Some(create),
                ..
            }) => create(data, &callbacks),
            _ => -1,
        };
        set_result(state, result);
    }
}

unsafe extern "C" fn trampoline_report_rendering_threads(_callee: *const c_void, state: *mut ThreadState) {
    if let Some(report) = host_table().and_then(|table| table.report_rendering_threads) {
        // SAFETY: Berberis's state for a call of `void (int functor, const int32_t* threads,
        // size_t size)`.
        unsafe {
            report(
                register(state, 0) as c_int,
                register(state, 1) as *const i32,
                register(state, 2) as usize,
            );
        }
    }
}

/// `DrawFunctor.nativeGetFunctionTable()` of the translated app: the guest's table.
extern "C" fn get_function_table(_env: *mut Env, _class: Class) -> i64 {
    if GUEST_TABLE_READY.load(Ordering::Acquire) {
        ptr::from_ref(&GUEST_TABLE) as i64
    } else {
        0
    }
}

/// Puts the guest's table in place of the host's, which the Java side hands to the WebView's native
/// code as a number. Does nothing in an app without that class, or when the translator lacks the
/// function that registers trampolines.
///
/// # Safety
/// `env` is null or the calling thread's host `JNIEnv`.
unsafe fn patch_draw_functor_natives(env: *mut Env) {
    let Some(make_callable) = Berberis::get().make_trampoline_callable() else {
        return;
    };
    if env.is_null() {
        return;
    }
    // SAFETY: the thread's JNIEnv, and strings that are constants; an exception that a call leaves
    // is cleared before the next one.
    unsafe {
        let class = jni::find_class(env, c"com/android/webview/chromium/DrawFunctor".as_ptr());
        if class.is_null() {
            jni::exception_clear(env);
            return;
        }
        if !GUEST_TABLE_READY.load(Ordering::Acquire) {
            let method = jni::get_static_method_id(env, class, c"nativeGetFunctionTable".as_ptr(), c"()J".as_ptr());
            if method.is_null() {
                jni::exception_clear(env);
                jni::delete_local_ref(env, class);
                return;
            }
            let table = jni::call_static_long_method(env, class, method);
            if jni::exception_check(env) {
                jni::exception_clear(env);
                jni::delete_local_ref(env, class);
                return;
            }
            let table = table as usize as *mut FunctionTable;
            if let Some(host) = table.as_ref() {
                HOST_TABLE.store(table, Ordering::Release);
                GUEST_TABLE.version.store(host.version, Ordering::Relaxed);
                for (stub, (trampoline, name)) in GUEST_TABLE.functions.iter().zip(&TRAMPOLINES) {
                    let stub = stub.load(Ordering::Relaxed);
                    make_callable(stub as c_ulong, true, *trampoline, stub, name.as_ptr());
                }
                GUEST_TABLE_READY.store(true, Ordering::Release);
            }
        }
        if GUEST_TABLE_READY.load(Ordering::Acquire) {
            let method = NativeMethod {
                name: c"nativeGetFunctionTable".as_ptr(),
                signature: c"()J".as_ptr(),
                function: get_function_table as *mut c_void,
            };
            jni::register_native(env, class, &method);
        }
        jni::delete_local_ref(env, class);
    }
}

/// Trampoline of `jint JNI_OnLoad(JavaVM*, void*)`.
///
/// # Safety
/// Called by Berberis only: `callee` is the host's `JNI_OnLoad` or null.
pub unsafe extern "C" fn jni_on_load(callee: *const c_void, state: *mut ThreadState) {
    type OnLoad = unsafe extern "C" fn(*mut jni::JavaVm, *mut c_void) -> c_int;
    // SAFETY: the host's function of that type, or null.
    let on_load: Option<OnLoad> = unsafe { transmute(callee) };
    // SAFETY: Berberis's state for this call: the guest's JavaVM in x0, which it maps to the host's.
    unsafe {
        let (Some(on_load), Some(to_host)) = (on_load, Berberis::get().to_host_java_vm()) else {
            set_result(state, jni::ERR);
            return;
        };
        let vm = to_host(register(state, 0));
        if vm.is_null() {
            set_result(state, jni::ERR);
            return;
        }
        let result = on_load(vm, register(state, 1) as *mut c_void);
        patch_draw_functor_natives(jni::get_env(vm));
        set_result(state, result);
    }
}

/// Calls `void (JNIEnv*)` with the host's environment for the guest's one in x0; that environment,
/// or null when the call was not possible.
///
/// # Safety
/// As [`register_env`].
unsafe fn call_with_env(callee: *const c_void, state: *mut ThreadState) -> *mut Env {
    // SAFETY: the host's function of that type, or null.
    let callee: Option<unsafe extern "C" fn(*mut Env)> = unsafe { transmute(callee) };
    let (Some(callee), Some(to_host)) = (callee, Berberis::get().to_host_jni_env()) else {
        return ptr::null_mut();
    };
    // SAFETY: Berberis's state for this call: the guest's JNIEnv in x0.
    unsafe {
        let env = to_host(register(state, 0));
        callee(env);
        env
    }
}

/// Trampoline of `void android::RegisterDrawFunctor(JNIEnv*)`.
///
/// # Safety
/// As [`register_env`].
pub unsafe extern "C" fn register_draw_functor(callee: *const c_void, state: *mut ThreadState) {
    // SAFETY: the caller's promise; the environment is the calling thread's, or null.
    unsafe { patch_draw_functor_natives(call_with_env(callee, state)) };
}

/// Trampoline of a `void (JNIEnv*)` function.
///
/// # Safety
/// Called by Berberis only: `callee` is the host's function or null.
pub unsafe extern "C" fn register_env(callee: *const c_void, state: *mut ThreadState) {
    // SAFETY: the caller's promise.
    unsafe { call_with_env(callee, state) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stubs are told apart by their addresses alone.
    #[test]
    fn stubs_are_aligned_and_different() {
        let mut stubs: Vec<usize> = GUEST_TABLE
            .functions
            .iter()
            .map(|stub| stub.load(Ordering::Relaxed) as usize)
            .collect();
        assert!(stubs.iter().all(|stub| stub % 16 == 0));
        stubs.sort_unstable();
        stubs.dedup();
        assert_eq!(stubs.len(), 5);
        // SAFETY: the stubs take what their declarations say and use none of it.
        unsafe {
            assert_eq!(wsa_aw_query_render_mode(), 0);
            assert_eq!(wsa_aw_create_functor(ptr::null_mut(), ptr::null()), -1);
            wsa_aw_release_functor(1);
            assert_eq!(wsa_aw_create_functor_v3(ptr::null_mut(), 3, ptr::null()), -1);
            wsa_aw_report_rendering_threads(1, ptr::null(), 0);
        }
    }

    #[test]
    fn without_the_host_s_table_calls_fail() {
        let mut registers = [0u64; 31];
        let state: *mut ThreadState = registers.as_mut_ptr().cast();
        // SAFETY: a state of registers, with null callbacks.
        let result = |run: Trampoline| unsafe {
            state.cast::<u64>().write(7 << 32 | 5);
            run(ptr::null(), state);
            state.cast::<u64>().read()
        };
        // The result is w0; the upper half of x0 stays.
        assert_eq!(result(trampoline_create_functor), 7 << 32 | 0xffff_ffff);
        assert_eq!(result(trampoline_create_functor_v3), 7 << 32 | 0xffff_ffff);
        assert_eq!(result(trampoline_query_render_mode), 7 << 32);
        assert_eq!(result(jni_on_load), 7 << 32 | 0xffff_ffff);
        assert_eq!(result(register_draw_functor), 7 << 32 | 5);
        assert_eq!(get_function_table(ptr::null_mut(), ptr::null_mut()), 0);
    }
}
