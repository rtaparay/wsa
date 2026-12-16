// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Where everything in the window is, and the arithmetic of the window's own place on the screen:
//! the pure half of `legacy/src/gui/MainWindowLayout.cpp` (`ContentHeight`, `ButtonWidth`, `Layout`,
//! `AppsWidth`, `RestorePlacement`, `FitApps`, `SavePlacement`) and the smallest size of
//! `WM_GETMINMAXINFO` (`MainWindow.cpp`).
//!
//! Difference from the C++, which took the "This PC" card for six rows with Google Play in the
//! sixth: an x64 build on an ARM64 PC shows seven, so the Register button stood on the Bluetooth row
//! and the last row was cut off. Both follow the rows here.
#![allow(clippy::cast_precision_loss)] // rows and pixels, small numbers

use crate::ids::*;
use wsa_gui::d2d::{Font, Fonts};
use wsa_gui::geom::{RectF, RectI, lround, mul_div};

const MIN_COMPONENT_ROWS: usize = 7;
/// Google Play's, the sixth, keeps its place while there is none.
const MIN_SYSTEM_ROWS: usize = 6;
const RELEASE_H: f32 = PAD + TITLE_H + META_H + 12.0 + 3.0 * ROW_H + 2.0 * 6.0 + 12.0 + 4.0 + 12.0 + BUTTON_H + PAD;
const EXPANDER_H: f32 = 28.0;

/// What decides the layout besides the size of the window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Content {
    /// How many components the release has.
    pub components: usize,
    /// How many rows the "This PC" card has, and which is Google Play's.
    pub rows: usize,
    pub google_row: Option<usize>,
    /// The "Update app" button is there.
    pub update: bool,
    pub apps_open: bool,
    pub log: bool,
    /// The menu bar's right end.
    pub bar_end: f32,
    /// The width of the buttons in the right-hand columns ([`button_width`]).
    pub button_width: f32,
    /// The width of the release card's labels ([`label_width`]).
    pub label_width: f32,
    /// The width of the Register button ([`register_width`]).
    pub register_width: f32,
}

/// The height of everything, DIP.
pub fn content_height(content: &Content, with_log: bool) -> f32 {
    let system = PAD + HEADER_H + 8.0 + content.rows.max(MIN_SYSTEM_ROWS) as f32 * SYSTEM_ROW_H + PAD - 6.0;
    let components = content.components.max(MIN_COMPONENT_ROWS) as f32;
    let list = PAD + HEADER_H + 8.0 + components * COMPONENT_ROW_H + PAD;
    let log = if with_log { LOG_H } else { 0.0 };
    4.0 + BAR_H + 6.0 + RELEASE_H + 10.0 + system.max(list) + 6.0 + EXPANDER_H + MARGIN + log
}

/// One width for every button of the right-hand columns, those on the menu bar's line included: wide
/// enough for the longest text beside its icon.
pub fn button_width(f: &Fonts, texts: &[String]) -> f32 {
    let wide = |text: &String| f.text_width(Font::Body, text) + f.f(22.0) + f.f(30.0);
    texts.iter().map(wide).fold(f.f(BUTTON_W), f32::max).ceil()
}

pub fn label_width(f: &Fonts, labels: &[String]) -> f32 {
    let wide = |text: &String| (f.text_width(Font::Label, text) + f.f(16.0)).ceil();
    labels.iter().map(wide).fold(f.f(80.0), f32::max)
}

pub fn register_width(f: &Fonts, text: &str) -> f32 {
    (f.text_width(Font::Body, text) + f.f(22.0 + 30.0)).ceil()
}

/// The smallest client area: the menu bar and the buttons on its line side by side in every
/// language, beside them the apps panel while it is open (the C++ counted its least width, and in a
/// long language the wider panel stood on the menu bar's buttons); every card's rows, and the log too
/// while it is open.
pub fn smallest(f: &Fonts, content: &Content) -> (i32, i32) {
    let columns = if content.update { 3.0 } else { 2.0 };
    let line = content.bar_end + f.f(16.0) + columns * (content.button_width + f.f(GAP)) + f.f(MARGIN + PAD);
    let cards = line.max(f.f(560.0)).ceil();
    let panel = if content.apps_open {
        beside(f, cards).ceil()
    } else {
        0.0
    };
    let height = content_height(content, false) + if content.log { LOG_MIN_H + 4.0 } else { 0.0 };
    (lround(cards + panel), lround(f.f(height).ceil()))
}

