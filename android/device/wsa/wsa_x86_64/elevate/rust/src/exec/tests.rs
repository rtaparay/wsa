// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A fake Android, a folder for a test, and the tests of running commands.

use std::path::PathBuf;
use std::sync::Mutex;

use super::*;

type OnRun<'a> = Box<dyn Fn(&[&str], &mut Vec<u8>) -> i32 + Sync + 'a>;

/// An Android that finished starting and whose commands succeed without output.
pub(crate) struct Fake<'a> {
    pub booted: bool,
    pub properties: Vec<(String, String)>,
    pub on_run: Option<OnRun<'a>>,
    pub google: Option<GoogleAnswer>,
    pub commands: Mutex<Vec<String>>,
}

impl Default for Fake<'_> {
    fn default() -> Self {
        Self {
            booted: true,
            properties: Vec::new(),
            on_run: None,
            google: None,
            commands: Mutex::default(),
        }
    }
}

impl<'a> Fake<'a> {
    /// One whose commands run `run`: the arguments and the output to append to; the exit code.
    pub(crate) fn on_run(run: impl Fn(&[&str], &mut Vec<u8>) -> i32 + Sync + 'a) -> Self {
        Self {
            on_run: Some(Box::new(run)),
            ..Self::default()
        }
    }

    /// The commands that ran.
    pub(crate) fn commands(&self) -> Vec<String> {
        self.commands.lock().unwrap().clone()
    }
}

impl System for Fake<'_> {
    fn run(&self, args: &[&[u8]], output: &mut Vec<u8>, _limit: usize) -> i32 {
        let args: Vec<_> = args.iter().map(|arg| String::from_utf8_lossy(arg)).collect();
        let args: Vec<&str> = args.iter().map(|arg| &**arg).collect();
        self.commands.lock().unwrap().push(args.join(" "));
        self.on_run.as_ref().map_or(0, |run| run(&args, output))
    }

    fn wait_for_property(&self, _: &str, _: &str, _: Option<Duration>) -> bool {
        self.booted
    }

    fn property(&self, name: &str) -> String {
        self.properties
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }

    fn wait_for_system_app(&self) {}

    fn google_answer(&self) -> Option<GoogleAnswer> {
        self.google.clone()
    }
}

/// A folder for one test, removed with it.
pub(crate) struct Folder {
    pub path: PathBuf,
}

impl Folder {
    pub(crate) fn new(name: &str) -> Self {
        let path = PathBuf::from(format!("/tmp/wsa-elevate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn runs_programs() {
    let android = Android {
        wait_for_system_app: || {},
        google_answer: || None,
    };
    let sh = |script: &'static [u8]| [&b"/bin/sh"[..], b"-c", script];
    let mut output = b"before ".to_vec();
    assert_eq!(android.run(&sh(b"echo out; echo err >&2; exit 7"), &mut output, 100), 7);
    assert_eq!(output, b"before out\nerr\n");
    // Nothing of this process but the descriptors 0, 1 and 2 reaches it (ls opens the fourth), and
    // of its environment only a fixed PATH.
    output.clear();
    let _open = std::fs::File::open("/proc/self/stat").unwrap();
    let script = b"PATH=/bin:/usr/bin; ls /proc/self/fd | wc -l; tr '\\0' '\\n' < /proc/$$/environ";
    assert_eq!(android.run(&sh(script), &mut output, 1000), 0);
    assert_eq!(String::from_utf8_lossy(&output), "4\nPATH=/system/bin:/system/xbin\n");
    output.clear();
    let script = b"i=0; while [ $i -lt 2000 ]; do echo 0123456789; i=$((i+1)); done";
    assert_eq!(android.run(&sh(script), &mut output, 5000), 0);
    assert!((5000..6024).contains(&output.len()), "{}", output.len());
    assert_eq!(android.run(&[b"/no/such/program"], &mut output, 100), 127);
    assert_eq!(android.run(&[b"/bin/true", b"a\0b"], &mut output, 100), -1);
    assert_eq!(android.run(&sh(b"kill -9 $$"), &mut output, 100), -1);
}
