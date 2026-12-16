// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The USB bridge of the background host and its clients (`Session`, `Run`, `Query`, `Connect`,
//! `Disconnect` and `NotifyChanged` of `legacy/src/usb/UsbBridge.cpp`).
//!
//! USB control stays in this user's elevated desktop session; only URBs cross Hyper-V. No
//! attachment survives the host's stop.
#![allow(unsafe_code)]

use std::os::windows::io::AsSocket;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use windows_sys::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW};
use wsa_core::hooks::log;
use wsa_hyperv::{HvSocket, StopSource, StopToken, connect_once, find_wsa_vm};
use wsa_usbip::host::{Action, Kind, Lifecycle, Reply, Request, matches};
use wsa_win::wide::to_wide_z;

use crate::device::{Device, Status};
use crate::pipe::{self, ELEVATED, Server};
use crate::sys::{Event, Handle};

/// The named event that [`notify_changed`] sets: the USB window creates it (auto-reset) and reads
/// the state again when it is set.
pub const USB_CHANGED_EVENT: &str = r"Local\WSA-Rust.Usb.Changed";

/// The interface the user chose.
#[derive(Clone, Debug)]
struct Selection {
    kind: Kind,
    vid: u16,
    pid: u16,
    path: String,
}

/// What the worker uses of this PC (tests replace it, as HostTest.cpp does).
trait Pc: Send + Sync + 'static {
    /// A connection to Android.
    type Stream;
    fn enumerate(&self) -> Vec<Device>;
    /// Connects once to the USB daemon of the running Android.
    fn connect(&self, stop: &StopToken) -> Option<Self::Stream>;
    /// Exports `device` until it ends; `ready` runs when the guest has configured it.
    fn serve(&self, stop: &StopToken, stream: &Self::Stream, device: &Device, ready: &mut dyn FnMut());
}

/// This PC.
struct Real;

impl Pc for Real {
    type Stream = HvSocket;

    fn enumerate(&self) -> Vec<Device> {
        crate::inventory::enumerate()
    }

    fn connect(&self, stop: &StopToken) -> Option<HvSocket> {
        let vm = find_wsa_vm()?;
        if stop.is_stopped() {
            return None;
        }
        connect_once(&vm.id, wsa_proto::usb::PORT).ok()
    }

    fn serve(&self, stop: &StopToken, stream: &HvSocket, device: &Device, ready: &mut dyn FnMut()) {
        let _cancel = stream.shutdown_on_stop(stop);
        crate::export::serve(stop, stream.as_socket(), device, ready);
    }
}

fn lock(lifecycle: &Mutex<Lifecycle>) -> MutexGuard<'_, Lifecycle> {
    lifecycle.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One attempt, from the selection to the end of the export. Never retried and never attached
/// again after unplug.
fn work<P: Pc>(pc: &P, selection: &Selection, stop: &StopToken, ready: &mut dyn FnMut()) {
    let wanted = (selection.kind, selection.vid, selection.pid, selection.path.as_str());
    let devices = pc.enumerate();
    let found = devices
        .iter()
        .find(|d| matches(wanted, (d.kind, d.vid, d.pid, d.path.as_str())));
    let Some(device) = found else {
        return;
    };
    if stop.is_stopped() {
        return;
    }
    let Some(stream) = pc.connect(stop) else {
        return;
    };
    if !stop.is_stopped() {
        pc.serve(stop, &stream, device, ready);
    }
}

/// `Session`: at most one worker. Only the host's control thread uses it; the worker publishes its
/// progress in the shared [`Lifecycle`]. Dropping it stops the worker and waits for it.
struct Session<P: Pc> {
    pc: Arc<P>,
    lifecycle: Arc<Mutex<Lifecycle>>,
    changed: fn(),
    worker: Option<(StopSource, JoinHandle<()>)>,
}

impl<P: Pc> Session<P> {
    fn new(pc: P, changed: fn()) -> Self {
        Self {
            pc: Arc::new(pc),
            lifecycle: Arc::default(),
            changed,
            worker: None,
        }
    }

