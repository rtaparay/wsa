// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Connections from the Windows host into WSA's Android (`Serve`, `ConnectWhenReady`,
//! `ConnectOnce` and `StopVm` of `legacy/src/host/Guest.cpp`).
//!
//! Android's HALs listen on vsock ports; the bridges connect to them as soon as WSA's VM is up, so
//! nothing on either side polls while both run. Finding the VM is the only place that needs a timed
//! wait: the Host Compute Service has no notification for a new compute system, so it is looked for
//! every [`VM_LOOKUP`] while WSA is not running; the end of the VM is a notification. While Android
//! boots, its HAL may not listen yet: the connect timeout ([`CONNECT_TIMEOUT`]) paces the attempts.
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use wsa_proto::vsock::Guid;

use crate::hcs::VmExitWatch;
use crate::hooks::{host_changed, log};
use crate::socket::{CONNECT_TIMEOUT, HvSocket, connect_to};
use crate::sys::Event;
use crate::vm::find_wsa_vm;
use crate::{StopCallback, StopToken};

/// While WSA is not running: how often to look for its VM (`kVmLookupMs`; no HCS notification
/// exists for that).
pub const VM_LOOKUP: Duration = Duration::from_millis(5000);

/// How long [`stop_vm`] waits for HCS to terminate the VM and to report its end.
const TERMINATE_WAIT: Duration = Duration::from_millis(15_000);

fn guid_text(g: &Guid) -> String {
    format!("{{{g}}}") // StringFromGUID2: braces, upper case
}

/// An event set when `stop` is requested, and the registration that sets it.
fn stop_event(stop: &StopToken) -> (Arc<Event>, StopCallback) {
    let event = Arc::new(Event::new().expect("CreateEventW"));
    let set = Arc::clone(&event);
    let guard = stop.on_stop(move || set.set());
    (event, guard)
}

/// Why WSA's VM ended, in the log (discussion #58: Android that never finishes booting). Each
/// port's thread sees the same end, so it is written once per VM.
fn log_vm_exit(vm: &Guid, watch: &VmExitWatch) {
    let detail = watch.exit_detail();
    // A port without HCS's notification (it could not open the compute system) logs nothing, so it
    // never hides the status another port got.
    if detail.is_empty() {
        return;
    }
    static LOGGED: Mutex<Option<Guid>> = Mutex::new(None);
    let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    if *logged == Some(*vm) {
        return;
    }
    *logged = Some(*vm);
    log(&format!("host: WSA VM {} {detail}", guid_text(vm)));
}

/// Keeps a connection to the guest's vsock `port` until `stop`: connects whenever WSA runs and runs
/// `session(socket, stop)` for each connection, with blocking I/O that a stop request ends (the
/// socket is shut down and its I/O cancelled). Reconnects when the session ends while WSA keeps
/// running. Logs through [`crate::set_log_sink`] and notifies [`crate::set_host_changed`] when
/// Android comes up or goes. Administrator (the Host Compute Service).
pub fn serve(port: u32, peer_name: &str, mut session: impl FnMut(&HvSocket, &StopToken), stop: &StopToken) {
    crate::sys::winsock();
    let (stop_event, _on_stop) = stop_event(stop);
    let vm_exited = Arc::new(Event::new().expect("CreateEventW"));
    let mut waiting_logged = false;
    while !stop.is_stopped() {
        let Some(vm) = find_wsa_vm() else {
            if !waiting_logged {
                log(&format!("host: waiting for WSA to start ({peer_name})"));
            }
            waiting_logged = true;
            stop_event.wait(VM_LOOKUP);
            continue;
        };
        waiting_logged = false;
        vm_exited.reset();
        let exit_watch = VmExitWatch::new(&vm.id, Arc::clone(&vm_exited));
        log(&format!(
            "host: WSA VM {} ({}), connecting to vsock port 0x{port:08X}",
            guid_text(&vm.id),
            vm.name
        ));
        host_changed(); // Android is up (the window and the icon show it)

        while !stop.is_stopped() && !vm_exited.is_set() {
            let attempt = Instant::now();
            let Ok(socket) = connect_to(&vm.id, port) else {
                // Android is booting (its HAL does not listen yet) or WSA is ending. A refusal can
                // come at once: wait out the rest of the attempt so retries stay paced.
                let spent = attempt.elapsed();
                if spent < CONNECT_TIMEOUT {
                    Event::wait_any(&stop_event, &vm_exited, CONNECT_TIMEOUT - spent);
                }
                if !exit_watch.watching() && find_wsa_vm().is_none_or(|now| now.id != vm.id) {
                    break;
                }
                continue;
            };
            log(&format!("host: {peer_name} connected"));
            {
                // Ends the session's blocking reads when stopping. A Hyper-V socket's shutdown only
                // tells Android; a read blocked here returns once Android closes its end, which a
                // HAL that reads only after asking (fingerprint, registration) never does. Cancelling
                // the socket's I/O ends that read at once (WSA_OPERATION_ABORTED).
                let _cancel = socket.shutdown_on_stop(stop);
                session(&socket, stop);
            }
            drop(socket);
            log(&format!("host: {peer_name} disconnected"));
        }
        if !stop.is_stopped() {
            log(&format!("host: WSA VM ended ({peer_name})"));
            log_vm_exit(&vm.id, &exit_watch);
        }
        host_changed();
    }
}

/// One connection attempt to vsock `port` of the VM `vm`, as [`serve`] makes them: the socket, or
/// the Winsock error when nothing listens there (at most [`CONNECT_TIMEOUT`]) or Hyper-V sockets
/// are unavailable.
pub fn connect_once(vm: &Guid, port: u32) -> io::Result<HvSocket> {
    connect_to(vm, port)
}

