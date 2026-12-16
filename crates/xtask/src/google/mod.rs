// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the image takes from elsewhere: `gms`, `integrate-play`, `extract-images` and `stock-initrd`
//! (ports of the scripts of those names in `android/tools`).

mod badging;
mod emulator;
mod files;
mod gms;
mod gzip;
mod images;
mod initrd;
mod play;
mod run;
mod sha1;
mod xml;

use crate::error::{Result, fail, usage};

/// The commands of this group, for `cargo xtask help`.
pub const HELP: &str = "\
cargo xtask gms <aosp_dir> [work_dir] [x86_64|arm64]
    Prepares vendor/gapps, vendor/ndk_translation and vendor/google_apps (arm64:
    vendor/google_apps_arm64) for the Google Play products, from MindTheGapps and Google's emulator
    images. Needs curl, git and AOSP's host tools (m lpunpack fsck.erofs aapt2). The work folder is
    ~/gapps unless given. Linux.

cargo xtask integrate-play <aosp_dir> <collected_dir>
    The Google apps collected from Google Play (cargo xtask collect-play) as vendor/google_apps/play,
    checked against play-apps.json and the image's versions. Needs AOSP's host tools (m aapt2 zipalign)
    and apksigner. Linux.

cargo xtask extract-images <inputs_dir> <work_dir>
    WSA's partitions (<inputs_dir>/wsa-2407-a13-pkg/*.vhdx), the AOSP GSIs (<inputs_dir>/aosp<N>-gsi/*.zip)
    and their APEX payloads as folders under <work_dir>/tree. Needs qemu-img and debugfs. Linux.

cargo xtask stock-initrd <initrd.img in> <initrd.img out>
    Microsoft's original initrd (a single /init) from a WSABuilds or MagiskOnWSA one.";

/// Runs `command` if it is one of this group.
pub fn command(command: &str, args: &[String]) -> Option<Result<()>> {
    Some(match command {
        "gms" => gms::command(args),
        "integrate-play" => play::command(args),
        "extract-images" => images::command(args),
        "stock-initrd" => initrd::command(args),
        _ => return None,
    })
}

/// The arguments of a command without options: at least `least`, at most `most`.
fn positional<'a>(args: &'a [String], least: usize, most: usize, help: &str) -> Result<Vec<&'a str>> {
    let wrong = |why: String| Err(usage(format!("{why}\nUsage: cargo xtask {help}")));
    if let Some(option) = args.iter().find(|arg| arg.starts_with("--")) {
        return wrong(format!("unknown argument {option}"));
    }
    if args.len() < least || args.len() > most || args[..least].iter().any(String::is_empty) {
        return wrong("wrong number of arguments".to_owned());
    }
    Ok(args.iter().map(String::as_str).collect())
}

/// An AOSP tree and the images' trees need Linux: links, permissions, names that differ only in case,
/// and Linux programs.
fn only_on_linux(command: &str) -> Result<()> {
    if cfg!(target_os = "linux") {
        return Ok(());
    }
    Err(fail(format!("{command} runs on Linux (on Windows, in WSL)")))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    /// A folder of its own for a test, removed at the end.
    #[derive(Debug)]
    pub struct Folder(pub PathBuf);

    impl Folder {
        pub fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn counts_the_arguments() {
        let args = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
        let given = args(&["a", "b"]);
        assert_eq!(super::positional(&given, 1, 3, "x").unwrap(), ["a", "b"]);
        for wrong in [&[][..], &["a"], &["a", ""], &["a", "b", "c"], &["a", "--b"]] {
            assert_eq!(super::positional(&args(wrong), 2, 2, "x").unwrap_err().code, 2);
        }
    }
}
