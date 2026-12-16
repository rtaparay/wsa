// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What commands write to: the interface of `WN::Cli::Console` (`legacy/src/app/Console.h`) as a
//! trait, the formatting parts of `legacy/src/app/Console.cpp` that need no console (status tags,
//! the progress line, CRLF for files and pipes), and [`Capture`], which records the output for
//! tests.

/// `WN::Level` (`legacy/src/support/Common.h`): the kind of a status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// `[INFO]`, grey.
    Info,
    /// `[ OK ]`, green.
    Success,
    /// `[WARN]`, yellow.
    Warning,
    /// `[FAIL]`, bright red; written to stderr.
    Error,
}

/// The console of the command line (`WN::Cli::Console`).
pub trait Output {
    /// Text to stdout (`Out`).
    fn out(&mut self, text: &str);
    /// Text to stderr (`Err`).
    fn err(&mut self, text: &str);
    /// `Line`: the text, then a line end, written as two pieces like the C++.
    fn line(&mut self, text: &str) {
        self.out(text);
        self.out("\n");
    }
    /// `Status`: `"[ OK ] text"` lines; errors go to stderr.
    fn status(&mut self, level: Level, text: &str);
    /// `Progress`: a one-line progress bar, redrawn in place on a console.
    fn progress(&mut self, label: &str, fraction: f64, detail: &str);
    /// `EndProgress`: keeps the last bar and moves to a new line.
    fn end_progress(&mut self);
    /// `set_progress_enabled` (`--no-progress`).
    fn set_progress_enabled(&mut self, enabled: bool);
    /// `color()`: stdout is a console with VT sequences.
    fn color(&self) -> bool;
    /// `Columns()`: the width of the console window stdout writes to; 0 for a file or a pipe.
    fn columns(&self) -> usize;
}

/// The text `Status` writes for `level`, coloured or plain.
#[must_use]
pub fn status_line(level: Level, text: &str, vt: bool) -> String {
    let (tag, color) = match level {
        Level::Info => ("[INFO]", "\x1b[90m"),
        Level::Success => ("[ OK ]", "\x1b[32m"),
        Level::Warning => ("[WARN]", "\x1b[33m"),
        Level::Error => ("[FAIL]", "\x1b[91m"),
    };
    if vt {
        format!("{color}{tag}\x1b[0m {text}\n")
    } else {
        format!("{tag} {text}\n")
    }
}

/// What a file or a pipe receives from one write (`Console::Write`): every `\n` not already
/// preceded by `\r` within this piece gets one (cmd, findstr and Notepad expect CRLF).
#[must_use]
pub fn crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if c == '\n' && !out.ends_with('\r') {
            out.push('\r');
        }
        out.push(c);
    }
    out
}

/// Width of the label column of a progress line.
const LABEL: usize = 30;
/// Room reserved for `" 100%  1.07 GB / 1.07 GB  54.9 MB/s  ETA 1:02:03"`.
const TAIL: usize = 48;

/// The visible progress line of `Console::Progress` for a bar `width` columns wide (the console's
/// width, 120 for a file or a pipe), with the bar in WSA-Rust's red when `vt`. Fixed columns, so
/// consecutive lines in a pipe line up:
///
/// `"  [2/3] Downloading image           ██████░░░░  42%  480.2 MB / 1.07 GB  54.9 MB/s  ETA 0:12"`
///
/// Lengths count characters (the C++ counts UTF-16 units: the same for the BMP).
#[must_use]
pub fn progress_line(label: &str, fraction: f64, detail: &str, width: usize, vt: bool) -> String {
    let fraction = fraction.clamp(0.0, 1.0);
    let label_len = label.chars().count();
    let fitted: String = if label_len > LABEL {
        label.chars().take(LABEL - 1).chain(['\u{2026}']).collect()
    } else {
        label.to_owned()
    };
    let head: Vec<char> = format!("  {fitted:<LABEL$} ").chars().collect();
    let percent = (fraction * 100.0).floor() as i64;
    let tail: Vec<char> = format!(" {percent:>3}%  {detail}").chars().collect();
    let bar_width = (width as i64 - head.len() as i64 - TAIL as i64).clamp(10, 40) as usize;
    let filled = (fraction * bar_width as f64).round() as usize;
    let mut bar: Vec<char> = (0..bar_width)
        .map(|i| if i < filled { '\u{2588}' } else { '\u{2591}' })
        .collect();
    // A narrow console shortens the visible text - tail first, then the bar - before the colour
    // codes go around the bar, so the closing reset is never cut off.
    let mut shown_head = head;
    let mut shown_tail = tail;
    let total = shown_head.len() + bar.len() + shown_tail.len() + 1;
    let mut over = total.saturating_sub(width);
    for part in [&mut shown_tail, &mut bar, &mut shown_head] {
        let cut = over.min(part.len());
        part.truncate(part.len() - cut);
        over -= cut;
    }
    let bar: String = bar.into_iter().collect();
    let mut line: String = shown_head.into_iter().collect();
    if vt && !bar.is_empty() {
        line.push_str("\x1b[38;2;215;10;83m");
        line.push_str(&bar);
        line.push_str("\x1b[0m");
    } else {
        line.push_str(&bar);
    }
    line.extend(shown_tail);
    line
}

