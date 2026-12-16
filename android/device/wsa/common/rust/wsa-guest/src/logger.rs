// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! logcat for the daemons: the `log` macros go to liblog with the daemon's tag (the C++ daemons'
//! `LOG_TAG`), and a panic is logged before the process ends.
//!
//! liblog is called directly: `android_logger` would bring `env_logger` and `regex` into every
//! daemon, which link their crates statically.
#![allow(unsafe_code)]

use log::{Level, LevelFilter, Log, Metadata, Record};

/// Writes one line under `tag`.
#[cfg(target_os = "android")]
fn write(tag: &str, level: Level, text: &str) {
    use std::ffi::{c_char, c_int, CString};

    #[link(name = "log")] // Soong links liblog itself (Android.bp) and ignores this line.
    extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }

    // android_LogPriority of <android/log.h>.
    let priority = match level {
        Level::Error => 6,
        Level::Warn => 5,
        Level::Info => 4,
        Level::Debug => 3,
        Level::Trace => 2,
    };
    let (Ok(tag), Ok(text)) = (CString::new(tag), CString::new(text.replace('\0', "\\0"))) else {
        return;
    };
    // SAFETY: both pointers are NUL-terminated strings that live across the call.
    unsafe { __android_log_write(priority, tag.as_ptr(), text.as_ptr()) };
}

/// Writes one line under `tag` (standard error: only tests run on plain Linux).
#[cfg(not(target_os = "android"))]
fn write(tag: &str, level: Level, text: &str) {
    eprintln!("{level} {tag}: {text}");
}

struct Logger {
    tag: &'static str,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= Level::Info
    }

    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            write(self.tag, record.level(), &record.args().to_string());
        }
    }

    fn flush(&self) {}
}

/// Sends `log` records of level info and above to logcat under `tag`, and logs panics there
/// (init's stdio is /dev/null). Called once, first in `main`.
pub fn init(tag: &'static str) {
    if log::set_boxed_logger(Box::new(Logger { tag })).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }
    std::panic::set_hook(Box::new(|info| log::error!("{info}")));
}
