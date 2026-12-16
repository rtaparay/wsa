// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Worker threads and how their results reach a window's thread: port of `PostOwned` / `TakeOwned`
//! of `legacy/src/gui/MainWindowDetail.h` (and `Post` of `AppsPanel.cpp`), of the `WM_APP_CONFIRM`
//! question a worker asks, of the `std::jthread` members, and of the event waits that post a
//! message (`kHostChangedEvent` in `MainWindow.cpp`, `kUsbChangedEvent` in `UsbDialog.cpp`).
//!
//! The C++ posted a heap pointer in `lParam`. Here the values travel in a queue and the message
//! only says "look": nothing leaks when the window is gone, a message somebody else posts cannot
//! be taken for a pointer, and a full message queue delays a result instead of losing it.
//!
//! ```no_run
//! use windows::Win32::UI::WindowsAndMessaging::WM_APP;
//! use wsa_gui::work::{Inbox, Reply, Worker};
//!
//! enum Event { Progress(u32), Confirm(String, Reply<bool>), Done(Result<(), String>) }
//! const WM_WORK: u32 = WM_APP + 1;
//!
//! let inbox = Inbox::<Event>::new(WM_WORK); // a field of the window's object
//! // WM_CREATE: inbox.attach(msg.hwnd);
//! let out = inbox.outbox();
//! let worker = Worker::spawn("install", move |stop| {
//!     out.post(Event::Progress(10));
//!     // Waits for the answer; None when the window closed.
//!     let yes = out.ask(|reply| Event::Confirm("Restart?".into(), reply)).unwrap_or(false);
//!     if yes && !stop.is_stopped() { out.post(Event::Done(Ok(()))); }
//! });
//! // WM_WORK: while let Some(event) = inbox.next() { ... }
//! // WM_DESTROY: inbox.close(); then the worker can be joined (drop).
//! # drop(inbox); drop(worker);
//! ```
#![allow(unsafe_code)]

use crate::sys;
use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, RegisterWaitForSingleObject, UnregisterWaitEx, WT_EXECUTEDEFAULT,
};
use windows_core::HSTRING;
use wsa_hyperv::{StopSource, StopToken};

struct Queue<T> {
    items: VecDeque<T>,
    /// The window's handle value, 0 until it is attached.
    window: usize,
    closed: bool,
}

struct Mailbox<T> {
    queue: Mutex<Queue<T>>,
    message: u32,
}

impl<T> Mailbox<T> {
    fn lock(&self) -> MutexGuard<'_, Queue<T>> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The window's side: a queue that posts `message` to the window for each value put in.
pub struct Inbox<T>(Arc<Mailbox<T>>);

/// The workers' side. Cheap to clone, one per thread.
pub struct Outbox<T>(Arc<Mailbox<T>>);

impl<T> Clone for Outbox<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> std::fmt::Debug for Inbox<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inbox")
            .field("message", &self.0.message)
            .finish_non_exhaustive()
    }
}

impl<T> std::fmt::Debug for Outbox<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Outbox")
            .field("message", &self.0.message)
            .finish_non_exhaustive()
    }
}

impl<T> Inbox<T> {
    /// `message`: one of the window's own (`WM_APP` + n), not used for anything else.
    #[must_use]
    pub fn new(message: u32) -> Self {
        Self(Arc::new(Mailbox {
            queue: Mutex::new(Queue {
                items: VecDeque::new(),
                window: 0,
                closed: false,
            }),
            message,
        }))
    }

    /// The window the message goes to (`WM_CREATE`). What was posted before is announced now.
    pub fn attach(&self, window: HWND) {
        let mut queue = self.0.lock();
        queue.window = window.0 as usize;
        let waiting = !queue.items.is_empty();
        drop(queue);
        if waiting {
            sys::post(window, self.0.message, 0, 0);
        }
    }

    #[must_use]
    pub fn outbox(&self) -> Outbox<T> {
        Outbox(Arc::clone(&self.0))
    }

    /// The next value. Take them all for each message: `while let Some(v) = inbox.next()`. A value's
    /// handler may run a modal dialog: the message for a later one then takes that one inside it.
    #[must_use]
    pub fn next(&self) -> Option<T> {
        self.0.lock().items.pop_front()
    }

