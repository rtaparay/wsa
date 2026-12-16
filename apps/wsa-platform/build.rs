// WSA-Next © 2026 Marek Wesołowski - wesmar
// Embeds the Windows resources of WSA-Rust.exe: resources/app.rc, the file the C++ project
// compiled (legacy/WSA-Next.vcxproj), with the icons, the application manifest (asInvoker,
// per-monitor DPI, long paths, segment heap, Common Controls 6), the version information and the
// English STRINGTABLE (lang/en.rc). rc.exe resolves the relative names in app.rc against its own
// folder, so the files are used where they are, unchanged.
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let resources = manifest.join("..").join("..").join("resources");
    for file in [
        "app.rc",
        "resource.h",
        "app.manifest",
        "icon.ico",
        "android-settings.ico",
        "android-files.ico",
        "lang/en.rc",
    ] {
        println!("cargo:rerun-if-changed={}", resources.join(file).display());
    }
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // DLLs of the import table (dxgi.dll, winhttp.dll ...) only from System32: they are loaded before
    // `harden_process` can say so (LOAD_LIBRARY_SEARCH_SYSTEM32).
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    // Links the .res into the binaries only (cargo:rustc-link-arg-bins); the manifest is
    // required: without it Windows would run the executable with the legacy defaults
    // (no long paths, system DPI, old common controls).
    embed_resource::compile(resources.join("app.rc"), embed_resource::NONE)
        .manifest_required()
        .expect("compiling resources/app.rc");
}
