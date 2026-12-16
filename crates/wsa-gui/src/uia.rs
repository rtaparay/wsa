// WSA-Next © 2026 Marek Wesołowski - wesmar
//! UI Automation providers for the windows that draw themselves: port of
//! `legacy/src/gui/Accessibility.cpp` (`Node`, `Access::Window`, `ClientsListening`, `NameControl`).
//! What a window shows is described by its [`Content`].
//!
//! UI Automation calls arrive on the window's thread: the providers ask for COM threading
//! (`ProviderOptions_UseComThreading`), the window's thread is an STA, and the objects are not agile
//! (they would otherwise be called from any thread). Each call still checks its thread. What a
//! screen reader asks to be done (Invoke, Expand, Select...) is posted back to the window: a menu or
//! a dialog must not run inside a call.
//!
//! A window's object keeps a [`Window`] next to its state and:
//! - `WM_CREATE`: [`Window::attach`]; `WM_DESTROY`: [`Window::detach`];
//! - hands every message to [`Window::handle`] before its own handling;
//! - calls the events ([`Window::children_changed`], ...) after a change. They read the content, so no
//!   `RefCell` borrow that [`Content`] needs may be mutable then. They cost nothing while no screen
//!   reader listens.
#![allow(unsafe_code)]
#![allow(non_upper_case_globals)] // the names of UI Automation

use crate::access::{self, Action, Content, Direction, Element, Role, Speech};
use crate::sys;
use crate::win::Msg;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};
use windows::Win32::Foundation::{E_OUTOFMEMORY, HWND, LPARAM, POINT, RPC_E_WRONG_THREAD, WPARAM};
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, SAFEARRAY};
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::{VARENUM, VARIANT, VT_I4, VT_UNKNOWN};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::{CHILDID_SELF, OBJID_CLIENT, WM_GETOBJECT, WM_SETFOCUS};
use windows_core::{BOOL, BSTR, HRESULT, HSTRING, IUnknown, IUnknownImpl, Interface, Result, implement};

struct Pending {
    id: i32,
    action: Action,
    value: String,
}

/// A value that stays on the thread that made it: other threads cannot reach it, and it is leaked
/// rather than dropped if its last owner goes on one of them.
struct ThreadBound<T> {
    thread: u32,
    value: ManuallyDrop<T>,
}

// SAFETY: `get` gives the value only to the thread that made it, and `drop` drops it only there, so
// nothing of T is ever touched by another thread, wherever the wrapper itself is sent or shared.
unsafe impl<T> Send for ThreadBound<T> {}
// SAFETY: as above.
unsafe impl<T> Sync for ThreadBound<T> {}

fn current_thread() -> u32 {
    // SAFETY: plain query.
    unsafe { GetCurrentThreadId() }
}

impl<T> ThreadBound<T> {
    fn new(value: T) -> Self {
        Self {
            thread: current_thread(),
            value: ManuallyDrop::new(value),
        }
    }

    fn get(&self) -> Option<&T> {
        (current_thread() == self.thread).then_some(&*self.value)
    }
}

impl<T> Drop for ThreadBound<T> {
    fn drop(&mut self) {
        if current_thread() == self.thread {
            // SAFETY: the value is not used after this, its only drop.
            unsafe { ManuallyDrop::drop(&mut self.value) };
        }
    }
}

/// What a window and its providers share. The providers may be released on another thread by UI
/// Automation; by then [`Window::detach`] has emptied the state, and only the window's thread can
/// reach it.
struct Shared {
    /// The window's handle value.
    window: usize,
    state: ThreadBound<State>,
}

struct State {
    /// None once the window is gone: every call answers "not available".
    host: RefCell<Option<Weak<dyn Content>>>,
    pending: RefCell<VecDeque<Pending>>,
    /// The window's own provider, until detach.
    root: RefCell<Option<IRawElementProviderSimple>>,
}

impl Shared {
    fn hwnd(&self) -> HWND {
        HWND(self.window as *mut _)
    }

    fn state(&self) -> Result<&State> {
        self.state.get().ok_or_else(|| RPC_E_WRONG_THREAD.into())
    }

    fn host(&self) -> Result<Rc<dyn Content>> {
        let host = self.state()?.host.borrow();
        host.as_ref().and_then(Weak::upgrade).ok_or_else(gone)
    }

    fn elements(&self) -> Result<Vec<Element>> {
        let host = self.host()?;
        let mut all = Vec::new();
        host.access_elements(&mut all);
        Ok(all)
    }

    fn root(&self) -> Result<IRawElementProviderSimple> {
        self.host()?;
        self.state()?.root.borrow().clone().ok_or_else(gone)
    }
}

fn gone() -> windows_core::Error {
    HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32).into()
}

fn not_enabled() -> windows_core::Error {
    HRESULT(UIA_E_ELEMENTNOTENABLED as i32).into()
}

/// "S_OK, nothing there": a null result.
fn nothing() -> windows_core::Error {
    windows_core::Error::empty()
}

