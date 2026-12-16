// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The keymapper's game window: the Android app's window in the foreground and the part of it that is
//! Android's. Port of `legacy/src/keymap/GameWindow.{h,cpp}`: what it is and how its caption is measured
//! are here, as plain logic; following the windows is in [`crate::watch`].
//!
//! WSA gives every monitor an Android display of its own, which covers it one to one: Android's display
//! pixels are the monitor's physical pixels from its top left corner (an app whose client area starts at
//! 291,161 on the primary monitor draws at 291,206 in Android, below WsaClient's 45-pixel caption at 144
//! DPI; one at 2411,300 on a second monitor that starts at 1920,0 draws at 491,345 on display 2).
//! WsaClient moves the app's task to the display of the monitor its window is on; the touchscreen
//! follows ([`crate::TouchLink::set_target`]). WsaClient draws that caption itself, inside the client
//! area; Android's part starts at the first row that hit-tests as client, which is asked of the window
//! (`WM_NCHITTEST`), not assumed: its height depends on DPI, on whether the window is maximized, and is
//! 0 in full screen.

use crate::geometry::Rect;

/// An Android app's window (`GameWindow`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameWindow {
    /// The window's handle (`HWND`).
    pub window: isize,
    /// The app's package: the window's class.
    pub package: String,
    /// Android's part, in physical screen pixels (less the monitor's corner: Android's).
    pub content: Rect,
    /// The whole client area, the same way.
    pub client: Rect,
    /// The monitor the window is on, the same way: WSA gives every monitor an Android display of its own
    /// (WsaTaskManager moves the task between them), the size of the monitor in pixels.
    pub monitor: Rect,
    /// The window's DPI.
    pub dpi: u32,
}

impl GameWindow {
    /// Android's part on its display, and the display's size.
    #[must_use]
    pub fn on_display(&self) -> (Rect, (i32, i32)) {
        (
            self.content.offset(-self.monitor.left, -self.monitor.top),
            (self.monitor.width(), self.monitor.height()),
        )
    }
}

/// An Android app's window class: its package name, letters, digits and _ in two or more parts
/// (`PackageLike` of `legacy/src/host/LastWindow.cpp`).
#[must_use]
pub fn package_like(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.contains('.')
        && name
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

/// One window at one size and DPI: what WsaClient's caption depends on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shape {
    pub window: isize,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
}

impl Shape {
    pub(crate) fn of(game: &GameWindow) -> Self {
        Self {
            window: game.window,
            width: game.client.width(),
            height: game.client.height(),
            dpi: game.dpi,
        }
    }
}

/// The last caption measured: its rows at the top of the client area.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Caption {
    pub of: Shape,
    pub rows: i32,
}

impl Caption {
    /// Takes the caption away from `game`'s content (its whole client area); false when this caption
    /// is not its own and must be measured. The game is in front already: until WsaClient tells, the
    /// caption is the one the window had before it was resized, or none.
    pub(crate) fn take_from(&self, game: &mut GameWindow) -> bool {
        let shape = Shape::of(game);
        if self.of == shape {
            game.content.top += self.rows;
            return true;
        }
        if self.of.window == shape.window && self.of.dpi == shape.dpi {
            game.content.top += self.rows.min(shape.height / 2);
        }
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Top,
    Middle,
    Search,
}

/// What the measurement needs next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Whether this row of the client area hit-tests as client.
    Ask(i32),
    /// The caption has this many rows.
    Done(i32),
}

/// The caption is measured by asking the window which rows hit-test as client (`WM_NCHITTEST`): the
/// frame's top edge, then the caption, then client to the bottom, so the first client row is looked for
/// in the upper half (a caption is never taller), some ten questions. They go out one at a time with
/// `SendMessageCallbackW` and the answers come back through the watch thread's messages: the thread
/// never waits for WsaClient. It also serves the keymapper's low-level hooks, which Windows removes
/// without a word when they do not answer in time, and a busy WsaClient used to make a measurement that
/// waited give the game up, the keyboard unhooked until the window moved again (#177).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Measure {
    /// What is measured.
    pub of: Shape,
    /// The questions' tag: answers to an older measurement are dropped.
    pub id: usize,
    /// When it began (`GetTickCount64`), for the log when WsaClient is slow.
    pub started: u64,
    phase: Phase,
    /// The search: this row is not client...
    low: i32,
    /// ...and this one is.
    high: i32,
    /// The row asked now.
    row: i32,
}

