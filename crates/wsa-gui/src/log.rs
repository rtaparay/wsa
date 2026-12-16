// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The log view: timestamped, coloured, wrapped lines. Port of `LogView` of
//! `legacy/src/gui/Widgets.{h,cpp}`. Ctrl+C and the window's menu copy the whole log. The keyboard
//! moves a line cursor (marked while the log has the focus); screen readers read the line under it,
//! and a new line as it arrives while the cursor is on the last one.
#![allow(unsafe_code)]

use crate::access::{Action, Content, Element, Role};
use crate::d2d::{Align, Canvas, Font, Fonts, SharedFonts, paint};
use crate::geom::{RectF, RectI};
use crate::scroll::{Scroller, wheel_step};
use crate::win::{Class, ClassLook, Create, Handler, Msg};
use crate::{gdi, sys, text, theme, uia};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_END, VK_HOME, VK_NEXT, VK_PRIOR, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DLGC_WANTARROWS, WM_CAPTURECHANGED, WM_DESTROY, WM_ERASEBKGND, WM_GETDLGCODE, WM_KEYDOWN, WM_KILLFOCUS,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_PRINTCLIENT, WM_SETFOCUS,
    WM_SIZE, WS_CHILD, WS_CLIPSIBLINGS, WS_TABSTOP,
};
use wsa_core::Level;
use wsa_lang::ids::{IDS_BTN_LOG, IDS_LOG_EMPTY};

const MAX_LINES: usize = 5000;
const DROPPED: usize = MAX_LINES / 10;
/// The height of a line of one row, DIP.
const ROW: f32 = 17.0;
/// Screen readers' id of the "empty" text; the lines have the ids after it.
const EMPTY_ID: i32 = 1;

#[derive(Debug, Clone)]
struct Line {
    time: String,
    text: String,
    level: Level,
    /// Measured for `Lines::width`; 0: not yet.
    height: f32,
}

/// The lines and where the view and the cursor are in them. Knows nothing of windows.
#[derive(Debug)]
struct Lines {
    lines: Vec<Line>,
    /// The text width the heights are for.
    width: f32,
    /// Stay at the bottom while new lines arrive.
    follow: bool,
    scroll: Scroller,
    cursor: Option<usize>,
    /// Screen readers' id of the first line: a line keeps its id while others go.
    first_id: i32,
}

impl Default for Lines {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            width: -1.0,
            follow: true,
            scroll: Scroller::default(),
            cursor: None,
            first_id: EMPTY_ID + 1,
        }
    }
}

impl Lines {
    /// Adds a line; true when the cursor moved with it (it was on the last line, and stays there).
    fn append(&mut self, f: &Fonts, time: String, level: Level, text: String) -> bool {
        let at_end = self.cursor.is_some_and(|c| c + 1 == self.lines.len());
        if self.lines.len() >= MAX_LINES {
            // The oldest lines go; what is read further down stays where it is on the screen.
            let gone: f32 = self.lines[..DROPPED].iter().map(|l| Self::height(f, l)).sum();
            self.lines.drain(..DROPPED);
            self.first_id += DROPPED as i32;
            self.cursor = self.cursor.map(|c| c.saturating_sub(DROPPED));
            self.scroll.offset = (self.scroll.offset - gone).max(0.0);
        }
        self.lines.push(Line {
            time,
            text,
            level,
            height: 0.0,
        });
        if at_end {
            self.cursor = Some(self.lines.len() - 1);
        }
        at_end
    }

    fn clear(&mut self) {
        *self = Self {
            first_id: self.first_id + self.lines.len() as i32,
            ..Default::default()
        };
    }

    fn height(f: &Fonts, line: &Line) -> f32 {
        if line.height > 0.0 { line.height } else { f.f(ROW) }
    }

    /// A line's top in the scrolled content.
    fn top(&self, f: &Fonts, index: usize) -> f32 {
        f.f(6.0) + self.lines.iter().take(index).map(|l| Self::height(f, l)).sum::<f32>()
    }

    /// The line at a client y.
    fn at(&self, f: &Fonts, y: f32) -> Option<usize> {
        let mut top = f.f(6.0) - self.scroll.offset;
        self.lines.iter().position(|l| {
            let bottom = top + Self::height(f, l);
            let inside = y >= top && y < bottom;
            top = bottom;
            inside
        })
    }