/// The message that runs the queued actions (wParam 0) or says where the keyboard is (wParam 1).
fn action_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| sys::registered_message(&format!("{}.Accessibility.Action", wsa_core::config::PRODUCT)))
}
const FOCUS_ARRIVED: usize = 1;

fn control_type(role: Role) -> UIA_CONTROLTYPE_ID {
    match role {
        Role::Group => UIA_GroupControlTypeId,
        Role::Text | Role::Heading => UIA_TextControlTypeId,
        Role::ProgressBar => UIA_ProgressBarControlTypeId,
        Role::List => UIA_ListControlTypeId,
        Role::ListItem => UIA_ListItemControlTypeId,
        Role::MenuBar => UIA_MenuBarControlTypeId,
        Role::MenuItem => UIA_MenuItemControlTypeId,
        Role::Button => UIA_ButtonControlTypeId,
        Role::Edit => UIA_EditControlTypeId,
        Role::Window => UIA_WindowControlTypeId,
    }
}

/// One element as UI Automation sees it. Made for each request and given away: a screen reader
/// holding one keeps asking through it, and it answers from the window's state at that moment.
struct Node {
    shared: Arc<Shared>,
    /// 0: the window itself.
    id: i32,
    /// The handle value of an element that is a child window (an override provider); else 0.
    child: usize,
}

impl Node {
    fn is_root(&self) -> bool {
        self.id == 0
    }

    fn is_child_window(&self) -> bool {
        self.child != 0
    }

    fn child_window(&self) -> HWND {
        HWND(self.child as *mut _)
    }

    /// Only this provider knows the element.
    fn is_drawn(&self) -> bool {
        !self.is_root() && !self.is_child_window()
    }

    /// The element this node stands for (the window itself: what its host says about it).
    fn element(&self) -> Result<Element> {
        if self.is_root() {
            let mut root = Element {
                role: Role::Window,
                ..Default::default()
            };
            self.shared.host()?.access_root(&mut root);
            return Ok(root);
        }
        let all = self.shared.elements()?;
        all.into_iter().find(|e| e.id == self.id).ok_or_else(gone)
    }

    fn simple(&self, e: &Element) -> IRawElementProviderSimple {
        provider(&self.shared, e)
    }

    fn fragment(&self, e: &Element) -> Result<IRawElementProviderFragment> {
        self.simple(e).cast()
    }

    /// Posted: the window does it once this call has returned.
    fn ask(&self, action: Action, value: &str) -> Result<()> {
        if !self.element()?.enabled {
            return Err(not_enabled());
        }
        self.shared.state()?.pending.borrow_mut().push_back(Pending {
            id: self.id,
            action,
            value: value.to_owned(),
        });
        sys::post(self.shared.hwnd(), action_message(), 0, 0);
        Ok(())
    }

    fn alive<T>(&self, value: T) -> Result<T> {
        self.shared.host().map(|_| value)
    }

    fn property(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let e = self.element()?;
        let drawn = self.is_drawn();
        let text = |s: &str| {
            if s.is_empty() {
                VARIANT::default()
            } else {
                VARIANT::from(s)
            }
        };
        let flag = |value: bool| {
            if drawn {
                VARIANT::from(value)
            } else {
                VARIANT::default()
            }
        };
        // VT_EMPTY: UI Automation asks the next provider (the window's own).
        Ok(match property {
            UIA_ControlTypePropertyId if e.role != Role::Window => VARIANT::from(control_type(e.role).0),
            UIA_NamePropertyId => text(&e.name),
            UIA_HelpTextPropertyId => text(&e.help),
            UIA_ItemStatusPropertyId => text(&e.status),
            UIA_AccessKeyPropertyId => text(&e.access_key),
            UIA_AutomationIdPropertyId if drawn => text(&e.id.to_string()),
            UIA_FrameworkIdPropertyId if drawn => text("Win32"),
            UIA_IsKeyboardFocusablePropertyId => flag(e.focusable),
            UIA_HasKeyboardFocusPropertyId if drawn => {
                let here = e.focusable && sys::has_focus(self.shared.hwnd());
                flag(here && self.shared.host()?.access_focus() == e.id)
            }
            UIA_IsEnabledPropertyId => flag(e.enabled),
            UIA_IsOffscreenPropertyId => flag(e.offscreen || !sys::is_visible(self.shared.hwnd())),
            UIA_IsControlElementPropertyId => flag(true),
            UIA_IsContentElementPropertyId => flag(!matches!(e.role, Role::Group | Role::MenuBar)),
            UIA_HeadingLevelPropertyId if e.role == Role::Heading => {
                VARIANT::from(HeadingLevel1.0 + e.level.clamp(1, 9) - 1)
            }
            UIA_PositionInSetPropertyId if e.position > 0 => VARIANT::from(e.position),
            UIA_SizeOfSetPropertyId if e.count > 0 => VARIANT::from(e.count),
            UIA_IsDialogPropertyId if e.dialog => VARIANT::from(true),
            _ => VARIANT::default(),
        })
    }