    /// No more values are taken (`WM_DESTROY`): what waits is dropped, posting fails, and a worker
    /// in [`Outbox::ask`] goes on without an answer, so joining it cannot hang.
    pub fn close(&self) {
        let waiting = {
            let mut queue = self.0.lock();
            queue.closed = true;
            std::mem::take(&mut queue.items)
        };
        drop(waiting); // outside the lock: a dropped Reply wakes its worker
    }
}

impl<T> Drop for Inbox<T> {
    fn drop(&mut self) {
        self.close();
    }
}

impl<T> Outbox<T> {
    /// Hands `value` to the window's thread; false (and the value dropped) when the window is gone.
    pub fn post(&self, value: T) -> bool {
        let window = {
            let mut queue = self.0.lock();
            if queue.closed {
                return false;
            }
            queue.items.push_back(value);
            queue.window
        };
        if window != 0 {
            // A failure (the thread's message queue is full) leaves the value for the next message.
            sys::post(HWND(window as *mut _), self.0.message, 0, 0);
        }
        true
    }

    /// Asks the window's thread and waits for the answer: `make` puts the [`Reply`] into the value
    /// posted. None when the window closed or dropped the question. Never call it on the window's
    /// own thread.
    pub fn ask<R>(&self, make: impl FnOnce(Reply<R>) -> T) -> Option<R> {
        let (sender, receiver): (Sender<R>, Receiver<R>) = mpsc::channel();
        self.post(make(Reply(sender))).then(|| receiver.recv().ok()).flatten()
    }
}

/// Where the answer to [`Outbox::ask`] goes. Dropped without an answer, the worker gets None.
#[derive(Debug)]
pub struct Reply<R>(Sender<R>);

impl<R> Reply<R> {
    pub fn answer(self, value: R) {
        let _ = self.0.send(value); // the worker may have gone
    }
}

/// A worker thread that is asked to stop and joined when dropped (`std::jthread`).
#[derive(Debug)]
pub struct Worker {
    stop: StopSource,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    /// Runs `work` on a thread of its own; it watches the token. None when the thread cannot start.
    /// A worker that uses COM enters an apartment itself (`wsa_win::com::ComApartment::mta`).
    pub fn spawn(name: &str, work: impl FnOnce(&StopToken) + Send + 'static) -> Option<Self> {
        let stop = StopSource::new();
        let token = stop.token();
        let thread = std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || work(&token))
            .ok()?;
        Some(Self {
            stop,
            thread: Some(thread),
        })
    }

    /// Asks it to stop (`request_stop`); it ends when it looks.
    pub fn request_stop(&self) {
        self.stop.request_stop();
    }

    /// It has not ended yet.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Waits for it without asking it to stop (it posted its result as its last step).
    pub fn join(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.stop.request_stop();
            let _ = thread.join();
        }
    }
}

/// Posts `message` to a window each time a named event (auto-reset) is signalled, until dropped: how
/// the background host, a process of its own, tells the window that something changed.
#[derive(Debug)]
pub struct EventWatch {
    wait: HANDLE,
    event: HANDLE,
    _target: Box<Target>,
}

#[derive(Debug)]
struct Target {
    window: usize,
    message: u32,
}

impl EventWatch {
    /// Creates or opens the event `name`. Drop it at `WM_DESTROY`.
    ///
    /// # Errors
    /// The call that failed.
    pub fn new(name: &str, window: HWND, message: u32) -> wsa_win::Result<Self> {
        let name = HSTRING::from(name);
        let target = Box::new(Target {
            window: window.0 as usize,
            message,
        });
        // SAFETY: no security attributes; the name lives across the call; the handle is ours.
        let event = unsafe { CreateEventW(None, false, false, &name) }
            .map_err(|e| wsa_win::Error::from_windows("CreateEventW", &e))?;
        let mut wait = HANDLE::default();
        // SAFETY: the context is boxed and lives until Drop has waited for the last callback.
        let registered = unsafe {
            RegisterWaitForSingleObject(
                &raw mut wait,
                event,
                Some(signalled),
                Some((&raw const *target).cast()),
                INFINITE,
                WT_EXECUTEDEFAULT,
            )
        };
        if let Err(e) = registered {
            // SAFETY: the event above, not used again.
            let _ = unsafe { CloseHandle(event) };
            return Err(wsa_win::Error::from_windows("RegisterWaitForSingleObject", &e));
        }
        Ok(Self {
            wait,
            event,
            _target: target,
        })
    }
}

