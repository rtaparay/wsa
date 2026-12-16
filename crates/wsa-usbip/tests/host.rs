// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Port of `legacy/src/usb/tests/HostTest.cpp`: identity mismatch, retry, duplicate,
//! reopen, detach, peer loss and host stop, with the worker simulated in-line.

use wsa_usbip::host::{Action, Kind, Lifecycle, MAX_PATH_UNITS, Reply, Request, State, can_attach, matches};

/// The fake inventory of HostTest.cpp: one FIDO key at "test-key" with VID:PID 1:2.
const INVENTORY: [(Kind, u16, u16, &str); 1] = [(Kind::Fido, 1, 2, "test-key")];

/// Runs the worker for a `Start` action up to the point where it would block in `Serve`.
/// Returns whether a device was opened (`Serve` called and `ready` fired).
fn run_worker(lifecycle: &mut Lifecycle, action: &Action) -> bool {
    let Action::Start { kind, vid, pid, path } = action else {
        panic!("expected a worker start, got {action:?}");
    };
    let found = INVENTORY.iter().any(|&d| matches((*kind, *vid, *pid, path), d));
    if found {
        lifecycle.connected();
    } else {
        lifecycle.finished(false);
    }
    found
}

fn query(lifecycle: &mut Lifecycle) -> Reply {
    lifecycle.handle(&Request::Query).0
}

#[test]
fn host_lifecycle() {
    let mut session = Lifecycle::new();
    let mut request = Request::Attach {
        kind: Kind::Blocked,
        vid: 1,
        pid: 2,
        path: "test-key".into(),
    };
    assert!(!session.handle(&request).0.accepted);
    request = Request::Attach {
        kind: Kind::Fido,
        vid: 1,
        pid: 3,
        path: "test-key".into(),
    };
    let (reply, action) = session.handle(&request);
    assert!(reply.accepted && reply.state == State::Connecting);
    assert!(!run_worker(&mut session, &action));
    assert_eq!(query(&mut session).state, State::Failed);
    request = Request::Attach {
        kind: Kind::Fido,
        vid: 1,
        pid: 2,
        path: "test-key".into(),
    };
    let mut opens = 0;
    for i in 0..3 {
        let (reply, action) = session.handle(&request);
        assert!(reply.accepted);
        if run_worker(&mut session, &action) {
            opens += 1;
        }
        assert_eq!(query(&mut session).state, State::Connected);
        let (duplicate, none) = session.handle(&request);
        assert!(opens == 1 && !duplicate.accepted && none == Action::None);
        // No UI owner: a new query must still identify the active interface.
        assert_eq!(query(&mut session).path, "test-key");
        if i == 2 {
            break; // host shutdown joins the active worker
        }
        if i == 0 {
            let (reply, action) = session.handle(&Request::Detach);
            assert!(reply.accepted && action == Action::Stop);
            session.finished(true);
        } else {
            session.finished(false); // removed: Serve returned after announcing
        }
        opens -= 1;
        assert_eq!(query(&mut session).state, State::Idle);
        assert!(opens == 0 && query(&mut session).path.is_empty());
    }
    session.finished(true);
    assert_eq!(query(&mut session).state, State::Idle);
}

#[test]
fn attach_validation() {
    let mut session = Lifecycle::new();
    for kind in [Kind::Blocked, Kind::NeedsDriver] {
        assert!(!can_attach(kind));
        assert!(
            !session
                .handle(&Request::Attach {
                    kind,
                    vid: 1,
                    pid: 2,
                    path: "p".into()
                })
                .0
                .accepted
        );
    }
    assert!(can_attach(Kind::Serial) && can_attach(Kind::WinUsb));
    for path in [String::new(), "x".repeat(MAX_PATH_UNITS + 1), "a\0b".into()] {
        assert!(
            !session
                .handle(&Request::Attach {
                    kind: Kind::Serial,
                    vid: 1,
                    pid: 2,
                    path
                })
                .0
                .accepted
        );
    }
    let (reply, _) = session.handle(&Request::Attach {
        kind: Kind::Serial,
        vid: 1,
        pid: 2,
        path: "x".repeat(MAX_PATH_UNITS),
    });
    assert!(reply.accepted && reply.path.len() == MAX_PATH_UNITS);
    // Detach while idle is accepted and does nothing; a stop before readiness is not a failure.
    session.finished(true);
    let (reply, action) = session.handle(&Request::Detach);
    assert!(reply.accepted && action == Action::None && reply.state == State::Idle);
    session.handle(&Request::Attach {
        kind: Kind::Serial,
        vid: 1,
        pid: 2,
        path: "p".into(),
    });
    let (reply, action) = session.handle(&Request::Detach);
    assert!(reply.accepted && action == Action::Stop && reply.path == "p");
    session.finished(true);
    assert_eq!(session.state(), State::Idle);
}