    fn supports(&self, pattern: UIA_PATTERN_ID) -> Result<bool> {
        let e = self.element()?;
        Ok(match pattern {
            UIA_InvokePatternId => e.invoke,
            UIA_ValuePatternId => e.role == Role::Edit,
            UIA_RangeValuePatternId => e.role == Role::ProgressBar && e.percent >= 0.0,
            UIA_SelectionPatternId => e.role == Role::List && e.selectable,
            UIA_SelectionItemPatternId => e.role == Role::ListItem && e.selectable,
            UIA_ExpandCollapsePatternId => e.expanded.is_some(),
            UIA_TogglePatternId => e.toggled.is_some(),
            UIA_ScrollItemPatternId => e.role == Role::ListItem && e.focusable && !self.is_root(),
            _ => false,
        })
    }

    fn host_provider(&self) -> Result<IRawElementProviderSimple> {
        self.alive(())?;
        let hwnd = if self.is_root() {
            self.shared.hwnd()
        } else {
            self.child_window()
        };
        if hwnd.is_invalid() {
            return Err(nothing());
        }
        // SAFETY: a window of this process; a stale handle only makes the call fail.
        unsafe { UiaHostProviderFromHwnd(hwnd) }
    }

    fn navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let all = self.shared.elements()?;
        if !self.is_root() && access::find(&all, self.id).is_none() {
            return Err(gone());
        }
        let direction = match direction {
            NavigateDirection_Parent => Direction::Parent,
            NavigateDirection_NextSibling => Direction::NextSibling,
            NavigateDirection_PreviousSibling => Direction::PreviousSibling,
            _ if self.is_child_window() => return Err(nothing()), // it has its own children
            NavigateDirection_FirstChild => Direction::FirstChild,
            _ => Direction::LastChild,
        };
        match access::navigate(&all, self.id, direction) {
            Some(0) => self.shared.root()?.cast(),
            Some(id) => self.fragment(access::find(&all, id).ok_or_else(nothing)?),
            None => Err(nothing()),
        }
    }

    fn runtime_id(&self) -> Result<*mut SAFEARRAY> {
        self.alive(())?;
        if !self.is_drawn() {
            return Err(nothing()); // a window's comes from its handle
        }
        let array = safe_array(VT_I4, 2)?;
        for (index, value) in (0i32..).zip([UiaAppendRuntimeId as i32, self.id]) {
            // SAFETY: a VT_I4 vector of 2 elements; index and value are i32.
            unsafe { SafeArrayPutElement(array, &raw const index, (&raw const value).cast()) }?;
        }
        Ok(array)
    }

    fn bounds(&self) -> Result<UiaRect> {
        if self.is_root() {
            return self.alive(UiaRect::default()); // the window's own
        }
        let e = self.element()?;
        let r = if self.is_child_window() {
            sys::window_rect(self.child_window())
        } else {
            let corner = |x, y| POINT { x, y };
            let mut corners = [
                corner(e.bounds.left, e.bounds.top),
                corner(e.bounds.right, e.bounds.bottom),
            ];
            // SAFETY: the points are read and written by the call.
            unsafe { MapWindowPoints(Some(self.shared.hwnd()), None, &mut corners) };
            let [a, b] = corners; // a mirrored window swaps left and right
            crate::geom::RectI::new(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
        };
        Ok(UiaRect {
            left: r.left.into(),
            top: r.top.into(),
            width: r.width().into(),
            height: r.height().into(),
        })
    }

    fn at_point(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let all = self.shared.elements()?;
        let (x, y) = sys::to_client(self.shared.hwnd(), (x.round() as i32, y.round() as i32));
        self.fragment(access::at_point(&all, x, y).ok_or_else(nothing)?)
    }

    fn focused(&self) -> Result<IRawElementProviderFragment> {
        let id = self.shared.host()?.access_focus();
        if id <= 0 {
            return Err(nothing());
        }
        self.fragment(access::find(&self.shared.elements()?, id).ok_or_else(nothing)?)
    }

    fn override_for(&self, hwnd: HWND) -> Result<IRawElementProviderSimple> {
        let all = self.shared.elements()?;
        let found = all.iter().find(|e| e.role == Role::Window && e.hwnd == hwnd);
        found.map(|e| self.simple(e)).ok_or_else(nothing)
    }

    fn selection(&self) -> Result<*mut SAFEARRAY> {
        let all = self.shared.elements()?;
        let chosen = access::selection(&all, self.id);
        let array = safe_array(VT_UNKNOWN, chosen.len() as u32)?;
        for (index, e) in (0i32..).zip(chosen) {
            let provider = self.simple(e);
            // SAFETY: a VT_UNKNOWN vector of that many elements: the value is the interface pointer
            // itself, and the array takes a reference of its own.
            unsafe { SafeArrayPutElement(array, &raw const index, provider.as_raw()) }?;
        }
        Ok(array)
    }

    fn container(&self) -> Result<IRawElementProviderSimple> {
        let all = self.shared.elements()?;
        if access::find(&all, self.id).is_none() {
            return Err(gone());
        }
        access::list_of(&all, self.id)
            .map(|e| self.simple(e))
            .ok_or_else(nothing)
    }

    fn percent(&self) -> Result<f64> {
        Ok(self.element()?.percent.clamp(0.0, 100.0))
    }
}

