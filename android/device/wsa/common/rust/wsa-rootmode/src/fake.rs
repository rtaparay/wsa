// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A stand-in for Android in the tests of `wsa-magisk` and `wsa-kernelsu`: a folder as `/`, and a
//! [`System`] that writes down what it is asked for and does what the steps need of it.

use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, io};

use crate::{files, Device, Outcome, System};

/// The fake Android. Its folder goes away with it.
pub struct Fake {
    root: PathBuf,
    abi: &'static str,
    calls: RefCell<Vec<String>>,
    failing: RefCell<Vec<&'static str>>,
}

impl Fake {
    /// An Android on the processor `abi` with an empty `/`. `name` tells the tests of a program
    /// apart.
    #[must_use]
    #[allow(clippy::missing_panics_doc)] // tests only
    pub fn new(name: &str, abi: &'static str) -> Self {
        let root = std::env::temp_dir().join(format!("wsa-fake-{}-{name}", std::process::id()));
        files::fresh_dir(&root).expect("a folder for the test");
        Self {
            root,
            abi,
            calls: RefCell::default(),
            failing: RefCell::default(),
        }
    }

    /// Runs a step; how it ended and what it asked for, with the paths as in Android.
    pub fn step(&self, step: fn(&Device<'_>, &str) -> Outcome, name: &str) -> (Result<(), String>, Vec<String>) {
        self.calls.borrow_mut().clear();
        let outcome = step(&Device::new(&self.root, self), name).map_err(|fail| self.shown(fail.why()));
        (outcome, self.calls.take())
    }

    /// What is asked for and begins with one of these fails from now on.
    pub fn fail(&self, calls: &[&'static str]) {
        *self.failing.borrow_mut() = calls.to_vec();
    }

    /// Where `path` is.
    #[must_use]
    pub fn at(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    /// Writes a file and its folders.
    #[allow(clippy::missing_panics_doc)] // tests only
    pub fn write(&self, path: &str, content: &str) {
        let file = self.at(path);
        fs::create_dir_all(file.parent().expect("a file has a folder")).expect("its folder");
        fs::write(file, content).expect("a file of the test");
    }

    /// The text of a file, or `None` without it.
    #[must_use]
    pub fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.at(path)).ok()
    }

    /// Writes an APK that this `unzip` understands: a line `<name> <content>` per file.
    pub fn write_apk(&self, path: &str, files: &[(&str, &str)]) {
        let lines: String = files
            .iter()
            .map(|(name, content)| format!("{name} {content}\n"))
            .collect();
        self.write(path, &lines);
    }

    fn shown(&self, text: &str) -> String {
        text.replace(&*self.root.to_string_lossy(), "")
    }

    /// Writes the call down; whether it works.
    fn called(&self, call: &str) -> bool {
        let call = self.shown(call);
        let works = !self.failing.borrow().iter().any(|failing| call.starts_with(failing));
        self.calls.borrow_mut().push(call);
        works
    }

    fn result(&self, call: &str) -> io::Result<()> {
        if self.called(call) {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(libc::EPERM))
        }
    }

    /// `unzip -o -q -j <apk> <pattern> -d <folder>` for names with at most one `*`.
    fn unzip(arguments: &[&OsStr]) -> bool {
        let [_, _, _, apk, pattern, _, folder] = arguments else {
            return false;
        };
        let pattern = pattern.to_string_lossy();
        let (start, end) = pattern.split_once('*').unwrap_or((&pattern, ""));
        let Ok(files) = fs::read_to_string(apk) else {
            return false;
        };
        let mut found = false;
        for (name, content) in files.lines().filter_map(|line| line.split_once(' ')) {
            let matches = if pattern.contains('*') {
                name.starts_with(start) && name.ends_with(end)
            } else {
                name == pattern
            };
            if matches {
                let file = name.rsplit('/').next().unwrap_or(name);
                found |= fs::write(Path::new(folder).join(file), content).is_ok();
            }
        }
        found
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = files::remove_dir(&self.root);
    }
}

fn text(command: &Command) -> String {
    let mut out = String::new();
    for (name, value) in command.get_envs() {
        let value = value.unwrap_or_default().to_string_lossy();
        out += &format!("{}={value} ", name.to_string_lossy());
    }
    out += &command.get_program().to_string_lossy();
    for argument in command.get_args() {
        out += " ";
        out += &argument.to_string_lossy();
    }
    out
}

impl System for Fake {
    fn abi(&self) -> String {
        self.abi.to_owned()
    }

    fn run(&self, command: &mut Command) -> bool {
        let works = self.called(&text(command));
        if command.get_program() == "unzip" {
            let arguments: Vec<&OsStr> = command.get_args().collect();
            return works && Self::unzip(&arguments);
        }
        works
    }

    /// The program's own text is its answer.
    fn output(&self, command: &mut Command) -> Option<Vec<u8>> {
        self.called(&text(command))
            .then(|| fs::read(command.get_program()).ok())?
    }

    fn mount_tmpfs(&self, source: &str, target: &Path) -> io::Result<()> {
        self.result(&format!("mount tmpfs {source} {}", target.display()))
    }

    fn make_private(&self, target: &Path) -> io::Result<()> {
        self.result(&format!("make private {}", target.display()))
    }

    fn load_module(&self, module: &Path) -> io::Result<()> {
        self.result(&format!("load {}", module.display()))?;
        self.write("/proc/modules", "other 1 0\nkernelsu 1 0\n");
        Ok(())
    }

    fn sync(&self) {
        self.called("sync");
    }
}
