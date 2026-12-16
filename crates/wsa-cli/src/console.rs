// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The console of the command-line mode of a GUI-subsystem executable: port of
//! `legacy/src/app/Console.{h,cpp}`.
//!
//! - stdout / stderr redirected to a file or a pipe (`> log.txt`, `| findstr`, ssh without a
//!   terminal): written there as UTF-8 with CRLF line ends, nothing is attached;
//! - otherwise the console of the parent process is attached (cmd, PowerShell, Windows Terminal,
//!   an ssh session with a terminal) and written with `WriteConsoleW`;
//! - started without any console (a shortcut with arguments): a console is allocated and kept
//!   open until a key is pressed.
//!
//! The shell does not wait for a GUI-subsystem program, so when the parent console was attached a
//! synthetic Enter is queued at the end: the prompt is redrawn below the output.
#![allow(unsafe_code)]

use crate::output::{Level, Output, crlf, progress_line, status_line};
use std::os::windows::io::{AsRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_CHAR, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType,
    OPEN_EXISTING, WriteFile,
};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole, CONSOLE_MODE, CONSOLE_SCREEN_BUFFER_INFO,
    ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, FlushConsoleInputBuffer, FreeConsole, GetConsoleMode,
    GetConsoleScreenBufferInfo, GetStdHandle, INPUT_RECORD, KEY_EVENT, ReadConsoleInputW, STD_ERROR_HANDLE,
    STD_OUTPUT_HANDLE, SetConsoleMode, SetConsoleTitleW, WriteConsoleInputW, WriteConsoleW,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW, VK_RETURN};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    None,
    Console,
    Redirected,
}

fn kind_of(h: HANDLE) -> Kind {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return Kind::None;
    }
    // SAFETY: GetFileType accepts any handle value and fails cleanly for invalid ones.
    match unsafe { GetFileType(h) } {
        FILE_TYPE_DISK | FILE_TYPE_PIPE => Kind::Redirected,
        FILE_TYPE_CHAR => {
            let mut mode: CONSOLE_MODE = 0;
            // Real consoles answer GetConsoleMode; NUL (e.g. from the MSI actions or `> NUL`) is a
            // redirected character device.
            // SAFETY: `mode` is a valid output location.
            if unsafe { GetConsoleMode(h, &raw mut mode) } != 0 {
                Kind::Console
            } else {
                Kind::Redirected
            }
        }
        _ => Kind::None,
    }
}

fn open_console(name: &str) -> Option<OwnedHandle> {
    let name = wsa_win::wide::to_wide_z(name);
    // SAFETY: `name` is NUL-terminated; no security attributes or template.
    let raw = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: CreateFileW returned INVALID_HANDLE_VALUE or a handle we own.
    unsafe { wsa_win::handle::owned_handle(raw) }
}

fn enter_record(down: bool) -> INPUT_RECORD {
    // SAFETY: INPUT_RECORD is plain data (a tagged union); all zeros is valid.
    let mut record: INPUT_RECORD = unsafe { std::mem::zeroed() };
    record.EventType = KEY_EVENT as u16;
    // SAFETY: MapVirtualKeyW takes plain values.
    let scan = unsafe { MapVirtualKeyW(u32::from(VK_RETURN), MAPVK_VK_TO_VSC) };
    record.Event.KeyEvent.bKeyDown = i32::from(down);
    record.Event.KeyEvent.wRepeatCount = 1;
    record.Event.KeyEvent.wVirtualKeyCode = VK_RETURN;
    record.Event.KeyEvent.wVirtualScanCode = scan as u16;
    record.Event.KeyEvent.uChar.UnicodeChar = u16::from(b'\r');
    record
}

/// Queues Enter in the attached console (conhost, Windows Terminal and ssh's ConPTY).
fn queue_enter() {
    let Some(input) = open_console("CONIN$") else { return };
    let keys = [enter_record(true), enter_record(false)];
    let mut written = 0u32;
    // SAFETY: `keys` holds two records; `written` is a valid output location.
    unsafe { WriteConsoleInputW(input.as_raw_handle(), keys.as_ptr(), 2, &raw mut written) };
}

fn wait_for_key() {
    let Some(input) = open_console("CONIN$") else { return };
    // SAFETY: a console input handle we own.
    unsafe { FlushConsoleInputBuffer(input.as_raw_handle()) };
    loop {
        // SAFETY: plain data, all zeros is valid.
        let mut record: INPUT_RECORD = unsafe { std::mem::zeroed() };
        let mut read = 0u32;
        // SAFETY: room for one record; `read` is a valid output location.
        if unsafe { ReadConsoleInputW(input.as_raw_handle(), &raw mut record, 1, &raw mut read) } == 0 || read == 0 {
            break;
        }
        // SAFETY: EventType says which union member is valid.
        if u32::from(record.EventType) == KEY_EVENT && unsafe { record.Event.KeyEvent.bKeyDown } != 0 {
            break;
        }
    }
}