/// One connection to the guest's vsock `port`; `None` when `stop` is requested or `limit_ms`
/// passes. Waits for WSA's VM, looked for every [`VM_LOOKUP`], and for Android to listen there, the
/// attempts paced by [`CONNECT_TIMEOUT`]. `start` runs once, to start Android: when the VM is not
/// running, or when it runs but nothing listens on `port` yet. WSA's "partially running" mode keeps
/// a VM started ahead with Android held early in its boot until an app opens, so in that VM
/// Android's services never come up by themselves. Administrator.
pub fn connect_when_ready(port: u32, stop: &StopToken, limit_ms: u32, start: impl FnOnce()) -> Option<HvSocket> {
    let (stop_event, _on_stop) = stop_event(stop);
    let deadline = Instant::now() + Duration::from_millis(u64::from(limit_ms));
    let mut start = Some(start);
    let mut now = Instant::now();
    while !stop.is_stopped() && now < deadline {
        let Some(vm) = find_wsa_vm() else {
            if let Some(start) = start.take() {
                start();
            }
            stop_event.wait(VM_LOOKUP.min(deadline - now));
            now = Instant::now();
            continue;
        };
        if let Ok(socket) = connect_to(&vm.id, port) {
            return Some(socket);
        }
        // Nothing listens yet: Android boots, or it waits in a "partially running" VM for an app to
        // open. Starting it continues that boot (and changes nothing in one already starting).
        if let Some(start) = start.take() {
            start();
        }
        // The rest of the attempt, so that retries stay paced.
        let spent = now.elapsed();
        if spent < CONNECT_TIMEOUT {
            stop_event.wait(CONNECT_TIMEOUT - spent);
        }
        now = Instant::now();
    }
    None
}

/// How [`stop_vm`] ended WSA's VM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmStop {
    /// No WSA VM was running.
    NotRunning,
    /// Android shut down within the grace time.
    ShutDown,
    /// The VM was terminated (like a power cut) after the grace time.
    Terminated,
    /// The VM could not be watched or terminated.
    Failed,
}

/// Ends WSA's VM. `request` asks Android to shut down (without waiting for it); the end of the VM
/// is an HCS notification. A VM still running after `grace_ms` is terminated (like a power cut).
/// Administrator.
pub fn stop_vm(request: impl FnOnce(), grace_ms: u32) -> VmStop {
    let Some(vm) = find_wsa_vm() else {
        return VmStop::NotRunning;
    };
    let Some(exited) = Event::new().map(Arc::new) else {
        return VmStop::Failed;
    };
    let watch = VmExitWatch::new(&vm.id, Arc::clone(&exited));
    if !watch.watching() {
        return VmStop::Failed;
    }
    request();
    if exited.wait(Duration::from_millis(u64::from(grace_ms))) {
        return VmStop::ShutDown;
    }
    if !watch.terminate() {
        return VmStop::Failed;
    }
    if exited.wait(TERMINATE_WAIT) {
        VmStop::Terminated
    } else {
        VmStop::Failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StopSource;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn guid_text_has_braces() {
        assert_eq!(
            guid_text(&wsa_proto::vsock::service_guid(0x5753_4E46)),
            "{57534E46-FACB-11E6-BD58-64006A7986D3}"
        );
    }

    #[test]
    fn connect_when_ready_gives_up_at_the_limit_and_starts_once() {
        // No WSA VM here (or no rights to see one): `start` runs once, None after the limit.
        if find_wsa_vm().is_some() {
            return;
        }
        let started = AtomicUsize::new(0);
        let t = Instant::now();
        let r = connect_when_ready(0x5753_4E46, &StopToken::never(), 300, || {
            started.fetch_add(1, Ordering::SeqCst);
        });
        assert!(r.is_none());
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert!(t.elapsed() >= Duration::from_millis(250) && t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn connect_when_ready_ends_at_once_when_stopped() {
        let source = StopSource::new();
        source.request_stop();
        let r = connect_when_ready(0x5753_4E46, &source.token(), 60_000, || {
            panic!("not started when stopped")
        });
        assert!(r.is_none());
    }

    #[test]
    fn serve_ends_on_stop_without_a_vm() {
        if find_wsa_vm().is_some() {
            return;
        }
        let source = StopSource::new();
        let token = source.token();
        let t = Instant::now();
        let worker = std::thread::spawn(move || serve(0x5753_4E46, "test peer", |_, _| {}, &token));
        std::thread::sleep(Duration::from_millis(100));
        source.request_stop();
        worker.join().unwrap();
        assert!(t.elapsed() < Duration::from_secs(4), "the lookup wait must end on stop");
    }

    #[test]
    fn stop_vm_without_a_vm() {
        if find_wsa_vm().is_some() {
            return;
        }
        assert_eq!(stop_vm(|| panic!("nothing to ask"), 10), VmStop::NotRunning);
    }

    #[test]
    #[ignore = "needs WSA running (Android booted) and administrator rights"]
    fn finds_wsa_and_connects_to_adbd() {
        let vm = find_wsa_vm().expect("WSA's VM");
        // adbd's vsock port (legacy/src/host/AdbRelay.h: kAdbdPort = 5555).
        let socket = connect_once(&vm.id, 5555).expect("adbd listens");
        socket.shutdown(std::net::Shutdown::Both).unwrap();
        let again = connect_when_ready(5555, &StopToken::never(), 10_000, || {});
        assert!(again.is_some());
    }
}