unsafe extern "system" fn signalled(context: *mut core::ffi::c_void, _timed_out: u8) {
    // SAFETY: the Target of an EventWatch, alive until UnregisterWaitEx has returned.
    let target = unsafe { &*context.cast_const().cast::<Target>() };
    sys::post(HWND(target.window as *mut _), target.message, 0, 0);
}

impl Drop for EventWatch {
    fn drop(&mut self) {
        // SAFETY: both handles are ours; INVALID_HANDLE_VALUE waits for a callback in flight (which
        // only posts a message), so the target is not used after this.
        unsafe {
            let _ = UnregisterWaitEx(self.wait, Some(INVALID_HANDLE_VALUE));
            let _ = CloseHandle(self.event);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_REMOVE, PeekMessageW, WM_APP};

    #[test]
    fn values_keep_their_order() {
        let inbox = Inbox::new(WM_APP + 1);
        let out = inbox.outbox();
        let worker = Worker::spawn("order", move |_| {
            for i in 0..100 {
                assert!(out.post(i));
            }
        })
        .unwrap();
        worker.join();
        let mut got = Vec::new();
        while let Some(v) = inbox.next() {
            got.push(v);
        }
        assert_eq!(got, (0..100).collect::<Vec<_>>());
    }

    #[test]
    fn a_closed_inbox_takes_nothing() {
        let inbox = Inbox::new(WM_APP + 1);
        let out = inbox.outbox();
        assert!(out.post(1));
        inbox.close();
        assert!(inbox.next().is_none());
        assert!(!out.post(2));
        drop(inbox);
        assert!(!out.post(3));
    }

    #[test]
    fn questions_are_answered_or_dropped() {
        let inbox = Inbox::<(String, Reply<bool>)>::new(WM_APP + 1);
        let out = inbox.outbox();
        let (tell, told) = mpsc::channel();
        let worker = Worker::spawn("ask", move |_| {
            tell.send(out.ask(|r| ("one".into(), r))).unwrap();
            tell.send(out.ask(|r| ("two".into(), r))).unwrap();
        })
        .unwrap();
        let (question, reply) = loop {
            if let Some(q) = inbox.next() {
                break q;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(question, "one");
        reply.answer(true);
        assert_eq!(told.recv().unwrap(), Some(true));
        // The window closes while the worker waits: it goes on, and joining it does not hang.
        inbox.close();
        assert_eq!(told.recv().unwrap(), None);
        worker.join();
    }

    #[test]
    fn dropping_a_worker_stops_it() {
        let (tell, told) = mpsc::channel();
        let worker = Worker::spawn("stop", move |stop| {
            while !stop.is_stopped() {
                std::thread::sleep(Duration::from_millis(1));
            }
            tell.send(()).unwrap();
        })
        .unwrap();
        assert!(worker.is_running());
        drop(worker);
        assert!(told.try_recv().is_ok());
    }

    #[test]
    fn a_signalled_event_posts_the_message() {
        use crate::win::{Class, ClassLook, Create, Handler, Msg};
        struct Nothing;
        impl Handler for Nothing {
            fn handle(self: &std::rc::Rc<Self>, _: &Msg) -> Option<isize> {
                None
            }
        }
        let class = Class::<Nothing>::register("WSARust.Test.Watch", ClassLook::default()).unwrap();
        let hwnd = class.create(&std::rc::Rc::new(Nothing), &Create::default()).unwrap();
        let name = format!("WSA-Test-gui-{}", std::process::id());
        let watch = EventWatch::new(&name, hwnd, WM_APP + 9).unwrap();
        // SAFETY: our own event.
        unsafe { windows::Win32::System::Threading::SetEvent(watch.event) }.unwrap();
        let mut msg = MSG::default();
        let mut seen = false;
        for _ in 0..500 {
            // SAFETY: reads this thread's queue for our own window.
            if unsafe { PeekMessageW(&raw mut msg, Some(hwnd), WM_APP + 9, WM_APP + 9, PM_REMOVE) }.as_bool() {
                seen = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(seen);
        drop(watch);
        sys::destroy(hwnd);
    }
}