/// How wide the apps panel is beside `cards`: it takes its share of both ([`apps_width`]).
/// p = share * (cards + p), within the panel's bounds.
fn beside(f: &Fonts, cards: f32) -> f32 {
    (cards * APPS_SHARE / (1.0 - APPS_SHARE)).clamp(f.f(APPS_MIN_W), f.f(APPS_MAX_W))
}

/// The place of everything, in client pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Layout {
    pub support: RectF,
    pub update: RectF,
    pub apps_button: RectF,
    /// The apps panel; empty while it is closed.
    pub apps: RectI,

    pub release_card: RectF,
    pub title: RectF,
    pub meta: RectF,
    pub row_source: RectF,
    pub source: RectF,
    pub row_folder: RectF,
    pub change: RectF,
    pub row_download: RectF,
    pub bluetooth: RectF,
    pub progress: RectF,
    pub status: RectF,
    pub cancel: RectF,
    pub launch: RectF,
    pub install: RectF,

    pub system_card: RectF,
    /// The Register button; `None`: not shown (no Google Play, or no room for it).
    pub register: Option<RectF>,
    pub components_card: RectF,

    pub expander: RectF,
    /// The log's card, and the log in it; `None` while it is closed.
    pub log_card: Option<RectF>,
    pub log: RectF,

    pub label_width: f32,
    pub register_width: f32,
    /// What the apps panel takes of the width.
    pub apps_width: i32,
}

/// The apps panel's width in a client area this wide: a share of it, within bounds (the window's
/// smallest size leaves the cards theirs).
fn apps_width(f: &Fonts, client: f32) -> f32 {
    (client * APPS_SHARE).clamp(f.f(APPS_MIN_W), f.f(APPS_MAX_W))
}