fn window_width(h: HANDLE) -> Option<usize> {
    // SAFETY: plain data, all zeros is valid.
    let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is a valid output location; the call fails for a non-console handle.
    if unsafe { GetConsoleScreenBufferInfo(h, &raw mut info) } == 0 {
        return None;
    }
    usize::try_from(i32::from(info.srWindow.Right) - i32::from(info.srWindow.Left) + 1).ok()
}

#[derive(Clone, Copy)]
struct Stream {
    /// Not owned: a standard handle or `Console::conout`.
    handle: HANDLE,
    console: bool,
}

impl Stream {
    const NONE: Self = Self {
        handle: std::ptr::null_mut(),
        console: false,
    };
}

/// The real console (`WN::Cli::Console`). Restores the console state when dropped: keeps the last
/// progress bar, waits for a key in a console it allocated, or queues Enter in the parent's.
pub struct Console {
    out: Stream,
    err: Stream,
    /// Where progress bars go.
    bar: Stream,
    /// CONOUT$ when a console is attached or allocated.
    conout: Option<OwnedHandle>,
    /// Parent console: synthetic Enter at exit.
    attached: bool,
    /// Own console: wait for a key at exit.
    allocated: bool,
    vt: bool,
    progress_enabled: bool,
    progress_shown: bool,
    /// The 100 % line of a step is drawn once.
    progress_complete: bool,
    last_draw: u64,
    last_label: String,
}

impl std::fmt::Debug for Console {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Console")
            .field("attached", &self.attached)
            .field("allocated", &self.allocated)
            .field("vt", &self.vt)
            .finish_non_exhaustive()
    }
}

impl Console {
    /// The console of the command line: attaches the parent's, or allocates one.
    #[must_use]
    pub fn new() -> Self {
        Self::with_allocation(true)
    }

    /// As [`Console::new`]; `allocate: false` never opens a console window of its own (the modes
    /// that run without one: the background host, the folder server).
    #[must_use]
    pub fn with_allocation(allocate: bool) -> Self {
        let mut c = Self {
            out: Stream::NONE,
            err: Stream::NONE,
            bar: Stream::NONE,
            conout: None,
            attached: false,
            allocated: false,
            vt: false,
            progress_enabled: true,
            progress_shown: false,
            progress_complete: false,
            last_draw: 0,
            last_label: String::new(),
        };
        // SAFETY: GetStdHandle takes a constant and returns a handle (possibly null / invalid).
        let (out, err) = unsafe { (GetStdHandle(STD_OUTPUT_HANDLE), GetStdHandle(STD_ERROR_HANDLE)) };
        if kind_of(out) == Kind::Redirected {
            c.out.handle = out;
        }
        if kind_of(err) == Kind::Redirected {
            c.err.handle = err;
        }
        if c.out.handle.is_null() || c.err.handle.is_null() {
            // SAFETY: a plain call without pointers.
            if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0 {
                c.attached = true;
            } else if allocate && c.out.handle.is_null() && c.err.handle.is_null() {
                // SAFETY: a plain call without arguments.
                c.allocated = unsafe { AllocConsole() } != 0;
            }
            if c.attached || c.allocated {
                c.conout = open_console("CONOUT$");
            }
            if let Some(conout) = &c.conout {
                let h = conout.as_raw_handle();
                if c.out.handle.is_null() {
                    c.out = Stream {
                        handle: h,
                        console: true,
                    };
                }
                if c.err.handle.is_null() {
                    c.err = Stream {
                        handle: h,
                        console: true,
                    };
                }
                let mut mode: CONSOLE_MODE = 0;
                // SAFETY: `h` is our CONOUT$ handle; `mode` is a valid output location.
                if unsafe { GetConsoleMode(h, &raw mut mode) } != 0 {
                    // SAFETY: as above.
                    c.vt = unsafe {
                        SetConsoleMode(h, mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING)
                    } != 0;
                }
            }
        }
        if c.out.handle.is_null() {
            c.out = c.err;
        }
        if c.err.handle.is_null() {
            c.err = c.out;
        }
        // Progress belongs on a terminal. Without one it goes to stdout with the status lines, so
        // the two cannot be reordered (ssh without a terminal carries stdout and stderr apart).
        c.bar = if c.err.console { c.err } else { c.out };
        // Colour only when stdout itself is the console: never escape codes in a file or a pipe.
        c.vt = c.vt && c.out.console;
        if c.allocated {
            let title = wsa_win::wide::to_wide_z(crate::APP_TITLE);
            // SAFETY: NUL-terminated title.
            unsafe { SetConsoleTitleW(title.as_ptr()) };
        }
        c
    }

