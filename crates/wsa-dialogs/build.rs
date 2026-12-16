// WSA-Next © 2026 Marek Wesołowski - wesmar
// Gives this crate's test programs the manifest of WSA-Rust.exe (resources/app.manifest). Without it
// Windows runs them with the legacy defaults: comctl32 5.82, which lacks functions the crate imports
// (the program does not even start), no per-monitor DPI and no layered child windows. Only the
// programs of this package get the argument: a crate that links wsa-gui into tests of its own needs
// this file too. WSA-Rust.exe gets the manifest from apps/wsa-platform/build.rs.
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let package = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let manifest = package.join("../../resources/app.manifest");
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg=/MANIFESTUAC:NO");
    println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
}