    fn join(&mut self) {
        if let Some((stop, thread)) = self.worker.take() {
            stop.request_stop();
            let _ = thread.join();
        }
    }

    fn start(&mut self, selection: Selection) {
        self.join(); // the previous worker has published its end already
        (self.changed)();
        let source = StopSource::new();
        let (stop, pc, lifecycle, changed) = (
            source.token(),
            Arc::clone(&self.pc),
            Arc::clone(&self.lifecycle),
            self.changed,
        );
        let thread = std::thread::Builder::new().name("usb".into()).spawn(move || {
            work(&*pc, &selection, &stop, &mut || {
                lock(&lifecycle).connected();
                changed();
            });
            lock(&lifecycle).finished(stop.is_stopped());
            changed();
        });
        match thread {
            Ok(thread) => self.worker = Some((source, thread)),
            Err(_) => {
                lock(&self.lifecycle).finished(false);
                (self.changed)();
            }
        }
    }

    /// `Session::Handle`; `None` is a request that is not valid: the state, not accepted.
    fn handle(&mut self, request: Option<&Request>) -> Reply {
        let (mut reply, action) = lock(&self.lifecycle).handle(request.unwrap_or(&Request::Query));
        reply.accepted &= request.is_some();
        match action {
            Action::None => {}
            Action::Start { kind, vid, pid, path } => self.start(Selection { kind, vid, pid, path }),
            Action::Stop => {
                if let Some((stop, _)) = &self.worker {
                    stop.request_stop();
                }
            }
        }
        reply
    }
}

impl<P: Pc> Drop for Session<P> {
    fn drop(&mut self) {
        self.join();
    }
}

/// The state of the USB bridge; [`crate::State::Offline`] when no background host answers or this
/// process is not elevated. Blocks for a moment (named pipe).
#[must_use]
pub fn query() -> Status {
    pipe::call(&Request::Query).map_or_else(Status::default, |reply| Status {
        state: reply.state,
        path: reply.path,
    })
}

/// Asks the background host to attach `device` to Android. True when it took the request; whether
/// the device arrives is in [`query`], after [`USB_CHANGED_EVENT`].
#[must_use]
pub fn connect(device: &Device) -> bool {
    pipe::call(&Request::Attach {
        kind: device.kind,
        vid: device.vid,
        pid: device.pid,
        path: device.path.clone(),
    })
    .is_some_and(|reply| reply.accepted)
}

/// Asks the background host to give the interface back to Windows. True when a host answered.
#[must_use]
pub fn disconnect() -> bool {
    pipe::call(&Request::Detach).is_some_and(|reply| reply.accepted)
}

/// Tells the USB window, if it is open, to read the state again.
pub fn notify_changed() {
    let name = to_wide_z(USB_CHANGED_EVENT);
    // SAFETY: a NUL-terminated name; the handle becomes owned by `Handle`.
    if let Some(event) = Handle::new(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) }) {
        Event::from(event).set();
    }
}

/// The background host's side: answers the window and the command line of this session until
/// `stop`, and runs the one attachment. Only in the verified background host (see the crate's
/// docs), elevated. Returns at once when the session has no desktop or the pipe already exists.
pub fn run(stop: &StopToken) {
    let Some(name) = pipe::pipe_name() else {
        return;
    };
    let server = match Server::new(&name, ELEVATED) {
        Ok(server) => server,
        Err(code) => {
            log(&format!("usb: no control pipe (error {code}); USB devices are off"));
            return;
        }
    };
    notify_changed();
    {
        let mut session = Session::new(Real, notify_changed);
        server.serve(stop, |request| session.handle(request.as_ref()));
    }
    drop(server);
    notify_changed(); // offline now
}

#[cfg(test)]
mod tests {
    //! Port of `legacy/src/usb/tests/HostTest.cpp`: no real VM, pipe or device.
    use super::*;
    use crate::device::State;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Fake {
        removed: AtomicBool,
        open: AtomicU32,
        no_vm: AtomicBool,
        never_ready: AtomicBool,
    }