impl Measure {
    /// Begins with row 0.
    pub(crate) fn new(of: Shape, id: usize, started: u64) -> Self {
        Self {
            of,
            id,
            started,
            phase: Phase::Top,
            low: 0,
            high: of.height / 2,
            row: 0,
        }
    }

    /// The row asked last hit-tests as client or not (`Answer`).
    pub(crate) fn answer(&mut self, client: bool) -> Next {
        match self.phase {
            // client at the top: no caption at all (full screen)
            Phase::Top if client => return Next::Done(0),
            Phase::Top => {
                self.phase = Phase::Middle;
                return self.ask(self.high);
            }
            // not client half way down: nothing that looks like a caption, all of it is Android's
            Phase::Middle if !client => return Next::Done(0),
            Phase::Middle => self.phase = Phase::Search,
            Phase::Search if client => self.high = self.row,
            Phase::Search => self.low = self.row,
        }
        if self.high - self.low <= 1 {
            return Next::Done(self.high);
        }
        self.ask(self.low + (self.high - self.low) / 2)
    }

    fn ask(&mut self, row: i32) -> Next {
        self.row = row;
        Next::Ask(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_window_classes() {
        for class in ["com.android.settings", "a.b", "com.Example_1.x2"] {
            assert!(package_like(class), "{class}");
        }
        for class in [
            "",
            "settings",
            "com..x",
            ".com.x",
            "com.x.",
            "1com.x",
            "com.x y",
            "com.é",
            "_a.b",
            "Chrome_WidgetWin_1",
        ] {
            assert!(!package_like(class), "{class}");
        }
    }

    /// Measures a window of `height` rows whose rows from `caption` on are client; the rows and the
    /// questions it took.
    fn measured(height: i32, client: impl Fn(i32) -> bool) -> (i32, usize) {
        let shape = Shape {
            height,
            ..Shape::default()
        };
        let mut measure = Measure::new(shape, 1, 0);
        let (mut row, mut questions) = (0, 0);
        loop {
            questions += 1;
            match measure.answer(client(row)) {
                Next::Ask(next) => row = next,
                Next::Done(rows) => return (rows, questions),
            }
        }
    }

    #[test]
    fn the_caption_is_measured_in_a_few_questions() {
        for caption in [1, 30, 45, 46, 400, 499, 500] {
            let (rows, questions) = measured(1000, |row| row >= caption);
            assert_eq!(rows, caption);
            assert!(questions <= 12, "{questions}");
        }
        assert_eq!(measured(1000, |_| true), (0, 1)); // full screen
        assert_eq!(measured(1000, |_| false), (0, 2)); // nothing that looks like a caption
        assert_eq!(measured(2, |row| row >= 1), (1, 2));
        assert_eq!(measured(1, |_| false), (0, 2));
    }

    fn game(width: i32, height: i32) -> GameWindow {
        let client = Rect::new(2411, 300, 2411 + width, 300 + height);
        GameWindow {
            window: 7,
            package: "com.example".into(),
            content: client,
            client,
            monitor: Rect::new(1920, 0, 3840, 1080),
            dpi: 144,
        }
    }

    #[test]
    fn the_content_starts_below_the_caption() {
        let mut g = game(800, 600);
        let caption = Caption {
            of: Shape::of(&g),
            rows: 45,
        };
        assert!(caption.take_from(&mut g));
        assert_eq!(g.content.top, 345);
        assert_eq!(g.on_display(), (Rect::new(491, 345, 1291, 900), (1920, 1080)));
        // Resized: the caption before, until the new one is known.
        let mut resized = game(900, 600);
        assert!(!caption.take_from(&mut resized));
        assert_eq!(resized.content.top, 345);
        let mut tiny = game(900, 50);
        assert!(!caption.take_from(&mut tiny));
        assert_eq!(tiny.content.top, 325);
        // Another window or DPI: none.
        let mut other = game(800, 600);
        other.dpi = 96;
        assert!(!caption.take_from(&mut other));
        assert_eq!(other.content, other.client);
    }
}
