// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Windows' task dialog as the app file dialog uses it: pages with one button and one to leave, shown
//! one after the other in the same window (`Base`, `ShowProgressPage`, `OnEvent`, `Subclass` and
//! `ShowError` of `legacy/src/gui/ApkDialog.cpp`).
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::Win32::Foundation::{HWND, LPARAM, S_FALSE, S_OK, WPARAM};
use windows::Win32::UI::Controls::{
    TASKDIALOG_BUTTON, TASKDIALOG_MESSAGES, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_ERROR_ICON, TD_WARNING_ICON,
    TDCBF_CANCEL_BUTTON, TDCBF_CLOSE_BUTTON, TDE_CONTENT, TDF_ALLOW_DIALOG_CANCELLATION,
    TDF_POSITION_RELATIVE_TO_WINDOW, TDF_SHOW_MARQUEE_PROGRESS_BAR, TDF_SIZE_TO_CONTENT, TDF_USE_HICON_MAIN,
    TDM_NAVIGATE_PAGE, TDM_SET_ELEMENT_TEXT, TDM_SET_MARQUEE_PROGRESS_BAR, TDM_SET_PROGRESS_BAR_MARQUEE,
    TDM_SET_PROGRESS_BAR_POS, TDM_SET_PROGRESS_BAR_RANGE, TDN_BUTTON_CLICKED, TDN_CREATED, TDN_DESTROYED,
    TDN_NAVIGATED, TaskDialogIndirect,
};
use windows_core::{HRESULT, HSTRING, PCWSTR};
use wsa_gui::gdi::{Icon, IconSize};
use wsa_gui::win::{self, Handler, Msg, make_long};

/// The program's icon (`IDI_APP` of `resources/resource.h`).
const IDI_APP: u16 = 1;

/// The picture of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageIcon {
    /// The program's own.
    App,
    Warning,
    Error,
}

/// What a page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Page {
    pub icon: PageIcon,
    /// The large line.
    pub instruction: String,
    pub content: String,
    /// Its id and text ("&Install"): the default one.
    pub button: Option<(i32, String)>,
    /// The button that leaves is Cancel; else Close.
    pub cancel: bool,
    /// A progress bar that runs without end until [`TaskDialog::set_percent`].
    pub progress: bool,
}

/// What the dialog tells its user. Called on the dialog's thread, inside its message loop.
pub(crate) trait Events {
    /// The dialog exists, with its first page.
    fn created(&self, dialog: &Rc<TaskDialog>);
    /// Another page is shown now.
    fn navigated(&self, dialog: &Rc<TaskDialog>);
    /// A button (`IDCANCEL` for Cancel, Close, Esc and the X): true closes the dialog.
    fn clicked(&self, dialog: &Rc<TaskDialog>, button: i32) -> bool;
    /// The message given to [`run`] was posted to the dialog.
    fn message(&self, dialog: &Rc<TaskDialog>);
}

/// A page as Windows reads it. Boxed and kept until the dialog is gone: its addresses stay.
struct Native {
    config: TASKDIALOGCONFIG,
    _strings: [HSTRING; 4],
    _button: Box<TASKDIALOG_BUTTON>,
}

/// The dialog on the screen.
pub(crate) struct TaskDialog {
    title: String,
    icon: Option<Icon>,
    hwnd: Cell<HWND>,
    /// The progress bar runs without end.
    marquee: Cell<bool>,
    #[allow(clippy::vec_box)] // Windows keeps the addresses
    pages: RefCell<Vec<Box<Native>>>,
    /// The text shown last in the page's place.
    content: RefCell<HSTRING>,
    message: u32,
    events: Rc<dyn Events>,
}

impl TaskDialog {
    pub fn hwnd(&self) -> HWND {
        self.hwnd.get()
    }

