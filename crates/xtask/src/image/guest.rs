// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The programs for a guest that are built here: the translator's `app_process64`
//! (`android/tools/app_process64_shim`) and the init of the USB/IP test
//! (`android/tools/kernel/usbip-test`).

use super::files::{self, Temporary, copy};
use super::process;
use crate::error::{At, Result, fail};
use std::fs;
use std::path::{Path, PathBuf};

/// The stand-ins at link time: source, and the name of the library it stands for. Their order is the
/// order of NEEDED in the program.
const STUBS: [(&str, &str); 3] = [("vdso", "linux-vdso.so.1"), ("libc", "libc.so"), ("libdl", "libdl.so")];

const LINK: &str = "--dynamic-linker=/system/bin/linker64 -z now -z max-page-size=16384 --build-id=sha1 \
     --export-dynamic-symbol=FindNamespaceByClassLoader --no-undefined --hash-style=gnu";

/// The translator's guest app_process64 also exports FindNamespaceByClassLoader, for arm64 apps with their
/// own Chromium WebView (`app_process64_shim/shim.rs`). Built for aarch64 with AOSP's rustc and lld, no
/// NDK: stub libraries stand in for the guest's linux-vdso.so.1, libc.so and libdl.so.
///
/// `installed` is replaced only when it changes, so make does not reinstall it every build.
pub fn app_process64(android: &Path, aosp: &Path, installed: &Path, log: &dyn Fn(&str)) -> Result<()> {
    let soong = aosp.join("build/soong");
    let clang = default_version(&soong.join("cc/config/global.go"), "ClangDefaultVersion", "clang-r")?;
    let linker = aosp.join(format!("prebuilts/clang/host/linux-x86/{clang}/bin/ld.lld"));
    let linker = std::path::absolute(&linker).at(&linker)?;
    let version = default_version(&soong.join("rust/config/global.go"), "RustDefaultVersion", "")?;
    let prebuilt = aosp.join(format!("prebuilts/rust/linux-x86/{version}"));
    // AOSP's rustc if it has Rust's core library for the guest, else the one of this repository
    // (rust-toolchain.toml names that target): both make a program that does the same.
    let own =
        !(prebuilt.join("bin/rustc").is_file() && prebuilt.join("lib/rustlib/aarch64-linux-android/lib").is_dir());
    let rustc = if own {
        PathBuf::from("rustc")
    } else {
        let rustc = prebuilt.join("bin/rustc");
        std::path::absolute(&rustc).at(&rustc)?
    };
    let shim = android.join("tools/app_process64_shim");
    let built = Temporary::new()?;
    let compile = |source: PathBuf, kind: &str, name: &str, to: &str, more: &[String]| {
        process::run(
            process::command(&rustc)
                .args(["--edition=2021", "--target=aarch64-linux-android", "-Copt-level=2"])
                .args([
                    "-Cpanic=abort",
                    "-Cdebuginfo=0",
                    "-Cforce-frame-pointers=yes",
                    "-Dwarnings",
                ])
                .args(["-Clinker-flavor=ld.lld", &format!("-Clinker={}", linker.display())])
                .args([format!("--crate-type={kind}"), format!("--crate-name={name}")])
                .args(more)
                .arg("-o")
                .arg(built.join(to))
                .arg(source)
                .current_dir(android),
        )
    };
    let mut link = vec!["-Crelocation-model=pie".to_owned(), format!("-Clink-args={LINK}")];
    for (stub, library) in STUBS {
        let file = format!("{stub}.so");
        let source = shim.join(format!("stubs/{stub}.rs"));
        let soname = [format!("-Clink-arg=-soname={library}")];
        compile(source, "cdylib", &format!("stub_{stub}"), &file, &soname)?;
        link.push(format!("-Clink-arg={}", built.join(file).display()));
    }
    compile(shim.join("shim.rs"), "bin", "app_process64", "app_process64", &link)?;
    let program = built.join("app_process64");
    if !files::same(&program, installed) {
        // `install -m 0755`: a new file, not the old one with other bytes.
        files::remove(installed)?;
        copy(&program, installed)?;
        files::set_mode(installed, 0o755)?;
        let compiler = if own {
            "this repository's rustc".to_owned()
        } else {
            format!("rustc {version}")
        };
        log(&format!(
            "guest app_process64 exports FindNamespaceByClassLoader ({compiler}, {clang})"
        ));
    }
    Ok(())
}

/// `<name> = "<value>"` in one of Soong's Go files.
fn default_version(file: &Path, name: &str, prefix: &str) -> Result<String> {
    let text = fs::read_to_string(file).at(file)?;
    text.lines()
        .find_map(|line| {
            let value = line.split_once(name)?.1.trim_start_matches(' ').strip_prefix('=')?;
            let value = value.trim_start_matches(' ').strip_prefix('"')?.split_once('"')?.0;
            let known = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
            (value.len() > prefix.len() && value.starts_with(prefix) && value.chars().all(known))
                .then(|| value.to_owned())
        })
        .ok_or_else(|| fail(format!("{name} not found in {}", file.display())))
}

/// Builds the init of the USB/IP test's guest, a static program, as `to`. With the repository's
/// toolchain: `crates/wsa-proto` takes its edition from the workspace.
pub fn usbip_init(repository: &Path, to: &Path) -> Result<()> {
    const TARGET: &str = "x86_64-unknown-linux-musl";
    let built = Temporary::new()?;
    process::run(
        process::command("cargo")
            .args(["build", "--release", "--target", TARGET, "--manifest-path"])
            .arg(repository.join("android/tools/kernel/usbip-test/Cargo.toml"))
            .arg("--target-dir")
            .arg(&*built)
            .current_dir(repository),
    )?;
    copy(&built.join(TARGET).join("release/usbip-test"), to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_of_soong() {
        let folder = Temporary::new().unwrap();
        let file = folder.join("global.go");
        fs::write(
            &file,
            "// ClangDefaultVersion is\n\tClangDefaultVersion      = \"clang-r536225\"\n\tRustDefaultVersion = \"1.81.0\"\n",
        )
        .unwrap();
        let version = |name, prefix| default_version(&file, name, prefix);
        assert_eq!(version("ClangDefaultVersion", "clang-r").unwrap(), "clang-r536225");
        assert_eq!(version("RustDefaultVersion", "").unwrap(), "1.81.0");
        assert!(version("RustDefaultVersion", "clang-r").is_err());
        assert!(version("Other", "").is_err());
    }
}
