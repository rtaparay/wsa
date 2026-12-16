// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The whole inspection (container, inner APKs, manifests, manifest.json) on arbitrary bytes,
//! for both hosts.
#![no_main]

use libfuzzer_sys::fuzz_target;
use wsa_apk::{Bundle, HostArch, Limits};

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_inflated: 16 << 20,
        max_total_inflated: 64 << 20,
        ..Limits::DEFAULT
    };
    for arch in [HostArch::X86_64, HostArch::Arm64] {
        if let Ok(bundle) = Bundle::open_with_limits(std::io::Cursor::new(data), arch, limits) {
            let info = bundle.info();
            assert!(!info.parts.is_empty() && !info.parts[0].obb);
            let _ = wsa_apk::apk_info_text(info);
        }
    }
});
