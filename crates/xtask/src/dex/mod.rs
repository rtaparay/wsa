// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Binary analysis and patches: `dexcompat`, `split-classes` and `patch-ndk-translation` (ports of the
//! Python programs of `android/tools`).

mod compat;
mod model;
pub mod ndk_translation;
mod split;
#[cfg(test)]
mod tests;

use crate::error::{Result, usage};
use std::path::Path;

/// The commands of this group, for `cargo xtask help`.
pub const HELP: &str = "\
cargo xtask dexcompat <tree_root> <out_dir> [new_version]
    What Microsoft's WSA code (built for Android 13) uses that a newer Android no longer has:
    compat_report_<new_version>.txt and .json, and framework_hooks_a13.txt. The trees are
    <tree_root>/{a13,aNN}/{system,system_ext,product}/... and <tree_root>/{a13,aNN}/apex/<name>/;
    new_version is a14 if not given. With AAPT2=<path of aapt2> it dumps the resource tables of
    framework-res itself.

cargo xtask split-classes <app.apk> <app-dex2jar.jar> <out_prefix> [support_prefix ...]
    Splits the Microsoft classes of a WSA app: those that only use the framework go to
    <out_prefix>-binary.jar, those to recompile are listed in <out_prefix>-port.txt. support_prefix:
    more classes to copy as they are, such as com/google/protobuf/.

cargo xtask patch-ndk-translation <libndk_translation.so>
    Patches Google's ARM64 translator (x86_64-36_r07) in place: the patches it is missing, if it is
    the original or one from an older build. Any other file is an error.";

/// Runs `command` if it is one of this group.
pub fn command(command: &str, args: &[String]) -> Option<Result<()>> {
    let done = match command {
        "dexcompat" => match args {
            [root, out] => compat::run(root.as_ref(), out.as_ref(), "a14"),
            [root, out, new] => compat::run(root.as_ref(), out.as_ref(), new),
            _ => Err(usage("usage: dexcompat <tree_root> <out_dir> [new_version]")),
        },
        "split-classes" => match args {
            [apk, dex2jar, prefix, support @ ..] => split::run(apk.as_ref(), dex2jar.as_ref(), prefix, support),
            _ => Err(usage(
                "usage: split-classes <app.apk> <app-dex2jar.jar> <out_prefix> [support_prefix ...]",
            )),
        },
        "patch-ndk-translation" => match args {
            [file] => ndk_translation::patch_file(Path::new(file)),
            _ => Err(usage("usage: patch-ndk-translation <libndk_translation.so>")),
        },
        _ => return None,
    };
    Some(done.map(|text| println!("{text}")))
}
