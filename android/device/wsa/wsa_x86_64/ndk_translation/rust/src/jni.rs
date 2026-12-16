// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The few JNI functions the proxy calls, at their places in `jni.h`'s tables (AOSP's `jni` crate
//! needs `std`).

use core::ffi::{c_char, c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr;

/// `JNI_OK`.
const OK: c_int = 0;
/// `JNI_ERR`.
pub const ERR: c_int = -1;
/// `JNI_VERSION_1_4`.
const VERSION_1_4: c_int = 0x0001_0004;

/// `jclass`, a local reference.
pub type Class = *mut c_void;
/// `jmethodID`.
pub type MethodId = *mut c_void;

/// `JNIEnv`: a pointer to its functions.
#[repr(C)]
pub struct Env {
    functions: *const EnvFunctions,
}

/// `JavaVM`: a pointer to its functions.
#[repr(C)]
pub struct JavaVm {
    functions: *const InvokeFunctions,
}

/// `JNINativeMethod`.
#[repr(C)]
pub struct NativeMethod {
    /// The method's name.
    pub name: *const c_char,
    /// Its signature.
    pub signature: *const c_char,
    /// What runs for it.
    pub function: *mut c_void,
}

/// `struct JNINativeInterface`, up to the last function used here.
#[repr(C)]
struct EnvFunctions {
    _0: [usize; 6],
    find_class: unsafe extern "C" fn(*mut Env, *const c_char) -> Class,
    _7: [usize; 10],
    exception_clear: unsafe extern "C" fn(*mut Env),
    _18: [usize; 5],
    delete_local_ref: unsafe extern "C" fn(*mut Env, *mut c_void),
    _24: [usize; 89],
    get_static_method_id: unsafe extern "C" fn(*mut Env, Class, *const c_char, *const c_char) -> MethodId,
    _114: [usize; 18],
    call_static_long_method: unsafe extern "C" fn(*mut Env, Class, MethodId, ...) -> i64,
    _133: [usize; 82],
    register_natives: unsafe extern "C" fn(*mut Env, Class, *const NativeMethod, c_int) -> c_int,
    _216: [usize; 12],
    exception_check: unsafe extern "C" fn(*mut Env) -> u8,
}

/// `struct JNIInvokeInterface`, up to the last function used here.
#[repr(C)]
struct InvokeFunctions {
    _0: [usize; 6],
    get_env: unsafe extern "C" fn(*mut JavaVm, *mut *mut Env, c_int) -> c_int,
}

/// The index of a function in its table.
macro_rules! index {
    ($table:ty, $function:ident) => {
        offset_of!($table, $function) / size_of::<usize>()
    };
}
const _: () = {
    assert!(index!(EnvFunctions, find_class) == 6);
    assert!(index!(EnvFunctions, exception_clear) == 17);
    assert!(index!(EnvFunctions, delete_local_ref) == 23);
    assert!(index!(EnvFunctions, get_static_method_id) == 113);
    assert!(index!(EnvFunctions, call_static_long_method) == 132);
    assert!(index!(EnvFunctions, register_natives) == 215);
    assert!(index!(EnvFunctions, exception_check) == 228);
    assert!(index!(InvokeFunctions, get_env) == 6);
    assert!(size_of::<NativeMethod>() == 24);
};

/// The calling thread's environment (`GetEnv`), or null.
///
/// # Safety
/// `vm` is the process's `JavaVM`.
pub unsafe fn get_env(vm: *mut JavaVm) -> *mut Env {
    let mut env = ptr::null_mut();
    // SAFETY: the caller's promise; `env` is valid for writes.
    let result = unsafe { ((*(*vm).functions).get_env)(vm, &mut env, VERSION_1_4) };
    if result == OK {
        env
    } else {
        ptr::null_mut()
    }
}

/// `FindClass`.
///
/// # Safety
/// `env` is the calling thread's `JNIEnv`; `name` is NUL-terminated.
pub unsafe fn find_class(env: *mut Env, name: *const c_char) -> Class {
    // SAFETY: the caller's promise.
    unsafe { ((*(*env).functions).find_class)(env, name) }
}

/// `ExceptionClear`.
///
/// # Safety
/// `env` is the calling thread's `JNIEnv`.
pub unsafe fn exception_clear(env: *mut Env) {
    // SAFETY: the caller's promise.
    unsafe { ((*(*env).functions).exception_clear)(env) }
}

/// `ExceptionCheck`.
///
/// # Safety
/// `env` is the calling thread's `JNIEnv`.
pub unsafe fn exception_check(env: *mut Env) -> bool {
    // SAFETY: the caller's promise.
    unsafe { ((*(*env).functions).exception_check)(env) != 0 }
}

/// `DeleteLocalRef`.
///
/// # Safety
/// `env` is the calling thread's `JNIEnv`; `class` is a local reference of it.
pub unsafe fn delete_local_ref(env: *mut Env, class: Class) {
    // SAFETY: the caller's promise.
    unsafe { ((*(*env).functions).delete_local_ref)(env, class) }
}

/// `GetStaticMethodID`.
///
/// # Safety
/// `env` is the calling thread's `JNIEnv`, `class` a class, and the strings are NUL-terminated.
pub unsafe fn get_static_method_id(
    env: *mut Env,
    class: Class,
    name: *const c_char,
    signature: *const c_char,
) -> MethodId {
    // SAFETY: the caller's promise.
    unsafe { ((*(*env).functions).get_static_method_id)(env, class, name, signature) }
}

/// `CallStaticLongMethod` of a method without arguments.
///
/// # Safety
/// `env` is the calling thread's `JNIEnv`, and `method` a static `()J` method of `class`.
pub unsafe fn call_static_long_method(env: *mut Env, class: Class, method: MethodId) -> i64 {
    // SAFETY: the caller's promise.
    unsafe { ((*(*env).functions).call_static_long_method)(env, class, method) }
}

/// `RegisterNatives` of one method.
///
/// # Safety
/// `env` is the calling thread's `JNIEnv`, `class` a class, and the function has the method's
/// signature.
pub unsafe fn register_native(env: *mut Env, class: Class, method: &NativeMethod) -> c_int {
    // SAFETY: the caller's promise.
    unsafe { ((*(*env).functions).register_natives)(env, class, method, 1) }
}
