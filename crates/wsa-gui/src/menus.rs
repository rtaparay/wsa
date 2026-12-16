// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Menus in the palette's colours: a menu bar drawn in the client area (it sits on the Mica
//! backdrop, where a native menu bar cannot draw correctly) and owner-drawn popup menus. Port of
//! `legacy/src/gui/Menus.{h,cpp}`.
//!
//! Keyboard: Alt+mnemonic or F10 opens a menu, Left/Right switch between menus, Esc closes.
//! Mouse: click opens, moving across the bar while a menu is open switches to the menu under it.
//!
//! The window keeps a [`MenuBar`], hands its messages to [`MenuBar::handle`], paints the bar with
//! [`MenuBar::paint`] and gets the chosen command as `WM_COMMAND`. `WM_INITMENUPOPUP` is the time to
//! enable and check items ([`update_items`]) or to fill a menu again ([`MenuBar::clear`]).
//!
//! Opening a menu runs a message loop inside the call: no `RefCell` borrow of the window's state may
//! be alive then.
#![allow(unsafe_code)]

use crate::d2d::{Align, Canvas, Font, Fonts, SharedFonts, paint};
use crate::gdi::{self, Brush, Menu};
use crate::geom::{RectF, RectI};
use crate::tooltip::set_dwm;
use crate::win::{self, Handler, Msg};
use crate::{icon, sys, theme};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL};
use windows::Win32::Graphics::Gdi::{ExcludeClipRect, HDC, MapWindowPoints, RestoreDC, SaveDC};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_CHECKED, ODS_DISABLED, ODS_GRAYED, ODS_SELECTED, ODT_MENU};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_LEFT, VK_RIGHT};
use windows::Win32::UI::WindowsAndMessaging::{
    CWPSTRUCT, CallNextHookEx, CheckMenuItem, DeleteMenu, EnableMenuItem, EndMenu, GetMenuItemCount, GetMenuItemID,
    GetMenuItemInfoW, GetMenuItemRect, GetMenuState, HC_ACTION, HHOOK, HMENU, HOOKPROC, InsertMenuItemW, MENUINFO,
    MENUITEMINFOW, MF_BYCOMMAND, MF_BYPOSITION, MF_CHECKED, MF_ENABLED, MF_GRAYED, MF_HILITE, MF_POPUP, MF_UNCHECKED,
    MFT_MENUBREAK, MFT_OWNERDRAW, MFT_RADIOCHECK, MFT_SEPARATOR, MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STRING,
    MIIM_SUBMENU, MIM_BACKGROUND, MIM_STYLE, MN_GETHMENU, MNS_CHECKORBMP, MSG, MSGF_MENU, PRF_CLIENT, PRF_NONCLIENT,
    SetMenuInfo, SetMenuItemInfoW, SetWindowsHookExW, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TPM_TOPALIGN,
    TPM_VERTICAL, TPMPARAMS, TrackPopupMenuEx, UnhookWindowsHookEx, WH_CALLWNDPROC, WH_MSGFILTER, WINDOWS_HOOK_ID,
    WM_COMMAND, WM_CREATE, WM_DRAWITEM, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MEASUREITEM, WM_MENUSELECT, WM_MOUSEMOVE,
    WM_NCPAINT, WM_PAINT, WM_PRINT, WindowFromPoint,
};
use windows_core::{HSTRING, PWSTR};

/// What an item shows (the C++ `Data`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Item {
    text: String,
    shortcut: String,
    radio: bool,
    kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Kind {
    #[default]
    Command,
    Submenu,
    Separator,
    /// An empty row as high as an item (evens up the columns of a long menu).
    Blank,
}

/// An item's options beside its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ItemOptions {
    /// One of several choices: its mark is a dot.
    pub radio: bool,
    /// It starts a new column (long lists such as the languages).
    pub column: bool,
}

/// A menu of the bar.
#[derive(Debug)]
struct Top {
    label: String,
    mnemonic: Option<char>,
    menu: Menu,
    rect: RectF,
}

/// A menu of the bar as screen readers hear it.
#[derive(Debug, Clone, PartialEq)]
pub struct TopInfo {
    /// Without '&'.
    pub label: String,
    /// The letter of Alt+letter, lower case.
    pub mnemonic: Option<char>,
    /// Client pixels.
    pub rect: RectF,
}

#[derive(Debug)]
struct Bar {
    fonts: SharedFonts,
    background: RefCell<Brush>,
    tops: RefCell<Vec<Top>>,
    popups: RefCell<Vec<Menu>>,
    /// Every item by the number its menu holds as its data (never reused).
    items: RefCell<HashMap<usize, Rc<Item>>>,
    last_item: Cell<usize>,
    hot: Cell<Option<usize>>,
    open: Cell<Option<usize>>,
    switch_to: Cell<Option<usize>>,
    switch_by_keyboard: Cell<bool>,
    /// The highlighted item opens a submenu.
    on_submenu: Cell<bool>,
    /// The popup that has the highlight.
    active: Cell<HMENU>,
    owner: Cell<HWND>,
}

/// See the [module docs](self).
#[derive(Debug)]
pub struct MenuBar(Rc<Bar>);

thread_local! {
    /// The bar whose menu loop runs (one per thread at most).
    static TRACKING: RefCell<Option<Rc<Bar>>> = const { RefCell::new(None) };
}