    fn send(&self, message: TASKDIALOG_MESSAGES, wparam: usize, lparam: isize) {
        // SAFETY: a message of a task dialog; the callers pass plain values, or pointers to what
        // `pages` and `content` keep.
        unsafe { wsa_gui::sys::send(self.hwnd.get(), message.0 as u32, wparam, lparam) };
    }

    /// Shows `page` in place of the one before; [`Events::navigated`] follows.
    pub fn navigate(self: &Rc<Self>, page: &Page) {
        let native = self.native(page);
        self.marquee.set(page.progress);
        self.send(TDM_NAVIGATE_PAGE, 0, native as isize);
    }

    /// Another text under the large line.
    pub fn set_content(&self, text: &str) {
        let text = HSTRING::from(text);
        let pointer = text.as_ptr() as isize;
        let before = self.content.replace(text);
        self.send(TDM_SET_ELEMENT_TEXT, TDE_CONTENT.0 as usize, pointer);
        drop(before);
    }

    /// The progress bar runs without end.
    pub fn set_marquee(&self) {
        self.marquee.set(true);
        self.send(TDM_SET_MARQUEE_PROGRESS_BAR, 1, 0);
        self.send(TDM_SET_PROGRESS_BAR_MARQUEE, 1, 0);
    }

    /// The progress bar stands at `percent`.
    pub fn set_percent(&self, percent: u32) {
        if self.marquee.take() {
            self.send(TDM_SET_MARQUEE_PROGRESS_BAR, 0, 0);
            self.send(TDM_SET_PROGRESS_BAR_RANGE, 0, make_long(0, 100) as isize);
        }
        self.send(TDM_SET_PROGRESS_BAR_POS, percent as usize, 0);
    }

    /// Keeps `page` for Windows and returns its address, valid as long as the dialog.
    fn native(self: &Rc<Self>, page: &Page) -> *const TASKDIALOGCONFIG {
        let (id, label) = page.button.clone().unwrap_or_default();
        let strings = [&self.title, &page.instruction, &page.content, &label].map(|s| HSTRING::from(s.as_str()));
        let [title, instruction, content, label] = [0, 1, 2, 3].map(|i: usize| PCWSTR(strings[i].as_ptr()));
        let button = Box::new(TASKDIALOG_BUTTON {
            nButtonID: id,
            pszButtonText: label,
        });
        let mut flags = TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW | TDF_SIZE_TO_CONTENT;
        let mut config = TASKDIALOGCONFIG {
            cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
            hInstance: win::instance(),
            dwCommonButtons: if page.cancel {
                TDCBF_CANCEL_BUTTON
            } else {
                TDCBF_CLOSE_BUTTON
            },
            pszWindowTitle: title,
            pszMainInstruction: instruction,
            pszContent: content,
            pfCallback: Some(callback),
            lpCallbackData: Rc::as_ptr(self) as isize,
            ..Default::default()
        };
        match (page.icon, &self.icon) {
            (PageIcon::App, Some(icon)) => {
                flags |= TDF_USE_HICON_MAIN;
                config.Anonymous1 = TASKDIALOGCONFIG_0 { hMainIcon: icon.get() };
            }
            (PageIcon::App, None) => {}
            (PageIcon::Warning, _) => {
                config.Anonymous1 = TASKDIALOGCONFIG_0 {
                    pszMainIcon: TD_WARNING_ICON,
                }
            }
            (PageIcon::Error, _) => {
                config.Anonymous1 = TASKDIALOGCONFIG_0 {
                    pszMainIcon: TD_ERROR_ICON,
                }
            }
        }
        if page.progress {
            flags |= TDF_SHOW_MARQUEE_PROGRESS_BAR;
        }
        config.dwFlags = flags;
        if page.button.is_some() {
            (config.cButtons, config.pButtons) = (1, &raw const *button);
            config.nDefaultButton = id;
        }
        let native = Box::new(Native {
            config,
            _strings: strings,
            _button: button,
        });
        let pointer = &raw const native.config;
        self.pages.borrow_mut().push(native);
        pointer
    }
}