fn safe_array(kind: VARENUM, count: u32) -> Result<*mut SAFEARRAY> {
    // SAFETY: plain values; the array belongs to whoever gets it.
    let array = unsafe { SafeArrayCreateVector(kind, 0, count) };
    if array.is_null() {
        return Err(E_OUTOFMEMORY.into());
    }
    Ok(array)
}

/// A provider for `e`.
fn provider(shared: &Arc<Shared>, e: &Element) -> IRawElementProviderSimple {
    let child = if e.role == Role::Window { e.hwnd.0 as usize } else { 0 };
    ElementNode(Node {
        shared: Arc::clone(shared),
        id: e.id,
        child,
    })
    .into()
}

/// The window itself: the only one that is a fragment root.
#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    IRawElementProviderHwndOverride,
    IInvokeProvider,
    IValueProvider,
    IRangeValueProvider,
    ISelectionProvider,
    ISelectionItemProvider,
    IExpandCollapseProvider,
    IToggleProvider,
    IScrollItemProvider,
    Agile = false
)]
struct RootNode(Node);

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider,
    IValueProvider,
    IRangeValueProvider,
    ISelectionProvider,
    ISelectionItemProvider,
    IExpandCollapseProvider,
    IToggleProvider,
    IScrollItemProvider,
    Agile = false
)]
struct ElementNode(Node);

#[allow(non_snake_case)]
impl IRawElementProviderFragmentRoot_Impl for RootNode_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        self.0.at_point(x, y)
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        self.0.focused()
    }
}

/// The window's child windows at their place in the reading order.
#[allow(non_snake_case)]
impl IRawElementProviderHwndOverride_Impl for RootNode_Impl {
    fn GetOverrideProviderForHwnd(&self, hwnd: HWND) -> Result<IRawElementProviderSimple> {
        self.0.override_for(hwnd)
    }
}

macro_rules! node_interfaces {
    ($imp:ident) => {
        #[allow(non_snake_case)]
        impl IRawElementProviderSimple_Impl for $imp {
            fn ProviderOptions(&self) -> Result<ProviderOptions> {
                let mut options = ProviderOptions_ServerSideProvider.0 | ProviderOptions_UseComThreading.0;
                if self.0.is_child_window() {
                    options |= ProviderOptions_OverrideProvider.0;
                }
                Ok(ProviderOptions(options))
            }
            fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
                if !self.0.supports(pattern)? {
                    return Err(nothing());
                }
                // Any interface will do: UI Automation asks it for the pattern's.
                self.to_interface::<IRawElementProviderSimple>().cast()
            }
            fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
                self.0.property(property)
            }
            fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
                self.0.host_provider()
            }
        }

        #[allow(non_snake_case)]
        impl IRawElementProviderFragment_Impl for $imp {
            fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
                self.0.navigate(direction)
            }
            fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
                self.0.runtime_id()
            }
            fn BoundingRectangle(&self) -> Result<UiaRect> {
                self.0.bounds()
            }
            fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
                Err(nothing())
            }
            fn SetFocus(&self) -> Result<()> {
                if self.0.is_child_window() {
                    return self.0.alive(()); // the child window's own provider does it
                }
                self.0.ask(Action::Focus, "")
            }
            fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
                self.0.shared.root()?.cast()
            }
        }

        #[allow(non_snake_case)]
        impl IInvokeProvider_Impl for $imp {
            fn Invoke(&self) -> Result<()> {
                self.0.ask(Action::Invoke, "")
            }
        }

        // The edit field.
        #[allow(non_snake_case)]
        impl IValueProvider_Impl for $imp {
            fn SetValue(&self, value: &windows_core::PCWSTR) -> Result<()> {
                if !self.0.element()?.editable {
                    return Err(not_enabled());
                }
                let value = if value.is_null() {
                    String::new()
                } else {
                    // SAFETY: UI Automation passes a NUL-terminated string valid during the call.
                    String::from_utf16_lossy(unsafe { value.as_wide() })
                };
                self.0.ask(Action::SetValue, &value)
            }
            fn Value(&self) -> Result<BSTR> {
                Ok(BSTR::from(self.0.element()?.value.as_str()))
            }
            fn IsReadOnly(&self) -> Result<BOOL> {
                let e = self.0.element()?;
                Ok((e.role != Role::Edit || !e.editable).into())
            }
        }

        // The progress bar, read only.
        #[allow(non_snake_case)]
        impl IRangeValueProvider_Impl for $imp {
            fn SetValue(&self, _: f64) -> Result<()> {
                Err(not_enabled())
            }
            fn Value(&self) -> Result<f64> {
                self.0.percent()
            }
            fn IsReadOnly(&self) -> Result<BOOL> {
                self.0.alive(true.into())
            }
            fn Maximum(&self) -> Result<f64> {
                self.0.alive(100.0)
            }
            fn Minimum(&self) -> Result<f64> {
                self.0.alive(0.0)
            }
            fn LargeChange(&self) -> Result<f64> {
                self.0.alive(10.0)
            }
            fn SmallChange(&self) -> Result<f64> {
                self.0.alive(1.0)
            }
        }

        // A list...
        #[allow(non_snake_case)]
        impl ISelectionProvider_Impl for $imp {
            fn GetSelection(&self) -> Result<*mut SAFEARRAY> {
                self.0.selection()
            }
            fn CanSelectMultiple(&self) -> Result<BOOL> {
                self.0.alive(false.into())
            }
            fn IsSelectionRequired(&self) -> Result<BOOL> {
                self.0.alive(false.into())
            }
        }

        // ...and its items.
        #[allow(non_snake_case)]
        impl ISelectionItemProvider_Impl for $imp {
            fn Select(&self) -> Result<()> {
                self.0.ask(Action::Select, "")
            }
            fn AddToSelection(&self) -> Result<()> {
                self.0.ask(Action::Select, "")
            }
            fn RemoveFromSelection(&self) -> Result<()> {
                self.0.alive(())?;
                Err(HRESULT(UIA_E_INVALIDOPERATION as i32).into())
            }
            fn IsSelected(&self) -> Result<BOOL> {
                Ok(self.0.element()?.selected.into())
            }
            fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
                self.0.container()
            }
        }

        #[allow(non_snake_case)]
        impl IExpandCollapseProvider_Impl for $imp {
            fn Expand(&self) -> Result<()> {
                self.0.ask(Action::Expand, "")
            }
            fn Collapse(&self) -> Result<()> {
                self.0.ask(Action::Collapse, "")
            }
            fn ExpandCollapseState(&self) -> Result<ExpandCollapseState> {
                Ok(expand_state(self.0.element()?.expanded == Some(true)))
            }
        }

        #[allow(non_snake_case)]
        impl IToggleProvider_Impl for $imp {
            fn Toggle(&self) -> Result<()> {
                self.0.ask(Action::Toggle, "")
            }
            fn ToggleState(&self) -> Result<ToggleState> {
                Ok(toggle_state(self.0.element()?.toggled == Some(true)))
            }
        }

        #[allow(non_snake_case)]
        impl IScrollItemProvider_Impl for $imp {
            fn ScrollIntoView(&self) -> Result<()> {
                self.0.ask(Action::ScrollIntoView, "")
            }
        }
    };
}
node_interfaces!(RootNode_Impl);
node_interfaces!(ElementNode_Impl);

