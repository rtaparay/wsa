// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The host's connections over real sockets, with the test as Windows. The kernel's server is not
//! started: plain Linux may have none, and its port may be taken.

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use wsa_proto::smb::{ControlHello, CONTROL_MAGIC, DATA_HELLO};

use super::*;
use crate::netlink::tests::Random;

const HELLO: ControlHello = ControlHello {
    password_hash: *b"0123456789abcdef",
    server_sid: *b"sidsidsidsid",
};

fn pair() -> (UnixStream, Socket) {
    let (mine, daemons) = UnixStream::pair().unwrap();
    mine.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    (mine, Socket::from(OwnedFd::from(daemons)))
}

/// Connects as the host's control connection, after its magic.
fn control(daemon: &Arc<Daemon>, starts: bool) -> (UnixStream, thread::JoinHandle<()>) {
    let (mut windows, connection) = pair();
    let daemon = Arc::clone(daemon);
    let serving = thread::spawn(move || daemon.serve_control(&connection, || starts));
    windows.write_all(&HELLO.encode()[4..]).unwrap();
    let mut reply = [0u8; 1];
    windows.read_exact(&mut reply).unwrap();
    assert_eq!(reply, if starts { *b"K" } else { *b"E" });
    (windows, serving)
}

#[test]
fn the_account_lives_as_long_as_its_connection() {
    let daemon = Daemon::new();
    assert!(!daemon.is_on());
    let (windows, serving) = control(&daemon, true);
    assert_eq!(held(&daemon.drive).password, Some(HELLO.password_hash));
    assert_eq!(held(&daemon.drive).sid, HELLO.server_sid);
    drop(windows);
    serving.join().unwrap();
    assert!(!daemon.is_on());
    // A newer connection replaces an older one, whose end changes nothing.
    let (old, old_serving) = control(&daemon, true);
    let (new, new_serving) = control(&daemon, false);
    drop(old);
    old_serving.join().unwrap();
    assert!(daemon.is_on());
    drop(new);
    new_serving.join().unwrap();
    assert!(!daemon.is_on());
}

#[test]
fn a_cut_hello_turns_nothing_on() {
    let daemon = Daemon::new();
    for n in 0..HELLO.encode().len() - 4 {
        let (mut windows, connection) = pair();
        windows.write_all(&HELLO.encode()[4..4 + n]).unwrap();
        windows.shutdown(Shutdown::Write).unwrap();
        daemon.serve_control(&connection, || panic!("started with {n} bytes"));
        assert!(!daemon.is_on());
    }
}

#[test]
fn refuses_data_while_the_drive_is_off_and_unknown_connections() {
    let daemon = Daemon::new();
    for hello in [DATA_HELLO, *b"SMBX", [0; 4], (CONTROL_MAGIC ^ 1).to_le_bytes()] {
        let (mut windows, connection) = pair();
        windows.write_all(&hello).unwrap();
        daemon.serve(&connection);
        drop(connection);
        assert_eq!(windows.read(&mut [0; 1]).unwrap(), 0);
        assert!(!daemon.is_on());
    }
    let mut random = Random::new(4);
    for _ in 0..2_000 {
        let (mut windows, connection) = pair();
        let mut bytes = random.bytes(40);
        if bytes.starts_with(&CONTROL_MAGIC.to_le_bytes()) {
            bytes[0] ^= 1;
        }
        windows.write_all(&bytes).unwrap();
        windows.shutdown(Shutdown::Write).unwrap();
        daemon.serve(&connection);
    }
    assert!(!daemon.is_on());
}

#[test]
fn relays_both_ways_and_notes_the_traffic() {
    let daemon = Daemon::new();
    let (mut windows, connection) = pair();
    let (mut server, upstream) = pair();
    let relaying = Arc::clone(&daemon);
    let relay = thread::spawn(move || relaying.relay(&connection, &upstream));
    let data: Vec<u8> = (0..700_000u32).map(|i| (i / 7) as u8).collect();
    let sent = data.clone();
    let sending = thread::spawn(move || {
        windows.write_all(&sent).unwrap();
        windows.shutdown(Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        windows.read_to_end(&mut answer).unwrap();
        answer
    });
    let mut received = Vec::new();
    server.read_to_end(&mut received).unwrap();
    assert!(received == data);
    server.write_all(b"answer").unwrap();
    drop(server);
    assert_eq!(sending.join().unwrap(), b"answer");
    relay.join().unwrap();
}

#[test]
fn takes_the_questions_of_its_family_only() {
    let message = |family: u16, command: u8, attribute: u16| {
        let mut out = Request {
            family,
            command,
            attribute,
            data: b"question",
            flags: 0,
        }
        .encode(1)
        .unwrap();
        out.resize(out.len().next_multiple_of(4), 0);
        out
    };
    let stream = [
        message(30, 4, 4),
        message(31, 4, 4),
        message(30, 4, 6),
        message(30, 8, 8),
    ]
    .concat();
    let found: Vec<_> = questions(&stream, 30).collect();
    assert_eq!(found, [(4, &b"question"[..]), (8, b"question")]);
}

/// The real kernel: finds the control family's own answer, or says why there is no SMB server.
#[test]
fn asks_the_kernel_for_the_family() {
    let Ok(socket) = Netlink::open() else { return };
    let server = Server {
        socket,
        family: netlink::CONTROL,
        sequence: AtomicU32::new(0),
    };
    let name = b"no_such_family\0";
    let request = Request {
        family: netlink::CONTROL,
        command: netlink::GET_FAMILY,
        attribute: netlink::FAMILY_NAME,
        data: name,
        flags: netlink::ACK,
    };
    let sequence = server.send_to(&request).unwrap();
    assert_eq!(
        server.wait_ack(sequence).unwrap_err().raw_os_error(),
        Some(libc::ENOENT)
    );
    let sequence = server
        .send_to(&Request {
            data: b"nlctrl\0",
            ..request
        })
        .unwrap();
    server.wait_ack(sequence).unwrap();
    if let Some(found) = Server::open() {
        assert_ne!(found.family, 0);
    }
}
