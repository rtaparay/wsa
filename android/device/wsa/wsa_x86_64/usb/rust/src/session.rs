// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! One import of a USB device (port of `../session.cpp`).

use std::fs::OpenOptions;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

use wsa_guest::poll::{self, POLLIN};
use wsa_guest::socket::Socket;
use wsa_guest::stream::Fixed;
use wsa_proto::usb::{Preface, Speed, DEVICE_ID, READY, REFUSED};

/// VHCI's table of ports.
pub const STATUS: &str = "/sys/devices/platform/vhci_hcd.0/status";
/// Where VHCI takes a stream.
pub const ATTACH: &str = "/sys/devices/platform/vhci_hcd.0/attach";

/// The host's preface. The whole of it has three seconds, not each read; the socket stays blocking
/// for VHCI, and nothing after the preface is read.
fn read_request(stream: &Socket) -> Option<Speed> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut preface = Fixed::<{ Preface::SIZE }>::new();
    while preface.complete().is_none() {
        let left = i32::try_from(deadline.saturating_duration_since(Instant::now()).as_millis()).unwrap_or(0);
        let mut fds = [poll::entry(stream.as_raw_fd(), POLLIN)];
        if left == 0 || !matches!(poll::poll(&mut fds, left), Ok(1)) {
            return None;
        }
        match stream.recv(preface.spare(), true) {
            Ok(n) if n > 0 => preface.advance(n),
            _ => return None,
        }
    }
    Preface::decode(preface.complete()?).ok().map(|p| p.speed)
}

/// What `sscanf("%2s %4u %3u")` takes next: up to `max` characters of `accept` after any spaces.
fn field<'a>(row: &mut &'a [u8], max: usize, accept: fn(&u8) -> bool) -> Option<&'a [u8]> {
    let start = row.iter().position(|c| !c.is_ascii_whitespace())?;
    let rest = &row[start..];
    let len = rest.iter().take(max).take_while(|c| accept(c)).count();
    *row = &rest[len..];
    (len > 0).then(|| &rest[..len])
}

fn number(row: &mut &[u8], max: usize) -> Option<u32> {
    std::str::from_utf8(field(row, max, u8::is_ascii_digit)?)
        .ok()?
        .parse()
        .ok()
}

/// VHCI's port for a device of this speed, from its `status` file. The paired kernel has one
/// controller with eight ports on each root hub. A second device is refused even while the first
/// one is still enumerating or disconnecting.
fn free_port(status: &[u8], speed: Speed) -> Option<u32> {
    let mut rows = status.split_inclusive(|&c| c == b'\n');
    // Rows as fgets reads them into 128 bytes.
    let mut row = || rows.next().filter(|r| r.len() < 128 && r.ends_with(b"\n"));
    if !row()?.starts_with(b"hub port sta ") {
        return None;
    }
    for port in 0..16 {
        let mut row = row()?;
        let hub = field(&mut row, 2, |c| !c.is_ascii_whitespace())?;
        let idle =
            hub == (if port < 8 { b"hs" } else { b"ss" }) && number(&mut row, 4)? == port && number(&mut row, 3)? == 4; // VDEV_ST_NULL
        if !idle {
            return None;
        }
    }
    if rows.next().is_some() {
        return None;
    }
    Some(if speed == Speed::Super { 8 } else { 0 })
}

/// Hands `stream` to VHCI: true only after VHCI has taken its own reference to it. The caller closes
/// its descriptor in either case.
pub fn import(stream: &Socket, status: &str, attach: &str) -> bool {
    let target = read_request(stream).and_then(|speed| {
        let port = free_port(&std::fs::read(status).ok()?, speed)?;
        let control = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(attach)
            .ok()?;
        Some((speed, port, control))
    });
    // Readiness goes out BEFORE the attach: the first kernel URB may be sent inside write(). Once
    // ready, the stream is USB/IP only. A failed attach is signalled by the end of the stream.
    let reply = [if target.is_some() { READY } else { REFUSED }];
    let sent = matches!(stream.send(&reply, true), Ok(1));
    let Some((speed, port, mut control)) = target else {
        return false;
    };
    let line = format!("{port} {} {DEVICE_ID} {}\n", stream.as_raw_fd(), speed.raw());
    sent && matches!(control.write(line.as_bytes()), Ok(n) if n == line.len())
}