/// The dialog's own messages: the one its user asked for.
struct Watch(Rc<TaskDialog>);

impl Handler for Watch {
    fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
        if msg.id != self.0.message {
            return None;
        }
        self.0.events.message(&self.0);
        Some(0)
    }
}

unsafe extern "system" fn callback(hwnd: HWND, code: u32, wparam: WPARAM, _: LPARAM, data: isize) -> HRESULT {
    let pointer = data as *const TaskDialog;
    // SAFETY: the TaskDialog of `run`, in an Rc that lives until TaskDialogIndirect has returned; the
    // new reference keeps it during this call.
    let dialog = unsafe {
        Rc::increment_strong_count(pointer);
        Rc::from_raw(pointer)
    };
    match code as i32 {
        code if code == TDN_CREATED.0 => {
            dialog.hwnd.set(hwnd);
            win::subclass(hwnd, 1, Rc::new(Watch(Rc::clone(&dialog))));
            dialog.events.created(&dialog);
        }
        code if code == TDN_DESTROYED.0 => dialog.hwnd.set(HWND::default()),
        code if code == TDN_NAVIGATED.0 => dialog.events.navigated(&dialog),
        code if code == TDN_BUTTON_CLICKED.0 && !dialog.events.clicked(&dialog, wparam.0 as i32) => {
            return S_FALSE;
        }
        _ => {}
    }
    S_OK
}

/// Shows `page` and runs the dialog until it closes; `message` (`WM_APP` + n) is handed to
/// [`Events::message`]. False when the dialog could not be shown.
pub(crate) fn run(title: &str, page: &Page, message: u32, events: Rc<dyn Events>) -> bool {
    let dialog = Rc::new(TaskDialog {
        title: title.to_owned(),
        icon: Icon::resource(IDI_APP, IconSize::Big),
        hwnd: Cell::default(),
        marquee: Cell::new(page.progress),
        pages: RefCell::default(),
        content: RefCell::default(),
        message,
        events,
    });
    let config = dialog.native(page);
    // SAFETY: the configuration and what it points to live in `dialog`, beyond the call.
    unsafe { TaskDialogIndirect(config, None, None, None) }.is_ok()
}

/// A page without more to it than its text.
pub(crate) fn inform(title: &str, icon: PageIcon, instruction: String, content: String) {
    struct Silent;
    impl Events for Silent {
        fn created(&self, _: &Rc<TaskDialog>) {}
        fn navigated(&self, _: &Rc<TaskDialog>) {}
        fn clicked(&self, _: &Rc<TaskDialog>, _: i32) -> bool {
            true
        }
        fn message(&self, _: &Rc<TaskDialog>) {}
    }
    let page = Page {
        icon,
        instruction,
        content,
        button: None,
        cancel: false,
        progress: false,
    };
    run(title, &page, 0, Rc::new(Silent));
}

/// The progress bar's place, as Windows has it.
#[cfg(test)]
pub(crate) fn progress_position(dialog: HWND) -> Option<isize> {
    use windows::Win32::UI::Controls::PBM_GETPOS;
    use windows::Win32::UI::WindowsAndMessaging::{GW_CHILD, GW_HWNDNEXT, GetWindow};
    fn find(parent: HWND) -> Option<HWND> {
        // SAFETY: plain queries on windows of this thread.
        let mut child = unsafe { GetWindow(parent, GW_CHILD) }.ok();
        while let Some(hwnd) = child {
            if wsa_gui::sys::class_name(hwnd) == "msctls_progress32" {
                return Some(hwnd);
            }
            if let Some(found) = find(hwnd) {
                return Some(found);
            }
            // SAFETY: as above.
            child = unsafe { GetWindow(hwnd, GW_HWNDNEXT) }.ok();
        }
        None
    }
    // SAFETY: plain values.
    find(dialog).map(|bar| unsafe { wsa_gui::sys::send(bar, PBM_GETPOS, 0, 0) })
}