impl Layout {
    pub fn of(f: &Fonts, (width, height): (i32, i32), content: &Content) -> Self {
        let apps_width = if content.apps_open {
            lround(apps_width(f, width as f32))
        } else {
            0
        };
        // Left of the panel: the menu bar, the cards, the log.
        let (w, h) = ((width - apps_width) as f32, height as f32);
        let (m, p) = (f.f(MARGIN), f.f(PAD));
        let (bw, bh, gap, row) = (content.button_width, f.f(BUTTON_H), f.f(GAP), f.f(ROW_H));
        let (left, right) = (m + p, w - m - p);
        // The card's right-hand columns, from the right.
        let column = |index: f32, top: f32, height: f32| {
            let end = right - index * (bw + gap);
            RectF::new(end - bw, top, end, top + height)
        };
        let mut l = Self {
            label_width: content.label_width,
            register_width: content.register_width,
            apps_width,
            ..Self::default()
        };

        // On the menu bar's line, centred on the menus' text: "Support" right above the card's
        // right-hand column and, while a newer app is out, "Update app" above the next one - the same
        // width and the same edges, in every language. "Apps" takes the next free column to the left.
        let bar_button = f.f(26.0);
        let bar_top = f.f(4.0 + BAR_H / 2.0) - bar_button / 2.0;
        l.support = column(0.0, bar_top, bar_button);
        l.update = column(1.0, bar_top, bar_button);
        l.apps_button = column(if content.update { 2.0 } else { 1.0 }, bar_top, bar_button);
        // The panel is a card like the others: the cards' margin at the right and the foot, its top on
        // the line of these buttons' tops, its left the cards' margin away from them.
        if content.apps_open {
            l.apps = RectI::new(
                width - apps_width,
                lround(bar_top),
                width - lround(m),
                height - lround(m),
            );
        }

        // The release card.
        let y = f.f(4.0 + BAR_H + 6.0);
        l.release_card = RectF::new(m, y, w - m, y + f.f(RELEASE_H));
        let mut cy = y + p;
        l.title = RectF::new(left, cy, right, cy + f.f(TITLE_H));
        cy += f.f(TITLE_H);
        l.meta = RectF::new(left, cy, right, cy + f.f(META_H));
        cy += f.f(META_H + 12.0);
        l.row_source = RectF::new(left, cy, right, cy + row);
        l.source = RectF::new(left + l.label_width, cy, right, cy + row);
        cy += row + f.f(6.0);
        l.row_folder = RectF::new(left, cy, right - bw - gap, cy + row);
        l.change = column(0.0, cy, row);
        cy += row + f.f(6.0);
        l.row_download = RectF::new(left, cy, right - bw - gap, cy + row);
        l.bluetooth = column(0.0, cy, row);
        cy += row + f.f(12.0);
        l.progress = RectF::new(left, cy, right, cy + f.f(4.0));
        cy += f.f(4.0 + 12.0);
        l.install = column(0.0, cy, bh);
        l.launch = column(1.0, cy, bh);
        l.cancel = column(2.0, cy, bh);
        l.status = RectF::new(left, cy, l.cancel.left - f.f(12.0), cy + bh);

        // The log and its expander at the bottom. The cards above keep the height their rows need; the
        // log takes what is left, up to its own height (the smallest window leaves it LOG_MIN_H).
        let spare = h - f.f(content_height(content, false)) - f.f(4.0);
        let log = if content.log {
            f.f(LOG_H).min(h * 0.4).min(spare).max(f.f(60.0))
        } else {
            0.0
        };
        let above_log = if content.log { f.f(4.0) } else { 0.0 };
        let expander = h - m - log - f.f(EXPANDER_H) - above_log;
        l.expander = RectF::new(m - f.f(4.0), expander, m + f.f(160.0), expander + f.f(EXPANDER_H));
        if content.log {
            let card = RectF::new(m, l.expander.bottom + f.f(4.0), w - m, h - m);
            l.log_card = Some(card);
            l.log = card.inset(f.f(4.0), f.f(4.0));
        }

        // This PC (left) and Components (right) share the space between.
        let top = l.release_card.bottom + f.f(10.0);
        let bottom = (top + f.f(80.0)).max(expander - f.f(6.0));
        let split = m + (w - 2.0 * m - f.f(10.0)) * 0.46;
        l.system_card = RectF::new(m, top, split, bottom);
        l.components_card = RectF::new(split + f.f(10.0), top, w - m, bottom);

        // Registering with Google Play: a compact button at the right of its row. Not over the card's
        // edge when a screen is too low for the whole card (a maximized window).
        l.register = content.google_row.and_then(|row| {
            let row = l.system_row(f, row);
            let top = row.top + (row.height() - bh) / 2.0;
            let button = RectF::new(row.right - l.register_width, top, row.right, top + bh);
            (button.bottom <= bottom - f.f(4.0)).then_some(button)
        });
        l
    }

    /// A row of the "This PC" card, whether it fits or not.
    pub fn system_row(&self, f: &Fonts, index: usize) -> RectF {
        row(f, self.system_card, SYSTEM_ROW_H, index)
    }

    /// A row of the Components card, whether it fits or not.
    pub fn component_row(&self, f: &Fonts, index: usize) -> RectF {
        row(f, self.components_card, COMPONENT_ROW_H, index)
    }
}

/// A card without its padding.
pub fn inner(f: &Fonts, card: RectF) -> RectF {
    card.inset(f.f(PAD), f.f(PAD))
}

/// A card's heading.
pub fn heading(f: &Fonts, card: RectF) -> RectF {
    let inner = inner(f, card);
    RectF {
        bottom: inner.top + f.f(HEADER_H),
        ..inner
    }
}

fn row(f: &Fonts, card: RectF, height: f32, index: usize) -> RectF {
    let inner = inner(f, card);
    let top = inner.top + f.f(HEADER_H + 8.0) + index as f32 * f.f(height);
    RectF::new(inner.left, top, inner.right, top + f.f(height))
}

// ---------------------------------------------------------------------------------------------
// The window on the screen
// ---------------------------------------------------------------------------------------------