fn expand_state(expanded: bool) -> ExpandCollapseState {
    if expanded {
        ExpandCollapseState_Expanded
    } else {
        ExpandCollapseState_Collapsed
    }
}

fn toggle_state(on: bool) -> ToggleState {
    if on { ToggleState_On } else { ToggleState_Off }
}

/// A window's UI Automation side (`Access::Window`). See the [module docs](self).
#[derive(Default)]
pub struct Window(RefCell<Option<Arc<Shared>>>);

impl std::fmt::Debug for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Window").finish_non_exhaustive()
    }
}

impl Window {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `WM_CREATE` (or right after the window exists). `content` describes the window; usually the
    /// window's own object, which the window must not keep alive: `Rc::downgrade(self)`.
    pub fn attach(&self, hwnd: HWND, content: Weak<dyn Content>) {
        self.detach();
        let shared = Arc::new(Shared {
            window: hwnd.0 as usize,
            state: ThreadBound::new(State {
                host: RefCell::new(Some(content)),
                pending: RefCell::default(),
                root: RefCell::new(None),
            }),
        });
        let root = RootNode(Node {
            shared: Arc::clone(&shared),
            id: 0,
            child: 0,
        });
        if let Ok(state) = shared.state() {
            *state.root.borrow_mut() = Some(root.into());
        }
        *self.0.borrow_mut() = Some(shared);
    }

    /// `WM_DESTROY`: screen readers let go of the window.
    pub fn detach(&self) {
        let Some(shared) = self.0.borrow_mut().take() else {
            return;
        };
        let Ok(state) = shared.state() else { return };
        *state.host.borrow_mut() = None;
        state.pending.borrow_mut().clear();
        let root = state.root.borrow_mut().take();
        // SAFETY: our own window, on its thread; all zero: UI Automation lets go of it.
        unsafe {
            if sys::is_window(shared.hwnd()) {
                UiaReturnRawElementProvider(shared.hwnd(), WPARAM(0), LPARAM(0), None);
            }
            if let Some(root) = root {
                let _ = UiaDisconnectProvider(&root);
            }
        }
    }

    fn shared(&self) -> Option<Arc<Shared>> {
        self.0.borrow().clone()
    }