    /// The cursor goes to a line (clamped) and the line is shown; false without lines.
    fn move_to(&mut self, f: &Fonts, to: isize) -> bool {
        let Some(last) = self.lines.len().checked_sub(1) else {
            return false;
        };
        let index = usize::try_from(to).unwrap_or(0).min(last);
        self.cursor = Some(index);
        let top = self.top(f, index);
        let bottom = top + Self::height(f, &self.lines[index]);
        // The last line shows the space below it too: that is the end, where the view goes on
        // following new lines.
        let below = f.f(if index == last { 6.0 } else { 4.0 });
        self.scroll.ensure_visible(top - f.f(4.0), bottom + below);
        self.follow = self.scroll.at_end();
        true
    }

    /// Heights for the view's size, and the scroll range.
    fn measure(&mut self, f: &Fonts, client: RectI) {
        let width = client.right as f32 - f.f(84.0);
        let all = width != self.width;
        self.width = width;
        let mut total = f.f(6.0);
        for line in &mut self.lines {
            if all || line.height <= 0.0 {
                line.height = f.f(ROW).max(f.text_height(Font::Mono, &line.text, width) + f.f(2.0));
            }
            total += line.height;
        }
        self.scroll.content = total + f.f(6.0);
        self.scroll.view = client.bottom as f32;
        if self.follow {
            self.scroll.offset = self.scroll.max();
        }
        self.scroll.clamp();
    }

    fn text(&self) -> String {
        self.lines
            .iter()
            .map(|l| format!("{}  {}\r\n", l.time, l.text))
            .collect()
    }

    fn elements(&self, f: &Fonts, client: RectI, out: &mut Vec<Element>) {
        if self.lines.is_empty() {
            out.push(Element::new(EMPTY_ID, 0, Role::Text, text::get(IDS_LOG_EMPTY), client));
            return;
        }
        let count = self.lines.len() as i32;
        let mut top = f.f(6.0) - self.scroll.offset;
        for (i, line) in (0i32..).zip(&self.lines) {
            let bottom = top + Self::height(f, line);
            let bounds = RectI::new(f.s(4), top as i32, client.right - f.s(14), bottom as i32);
            out.push(Element {
                help: line.time.clone(),
                position: i + 1,
                count,
                focusable: true,
                offscreen: bottom <= 0.0 || top >= client.bottom as f32,
                ..Element::new(self.first_id + i, 0, Role::ListItem, line.text.clone(), bounds)
            });
            top = bottom;
        }
    }

    fn draw(&self, c: &mut Canvas<'_>, client: RectI, focused: bool) {
        let (f, p) = (c.fonts(), theme::palette());
        c.clear(theme::surface(p.card));
        if self.lines.is_empty() {
            let empty = text::get(IDS_LOG_EMPTY);
            c.text(&empty, client.to_f(), Font::Caption, p.text3, Align::Center);
            return;
        }
        let right = client.right as f32 - f.f(14.0);
        let mut y = f.f(6.0) - self.scroll.offset;
        c.push_clip(client.to_f());
        for (i, line) in self.lines.iter().enumerate() {
            let bottom = y + line.height;
            if bottom >= 0.0 && y <= client.bottom as f32 {
                if focused && self.cursor == Some(i) {
                    c.fill(RectF::new(f.f(4.0), y, right + f.f(4.0), bottom), p.selected, f.f(4.0));
                }
                let color = match line.level {
                    Level::Error => p.critical,
                    Level::Warning => p.caution,
                    Level::Success => p.success,
                    Level::Info => p.text2,
                };
                let time = RectF::new(f.f(10.0), y, f.f(70.0), y + f.f(ROW));
                c.text(&line.time, time, Font::Mono, p.text3, Align::Left);
                let body = RectF::new(f.f(70.0), y + f.f(1.0), right, bottom);
                c.paragraph(&line.text, body, Font::Mono, color);
            }
            y = bottom;
        }
        c.pop_clip();
        self.scroll.draw(c, client);
    }
}

/// The log as a child window. Keep it in an `Rc` in the window's object; it is created hidden.
#[derive(Debug)]
pub struct LogView {
    fonts: SharedFonts,
    hwnd: Cell<HWND>,
    state: RefCell<Lines>,
    access: uia::Window,
}

impl LogView {
    #[must_use]
    pub fn new(fonts: &SharedFonts) -> Rc<Self> {
        Rc::new(Self {
            fonts: fonts.clone(),
            hwnd: Cell::default(),
            state: RefCell::default(),
            access: uia::Window::new(),
        })
    }

