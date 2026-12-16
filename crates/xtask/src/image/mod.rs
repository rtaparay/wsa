// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The Android image and its kernel: `image`, `kernel`, `usbip-test`, `port-ack`, `fix-ack`,
//! `sync-crates` and `daemons-check` (ports of `scripts/android/build.sh`, `android/tools/kernel/*` and
//! `android/device/wsa/common/rust/**/*.sh`).

mod ack;
mod build;
mod crates;
mod files;
mod guest;
mod kernel;
mod patches;
mod process;

use crate::error::{Result, fail, usage};
use std::path::Path;

/// The commands of this group, for `cargo xtask help`.
pub const HELP: &str = "\
The Android image and its kernel. image, kernel and usbip-test run on Linux or WSL2.

cargo xtask image <aosp_dir> [vendor_wsa_dir] [variant] [targets...]
    Builds the Android system images for WSA and converts them to VHDX.
      aosp_dir        AOSP checkout (android-15.0.0_r36)
      vendor_wsa_dir  optional private WSA integration layer, copied to vendor/wsa (\"\" for none)
      variant         userdebug (default) or user
      targets         make targets (default: systemimage systemextimage productimage)
    Environment:
      WSA_PRODUCT       lunch product (default wsa_x86_64; wsa_x86_64_gapps needs vendor/gapps)
      BUILD_NUMBER      build number in the fingerprint (default: the build's date and time, UTC)
      KERNELSU_KO       kernelsu.ko built with the release's kernel (cargo xtask kernel), for
                        KernelSU-Next mode; required, since a module from another kernel build would
                        not load. Keep it in wsa-rust/ beside kernel, SHA256SUMS and both USB modules.
      WSA_RUST_DAEMONS  true: the daemons in Rust instead of C++ (device/wsa/common/rust/README.md)

cargo xtask kernel x64|arm64 <kernel tree> <kernelsu-next tree> <build folder>
    WSA-Rust's kernel and the modules it ships, including USB/IP and optional KernelSU-Next.
      kernel tree         microsoft/WSL2-Linux-Kernel at the commit in android/tools/kernel/README.md,
                          patches/ applied
      kernelsu-next tree  KernelSU-Next at the tag in kernelsu/README.md, kernelsu/*.patch applied
      build folder        the kernel's O= folder (kept between runs, so a rebuild is incremental)
    The pair lands in <build folder>/wsa-rust: kernel, kernelsu.ko, usbip-core.ko, vhci-hcd.ko,
    SHA256SUMS, kernelsu.txt (\"<KernelSU-Next tag> <version>\", e.g. \"v3.4.2 33355\").
    Clang: $LLVM if set, else the newest /usr/lib/llvm-*/bin that has clang and ld.lld, else PATH.

cargo xtask usbip-test <wsa-rust folder> [qemu args...]
    Boots the x64 kernel in QEMU, without a disk, and imports a synthetic USB device over vsock.
    Needs cpio, qemu-system-x86_64 and the Rust target x86_64-unknown-linux-musl (rustup target add).

cargo xtask port-ack <K>
cargo xtask fix-ack <K>
    Put the Android common kernel features 6.18 lacks into <K>/wsl-6.18, from <K>/ack-ports-6.6, and
    adapt them to the 6.18 API. In this order; both can run again.

cargo xtask sync-crates <crate dir> <destination src dir>
    Copies the sources of a portable crate for Soong, with LF line endings (image does it).

cargo xtask daemons-check <work dir> [crate dir...]
    Checks the Rust daemons without an AOSP tree, as Soong would compile them.
      work dir    a copy of the sources and the build output go there
      crate dir   relative to android/device/wsa (default: every one with a Cargo.toml)
    Environment:
      TOOLCHAIN   rustup toolchain (default 1.81.0, AOSP android-15.0.0_r36's version), with the
                  targets x86_64-linux-android and/or aarch64-linux-android
      TARGETS     targets to check (default: both)";

/// What a kernel build puts in `wsa-rust`, in the order of its `SHA256SUMS`.
const KERNEL_FILES: [&str; 4] = ["kernel", "kernelsu.ko", "usbip-core.ko", "vhci-hcd.ko"];

/// Runs `command` if it is one of this group.
pub fn command(command: &str, args: &[String]) -> Option<Result<()>> {
    Some(match command {
        "image" => linux(command).and_then(|()| build::command(args)),
        "kernel" => linux(command).and_then(|()| kernel::build(args)),
        "usbip-test" => linux(command).and_then(|()| kernel::test_usbip(args)),
        "port-ack" => tree(command, args).and_then(ack::port),
        "fix-ack" => tree(command, args).and_then(ack::fix),
        "sync-crates" => match args {
            [krate, to] => crates::sync(Path::new(krate), Path::new(to)),
            _ => Err(usage("sync-crates <crate dir> <destination src dir>")),
        },
        "daemons-check" => match args.split_first() {
            Some((work, names)) => crates::check(Path::new(work), names),
            None => Err(usage("daemons-check <work dir> [crate dir...]")),
        },
        _ => return None,
    })
}

/// AOSP, the kernel and the test's QEMU guest are built by Linux programs.
fn linux(command: &str) -> Result<()> {
    if cfg!(target_os = "linux") {
        return Ok(());
    }
    Err(fail(format!(
        "{command} runs on Linux: start it inside WSL2 (cargo xtask {command} ...)"
    )))
}

/// The one argument of `port-ack` and `fix-ack`.
fn tree<'a>(command: &str, args: &'a [String]) -> Result<&'a Path> {
    match args {
        [k] => Ok(Path::new(k)),
        _ => Err(usage(format!("{command} <folder of wsl-6.18 and ack-ports-6.6>"))),
    }
}
