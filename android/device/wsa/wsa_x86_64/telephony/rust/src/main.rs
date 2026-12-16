// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! MMS through the PC's modem, the Rust port of `wsa-mms.cpp`. Android has no cellular network
//! here: MmsService (patched, `android/patches/packages/services/Mms`) connects to
//! `/dev/socket/wsa_mms`, and the host on Windows keeps a connection open on vsock port `WSMM`.
//! This daemon joins one of each and passes the bytes through unchanged: MmsService names the APN
//! and the server in the first line, Windows opens that APN on the modem, connects and answers
//! "OK", then the HTTP exchange follows (`wsa_proto::telephony`).
//!
//! One exchange at a time: Windows opens its next connection when one ends, and a second
//! MmsService connection waits in the listen queue meanwhile. Nothing polls: the daemon blocks in
//! accept and poll until a side acts.
#![forbid(unsafe_code)]

#[cfg(any(target_os = "android", target_os = "linux"))]
fn main() -> std::process::ExitCode {
    relay::run()
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn main() {}

#[cfg(any(target_os = "android", target_os = "linux"))]
mod relay {
    use std::os::fd::AsRawFd;
    use std::process::ExitCode;

    use log::error;
    use wsa_guest::poll::{entry, poll, POLLERR, POLLHUP, POLLIN};
    use wsa_guest::socket::Socket;
    use wsa_guest::{control, logger, vsock};
    use wsa_proto::telephony::MMS_PORT;

    /// Runs the daemon; it returns only when it could not start.
    pub fn run() -> ExitCode {
        logger::init("wsa-mms");
        let local = control::control_socket("wsa_mms").and_then(|local| local.listen(4).map(|()| local));
        let Ok(local) = local else {
            error!("wsa-mms: no socket from init");
            return ExitCode::FAILURE;
        };
        let listener = match vsock::listen(MMS_PORT, 1) {
            Ok(listener) => listener,
            Err(e) => {
                let number = e.raw_os_error().unwrap_or(0);
                error!("wsa-mms: cannot listen on vsock port 0x{MMS_PORT:08X} (errno {number})");
                return ExitCode::FAILURE;
            }
        };
        loop {
            // None: not from the host on Windows, which is refused and logged. An error: a
            // connection that went away before it was taken.
            if let Ok(Some(host)) = vsock::accept_host(&listener) {
                serve(&host, &local);
            }
        }
    }

    /// Serves one connection of the host: waits for MmsService and joins the two. The host speaks
    /// only after it: anything from the host before is its end (WSA-Rust stopped).
    fn serve(host: &Socket, local: &Socket) {
        loop {
            let mut fds = [entry(host.as_raw_fd(), POLLIN), entry(local.as_raw_fd(), POLLIN)];
            if poll(&mut fds, -1).is_err() || fds[0].revents != 0 {
                return;
            }
            if fds[1].revents & POLLIN != 0 {
                if let Ok(client) = local.accept() {
                    return join(&client, host);
                }
            }
        }
    }

    /// Copies both ways until both directions have ended (a side's end of data is passed on as a
    /// half-close) or a side fails.
    fn join(a: &Socket, b: &Socket) {
        let ways = [(a, b), (b, a)];
        let mut open = [true; 2];
        let mut buffer = [0u8; 16 * 1024];
        while open.contains(&true) {
            let mut fds = [0, 1].map(|i| entry(if open[i] { ways[i].0.as_raw_fd() } else { -1 }, POLLIN));
            if poll(&mut fds, -1).is_err() {
                return;
            }
            for (i, (from, to)) in ways.into_iter().enumerate() {
                if fds[i].revents & (POLLIN | POLLHUP | POLLERR) == 0 {
                    continue;
                }
                match from.recv(&mut buffer, false) {
                    Err(_) => return,
                    Ok(0) => {
                        to.shutdown_write();
                        open[i] = false;
                    }
                    Ok(n) if to.send_all(&buffer[..n]).is_err() => return,
                    Ok(_) => {}
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::io::{Read, Write};
        use std::net::Shutdown;
        use std::os::fd::OwnedFd;
        use std::os::unix::net::{UnixListener, UnixStream};
        use std::thread;

        use wsa_proto::telephony::{MmsAnswer, MmsRequest};

        use super::*;

        fn pair() -> (UnixStream, Socket) {
            let (mine, daemons) = UnixStream::pair().unwrap();
            (mine, Socket::from(OwnedFd::from(daemons)))
        }

        #[test]
        fn joins_an_exchange() {
            let (mut service, a) = pair();
            let (mut host, b) = pair();
            let joined = thread::spawn(move || join(&a, &b));
            let request = MmsRequest::parse("MMS\tmms.carrier\t1\tu\tp\tmmsc.example\t80\n").unwrap();
            let mut line = [0u8; 100];
            let n = request.encode(&mut line).unwrap();
            service.write_all(&line[..n]).unwrap();
            let mut read = vec![0u8; n];
            host.read_exact(&mut read).unwrap();
            assert_eq!(read, &line[..n]);
            let mut answer = [0u8; 10];
            let n = MmsAnswer::Ok.encode(&mut answer).unwrap();
            host.write_all(&answer[..n]).unwrap();
            // More than the buffers hold, while the other direction has ended.
            let body: Vec<u8> = (0..500_000u32).map(|i| i as u8).collect();
            let sent = [&answer[..n], &body].concat();
            service.shutdown(Shutdown::Write).unwrap();
            assert_eq!(host.read(&mut read).unwrap(), 0); // the half-close came through
            let sending = thread::spawn(move || host.write_all(&body).map(|()| drop(host)));
            let mut got = Vec::new();
            service.read_to_end(&mut got).unwrap();
            assert!(got == sent);
            sending.join().unwrap().unwrap();
            joined.join().unwrap();
        }

        #[test]
        fn a_side_that_goes_away_ends_it() {
            let (service, a) = pair();
            let (mut host, b) = pair();
            let joined = thread::spawn(move || join(&a, &b));
            drop(service);
            let mut buffer = [0u8; 8];
            assert_eq!(host.read(&mut buffer).unwrap(), 0);
            // The daemon survives what the host still sends (no SIGPIPE).
            while host.write_all(&[0; 4096]).is_ok() {}
            joined.join().unwrap();
        }

        #[test]
        fn waits_for_the_service_and_watches_the_host() {
            let path = format!("/tmp/wsa-mms-test-{}", std::process::id());
            let _ = std::fs::remove_file(&path);
            let local = Socket::from(OwnedFd::from(UnixListener::bind(&path).unwrap()));
            // The host goes away, or speaks first: its connection ends, the service's waits.
            let mut service = UnixStream::connect(&path).unwrap();
            let early = UnixStream::connect(&path).unwrap();
            for speaks in [false, true] {
                let (mut host, daemons) = pair();
                if speaks {
                    host.write_all(b"?").unwrap();
                } else {
                    drop(host);
                }
                serve(&daemons, &local);
            }
            // The next host gets the first service.
            let (mut host, daemons) = pair();
            let serving = thread::spawn(move || serve(&daemons, &local));
            service.write_all(b"MMS").unwrap();
            let mut read = [0u8; 3];
            host.read_exact(&mut read).unwrap();
            assert_eq!(&read, b"MMS");
            drop(early);
            drop(host);
            assert_eq!(service.read(&mut read).unwrap(), 0);
            drop(service);
            serving.join().unwrap();
            let _ = std::fs::remove_file(&path);
        }
    }
}