    /// Creates the window, hidden.
    ///
    /// # Errors
    /// The call that failed.
    pub fn create(self: &Rc<Self>, parent: HWND, id: u32) -> wsa_win::Result<HWND> {
        let class = Class::<Self>::register("WSARust.LogView", ClassLook::default())?;
        let with = Create {
            title: &text::get(IDS_BTN_LOG),
            style: WS_CHILD | WS_TABSTOP | WS_CLIPSIBLINGS,
            parent: Some(parent),
            id: id as i32,
            ..Default::default()
        };
        let hwnd = class.create(self, &with)?;
        self.hwnd.set(hwnd);
        let content: Rc<dyn Content> = self.clone();
        self.access.attach(hwnd, Rc::downgrade(&content));
        Ok(hwnd)
    }

    /// The window (invalid before [`LogView::create`] and after its end).
    #[must_use]
    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }

    /// Adds a line with the time now.
    pub fn append(&self, level: Level, text: impl Into<String>) {
        // SAFETY: plain query.
        let t = unsafe { GetLocalTime() };
        let time = format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond);
        let follows = self
            .state
            .borrow_mut()
            .append(&self.fonts.get(), time, level, text.into());
        if sys::is_visible(self.hwnd()) {
            sys::invalidate(self.hwnd());
        }
        self.access.children_changed(0);
        if follows {
            self.access.focus_changed(); // a screen reader in the log reads the new line
        }
    }

    pub fn clear(&self) {
        self.state.borrow_mut().clear();
        sys::release_capture(self.hwnd()); // the thumb may have been held
        sys::invalidate(self.hwnd());
        self.access.children_changed(0);
        self.access.focus_changed();
    }

    /// The whole log, for the clipboard.
    #[must_use]
    pub fn text(&self) -> String {
        self.state.borrow().text()
    }

    /// How many lines there are.
    #[must_use]
    pub fn count(&self) -> usize {
        self.state.borrow().lines.len()
    }

    /// The DPI or the language changed.
    pub fn relayout(&self) {
        self.state.borrow_mut().width = -1.0;
        sys::set_window_text(self.hwnd(), &text::get(IDS_BTN_LOG));
        sys::invalidate(self.hwnd());
    }

    fn move_cursor(&self, to: isize) {
        if self.state.borrow_mut().move_to(&self.fonts.get(), to) {
            sys::invalidate(self.hwnd());
            self.access.focus_changed();
        }
    }

    /// After a change of the scroll position.
    fn scrolled(&self) {
        {
            let mut s = self.state.borrow_mut();
            s.follow = s.scroll.at_end();
        }
        sys::invalidate(self.hwnd());
    }

    fn paint(&self, dc: HDC) {
        let (fonts, client) = (self.fonts.get(), sys::client_rect(self.hwnd()));
        let focused = sys::has_focus(self.hwnd());
        self.state.borrow_mut().measure(&fonts, client);
        let state = self.state.borrow();
        paint(dc, client, &fonts, |c| state.draw(c, client, focused), None);
    }

    fn key(&self, key: u16) -> bool {
        if key == u16::from(b'C') && sys::key_down(VK_CONTROL) {
            sys::copy_to_clipboard(self.hwnd(), &self.text());
            return true;
        }
        let f = self.fonts.get();
        let (at, last, page) = {
            let s = self.state.borrow();
            let last = s.lines.len() as isize - 1;
            let page = ((s.scroll.view / f.f(ROW)) as isize - 1).max(1);
            (s.cursor.map_or(last, |c| c as isize), last, page)
        };
        let to = match VIRTUAL_KEY(key) {
            VK_UP => at - 1,
            VK_DOWN => at + 1,
            VK_PRIOR => at - page,
            VK_NEXT => at + page,
            VK_HOME => 0,
            VK_END => last,
            _ => return false,
        };
        self.move_cursor(to);
        true
    }
}