    /// Whether anything can be written: a console or a redirected stream.
    #[must_use]
    pub fn has_output(&self) -> bool {
        !self.out.handle.is_null()
    }

    fn write(s: Stream, text: &str) {
        if s.handle.is_null() || text.is_empty() {
            return;
        }
        let mut written = 0u32;
        if s.console {
            let wide: Vec<u16> = text.encode_utf16().collect();
            for chunk in wide.chunks(u32::MAX as usize) {
                // SAFETY: `chunk` is valid for its length; `written` is a valid output location.
                unsafe {
                    WriteConsoleW(
                        s.handle,
                        chunk.as_ptr().cast(),
                        chunk.len() as u32,
                        &raw mut written,
                        std::ptr::null(),
                    )
                };
            }
            return;
        }
        // Files and pipes get UTF-8 with CRLF line ends (cmd, findstr and Notepad all expect them).
        let utf8 = crlf(text);
        for chunk in utf8.as_bytes().chunks(u32::MAX as usize) {
            // SAFETY: `chunk` is valid for its length; synchronous write, no OVERLAPPED.
            unsafe {
                WriteFile(
                    s.handle,
                    chunk.as_ptr(),
                    chunk.len() as u32,
                    &raw mut written,
                    std::ptr::null_mut(),
                )
            };
        }
    }

    fn width(&self) -> usize {
        if self.bar.console
            && let Some(w) = window_width(self.bar.handle)
        {
            return w.clamp(40, 200);
        }
        80
    }

    fn clear_progress_line(&mut self) {
        if !self.progress_shown {
            return;
        }
        self.progress_shown = false;
        if self.bar.console {
            let blank = format!("\r{}\r", " ".repeat(self.width() - 1));
            Self::write(self.bar, &blank);
        } else {
            Self::write(self.bar, "\n");
        }
    }
}

impl Default for Console {
    fn default() -> Self {
        Self::new()
    }
}

impl Output for Console {
    fn out(&mut self, text: &str) {
        self.clear_progress_line();
        Self::write(self.out, text);
    }

    fn err(&mut self, text: &str) {
        self.clear_progress_line();
        Self::write(self.err, text);
    }

    fn status(&mut self, level: Level, text: &str) {
        let line = status_line(level, text, self.vt);
        if level == Level::Error {
            self.err(&line);
        } else {
            self.out(&line);
        }
    }

    fn progress(&mut self, label: &str, fraction: f64, detail: &str) {
        if !self.progress_enabled {
            return;
        }
        if self.last_label != label {
            self.end_progress();
            label.clone_into(&mut self.last_label);
            self.progress_complete = false;
        }
        // A terminal gets ~10 redraws per second, a pipe or file one line per second at most.
        // SAFETY: no arguments.
        let now = unsafe { GetTickCount64() };
        let complete = fraction >= 1.0;
        if complete && self.progress_complete {
            return;
        }
        let interval = if self.bar.console { 100 } else { 1000 };
        if !complete && now.wrapping_sub(self.last_draw) < interval {
            return;
        }
        self.last_draw = now;
        self.progress_complete = complete;
        let width = if self.bar.console { self.width() } else { 120 };
        let line = progress_line(label, fraction, detail, width, self.vt);
        if self.bar.console {
            Self::write(self.bar, &format!("\r{line}"));
            self.progress_shown = true;
        } else {
            Self::write(self.bar, &format!("{line}\n"));
        }
    }

    fn end_progress(&mut self) {
        if self.progress_shown && self.bar.console {
            Self::write(self.bar, "\n");
            self.progress_shown = false;
        }
        self.last_label.clear();
        self.last_draw = 0;
    }

    fn set_progress_enabled(&mut self, enabled: bool) {
        self.progress_enabled = enabled;
    }

    fn color(&self) -> bool {
        self.vt
    }

    fn columns(&self) -> usize {
        if self.out.console {
            window_width(self.out.handle).unwrap_or(0)
        } else {
            0
        }
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        self.end_progress();
        if self.allocated {
            self.out("\nPress any key to close this window.");
            wait_for_key();
        } else if self.attached {
            queue_enter();
        }
        self.conout = None;
        if self.attached || self.allocated {
            // SAFETY: detaches the console this object attached or allocated.
            unsafe { FreeConsole() };
        }
    }
}