    impl Pc for Arc<Fake> {
        type Stream = ();
        fn enumerate(&self) -> Vec<Device> {
            vec![Device {
                kind: Kind::Fido,
                path: "test-key".into(),
                vid: 1,
                pid: 2,
                ..Device::default()
            }]
        }
        fn connect(&self, _: &StopToken) -> Option<()> {
            (!self.no_vm.load(Ordering::SeqCst)).then_some(())
        }
        fn serve(&self, stop: &StopToken, (): &(), device: &Device, ready: &mut dyn FnMut()) {
            assert_eq!(device.path, "test-key");
            self.open.fetch_add(1, Ordering::SeqCst);
            if !self.never_ready.load(Ordering::SeqCst) {
                ready();
            }
            loop {
                if self.removed.load(Ordering::SeqCst) || stop.wait_timeout(Duration::from_millis(1)) {
                    break;
                }
            }
            self.open.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn attach(kind: Kind, pid: u16) -> Request {
        Request::Attach {
            kind,
            vid: 1,
            pid,
            path: "test-key".into(),
        }
    }

    fn state(session: &mut Session<Arc<Fake>>) -> Reply {
        session.handle(Some(&Request::Query))
    }

    fn wait(session: &mut Session<Arc<Fake>>, target: State) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while state(session).state != target {
            assert!(Instant::now() < deadline, "{target:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn lifecycle() {
        let fake = Arc::new(Fake::default());
        let open = || fake.open.load(Ordering::SeqCst);
        let mut session = Session::new(Arc::clone(&fake), || {});
        assert!(!session.handle(Some(&attach(Kind::Blocked, 2))).accepted);
        let reply = session.handle(None);
        assert_eq!((reply.state, reply.accepted), (State::Idle, false));
        // The selection no longer matches the inventory, or Android does not run.
        assert!(session.handle(Some(&attach(Kind::Fido, 3))).accepted);
        wait(&mut session, State::Failed);
        fake.no_vm.store(true, Ordering::SeqCst);
        assert!(session.handle(Some(&attach(Kind::Fido, 2))).accepted);
        wait(&mut session, State::Failed);
        fake.no_vm.store(false, Ordering::SeqCst);
        assert_eq!(open(), 0);
        for round in 0..3 {
            let reply = session.handle(Some(&attach(Kind::Fido, 2)));
            assert!(reply.accepted && reply.path == "test-key");
            wait(&mut session, State::Connected);
            assert!(open() == 1 && !session.handle(Some(&attach(Kind::Fido, 2))).accepted);
            // No UI owner: a new query must still identify the active interface.
            assert_eq!(state(&mut session).path, "test-key");
            match round {
                0 => assert!(session.handle(Some(&Request::Detach)).accepted),
                1 => fake.removed.store(true, Ordering::SeqCst),
                _ => break, // the host's stop joins the active worker
            }
            wait(&mut session, State::Idle);
            assert!(open() == 0 && state(&mut session).path.is_empty());
            fake.removed.store(false, Ordering::SeqCst);
        }
        drop(session);
        assert_eq!(open(), 0);
    }

    /// Ending before the guest configured the device is a failure, unless the user asked for it.
    #[test]
    fn ends_while_connecting() {
        let fake = Arc::new(Fake::default());
        fake.never_ready.store(true, Ordering::SeqCst);
        let mut session = Session::new(Arc::clone(&fake), || {});
        session.handle(Some(&attach(Kind::Fido, 2)));
        assert_eq!(state(&mut session).state, State::Connecting);
        session.handle(Some(&Request::Detach));
        wait(&mut session, State::Idle);
        session.handle(Some(&attach(Kind::Fido, 2)));
        fake.removed.store(true, Ordering::SeqCst);
        wait(&mut session, State::Failed);
    }

    #[test]
    fn names_belong_to_this_product() {
        assert_eq!(
            USB_CHANGED_EVENT,
            format!(r"Local\{}.Usb.Changed", wsa_core::config::PRODUCT)
        );
    }
}