impl Handler for LogView {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        if let Some(result) = self.access.handle(msg) {
            return Some(result);
        }
        let hwnd = msg.hwnd;
        let f = self.fonts.get();
        match msg.id {
            WM_ERASEBKGND => return Some(1),
            WM_PAINT => gdi::with_paint(hwnd, |dc| self.paint(dc)),
            WM_PRINTCLIENT => self.paint(HDC(msg.wparam as *mut _)),
            WM_SIZE | WM_KILLFOCUS => sys::invalidate(hwnd),
            WM_SETFOCUS => {
                {
                    let mut s = self.state.borrow_mut();
                    if s.cursor.is_none() {
                        s.cursor = s.lines.len().checked_sub(1); // the newest line
                    }
                }
                sys::invalidate(hwnd); // UI Automation asks which line has the focus itself
            }
            WM_GETDLGCODE => return Some(DLGC_WANTARROWS as isize),
            WM_KEYDOWN if self.key(msg.wparam as u16) => {}
            WM_LBUTTONDOWN => {
                sys::set_focus(hwnd);
                let on_bar = self
                    .state
                    .borrow_mut()
                    .scroll
                    .mouse_down(msg.point(), sys::client_rect(hwnd), &f);
                let line = self.state.borrow().at(&f, msg.point().1 as f32);
                if on_bar {
                    sys::capture(hwnd);
                    self.scrolled();
                } else if let Some(line) = line {
                    self.move_cursor(line as isize);
                }
            }
            WM_MOUSEMOVE => {
                sys::track_mouse(hwnd, false);
                let client = sys::client_rect(hwnd);
                if self.state.borrow_mut().scroll.mouse_move(msg.point(), client, &f) {
                    self.scrolled();
                }
            }
            WM_MOUSELEAVE => {
                if std::mem::take(&mut self.state.borrow_mut().scroll.hot) {
                    sys::invalidate(hwnd);
                }
            }
            WM_LBUTTONUP => sys::release_capture(hwnd),
            WM_CAPTURECHANGED => {
                if std::mem::take(&mut self.state.borrow_mut().scroll.dragging) {
                    self.scrolled();
                }
            }
            WM_MOUSEWHEEL => {
                let step = wheel_step(&f, f.f(ROW));
                if self.state.borrow_mut().scroll.wheel(msg.wheel_delta(), step) {
                    self.scrolled();
                }
            }
            WM_DESTROY => self.access.detach(),
            WM_NCDESTROY => {
                self.hwnd.set(HWND::default());
                return None;
            }
            _ => return None,
        }
        Some(0)
    }
}

/// Screen readers: the log is a list of its lines.
impl Content for LogView {
    fn access_root(&self, root: &mut Element) {
        root.role = Role::List;
        root.name = text::get(IDS_BTN_LOG);
    }

    fn access_elements(&self, out: &mut Vec<Element>) {
        let client = sys::client_rect(self.hwnd());
        self.state.borrow().elements(&self.fonts.get(), client, out);
    }

    fn access_focus(&self) -> i32 {
        let s = self.state.borrow();
        s.cursor.map_or(0, |c| s.first_id + c as i32)
    }