/// Records what a command writes: stdout and stderr apart, status lines plain, progress calls
/// as `"label|fraction|detail"` entries. For tests (and for a GUI that shows the output later).
#[derive(Debug, Clone, Default)]
pub struct Capture {
    /// Everything written to stdout.
    pub out: String,
    /// Everything written to stderr.
    pub err: String,
    /// Each `progress` call, when progress is enabled.
    pub progress: Vec<String>,
    /// `columns()`: 0 behaves as a file or a pipe (the help gets 100 columns).
    pub columns: usize,
    /// `color()`.
    pub color: bool,
    /// Whether progress is enabled (`set_progress_enabled`).
    pub progress_enabled: bool,
}

impl Capture {
    /// An empty capture that behaves as a redirected stdout: no colour, 0 columns.
    #[must_use]
    pub fn new() -> Self {
        Self {
            progress_enabled: true,
            ..Self::default()
        }
    }
}

impl Output for Capture {
    fn out(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn err(&mut self, text: &str) {
        self.err.push_str(text);
    }

    fn status(&mut self, level: Level, text: &str) {
        let line = status_line(level, text, self.color);
        if level == Level::Error {
            self.err(&line);
        } else {
            self.out(&line);
        }
    }

    fn progress(&mut self, label: &str, fraction: f64, detail: &str) {
        if self.progress_enabled {
            self.progress.push(format!("{label}|{fraction}|{detail}"));
        }
    }

    fn end_progress(&mut self) {}

    fn set_progress_enabled(&mut self, enabled: bool) {
        self.progress_enabled = enabled;
    }

    fn color(&self) -> bool {
        self.color
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_tags() {
        assert_eq!(status_line(Level::Info, "a", false), "[INFO] a\n");
        assert_eq!(status_line(Level::Success, "a", false), "[ OK ] a\n");
        assert_eq!(status_line(Level::Warning, "a", false), "[WARN] a\n");
        assert_eq!(status_line(Level::Error, "a", false), "[FAIL] a\n");
        assert_eq!(status_line(Level::Success, "a", true), "\x1b[32m[ OK ]\x1b[0m a\n");
        assert_eq!(status_line(Level::Error, "a", true), "\x1b[91m[FAIL]\x1b[0m a\n");
    }

    #[test]
    fn crlf_per_write() {
        assert_eq!(crlf("a\nb\n"), "a\r\nb\r\n");
        assert_eq!(crlf("a\r\nb"), "a\r\nb");
        assert_eq!(crlf("\n"), "\r\n");
        assert_eq!(crlf("\n\n"), "\r\n\r\n");
        assert_eq!(crlf(""), "");
    }

    #[test]
    fn capture_routes_errors_to_stderr() {
        let mut c = Capture::new();
        c.line("x");
        c.status(Level::Error, "bad");
        c.status(Level::Info, "fyi");
        assert_eq!(c.out, "x\n[INFO] fyi\n");
        assert_eq!(c.err, "[FAIL] bad\n");
    }

    #[test]
    fn progress_line_for_a_pipe() {
        // 120 columns: head 33, bar clamp(120 - 33 - 48) = 39.
        let line = progress_line("Downloading image", 0.42, "480.2 MB / 1.07 GB", 120, false);
        let bar: String = "\u{2588}".repeat(16) + &"\u{2591}".repeat(23);
        assert_eq!(
            line,
            format!("  {:<30} {bar}  42%  480.2 MB / 1.07 GB", "Downloading image")
        );
    }

    #[test]
    fn progress_line_bounds() {
        let full = progress_line("x", 1.5, "", 200, false);
        assert!(full.contains(&"\u{2588}".repeat(40)) && full.ends_with(" 100%  "));
        let none = progress_line("x", -1.0, "", 80, false);
        assert!(none.contains(&"\u{2591}".repeat(10)) && none.ends_with("   0%  "));
        // A long label is cut to 29 characters and an ellipsis.
        let long = progress_line(&"L".repeat(40), 0.0, "", 120, false);
        assert!(long.starts_with(&format!("  {}\u{2026} ", "L".repeat(29))));
    }

    #[test]
    fn progress_line_narrow_cuts_tail_then_bar_and_keeps_the_reset() {
        let line = progress_line("Label", 0.5, "some detail text", 40, true);
        // 33 head + 10 bar + tail; width 40: the tail and 4 bar cells go.
        assert_eq!(
            line,
            format!(
                "  {:<30} \x1b[38;2;215;10;83m{}\x1b[0m",
                "Label",
                "\u{2588}".repeat(5) + "\u{2591}"
            )
        );
    }
}
