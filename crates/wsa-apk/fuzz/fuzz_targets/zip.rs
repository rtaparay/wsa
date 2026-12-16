// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The ZIP reader on arbitrary bytes: open, then read and copy every entry with small limits so
//! a run stays fast.
#![no_main]

use libfuzzer_sys::fuzz_target;
use wsa_apk::{Limits, ZipArchive};

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_inflated: 16 << 20,
        ..Limits::DEFAULT
    };
    let Ok(mut zip) = ZipArchive::with_limits(std::io::Cursor::new(data), limits) else {
        return;
    };
    for entry in zip.entries().to_vec() {
        let _ = zip.read(&entry, 16 << 20);
        let _ = zip.copy(&entry, &mut std::io::sink());
        if let Ok(inner) = zip.open_stored(&entry) {
            let _ = inner.entries().len();
        }
    }
});