impl MenuBar {
    #[must_use]
    pub fn new(fonts: &SharedFonts) -> Self {
        Self(Rc::new(Bar {
            fonts: fonts.clone(),
            background: RefCell::new(flyout_brush()),
            tops: RefCell::default(),
            popups: RefCell::default(),
            items: RefCell::default(),
            last_item: Cell::new(0),
            hot: Cell::new(None),
            open: Cell::new(None),
            switch_to: Cell::new(None),
            switch_by_keyboard: Cell::new(false),
            on_submenu: Cell::new(false),
            active: Cell::default(),
            owner: Cell::default(),
        }))
    }

    // Builders.

    /// A menu of the bar. '&' in the label marks the Alt key ("&File", "Pomo&c").
    pub fn add_menu(&self, label: &str) -> HMENU {
        let (label, mnemonic) = split_mnemonic(label);
        let Some(menu) = self.new_popup() else {
            return HMENU::default();
        };
        let handle = menu.get();
        self.0.tops.borrow_mut().push(Top {
            label,
            mnemonic,
            menu,
            rect: RectF::default(),
        });
        handle
    }

    /// A context menu ([`MenuBar::track_context`]), owned by the bar as well.
    pub fn create_popup(&self) -> HMENU {
        let Some(menu) = self.new_popup() else {
            return HMENU::default();
        };
        let handle = menu.get();
        self.0.popups.borrow_mut().push(menu);
        handle
    }

    /// `shortcut`: shown at the right ("Ctrl+I").
    pub fn add_item(&self, menu: HMENU, id: u32, text: &str, shortcut: &str, options: ItemOptions) {
        let item = Item {
            text: text.to_owned(),
            shortcut: shortcut.to_owned(),
            radio: options.radio,
            kind: Kind::Command,
        };
        self.insert(menu, item, id, options.column, None);
    }

    /// A submenu, which belongs to `menu` from now on.
    pub fn add_submenu(&self, menu: HMENU, text: &str) -> HMENU {
        let Some(child) = self.new_popup() else {
            return HMENU::default();
        };
        let item = Item {
            text: text.to_owned(),
            kind: Kind::Submenu,
            ..Default::default()
        };
        if !self.insert(menu, item, 0, false, Some(child.get())) {
            return HMENU::default();
        }
        let handle = child.get();
        std::mem::forget(child); // destroyed with the menu it is in
        handle
    }

    pub fn add_separator(&self, menu: HMENU) {
        let item = Item {
            kind: Kind::Separator,
            ..Default::default()
        };
        self.insert(menu, item, 0, false, None);
    }

    /// An empty row as high as an item, which evens up the columns of a long menu; `column`: it
    /// starts a new one.
    pub fn add_blank(&self, menu: HMENU, column: bool) {
        let item = Item {
            kind: Kind::Blank,
            ..Default::default()
        };
        self.insert(menu, item, 0, column, None);
    }

    /// Removes every item of `menu` (and its submenus), to fill it again.
    pub fn clear(&self, menu: HMENU) {
        for i in (0..count(menu)).rev() {
            self.forget(menu, i);
            // SAFETY: a stale menu only makes the call fail.
            let _ = unsafe { DeleteMenu(menu, i, MF_BYPOSITION) };
        }
    }

    /// Drops what the bar knows about the item at `position` and about the items below it.
    fn forget(&self, menu: HMENU, position: u32) {
        let Some(info) = item_info(menu, position) else {
            return;
        };
        self.0.items.borrow_mut().remove(&info.dwItemData);
        for i in 0..count(info.hSubMenu) {
            self.forget(info.hSubMenu, i);
        }
    }

    /// Windows caches the sizes of owner-drawn items: call it after a DPI change.
    pub fn remeasure(&self) {
        fn touch(menu: HMENU) {
            for i in 0..count(menu) {
                if let Some(mut info) = item_info(menu, i) {
                    info.fMask = MIIM_FTYPE;
                    // SAFETY: `info` has its size set and was filled by Windows.
                    let _ = unsafe { SetMenuItemInfoW(menu, i, true, &raw const info) };
                    touch(info.hSubMenu);
                }
            }
        }
        self.0.tops.borrow().iter().for_each(|t| touch(t.menu.get()));
        self.0.popups.borrow().iter().for_each(|p| touch(p.get()));
    }

    /// Drops every menu (language or theme switch); build them again afterwards. A menu that is open
    /// (the theme can change under it) closes.
    pub fn reset(&self) {
        let bar = &self.0;
        bar.switch_to.set(None);
        // SAFETY: plain call; without a menu it only fails.
        let _ = unsafe { EndMenu() };
        let menus = (bar.tops.take(), bar.popups.take());
        bar.items.borrow_mut().clear();
        bar.hot.set(None);
        bar.open.set(None);
        drop(menus); // before the brush they are painted with
        bar.background.replace(flyout_brush());
    }

    fn new_popup(&self) -> Option<Menu> {
        let menu = Menu::popup()?;
        let info = MENUINFO {
            cbSize: size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND | MIM_STYLE,
            dwStyle: MNS_CHECKORBMP,
            hbrBack: self.0.background.borrow().get(),
            ..Default::default()
        };
        // SAFETY: `info` has its size set; the brush lives as long as the menus (reset).
        let _ = unsafe { SetMenuInfo(menu.get(), &raw const info) };
        Some(menu)
    }

