// WSA-Next © 2026 Marek Wesołowski - wesmar
//! App files for the installation tests, built with wsa-apk's own test fixtures (a ZIP writer and
//! a binary-XML manifest encoder).

#[path = "../../../../wsa-apk/tests/common/mod.rs"]
#[allow(dead_code, unreachable_pub, clippy::all)]
mod common;

/// A plain APK of `package` (a manifest and a dex file).
pub(crate) fn minimal_apk(package: &str) -> Vec<u8> {
    common::manifest(package).apk(vec![])
}