    /// `WM_GETOBJECT` and the posted actions; Some: handled, with the window procedure's result.
    /// Call it for every message, before the window's own handling.
    pub fn handle(&self, msg: &Msg) -> Option<isize> {
        let shared = self.shared()?;
        if msg.id == WM_GETOBJECT && msg.lparam as i32 == UiaRootObjectId {
            let root = shared.root().ok()?;
            let (w, l) = (WPARAM(msg.wparam), LPARAM(msg.lparam));
            // SAFETY: answers the WM_GETOBJECT being handled with this window's provider.
            return Some(unsafe { UiaReturnRawElementProvider(msg.hwnd, w, l, &root) }.0);
        }
        if msg.id == action_message() {
            if msg.wparam == FOCUS_ARRIVED {
                self.focus_changed(); // nothing if the keyboard moved on meanwhile
                return Some(0);
            }
            loop {
                let next = shared.state().ok()?.pending.borrow_mut().pop_front();
                let Some(next) = next else { break };
                let Ok(host) = shared.host() else { break }; // an action may close the window
                host.access_action(next.id, next.action, &next.value);
            }
            return Some(0);
        }
        // The keyboard came to the window. Windows turns its own focus event into UI Automation's
        // for a window with a provider only now and then (not for a button, not when the keyboard
        // returns from a dialog), so the window says it: the element focused inside, or the window
        // itself. Posted, so the window first does its own WM_SETFOCUS (the log puts its cursor on a
        // line) and a focus that only passes through (a parent handing it to a child) is not spoken.
        if msg.id == WM_SETFOCUS && clients_listening() {
            sys::post(shared.hwnd(), action_message(), FOCUS_ARRIVED, 0);
        }
        None
    }

    /// The window and the provider an event about element `id` (0: the window itself) is raised
    /// for; None when nobody listens or the element is gone.
    fn event_source(&self, id: i32) -> Option<(HWND, IRawElementProviderSimple)> {
        if !clients_listening() {
            return None;
        }
        let shared = self.shared()?;
        let source = if id == 0 {
            shared.root().ok()?
        } else {
            provider(&shared, access::find(&shared.elements().ok()?, id)?)
        };
        Some((shared.hwnd(), source))
    }

    fn raise(&self, id: i32, event: UIA_EVENT_ID) {
        if let Some((_, source)) = self.event_source(id) {
            // SAFETY: a provider of ours, raised on its thread.
            let _ = unsafe { UiaRaiseAutomationEvent(&source, event) };
        }
    }

    fn raise_property(&self, id: i32, property: UIA_PROPERTY_ID, before: &VARIANT, after: &VARIANT) {
        if let Some((_, source)) = self.event_source(id) {
            // SAFETY: as in `raise`; the call reads the two values, which stay the caller's.
            let _ = unsafe { UiaRaiseAutomationPropertyChangedEvent(&source, property, before, after) };
        }
    }

    /// `Content::access_focus` changed while the window has the focus.
    pub fn focus_changed(&self) {
        let Some(shared) = self.shared() else { return };
        if !sys::has_focus(shared.hwnd()) || !clients_listening() {
            return;
        }
        let Ok(host) = shared.host() else { return };
        // Nothing focused inside: the window itself.
        self.raise(host.access_focus().max(0), UIA_AutomationFocusChangedEventId);
    }

    /// A list item became the selected one.
    pub fn selected(&self, id: i32) {
        self.raise(id, UIA_SelectionItem_ElementSelectedEventId);
    }

    /// Elements under `id` (0: the window) came or went.
    pub fn children_changed(&self, id: i32) {
        let Some((hwnd, source)) = self.event_source(id) else {
            return;
        };
        // The runtime id of the element whose children changed; a window's: 42 and its handle.
        let mut runtime = if id == 0 {
            [42, hwnd.0 as isize as i32]
        } else {
            [UiaAppendRuntimeId as i32, id]
        };
        // SAFETY: as in `raise`; the id's two numbers live across the call.
        let _ = unsafe {
            UiaRaiseStructureChangedEvent(
                &source,
                StructureChangeType_ChildrenInvalidated,
                runtime.as_mut_ptr(),
                2,
            )
        };
    }

    pub fn name_changed(&self, id: i32, before: &str, after: &str) {
        if before != after {
            self.raise_property(id, UIA_NamePropertyId, &before.into(), &after.into());
        }
    }

    pub fn toggle_changed(&self, id: i32, on: bool) {
        let state = |on| VARIANT::from(toggle_state(on).0);
        self.raise_property(id, UIA_ToggleToggleStatePropertyId, &state(!on), &state(on));
    }

    pub fn expand_changed(&self, id: i32, expanded: bool) {
        let state = |expanded| VARIANT::from(expand_state(expanded).0);
        let property = UIA_ExpandCollapseExpandCollapseStatePropertyId;
        self.raise_property(id, property, &state(!expanded), &state(expanded));
    }

    /// `before`, `after`: 0..100.
    pub fn percent_changed(&self, id: i32, before: f64, after: f64) {
        if before != after {
            self.raise_property(id, UIA_RangeValueValuePropertyId, &before.into(), &after.into());
        }
    }