    fn insert(&self, menu: HMENU, item: Item, id: u32, column: bool, submenu: Option<HMENU>) -> bool {
        let key = self.0.last_item.get() + 1;
        self.0.last_item.set(key);
        // Screen readers read the string; a '&' in it would be taken for a mnemonic.
        let text = HSTRING::from(item.text.replace('&', "&&"));
        let (mut mask, mut kind) = (MIIM_FTYPE | MIIM_DATA, MFT_OWNERDRAW);
        match item.kind {
            Kind::Command => mask = mask | MIIM_ID | MIIM_STRING,
            Kind::Submenu => mask = mask | MIIM_SUBMENU | MIIM_STRING,
            Kind::Separator | Kind::Blank => kind |= MFT_SEPARATOR,
        }
        if item.radio {
            kind |= MFT_RADIOCHECK;
        }
        if column {
            kind |= MFT_MENUBREAK;
        }
        let info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: mask,
            fType: kind,
            wID: id,
            hSubMenu: submenu.unwrap_or_default(),
            dwItemData: key,
            dwTypeData: PWSTR(text.as_ptr().cast_mut()),
            ..Default::default()
        };
        self.0.items.borrow_mut().insert(key, Rc::new(item));
        // SAFETY: `info` has its size set; Windows copies the string and does not write to it.
        let done = unsafe { InsertMenuItemW(menu, count(menu), true, &raw const info) }.is_ok();
        if !done {
            self.0.items.borrow_mut().remove(&key);
        }
        done
    }

    // The bar, in client coordinates.

    /// Places the menus from `left` on, side by side.
    pub fn layout(&self, left: f32, top: f32, height: f32) {
        let f = self.0.fonts.get();
        let mut x = left;
        for t in self.0.tops.borrow_mut().iter_mut() {
            let width = f.text_width(Font::Body, &t.label) + f.f(20.0);
            t.rect = RectF::new(x, top, x + width, top + height);
            x += width + f.f(2.0);
        }
    }

    pub fn paint(&self, c: &mut Canvas<'_>) {
        let (f, p) = (c.fonts(), theme::palette());
        for (i, t) in self.0.tops.borrow().iter().enumerate() {
            let (open, hot) = (self.0.open.get() == Some(i), self.0.hot.get() == Some(i));
            if open || hot {
                c.fill(t.rect, if open { p.selected } else { p.hover }, f.f(4.0));
            }
            let color = if open || hot { p.text } else { p.text2 };
            c.text(&t.label, t.rect, Font::Body, color, Align::Center);
        }
    }

    /// From the first menu to the last; empty without any.
    #[must_use]
    pub fn bounds(&self) -> RectF {
        self.0.bounds()
    }

    /// The menu at a client point.
    #[must_use]
    pub fn hit_test(&self, point: (i32, i32)) -> Option<usize> {
        self.0.hit_test(point)
    }

    /// The menu under the pointer; true: repaint.
    pub fn set_hot(&self, index: Option<usize>) -> bool {
        self.0.hot.replace(index) != index
    }

    /// The menus on the bar, for screen readers.
    #[must_use]
    pub fn menus(&self) -> Vec<TopInfo> {
        let tops = self.0.tops.borrow();
        tops.iter()
            .map(|t| TopInfo {
                label: t.label.clone(),
                mnemonic: t.mnemonic,
                rect: t.rect,
            })
            .collect()
    }

    /// The menu that is open now.
    #[must_use]
    pub fn open_menu(&self) -> Option<usize> {
        self.0.open.get()
    }

    // Modal loops.

    /// Opens menu `index` and runs its loop, switching to others as the user does. The chosen
    /// command is posted to `owner` as `WM_COMMAND`. `keyboard`: the first item is highlighted.
    pub fn open(&self, owner: HWND, index: usize, keyboard: bool) {
        let bar = &self.0;
        if index >= bar.tops.borrow().len() || TRACKING.with_borrow(Option::is_some) {
            return;
        }
        bar.owner.set(owner);
        let (mut next, mut keyboard) = (Some(index), keyboard);
        let mut command = 0;
        while let Some(index) = next {
            let top = bar.tops.borrow().get(index).map(|t| (t.menu.get(), t.rect.truncate()));
            let Some((menu, rect)) = top else {
                break; // the menus were built again meanwhile
            };
            bar.open.set(Some(index));
            bar.switch_to.set(None);
            bar.active.set(HMENU::default());
            bar.on_submenu.set(false);
            bar.invalidate();
            let (left, top) = sys::to_screen(owner, (rect.left, rect.top));
            let params = TPMPARAMS {
                cbSize: size_of::<TPMPARAMS>() as u32,
                rcExclude: gdi::rect(RectI::new(left, top, left + rect.width(), top + rect.height())),
            };
            if keyboard {
                sys::post(owner, WM_KEYDOWN, usize::from(VK_DOWN.0), 0); // highlight the first item
            }
            TRACKING.set(Some(Rc::clone(bar)));
            {
                let _filter = Hook::new(WH_MSGFILTER, Some(filter));
                let _frames = Hook::new(WH_CALLWNDPROC, Some(watch_menus));
                let flags = TPM_LEFTALIGN | TPM_TOPALIGN | TPM_VERTICAL | TPM_RETURNCMD;
                let below = top + rect.height();
                // SAFETY: `params` lives across the call; a menu destroyed meanwhile ends the loop.
                command = unsafe { TrackPopupMenuEx(menu, flags.0, left, below, owner, Some(&raw const params)) }.0;
            }
            TRACKING.set(None);
            if command != 0 {
                break;
            }
            next = bar.switch_to.get();
            keyboard = bar.switch_by_keyboard.get();
        }
        bar.open.set(None);
        bar.hot.set(bar.hit_test(sys::to_client(owner, sys::cursor())));
        bar.invalidate();
        if command != 0 {
            sys::post(owner, WM_COMMAND, command as usize, 0);
        }
    }

    /// Alt+letter (`WM_SYSCHAR` in the message loop, `SC_KEYMENU`); true when a menu has it.
    pub fn open_by_mnemonic(&self, owner: HWND, key: char) -> bool {
        let key = lower(key);
        let index = self.0.tops.borrow().iter().position(|t| t.mnemonic == Some(key));
        if let Some(index) = index {
            self.open(owner, index, true);
        }
        index.is_some()
    }

    /// Runs a context menu at a screen point; the chosen command is posted to `owner`.
    pub fn track_context(&self, owner: HWND, menu: HMENU, (x, y): (i32, i32)) {
        let flags = TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD;
        let command = {
            let _frames = Hook::new(WH_CALLWNDPROC, Some(watch_menus));
            // SAFETY: plain values; a stale menu only makes the call fail.
            unsafe { TrackPopupMenuEx(menu, flags.0, x, y, owner, None) }.0
        };
        if command != 0 {
            sys::post(owner, WM_COMMAND, command as usize, 0);
        }
    }

    /// The owner's messages about menus: `WM_MEASUREITEM` and `WM_DRAWITEM` of menu items, and
    /// `WM_MENUSELECT`. None: not about a menu.
    pub fn handle(&self, msg: &Msg) -> Option<isize> {
        match msg.id {
            WM_MEASUREITEM => {
                let asked = msg.measure_item().filter(|m| m.CtlType == ODT_MENU)?;
                if let Some(item) = self.0.item(asked.itemData) {
                    let (width, height) = measure(&item, &self.0.fonts.get());
                    msg.set_item_size(width, height);
                }
                Some(1)
            }
            WM_DRAWITEM => {
                let asked = msg.draw_item().filter(|d| d.CtlType == ODT_MENU)?;
                if let Some(item) = self.0.item(asked.itemData) {
                    draw(&item, &asked, &self.0.fonts.get());
                }
                Some(1)
            }
            WM_MENUSELECT => {
                let flags = win::hiword(msg.wparam);
                self.0.active.set(HMENU(msg.lparam as *mut _));
                self.0.on_submenu.set(flags != 0xFFFF && flags & MF_POPUP.0 != 0);
                Some(0)
            }
            _ => None,
        }
    }
}

