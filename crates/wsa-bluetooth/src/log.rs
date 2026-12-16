// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The host's log, ported from `legacy/src/bluetooth/Log.{h,cpp}` (`Bt::LogLine`, `LogFolder`,
//! `SetLogSink`): timestamped lines to the console (or a sink the CLI installs) and to
//! `%LOCALAPPDATA%\WSA-Rust\bluetooth.log`; past 2 MB the file becomes `bluetooth.old.log` (the
//! one before is dropped) and a new one starts. Thread-safe: the bridge logs from the session
//! thread, the link workers and WinRT callbacks.
//!
//! In the C++ this was the background host's one log, which every bridge wrote to. The Rust app
//! routes the other crates' lines through their hooks (`wsa_core::hooks::set_log_sink`,
//! `wsa_hyperv::set_log_sink`, `wsa_bridges::set_log_sink`); [`write`] is the function to install
//! there, and [`install_hooks`] installs it in the hooks of the crates this one depends on.
//! `hex` of `Log.cpp` is `wsa_bt_stack::log::hex`.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, RwLock};

/// Past this size the log is rotated (`kRotateBytes`).
pub const ROTATE_BYTES: u64 = 2 * 1024 * 1024;
/// The log file in [`log_folder`].
pub const FILE_NAME: &str = "bluetooth.log";
/// The previous log, replaced at each rotation.
pub const OLD_FILE_NAME: &str = "bluetooth.old.log";

/// A sink for the lines besides the file (the CLI's console); without one they go to stdout.
pub type Sink = Box<dyn Fn(&str) + Send + Sync>;

static SINK: RwLock<Option<Sink>> = RwLock::new(None);
static FILE: Mutex<Option<LogFile>> = Mutex::new(None);

/// `%LOCALAPPDATA%\WSA-Rust` (`Bt::LogFolder`): the host's logs, removed by "Remove everything".
#[must_use]
pub fn log_folder() -> Option<PathBuf> {
    wsa_core::paths::log_folder()
}

/// Where the lines go besides the log file (`SetLogSink`); `None` prints them to stdout.
pub fn set_sink(sink: Option<Sink>) {
    *SINK.write().unwrap_or_else(PoisonError::into_inner) = sink;
}

/// Installs [`write`] as the log of `wsa-core` and `wsa-hyperv` (`Guest::Serve` logs there), as
/// the C++ host had one log for everything.
pub fn install_hooks() {
    wsa_core::hooks::set_log_sink(Some(write));
    wsa_hyperv::set_log_sink(Some(write));
}

/// "[hh:mm:ss.mmm] text" (`LogLine`'s format, without the line end).
#[must_use]
pub fn stamp(time: (u16, u16, u16, u16), text: &str) -> String {
    let (h, m, s, ms) = time;
    format!("[{h:02}:{m:02}:{s:02}.{ms:03}] {text}")
}

/// One log line (`Bt::LogLine`): to the sink or stdout, and to the log file.
pub fn write(text: &str) {
    let line = stamp(crate::sys::local_time(), text);
    {
        let sink = SINK.read().unwrap_or_else(PoisonError::into_inner);
        match sink.as_ref() {
            Some(sink) => sink(&line),
            None => {
                let mut out = std::io::stdout().lock();
                let _ = writeln!(out, "{line}");
                let _ = out.flush();
            }
        }
    }
    let mut file = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    if file.is_none() {
        let Some(folder) = log_folder() else { return };
        *file = Some(LogFile::new(folder, ROTATE_BYTES));
    }
    if let Some(file) = file.as_mut() {
        file.write_line(&line);
    }
}

/// The log file with its rotation (`OpenLog`, `LogFile`, `Rotate`).
#[derive(Debug)]
pub struct LogFile {
    folder: PathBuf,
    rotate_at: u64,
    file: Option<File>,
    size: u64,
    opened: bool,
}

impl LogFile {
    /// A log in `folder`, rotated past `rotate_at` bytes; opened at the first line.
    #[must_use]
    pub fn new(folder: PathBuf, rotate_at: u64) -> Self {
        Self {
            folder,
            rotate_at,
            file: None,
            size: 0,
            opened: false,
        }
    }

    fn open(&mut self) {
        self.file = open_log(&self.folder);
        self.size = self
            .file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .map_or(0, |m| m.len());
    }

    /// Appends `line` and a line end; rotates past the size limit.
    pub fn write_line(&mut self, line: &str) {
        if !self.opened {
            self.opened = true;
            self.open();
        }
        let Some(file) = self.file.as_mut() else { return };
        let mut bytes = Vec::with_capacity(line.len() + 1);
        bytes.extend_from_slice(line.as_bytes());
        bytes.push(b'\n');
        let _ = file.write_all(&bytes);
        let _ = file.flush();
        self.size += bytes.len() as u64;
        if self.size > self.rotate_at {
            self.rotate();
        }
    }

    /// Another process may hold the log open (the window, a second host while one starts): then
    /// the rename fails and this one writes on, trying again after another `rotate_at` bytes.
    fn rotate(&mut self) {
        self.file = None; // closed before it is renamed
        let moved = std::fs::rename(self.folder.join(FILE_NAME), self.folder.join(OLD_FILE_NAME)).is_ok();
        self.open();
        if !moved {
            self.size = 0;
        }
        // The C++ never tried again once the new file could not be opened: the log stopped for
        // good. The next line tries once more.
        if self.file.is_none() {
            self.opened = false;
        }
    }
}

/// Opens `bluetooth.log` for appending, shared (the window reads it while the bridge writes).
fn open_log(folder: &Path) -> Option<File> {
    std::fs::create_dir_all(folder).ok()?;
    OpenOptions::new()
        .append(true)
        .create(true)
        .open(folder.join(FILE_NAME))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("wsa-bluetooth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn lines_are_stamped() {
        assert_eq!(stamp((7, 5, 3, 9), "scan: started"), "[07:05:03.009] scan: started");
    }

    #[test]
    fn the_log_rotates_past_its_size() {
        let folder = temp_folder("rotate");
        let mut log = LogFile::new(folder.join("WSA-Rust"), 64);
        for i in 0..5 {
            log.write_line(&format!("line {i} with some text"));
        }
        let current = std::fs::read_to_string(folder.join("WSA-Rust").join(FILE_NAME)).unwrap();
        let old = std::fs::read_to_string(folder.join("WSA-Rust").join(OLD_FILE_NAME)).unwrap();
        // 22 bytes a line: the third line crosses 64 bytes, so lines 0-2 went to the old log.
        assert_eq!(
            old,
            "line 0 with some text\nline 1 with some text\nline 2 with some text\n"
        );
        assert_eq!(current, "line 3 with some text\nline 4 with some text\n");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn an_existing_log_counts_towards_the_limit() {
        let folder = temp_folder("append");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(FILE_NAME), vec![b'x'; 60]).unwrap();
        let mut log = LogFile::new(folder.clone(), 64);
        log.write_line("abcdef");
        assert!(folder.join(OLD_FILE_NAME).exists());
        assert_eq!(std::fs::read_to_string(folder.join(FILE_NAME)).unwrap(), "");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
