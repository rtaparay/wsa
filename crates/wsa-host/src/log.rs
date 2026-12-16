// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The host's log (`Bt::LogLine` of `legacy/src/bluetooth/Log.{h,cpp}`, the destination of every
//! line `legacy/src/host/` writes): timestamped lines to the console and to
//! `%LOCALAPPDATA%\WSA-Rust\bluetooth.log`; past 2 MB it becomes `bluetooth.old.log` (the one before
//! is dropped) and a new one starts. Thread-safe: every bridge logs from its own threads.
//!
//! [`line`] is what [`crate::install_hooks`] gives to `wsa-core`, `wsa-bridges` and `wsa-hyperv`, so
//! the whole app has one log, as the C++.
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, RwLock};

/// The host runs for weeks: past this size the log is rotated (`kRotateBytes`).
pub const ROTATE_BYTES: u64 = 2 * 1024 * 1024;
/// The log, in [`wsa_core::paths::log_folder`].
pub const FILE_NAME: &str = "bluetooth.log";
/// The log before it.
pub const OLD_FILE_NAME: &str = "bluetooth.old.log";

/// FILE_SHARE_READ | FILE_SHARE_WRITE (`_SH_DENYNO`): the window opens the log while the host
/// writes it, but nobody renames it under a process that has it open.
const SHARE: u32 = 3;

/// Where the lines go instead of the console (`SetLogSink`), without the line end.
pub type Sink = fn(&str);

static SINK: RwLock<Option<Sink>> = RwLock::new(None);
static LOG: Mutex<Option<LogFile>> = Mutex::new(None);

/// Sends the lines to `sink` instead of the standard output (`None`: there again). The file gets
/// them either way.
pub fn set_sink(sink: Option<Sink>) {
    *SINK.write().unwrap_or_else(PoisonError::into_inner) = sink;
}

/// `%LOCALAPPDATA%\WSA-Rust\bluetooth.log`.
#[must_use]
pub fn path() -> Option<PathBuf> {
    wsa_core::paths::log_folder().map(|folder| folder.join(FILE_NAME))
}

/// "[hh:mm:ss.mmm] text".
fn stamp((h, m, s, ms): (u16, u16, u16, u16), text: &str) -> String {
    format!("[{h:02}:{m:02}:{s:02}.{ms:03}] {text}")
}

/// Writes one line (`LogLine`).
pub fn line(text: &str) {
    let line = stamp(crate::sys::local_time(), text);
    let mut log = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(sink) = *SINK.read().unwrap_or_else(PoisonError::into_inner) {
        sink(&line);
    } else {
        // The background host has no console: nothing to do about a failure.
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}").and_then(|()| out.flush());
    }
    if cfg!(test) {
        return; // the tests leave the user's log alone
    }
    log.get_or_insert_with(|| LogFile::new(wsa_core::paths::log_folder(), ROTATE_BYTES))
        .write_line(&line);
}

/// The file with its rotation.
#[derive(Debug)]
struct LogFile {
    folder: Option<PathBuf>,
    rotate_at: u64,
    file: Option<File>,
    size: u64,
}

impl LogFile {
    fn new(folder: Option<PathBuf>, rotate_at: u64) -> Self {
        let mut log = Self {
            folder,
            rotate_at,
            file: None,
            size: 0,
        };
        log.open();
        log
    }

    fn open(&mut self) {
        self.file = self.folder.as_deref().and_then(open_log);
        self.size = self
            .file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map_or(0, |m| m.len());
    }

    fn write_line(&mut self, line: &str) {
        let Some(file) = &mut self.file else { return };
        // One write: lines of two processes do not mix.
        let _ = file.write_all(format!("{line}\n").as_bytes());
        self.size += line.len() as u64 + 1;
        if self.size > self.rotate_at {
            self.rotate();
        }
    }

    /// Another process may hold the log open (the window, a second host while one starts): then
    /// the rename fails and this one writes on, trying again after another `rotate_at` bytes.
    fn rotate(&mut self) {
        let Some(folder) = self.folder.clone() else { return };
        self.file = None; // closed before it is renamed
        let moved = std::fs::rename(folder.join(FILE_NAME), folder.join(OLD_FILE_NAME)).is_ok();
        self.open();
        if !moved {
            self.size = 0;
        }
    }
}

fn open_log(folder: &Path) -> Option<File> {
    std::fs::create_dir_all(folder).ok()?;
    OpenOptions::new()
        .append(true)
        .create(true)
        .share_mode(SHARE)
        .open(folder.join(FILE_NAME))
        .ok()
}

/// [`line`] with `format!` arguments (`Bt::Log`).
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::log::line(&format!($($arg)*))
    };
}
pub(crate) use log;

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);
    impl Folder {
        fn new(tag: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("wsa-host-log-{}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            Self(folder)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn line_format() {
        assert_eq!(stamp((7, 5, 9, 42), "host: started"), "[07:05:09.042] host: started");
    }

    #[test]
    fn rotates_past_the_limit_and_appends() {
        let folder = Folder::new("rotate");
        let (log, old) = (folder.0.join(FILE_NAME), folder.0.join(OLD_FILE_NAME));
        let mut file = LogFile::new(Some(folder.0.clone()), 10);
        file.write_line("12345");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "12345\n");
        drop(file);
        let mut file = LogFile::new(Some(folder.0.clone()), 10); // the size counts from the file
        file.write_line("abcd");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "12345\nabcd\n");
        file.write_line("new");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "new\n");
    }

    #[test]
    fn a_log_held_open_elsewhere_is_written_on() {
        let folder = Folder::new("held");
        let mut file = LogFile::new(Some(folder.0.clone()), 10);
        let held = open_log(&folder.0).unwrap();
        file.write_line("0123456789");
        file.write_line("next");
        drop(held);
        assert!(!folder.0.join(OLD_FILE_NAME).exists());
        assert_eq!(
            std::fs::read_to_string(folder.0.join(FILE_NAME)).unwrap(),
            "0123456789\nnext\n"
        );
        LogFile::new(None, 10).write_line("nowhere");
    }
}