impl Bar {
    fn item(&self, key: usize) -> Option<Rc<Item>> {
        self.items.borrow().get(&key).cloned()
    }

    fn bounds(&self) -> RectF {
        let tops = self.tops.borrow();
        match (tops.first(), tops.last()) {
            (Some(first), Some(last)) => RectF {
                right: last.rect.right,
                ..first.rect
            },
            _ => RectF::default(),
        }
    }

    fn hit_test(&self, (x, y): (i32, i32)) -> Option<usize> {
        let tops = self.tops.borrow();
        tops.iter().position(|t| t.rect.contains(x as f32, y as f32))
    }

    fn invalidate(&self) {
        let owner = self.owner.get();
        sys::invalidate_f(owner, self.bounds());
        sys::update(owner);
    }

    /// A message of the menu loop; true: taken.
    fn filter(&self, msg: &MSG) -> bool {
        let Some(open) = self.open.get() else {
            return false;
        };
        match msg.message {
            WM_KEYDOWN => {
                let key = msg.wParam.0;
                let right = key == usize::from(VK_RIGHT.0);
                if !right && key != usize::from(VK_LEFT.0) {
                    return false;
                }
                let (count, top) = {
                    let tops = self.tops.borrow();
                    let Some(top) = tops.get(open) else {
                        return false;
                    };
                    (tops.len(), top.menu.get())
                };
                let active = self.active.get();
                let in_submenu = !active.is_invalid() && active != top;
                let in_or_out = if right { self.on_submenu.get() } else { in_submenu };
                // Into a submenu, out of it, or to the next column: Windows does that.
                if in_or_out || has_column(if in_submenu { active } else { top }, right) {
                    return false;
                }
                let to = if right { open + 1 } else { open + count - 1 } % count;
                self.switch(Some(to), true);
                true
            }
            WM_MOUSEMOVE | WM_LBUTTONDOWN => {
                let owner = self.owner.get();
                // SAFETY: plain query.
                if unsafe { WindowFromPoint(msg.pt) } != owner {
                    return false;
                }
                let index = self.hit_test(sys::to_client(owner, (msg.pt.x, msg.pt.y)));
                if msg.message == WM_MOUSEMOVE && index.is_some_and(|i| i != open) {
                    self.switch(index, false);
                    true
                } else if msg.message == WM_LBUTTONDOWN && index == Some(open) {
                    self.switch(None, false); // clicking the open menu's title closes it
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    fn switch(&self, to: Option<usize>, keyboard: bool) {
        self.switch_to.set(to);
        self.switch_by_keyboard.set(keyboard);
        // SAFETY: ends the loop this filter is called from.
        let _ = unsafe { EndMenu() };
    }
}

/// What an item of a menu that opens looks like: for [`update_items`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemState {
    pub enabled: bool,
    /// None: the mark stays as it is.
    pub checked: Option<bool>,
}

/// Enables and checks every command of `menu` as it opens (`ApplyMenuState`); `state` gets its id.
pub fn update_items(menu: HMENU, state: impl Fn(u32) -> ItemState) {
    for i in 0..count(menu) {
        // SAFETY: a stale menu only makes the calls fail.
        unsafe {
            let id = GetMenuItemID(menu, i as i32);
            if id == 0 || id == u32::MAX {
                continue; // a separator, a submenu
            }
            let now = state(id);
            let enabled = if now.enabled { MF_ENABLED } else { MF_GRAYED };
            let _ = EnableMenuItem(menu, id, MF_BYCOMMAND | enabled);
            if let Some(checked) = now.checked {
                let mark = if checked { MF_CHECKED } else { MF_UNCHECKED };
                CheckMenuItem(menu, id, (MF_BYCOMMAND | mark).0);
            }
        }
    }
}

fn flyout_brush() -> Brush {
    Brush::solid(theme::palette().flyout.to_colorref())
}

fn count(menu: HMENU) -> u32 {
    if menu.is_invalid() {
        return 0;
    }
    // SAFETY: a stale menu gives -1.
    unsafe { GetMenuItemCount(Some(menu)) }.max(0) as u32
}

fn item_info(menu: HMENU, position: u32) -> Option<MENUITEMINFOW> {
    let mut info = MENUITEMINFOW {
        cbSize: size_of::<MENUITEMINFOW>() as u32,
        fMask: MIIM_FTYPE | MIIM_DATA | MIIM_SUBMENU,
        ..Default::default()
    };
    // SAFETY: `info` has its size set and asks for no string.
    unsafe { GetMenuItemInfoW(menu, position, true, &raw mut info) }.ok()?;
    Some(info)
}

/// An item's screen rectangle in the open popup.
fn item_rect(menu: HMENU, position: u32) -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: `r` receives the rectangle.
    unsafe { GetMenuItemRect(None, menu, position, &raw mut r) }.ok()?;
    Some(r)
}

/// The popup has a column at the right (or left) of the highlighted item.
fn has_column(menu: HMENU, right: bool) -> bool {
    // SAFETY: a plain query; a stale menu has no items to ask about.
    let highlighted = |&i: &u32| unsafe { GetMenuState(menu, i, MF_BYPOSITION) } & MF_HILITE.0 != 0;
    let items = count(menu);
    let Some(here) = (0..items).find(highlighted).and_then(|i| item_rect(menu, i)) else {
        return false;
    };
    (0..items).filter_map(|i| item_rect(menu, i)).any(|r| {
        if right {
            r.left >= here.right
        } else {
            r.right <= here.left
        }
    })
}

/// "&File" -> "File", 'f'.
fn split_mnemonic(label: &str) -> (String, Option<char>) {
    let mnemonic = label.split_once('&').and_then(|(_, after)| after.chars().next());
    match mnemonic {
        Some(key) => (label.replacen('&', "", 1), Some(lower(key))),
        None => (label.to_owned(), None),
    }
}

fn lower(key: char) -> char {
    key.to_lowercase().next().unwrap_or(key)
}

/// An item's size in pixels.
fn measure(item: &Item, f: &Fonts) -> (u32, u32) {
    match item.kind {
        Kind::Separator => return (f.s(40) as u32, f.s(9) as u32),
        Kind::Blank => return (f.s(40) as u32, f.s(30) as u32),
        Kind::Command | Kind::Submenu => {}
    }
    let end = if item.kind == Kind::Submenu {
        f.f(28.0)
    } else if item.shortcut.is_empty() {
        0.0
    } else {
        f.text_width(Font::Caption, &item.shortcut) + f.f(32.0)
    };
    let width = f.f(36.0) + f.text_width(Font::Body, &item.text) + end + f.f(16.0);
    (width as u32, f.s(30) as u32)
}

fn draw(item: &Item, on: &DRAWITEMSTRUCT, f: &Fonts) {
    let has = |flags: u32| on.itemState.0 & flags != 0;
    let disabled = has(ODS_DISABLED.0 | ODS_GRAYED.0);
    let look = Look {
        disabled,
        selected: has(ODS_SELECTED.0) && !disabled,
        checked: has(ODS_CHECKED.0),
    };
    let r = RectI::new(on.rcItem.left, on.rcItem.top, on.rcItem.right, on.rcItem.bottom);
    paint(on.hDC, r, f, |c| draw_in(c, r.to_f(), item, look), None);
    if item.kind == Kind::Submenu {
        // Windows paints its own (light) submenu arrow after WM_DRAWITEM; keep it out of the item.
        // SAFETY: the DC of the WM_DRAWITEM being handled.
        unsafe { ExcludeClipRect(on.hDC, r.left, r.top, r.right, r.bottom) };
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Look {
    disabled: bool,
    selected: bool,
    checked: bool,
}

fn draw_in(c: &mut Canvas<'_>, r: RectF, item: &Item, look: Look) {
    let (f, p) = (c.fonts(), theme::palette());
    c.replace(r, p.flyout);
    match item.kind {
        Kind::Blank => return,
        Kind::Separator => {
            let y = f32::midpoint(r.top, r.bottom).floor() + 0.5;
            let (from, to) = ((r.left + f.f(4.0), y), (r.right - f.f(4.0), y));
            return c.line(from, to, p.flyout_stroke, 1.0);
        }
        Kind::Command | Kind::Submenu => {}
    }
    if look.selected {
        c.fill(r.inset(f.f(4.0), f.f(2.0)), p.flyout_hot, f.f(4.0));
    }
    let unless_disabled = |color| if look.disabled { p.text_disabled } else { color };
    let part = |left, right| RectF::new(left, r.top, right, r.bottom);
    if look.checked && item.radio {
        let middle = (r.left + f.f(20.0), f32::midpoint(r.top, r.bottom));
        c.circle(middle, f.f(3.5), unless_disabled(p.accent_text));
    } else if look.checked {
        let mark = part(r.left + f.f(10.0), r.left + f.f(30.0));
        c.icon(icon::CHECK, mark, Font::IconSmall, unless_disabled(p.text));
    }
    let text = part(r.left + f.f(36.0), r.right - f.f(12.0));
    c.text(&item.text, text, Font::Body, unless_disabled(p.text), Align::Left);
    if item.kind == Kind::Submenu {
        let arrow = part(r.right - f.f(28.0), r.right - f.f(10.0));
        c.icon(icon::CHEVRON_RIGHT, arrow, Font::IconSmall, unless_disabled(p.text2));
    } else if !item.shortcut.is_empty() {
        let shortcut = part(r.left, r.right - f.f(16.0));
        c.text(
            &item.shortcut,
            shortcut,
            Font::Caption,
            unless_disabled(p.text3),
            Align::Right,
        );
    }
}

// ---------------------------------------------------------------------------------------------
// The menu loop's hooks and the popups' frames
// ---------------------------------------------------------------------------------------------

/// A hook of this thread, while it lives.
struct Hook(Option<HHOOK>);

impl Hook {
    fn new(kind: WINDOWS_HOOK_ID, hook: HOOKPROC) -> Self {
        // SAFETY: a hook of this thread only, with a procedure of this module.
        Self(unsafe { SetWindowsHookExW(kind, hook, None, GetCurrentThreadId()) }.ok())
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        if let Some(hook) = self.0 {
            // SAFETY: our own hook, removed once.
            let _ = unsafe { UnhookWindowsHookEx(hook) };
        }
    }
}

unsafe extern "system" fn filter(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == MSGF_MENU as i32 {
        // SAFETY: WH_MSGFILTER passes the message in lparam, valid during the call.
        let msg = unsafe { &*(lparam.0 as *const MSG) };
        let bar = TRACKING.with_borrow(Clone::clone);
        if bar.is_some_and(|bar| bar.filter(msg)) {
            return LRESULT(1);
        }
    }
    // SAFETY: forwards the hook call.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// While a menu loop runs: each popup menu window this thread creates gets [`MenuFrame`].
unsafe extern "system" fn watch_menus(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: WH_CALLWNDPROC passes a CWPSTRUCT in lparam, valid during the call.
        let call = unsafe { &*(lparam.0 as *const CWPSTRUCT) };
        if call.message == WM_CREATE && sys::class_name(call.hwnd) == "#32768" {
            win::subclass(call.hwnd, 1, Rc::new(MenuFrame));
            let border = theme::palette().flyout_stroke.to_colorref();
            set_dwm(call.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL.0 as u32);
            set_dwm(call.hwnd, DWMWA_BORDER_COLOR, border);
        }
    }
    // SAFETY: forwards the hook call.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Windows draws a popup menu's frame (window class #32768) in the classic 3D style whatever the
/// menu's background: dark on the dark theme it vanished, on the light one it is a heavy double
/// line. The frame is painted from the palette instead, with Windows 11's rounded corners and its
/// one-pixel border (DWM).
struct MenuFrame;

impl Handler for MenuFrame {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        let hwnd = msg.hwnd;
        match msg.id {
            WM_PAINT => {
                let result = msg.default();
                gdi::with_window_dc(hwnd, false, |dc| paint_gaps(hwnd, dc, (0, 0)));
                Some(result)
            }
            WM_NCPAINT => {
                gdi::with_window_dc(hwnd, true, |dc| paint_frame(hwnd, dc));
                Some(0)
            }
            WM_PRINT => {
                // The menu's fade-in animation paints through WM_PRINT.
                let result = msg.default();
                let dc = HDC(msg.wparam as *mut _);
                if msg.lparam & PRF_NONCLIENT as isize != 0 {
                    paint_frame(hwnd, dc);
                }
                if msg.lparam & PRF_CLIENT as isize != 0 {
                    let (window, client) = (sys::window_rect(hwnd), sys::to_screen(hwnd, (0, 0)));
                    paint_gaps(hwnd, dc, (client.0 - window.left, client.1 - window.top));
                }
                Some(result)
            }
            _ => None,
        }
    }
}

fn paint_frame(hwnd: HWND, dc: HDC) {
    let window = sys::window_rect(hwnd);
    let origin = sys::to_screen(hwnd, (0, 0));
    let client = sys::client_rect(hwnd).offset(origin.0 - window.left, origin.1 - window.top);
    let whole = window.offset(-window.left, -window.top);
    // SAFETY: the DC of the paint being handled; its state is saved here and restored below.
    let saved = unsafe {
        let saved = SaveDC(dc);
        ExcludeClipRect(dc, client.left, client.top, client.right, client.bottom);
        saved
    };
    gdi::fill(dc, whole, &flyout_brush());
    gdi::frame(dc, whole, &Brush::solid(theme::palette().flyout_stroke.to_colorref()));
    // SAFETY: as above.
    let _ = unsafe { RestoreDC(dc, saved) };
}

/// Between the columns of a long menu and under a shorter column no item paints, and Windows leaves
/// that space black: it is filled from the palette, around the items. `origin`: the client area's
/// top left in `dc` (under WM_PRINT, the window's DC).
fn paint_gaps(hwnd: HWND, dc: HDC, (x, y): (i32, i32)) {
    // SAFETY: MN_GETHMENU carries no parameters.
    let menu = HMENU(unsafe { sys::send(hwnd, MN_GETHMENU, 0, 0) } as *mut _);
    let rects: Option<Vec<RECT>> = (0..count(menu)).map(|i| item_rect(menu, i)).collect();
    // Without every item's place, nothing: the fill would cover items.
    let Some(rects) = rects.filter(|r| !r.is_empty()) else {
        return;
    };
    // SAFETY: as in paint_frame.
    let saved = unsafe { SaveDC(dc) };
    for r in rects {
        let corner = |x, y| POINT { x, y };
        let mut p = [corner(r.left, r.top), corner(r.right, r.bottom)];
        // SAFETY: the points are read and written by the call; the DC as in paint_frame.
        unsafe {
            MapWindowPoints(None, Some(hwnd), &mut p);
            ExcludeClipRect(dc, p[0].x + x, p[0].y + y, p[1].x + x, p[1].y + y);
        }
    }
    gdi::fill(dc, sys::client_rect(hwnd).offset(x, y), &flyout_brush());
    // SAFETY: as in paint_frame.
    let _ = unsafe { RestoreDC(dc, saved) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mnemonics() {
        assert_eq!(split_mnemonic("&File"), ("File".into(), Some('f')));
        assert_eq!(split_mnemonic("Pomo&c"), ("Pomoc".into(), Some('c')));
        assert_eq!(split_mnemonic("&Źródło"), ("Źródło".into(), Some('ź')));
        assert_eq!(split_mnemonic("Plain"), ("Plain".into(), None));
        assert_eq!(split_mnemonic("End&"), ("End&".into(), None));
    }

    #[test]
    fn the_bar_lays_out_and_hits() {
        let m = MenuBar::new(&SharedFonts::new(96));
        assert_eq!(m.bounds(), RectF::default());
        m.add_menu("&File");
        m.add_menu("&Android");
        m.layout(10.0, 4.0, 28.0);
        let menus = m.menus();
        assert_eq!(menus[0].rect.left, 10.0);
        assert!((menus[1].rect.left - menus[0].rect.right - 2.0).abs() < 1e-3);
        assert_eq!(m.bounds().right, menus[1].rect.right);
        assert_eq!(m.hit_test((12, 10)), Some(0));
        assert_eq!(m.hit_test((menus[1].rect.left as i32 + 2, 10)), Some(1));
        assert_eq!(m.hit_test((12, 40)), None);
        assert!(m.set_hot(Some(1)) && !m.set_hot(Some(1)) && m.set_hot(None));
    }

    #[test]
    fn items_come_and_go() {
        let m = MenuBar::new(&SharedFonts::new(96));
        let file = m.add_menu("&File");
        m.add_item(file, 1000, "R&D folder", "Ctrl+I", ItemOptions::default());
        m.add_separator(file);
        let sub = m.add_submenu(file, "More");
        let radio = ItemOptions {
            radio: true,
            column: false,
        };
        m.add_item(sub, 1001, "Inside", "", radio);
        m.add_blank(sub, true);
        assert_eq!((count(file), count(sub)), (3, 2));
        assert_eq!(m.0.items.borrow().len(), 5);
        let first = item_info(file, 0).unwrap();
        assert_eq!(m.0.item(first.dwItemData).unwrap().text, "R&D folder");
        update_items(file, |id| ItemState {
            enabled: id != 1000,
            checked: Some(true),
        });
        // SAFETY: our own menu.
        let state = unsafe { GetMenuState(file, 1000, MF_BYCOMMAND) };
        assert_eq!(state & (MF_GRAYED | MF_CHECKED).0, (MF_GRAYED | MF_CHECKED).0);
        m.remeasure();
        m.clear(file);
        assert_eq!(count(file), 0);
        assert!(m.0.items.borrow().is_empty(), "the submenu's items too");
        m.add_item(file, 1000, "Again", "", ItemOptions::default());
        m.reset();
        assert!(m.menus().is_empty() && m.0.items.borrow().is_empty());
    }

    #[test]
    fn items_are_drawn() {
        use crate::preview::{SHEETS, name, sheet};
        let item = |text: &str, shortcut: &str, radio, kind| Item {
            text: text.into(),
            shortcut: shortcut.into(),
            radio,
            kind,
        };
        let look = |disabled, selected, checked| Look {
            disabled,
            selected,
            checked,
        };
        let items = [
            (
                item("Install or update", "Ctrl+I", false, Kind::Command),
                look(false, true, false),
            ),
            (item("Update check", "", false, Kind::Command), look(false, false, true)),
            (
                item("Follow Windows", "", true, Kind::Command),
                look(false, false, true),
            ),
            (item("", "", false, Kind::Separator), look(false, false, false)),
            (item("Not now", "F5", false, Kind::Command), look(true, false, true)),
            (item("Language", "", false, Kind::Submenu), look(false, false, false)),
        ];
        for at in SHEETS {
            let picture = sheet(at.0, at.1, 300, 220, |c| {
                let f = c.fonts();
                c.clear(theme::base());
                let bar = MenuBar::new(&SharedFonts::new(at.0));
                for label in ["&File", "&Source", "&Android", "&View"] {
                    bar.add_menu(label);
                }
                bar.layout(f.f(8.0), f.f(4.0), f.f(28.0));
                bar.set_hot(Some(1));
                bar.0.open.set(Some(2));
                bar.paint(c);
                let mut y = f.f(40.0);
                for (item, look) in &items {
                    let height = measure(item, f).1 as f32;
                    draw_in(c, RectF::new(f.f(8.0), y, f.f(280.0), y + height), item, *look);
                    y += height;
                }
            });
            picture.save(&name("menus", at));
            let flyout = if at.1 { 0x2C_2C2C } else { 0xF9_F9F9 };
            assert!(picture.count(flyout) > 10_000);
        }
    }

    #[test]
    fn sizes() {
        let f = Fonts::new(96);
        let item = |text: &str, shortcut: &str, kind| Item {
            text: text.into(),
            shortcut: shortcut.into(),
            radio: false,
            kind,
        };
        let plain = measure(&item("Install", "", Kind::Command), &f);
        let with = measure(&item("Install", "Ctrl+I", Kind::Command), &f);
        assert!(plain.0 < with.0 && plain.1 == 30);
        assert_eq!(measure(&item("", "", Kind::Separator), &f), (40, 9));
        assert_eq!(measure(&item("", "", Kind::Blank), &f), (40, 30));
    }

    /// The menu loop itself, on a desktop nobody sees: Right switches to the next menu, its submenu
    /// opens and closes, and Enter posts the command of the highlighted item.
    #[test]
    fn the_keyboard_walks_the_menus() {
        use crate::preview::{name, on_hidden_desktop, window};
        use crate::win::{Class, ClassLook, Create};
        use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_RETURN};
        use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, WM_TIMER, WS_OVERLAPPEDWINDOW};
        use windows_core::w;

        struct Owner {
            bar: MenuBar,
            step: Cell<usize>,
            seen: RefCell<Vec<(Option<usize>, bool)>>,
            command: Cell<u32>,
            dark: bool,
            keys: &'static [VIRTUAL_KEY],
        }
        impl Handler for Owner {
            fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
                if let Some(result) = self.bar.handle(msg) {
                    return Some(result);
                }
                match msg.id {
                    WM_TIMER => {
                        let step = self.step.replace(self.step.get() + 1);
                        let in_submenu = self.bar.0.active.get() != HMENU::default() && {
                            let tops = self.bar.0.tops.borrow();
                            !tops.iter().any(|t| t.menu.get() == self.bar.0.active.get())
                        };
                        self.seen.borrow_mut().push((self.bar.open_menu(), in_submenu));
                        if step == 2 {
                            // SAFETY: plain query on this thread's desktop.
                            let popup = unsafe { FindWindowW(w!("#32768"), None) }.unwrap();
                            window(popup).save(&name("popup", (96, self.dark)));
                        }
                        match self.keys.get(step) {
                            Some(key) => {
                                sys::post(msg.hwnd, WM_KEYDOWN, usize::from(key.0), 0);
                            }
                            None => {
                                // Nothing chosen: the test fails instead of hanging.
                                // SAFETY: plain call.
                                let _ = unsafe { EndMenu() };
                            }
                        }
                        Some(0)
                    }
                    WM_COMMAND => {
                        self.command.set(msg.command()?.0);
                        win::quit(0);
                        Some(0)
                    }
                    _ => None,
                }
            }
        }
        // (keys, the open menu and whether the keyboard is in a submenu before each, the command)
        type Walk = (&'static [VIRTUAL_KEY], &'static [(Option<usize>, bool)], u32);
        let walks: [Walk; 2] = [
            // File; View after Right; still View, on Theme; its submenu; back; and in again.
            (
                &[VK_RIGHT, VK_DOWN, VK_RIGHT, VK_LEFT, VK_RIGHT, VK_RETURN],
                &[
                    (Some(0), false),
                    (Some(1), false),
                    (Some(1), false),
                    (Some(1), true),
                    (Some(1), false),
                    (Some(1), true),
                ],
                30,
            ),
            // Right on "Log" goes to the second column, not back to File.
            (
                &[VK_RIGHT, VK_RIGHT, VK_RETURN],
                &[(Some(0), false), (Some(1), false), (Some(1), false)],
                21,
            ),
        ];
        for (dark, (keys, expected, command)) in [(true, walks[0]), (false, walks[0]), (true, walks[1])] {
            on_hidden_desktop(move || {
                theme::use_palette(dark);
                let owner = Rc::new(Owner {
                    bar: MenuBar::new(&SharedFonts::new(96)),
                    step: Cell::new(0),
                    seen: RefCell::default(),
                    command: Cell::new(0),
                    dark,
                    keys,
                });
                let plain = ItemOptions::default();
                let file = owner.bar.add_menu("&File");
                owner.bar.add_item(file, 10, "Open", "Ctrl+O", plain);
                let view = owner.bar.add_menu("&View");
                owner.bar.add_item(view, 20, "Log", "Ctrl+L", plain);
                owner.bar.add_separator(view);
                let theme = owner.bar.add_submenu(view, "Theme");
                owner
                    .bar
                    .add_item(theme, 30, "Dark", "", ItemOptions { radio: true, ..plain });
                owner.bar.add_item(
                    view,
                    21,
                    "A long item in the second column",
                    "",
                    ItemOptions { column: true, ..plain },
                );
                owner.bar.layout(4.0, 4.0, 28.0);
                let class = Class::<Owner>::register("WSARust.Test.Menus", ClassLook::default()).unwrap();
                let with = Create {
                    style: WS_OVERLAPPEDWINDOW,
                    rect: RectI::new(50, 50, 450, 350),
                    ..Default::default()
                };
                let hwnd = class.create(&owner, &with).unwrap();
                sys::show_active(hwnd);
                sys::set_timer(hwnd, 1, std::time::Duration::from_millis(60));
                assert!(!owner.bar.open_by_mnemonic(hwnd, 'x'));
                assert!(owner.bar.open_by_mnemonic(hwnd, 'F'));
                sys::kill_timer(hwnd, 1);
                assert_eq!(owner.bar.open_menu(), None);
                win::message_loop(hwnd, None, |_| false);
                let seen = owner.seen.borrow().clone();
                assert_eq!(seen[..expected.len()], *expected);
                assert_eq!(owner.command.get(), command);
                sys::destroy(hwnd);
            });
        }
    }
}
