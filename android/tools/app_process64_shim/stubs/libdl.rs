// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Stands in for the guest's `libdl.so` while `../shim.rs` is linked: only its name and symbols count.
#![no_std]

/// Only the name.
#[no_mangle]
pub extern "C" fn dlopen() {}

/// Only the name.
#[no_mangle]
pub extern "C" fn dlsym() {}

/// Only the name.
#[no_mangle]
pub extern "C" fn dlclose() {}

/// Never called.
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
