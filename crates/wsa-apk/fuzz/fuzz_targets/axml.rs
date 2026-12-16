// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The binary-XML manifest parser and the resources.arsc lookup on arbitrary bytes.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(info) = wsa_apk::parse_manifest(data) {
        assert!(!info.package.is_empty());
    }
    // The first four bytes pick the resource id, the rest is the table.
    if data.len() >= 4 {
        let id = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        let _ = wsa_apk::resource_string(&data[4..], id);
    }
});