    /// Read out without moving the focus.
    pub fn announce(&self, text: &str, speech: Speech) {
        if text.is_empty() {
            return;
        }
        let Some((_, source)) = self.event_source(0) else {
            return;
        };
        let (processing, kind) = match speech {
            Speech::Important => (NotificationProcessing_ImportantAll, "Important"),
            Speech::Progress => (NotificationProcessing_MostRecent, "Progress"),
            Speech::Polite => (NotificationProcessing_MostRecent, "Status"),
        };
        let activity = BSTR::from(format!("{}.{kind}", wsa_core::config::PRODUCT));
        // SAFETY: as in `raise`; the strings live across the call. Windows 10 1709 has the function,
        // and WSA needs a newer Windows than that.
        let _ = unsafe {
            UiaRaiseNotificationEvent(
                &source,
                NotificationKind_Other,
                processing,
                &BSTR::from(text),
                &activity,
            )
        };
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.detach();
    }
}

/// A screen reader (or another UI Automation client) listens.
#[must_use]
pub fn clients_listening() -> bool {
    // SAFETY: plain query.
    unsafe { UiaClientsAreListening() }.as_bool()
}

/// A name for a system control that has no label of its own (an edit field under a drawn label),
/// for every screen reader (Dynamic Annotation); an empty name takes it away again. Needs COM on
/// the thread.
pub fn name_control(control: HWND, name: &str) {
    if control.is_invalid() {
        return;
    }
    // SAFETY: no outer object; the window and the string are valid during the calls.
    unsafe {
        let services: Result<IAccPropServices> = CoCreateInstance(&CAccPropServices, None, CLSCTX_INPROC_SERVER);
        let Ok(services) = services else { return };
        let object = OBJID_CLIENT.0 as u32;
        let _ = if name.is_empty() {
            services.ClearHwndProps(control, object, CHILDID_SELF, &[PROPID_ACC_NAME])
        } else {
            services.SetHwndPropStr(control, object, CHILDID_SELF, PROPID_ACC_NAME, &HSTRING::from(name))
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::RectI;
    use crate::win::{Class, ClassLook, Create, Handler};
    use crate::{button, work};
    use std::cell::Cell;
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::{WM_APP, WM_CREATE, WM_DESTROY, WS_POPUP};
    use wsa_win::com::ComApartment;

    /// A window as the main one: a heading, a progress bar, a list with a selected item, an edit field
    /// and a real button between them.
    #[derive(Default)]
    struct Host {
        button: Cell<HWND>,
        done: RefCell<Vec<(i32, Action, String)>>,
        access: Window,
    }

    impl Content for Host {
        fn access_root(&self, root: &mut Element) {
            root.name = "Test window".into();
        }
        fn access_elements(&self, out: &mut Vec<Element>) {
            let r = |top| RectI::new(0, top, 100, top + 20);
            out.push(Element {
                level: 2,
                ..Element::new(1, 0, Role::Heading, "Release", r(0))
            });
            out.push(Element {
                percent: 42.0,
                ..Element::new(2, 0, Role::ProgressBar, "Installing", r(20))
            });
            out.push(Element::window(3, 0, self.button.get(), r(40)));
            out.push(Element {
                selectable: true,
                ..Element::new(4, 0, Role::List, "Apps", r(60))
            });
            out.push(Element {
                selectable: true,
                selected: true,
                focusable: true,
                invoke: true,
                help: "com.example".into(),
                position: 1,
                count: 1,
                ..Element::new(5, 4, Role::ListItem, "Example", r(60))
            });
            out.push(Element {
                editable: true,
                value: "abc".into(),
                ..Element::new(6, 0, Role::Edit, "Search", r(80))
            });
        }
        fn access_focus(&self) -> i32 {
            5
        }
        fn access_action(self: Rc<Self>, id: i32, action: Action, value: &str) {
            if action != Action::Focus {
                // UI Automation focuses an element before it does something with it.
                self.done.borrow_mut().push((id, action, value.to_owned()));
            }
        }
    }

    impl Handler for Host {
        fn handle(self: &Rc<Self>, msg: &Msg) -> Option<isize> {
            if let Some(result) = self.access.handle(msg) {
                return Some(result);
            }
            match msg.id {
                WM_CREATE => {
                    self.button.set(button::create(msg.hwnd, 7, "&Launch").unwrap());
                    let content: Rc<dyn Content> = self.clone();
                    self.access.attach(msg.hwnd, Rc::downgrade(&content));
                }
                WM_DESTROY => self.access.detach(),
                _ => return None,
            }
            Some(0)
        }
    }

    fn plain(text: BSTR) -> String {
        String::from_utf16_lossy(&text)
    }

    /// What a screen reader sees, from a thread of its own as a screen reader's process would: (name,
    /// control type, depth) of each element in its order.
    fn read(window: usize) -> Result<Vec<(String, i32, u32)>> {
        // SAFETY: plain COM client calls with interfaces that live across them.
        unsafe {
            let client: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let walker = client.RawViewWalker()?;
            let root = client.ElementFromHandle(HWND(window as *mut _))?;
            let mut seen = Vec::new();
            let mut open = vec![(root.clone(), 0)];
            while let Some((e, depth)) = open.pop() {
                seen.push((plain(e.CurrentName()?), e.CurrentControlType()?.0, depth));
                if depth > 0
                    && let Ok(next) = walker.GetNextSiblingElement(&e)
                {
                    open.push((next, depth));
                }
                if let Ok(child) = walker.GetFirstChildElement(&e) {
                    open.push((child, depth + 1));
                }
            }
            // Patterns: the progress, the list's selection, the item and the edit field.
            let find = |name: &str| {
                let named = client.CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(name))?;
                root.FindFirst(TreeScope_Descendants, &named)
            };
            let bar: IUIAutomationRangeValuePattern =
                find("Installing")?.GetCurrentPatternAs(UIA_RangeValuePatternId)?;
            assert!((bar.CurrentValue()? - 42.0).abs() < 1e-9);
            let list: IUIAutomationSelectionPattern = find("Apps")?.GetCurrentPatternAs(UIA_SelectionPatternId)?;
            assert_eq!(list.GetCurrentSelection()?.Length()?, 1);
            let item = find("Example")?;
            assert_eq!(plain(item.CurrentHelpText()?), "com.example");
            assert!(
                item.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_err()
            );
            let select: IUIAutomationSelectionItemPattern = item.GetCurrentPatternAs(UIA_SelectionItemPatternId)?;
            assert_eq!(plain(select.CurrentSelectionContainer()?.CurrentName()?), "Apps");
            let invoke: IUIAutomationInvokePattern = item.GetCurrentPatternAs(UIA_InvokePatternId)?;
            invoke.Invoke()?;
            let edit: IUIAutomationValuePattern = find("Search")?.GetCurrentPatternAs(UIA_ValuePatternId)?;
            assert_eq!(plain(edit.CurrentValue()?), "abc");
            edit.SetValue(&BSTR::from("xyz"))?;
            Ok(seen)
        }
    }

    #[test]
    fn a_screen_reader_walks_the_window() {
        let _com = ComApartment::sta_gui();
        let class = Class::<Host>::register("WSARust.Test.Access", ClassLook::default()).unwrap();
        let host = Rc::new(Host::default());
        let with = Create {
            style: WS_POPUP,
            rect: RectI::new(0, 0, 200, 200),
            ..Default::default()
        };
        let hwnd = class.create(&host, &with).unwrap();
        let inbox = work::Inbox::new(WM_APP + 1);
        inbox.attach(hwnd);
        let (out, window) = (inbox.outbox(), hwnd.0 as usize);
        let reader = work::Worker::spawn("reader", move |_| {
            let _com = ComApartment::mta();
            out.post(read(window).map_err(|e| e.to_string()));
        })
        .unwrap();
        let seen = RefCell::new(None);
        sys::set_timer(hwnd, 1, Duration::from_millis(100)); // wakes the loop if the reader fails
        let started = Instant::now();
        crate::win::modal_loop(hwnd, || {
            if let Some(result) = inbox.next() {
                seen.replace(Some(result));
            }
            let all = seen.borrow().is_some() && host.done.borrow().len() == 2;
            all || started.elapsed() > Duration::from_secs(20)
        });
        reader.join();
        let seen = seen.take().unwrap().unwrap();
        let expected = [
            ("Test window", None, 0),
            ("Release", Some(UIA_TextControlTypeId), 1),
            ("Installing", Some(UIA_ProgressBarControlTypeId), 1),
            ("Launch", Some(UIA_ButtonControlTypeId), 1), // the button, at its place among the drawn ones
            ("Apps", Some(UIA_ListControlTypeId), 1),
            ("Example", Some(UIA_ListItemControlTypeId), 2),
            ("Search", Some(UIA_EditControlTypeId), 1),
        ];
        assert_eq!(seen.len(), expected.len(), "{seen:?}");
        for ((name, kind, depth), (n, k, d)) in seen.iter().zip(expected) {
            assert_eq!((name.as_str(), *depth), (n, d));
            assert!(k.is_none_or(|k| k.0 == *kind), "{name}: {kind}");
        }
        let done = host.done.borrow().clone();
        assert_eq!(done[0], (5, Action::Invoke, String::new()));
        assert_eq!(done[1], (6, Action::SetValue, "xyz".to_owned()));
        // The events find their elements (a client listens or not).
        host.access.children_changed(0);
        host.access.selected(5);
        host.access.percent_changed(2, 1.0, 2.0);
        host.access.name_changed(1, "a", "b");
        host.access.announce("Done", Speech::Polite);
        host.access.focus_changed();
        sys::destroy(hwnd);
        assert!(host.access.shared().is_none());
        drop(inbox);
    }

    #[test]
    fn other_threads_reach_nothing() {
        let bound = Arc::new(ThreadBound::new(Rc::new(1)));
        assert!(bound.get().is_some());
        let there = Arc::clone(&bound);
        assert!(std::thread::spawn(move || there.get().is_none()).join().unwrap());
    }
}