    fn access_action(self: Rc<Self>, id: i32, action: Action, _: &str) {
        let index = {
            let s = self.state.borrow();
            let index = (id - s.first_id) as isize;
            if index < 0 || index >= s.lines.len() as isize {
                return;
            }
            index
        };
        if matches!(action, Action::Focus | Action::Select | Action::ScrollIntoView) {
            self.move_cursor(index);
        }
        if action == Action::Focus {
            sys::set_focus(self.hwnd()); // after: the focus lands on that line
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: RectI = RectI::new(0, 0, 400, 100);

    fn filled(count: usize) -> (Lines, Rc<Fonts>) {
        let f = SharedFonts::new(96).get();
        let mut l = Lines::default();
        for i in 0..count {
            l.append(&f, "12:00:00".into(), Level::Info, format!("line {i}"));
        }
        l.measure(&f, CLIENT);
        (l, f)
    }

    #[test]
    fn follows_the_end_until_scrolled_away() {
        let (mut l, f) = filled(50);
        assert!(l.scroll.at_end());
        l.append(&f, String::new(), Level::Error, "more".into());
        l.measure(&f, CLIENT);
        assert!(l.scroll.at_end());
        assert!(l.move_to(&f, 3));
        assert!(!l.follow && l.cursor == Some(3));
        let before = l.scroll.offset;
        l.append(&f, String::new(), Level::Info, "another".into());
        l.measure(&f, CLIENT);
        assert_eq!(l.scroll.offset, before);
        assert!(l.move_to(&f, 1000) && l.follow);
        assert_eq!(l.cursor, Some(51));
        assert!(
            l.append(&f, String::new(), Level::Info, "last".into()),
            "the cursor goes along"
        );
        assert_eq!(l.cursor, Some(52));
    }

    #[test]
    fn a_full_log_drops_its_oldest_lines_under_the_reader() {
        let (mut l, f) = filled(MAX_LINES);
        l.move_to(&f, 2000);
        let (id, y) = (l.first_id + 2000, l.top(&f, 2000) - l.scroll.offset);
        l.append(&f, String::new(), Level::Info, "one too many".into());
        l.measure(&f, CLIENT);
        assert_eq!(l.lines.len(), MAX_LINES - DROPPED + 1);
        assert_eq!(l.cursor, Some(1500));
        assert_eq!(l.first_id + 1500, id, "a line keeps its id");
        assert!(
            (l.top(&f, 1500) - l.scroll.offset - y).abs() < 0.5,
            "and its place on the screen"
        );
    }

    #[test]
    fn lines_wrap_and_are_hit() {
        let f = SharedFonts::new(144).get();
        let mut l = Lines::default();
        l.append(&f, String::new(), Level::Info, "short".into());
        l.append(
            &f,
            String::new(),
            Level::Info,
            "a long line that does not fit ".repeat(10),
        );
        l.measure(&f, CLIENT);
        assert!(l.lines[1].height > 3.0 * l.lines[0].height);
        l.scroll.scroll_to(0.0);
        assert_eq!(l.at(&f, f.f(6.0) + 1.0), Some(0));
        assert_eq!(l.at(&f, f.f(6.0) + l.lines[0].height + 1.0), Some(1));
        assert_eq!(l.at(&f, 0.0), None);
        assert!(!Lines::default().move_to(&f, 0));
    }

    #[test]
    fn elements_and_text() {
        let (l, f) = filled(30);
        let mut all = Vec::new();
        l.elements(&f, CLIENT, &mut all);
        assert_eq!(all.len(), 30);
        assert_eq!((all[0].id, all[0].position, all[0].count), (EMPTY_ID + 1, 1, 30));
        assert!(all[0].offscreen && !all[29].offscreen);
        assert!(l.text().starts_with("12:00:00  line 0\r\n"));
        let mut empty = Vec::new();
        Lines::default().elements(&f, CLIENT, &mut empty);
        assert_eq!((empty.len(), empty[0].id), (1, EMPTY_ID));
        let mut l = l;
        l.clear();
        assert_eq!(l.first_id, EMPTY_ID + 31, "ids are not used again");
    }

    #[test]
    fn a_log_window_draws_and_answers() {
        use crate::preview::{SHEETS, name, window};
        struct Parent;
        impl Handler for Parent {
            fn handle(self: &Rc<Self>, _: &Msg) -> Option<isize> {
                None
            }
        }
        let class = Class::<Parent>::register("WSARust.Test.LogParent", ClassLook::default()).unwrap();
        let parent = class.create(&Rc::new(Parent), &Create::default()).unwrap();
        for at in SHEETS {
            theme::use_palette(at.1);
            theme::set_mica(false);
            let fonts = SharedFonts::new(at.0);
            let log = LogView::new(&fonts);
            let hwnd = log.create(parent, 2001).unwrap();
            assert_eq!(log.access_focus(), 0);
            sys::place(hwnd, RectI::new(0, 0, fonts.get().s(560), fonts.get().s(180)));
            log.append(Level::Info, "WSA-Rust 0.5.0 started");
            log.append(Level::Success, "system.vhdx: verified, 1.02 GB");
            log.append(
                Level::Warning,
                "a warning that is so long that it has to wrap ".repeat(4),
            );
            log.append(Level::Error, "Windows said no: Access is denied (5)");
            for i in 0..12 {
                log.append(Level::Info, format!("line {i} of the rest"));
            }
            let picture = window(hwnd);
            picture.save(&name("log", at));
            let critical = if at.1 { 0xFF_99A4 } else { 0xC4_2B1C };
            log.move_cursor(3);
            assert_eq!(log.access_focus(), EMPTY_ID + 1 + 3);
            let picture = window(hwnd);
            picture.save(&name("log-levels", at));
            assert!(picture.count(critical) > 5, "scrolled to the error's line");
            assert_eq!(log.count(), 16);
            log.clear();
            assert_eq!((log.count(), log.access_focus()), (0, 0));
            sys::destroy(hwnd);
            assert!(log.hwnd().is_invalid());
            log.append(Level::Info, "after its window"); // nothing to repaint, nothing to tell
        }
        sys::destroy(parent);
    }
}