/// The saved place of the window in screen pixels, and the work area of the screen it was on
/// (settings older than that name none).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedPlace {
    pub window: RectI,
    pub screen: Option<RectI>,
}

impl SavedPlace {
    /// "x y width height" and, since, "left top right bottom" of the screen's work area.
    pub fn parse(text: &str) -> Option<Self> {
        let numbers: Vec<i32> = text.split_whitespace().map_while(|n| n.parse().ok()).collect();
        let &[x, y, width, height, ref rest @ ..] = numbers.as_slice() else {
            return None;
        };
        if width <= 200 || height <= 200 {
            return None;
        }
        let screen = match *rest {
            [left, top, right, bottom, ..] => Some(RectI::new(left, top, right, bottom)),
            _ => None,
        };
        Some(Self {
            window: RectI::new(x, y, x.checked_add(width)?, y.checked_add(height)?),
            screen,
        })
    }

    /// Where the window opens, on the screen nearest to the saved place (its work area `now`). The
    /// same screen, the window wholly on it: there again. Another screen (one unplugged, another
    /// resolution) or partly off it: the saved size, no larger than the screen, centred on it.
    pub fn restore(&self, now: RectI) -> RectI {
        if self.screen == Some(now) && self.window.inside(&now) {
            self.window
        } else {
            self.window.centred_in(&now)
        }
    }
}

impl std::fmt::Display for SavedPlace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let w = self.window;
        write!(f, "{} {} {} {}", w.left, w.top, w.width(), w.height())?;
        self.screen
            .map_or(Ok(()), |s| write!(f, " {} {} {} {}", s.left, s.top, s.right, s.bottom))
    }
}

/// The window's client area at the first start, at a DPI.
pub fn first_size(content: &Content, dpi: u32) -> (i32, i32) {
    let dpi = dpi.cast_signed();
    let height = lround(content_height(content, content.log).floor());
    (mul_div(720, dpi, 96), mul_div(height, dpi, 96))
}

/// The window at `now`, no smaller than `smallest`, on its screen.
pub fn at_least(now: RectI, (width, height): (i32, i32), work: RectI) -> RectI {
    if now.width() >= width && now.height() >= height {
        return now;
    }
    let (width, height) = (width.max(now.width()), height.max(now.height()));
    let left = now.left.min(work.right - width).max(work.left);
    let top = now.top.min(work.bottom - height).max(work.top);
    RectI::new(left, top, left + width, top + height)
}

/// The window at `now` taller by `delta` (the log opens or closes), still on its screen.
pub fn taller(now: RectI, delta: i32, work: RectI) -> RectI {
    let height = now.height() + delta;
    let top = if now.top + height > work.bottom {
        work.top.max(work.bottom - height)
    } else {
        now.top
    };
    RectI::new(now.left, top, now.right, top + height.min(work.height()))
}

/// The window before and after it grew for the apps panel, in screen pixels: untouched, it goes back
/// exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppsGrowth {
    pub before: RectI,
    pub with: RectI,
}

impl AppsGrowth {
    /// The panel stands beside the cards: the window (`window`, its place when not maximized, on a
    /// screen with the work area `work`) widens by the panel's width, to the left as well where the
    /// screen ends. `frame`: what the window is wider than its client area.
    pub fn open(f: &Fonts, window: RectI, frame: i32, work: RectI) -> Self {
        let grow = beside(f, (window.width() - frame) as f32);
        let width = (window.width() + lround(grow)).min(work.width());
        let left = window.left.min(work.right - width).max(work.left);
        Self {
            before: window,
            with: RectI::new(left, window.top, left + width, window.bottom),
        }
    }

    /// What the window grew by; 0 when the screen had no room.
    pub fn width(&self) -> i32 {
        self.with.width() - self.before.width()
    }

    /// The window at `now` without the panel, which takes `panel` of it: where it was, or (resized or
    /// moved since) narrower by that.
    pub fn close(&self, now: RectI, panel: i32) -> RectI {
        if self.width() <= 0 {
            now // it never grew for the panel
        } else if now == self.with {
            self.before
        } else {
            RectI {
                right: now.right - panel,
                ..now
            }
        }
    }
}