/// The checks of `../session_test.cpp`.
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    fn table(busy: Option<u32>, count: u32) -> String {
        let mut out = String::from("hub port sta spd dev      sockfd local_busid\n");
        for i in 0..count {
            let hub = if i < 8 { "hs" } else { "ss" };
            let state = if Some(i) == busy { 5 } else { 4 };
            out += &format!("{hub}  {i:04} {state:03} 000 00000000 000000 0-0\n");
        }
        out
    }

    fn temp(name: &str, content: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("wsa-usb-{}-{n}-{name}", std::process::id()));
        std::fs::write(&path, content).unwrap();
        path
    }

    struct Case {
        speed: u32,
        device: u32,
        reserved: u32,
        magic: [u8; 4],
        bytes: usize,
        table: String,
        failed_write: bool,
    }

    impl Default for Case {
        fn default() -> Self {
            Self {
                speed: 2,
                device: 65537,
                reserved: 0,
                magic: *b"WSU1",
                bytes: 16,
                table: table(None, 16),
                failed_write: false,
            }
        }
    }

    fn check(case: Case, port: Option<u32>) {
        let status = temp("status", &case.table);
        let attach = temp("attach", "");
        let (mut host, daemon) = UnixStream::pair().unwrap();
        let mut request = case.magic.to_vec();
        for word in [case.device, case.speed, case.reserved] {
            request.extend(word.to_be_bytes());
        }
        host.write_all(&request[..case.bytes]).unwrap();
        if case.bytes == 16 {
            host.write_all(b"data").unwrap();
        }
        host.shutdown(Shutdown::Write).unwrap();
        let mut kept = daemon.try_clone().unwrap();
        let daemon = Socket::from(daemon);
        let target = if case.failed_write {
            "/dev/full"
        } else {
            attach.to_str().unwrap()
        };
        let attached = import(&daemon, status.to_str().unwrap(), target);
        assert_eq!(attached, port.is_some() && !case.failed_write);
        let mut reply = [0];
        host.read_exact(&mut reply).unwrap();
        assert_eq!(reply[0], u8::from(port.is_none()));
        if case.bytes == 16 {
            let mut untouched = [0; 4];
            kept.read_exact(&mut untouched).unwrap();
            assert_eq!(&untouched, b"data");
        }
        let fd = daemon.as_raw_fd();
        drop((daemon, kept));
        assert_eq!(host.read(&mut reply).unwrap(), 0);
        let expected = match port {
            Some(port) if !case.failed_write => format!("{port} {fd} 65537 {}\n", case.speed),
            _ => String::new(),
        };
        assert_eq!(std::fs::read_to_string(&attach).unwrap(), expected);
        std::fs::remove_file(status).unwrap();
        std::fs::remove_file(attach).unwrap();
    }

    #[test]
    fn attaches_each_speed() {
        check(Case::default(), Some(0));
        check(
            Case {
                speed: 3,
                ..Case::default()
            },
            Some(0),
        );
        check(
            Case {
                speed: 5,
                ..Case::default()
            },
            Some(8),
        );
    }

    #[test]
    fn refuses_other_prefaces() {
        for speed in [0, 1, 4, 6, 7] {
            check(
                Case {
                    speed,
                    ..Case::default()
                },
                None,
            );
        }
        check(
            Case {
                device: 1,
                ..Case::default()
            },
            None,
        );
        check(
            Case {
                reserved: 1,
                ..Case::default()
            },
            None,
        );
        check(
            Case {
                magic: *b"WSU2",
                ..Case::default()
            },
            None,
        );
        for bytes in 0..16 {
            check(
                Case {
                    bytes,
                    ..Case::default()
                },
                None,
            );
        }
    }

    #[test]
    fn refuses_a_controller_that_is_not_idle() {
        check(
            Case {
                table: table(Some(15), 16),
                ..Case::default()
            },
            None,
        );
        check(
            Case {
                speed: 5,
                table: table(Some(0), 16),
                ..Case::default()
            },
            None,
        );
        check(
            Case {
                table: table(None, 15),
                ..Case::default()
            },
            None,
        );
        check(
            Case {
                table: table(None, 17),
                ..Case::default()
            },
            None,
        );
        check(
            Case {
                table: String::new(),
                ..Case::default()
            },
            None,
        );
        check(
            Case {
                table: "busy\n".repeat(17),
                ..Case::default()
            },
            None,
        );
        // The last row without its end of line.
        check(
            Case {
                table: table(None, 16).trim_end().into(),
                ..Case::default()
            },
            None,
        );
    }

    #[test]
    fn a_failed_attach_comes_after_ready() {
        check(
            Case {
                speed: 3,
                failed_write: true,
                ..Case::default()
            },
            Some(0),
        );
    }

    #[test]
    fn a_slow_preface_is_refused_after_three_seconds() {
        let (mut host, daemon) = UnixStream::pair().unwrap();
        host.write_all(b"WSU1").unwrap();
        let start = Instant::now();
        assert!(!import(&Socket::from(daemon), "/nonexistent", "/nonexistent"));
        assert!((2900..4000).contains(&start.elapsed().as_millis()));
    }
}
