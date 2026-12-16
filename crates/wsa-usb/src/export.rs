// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The event loop of one export (`Serve`, `Session::Run` and `Send` of
//! `legacy/src/usb/Exporter.cpp`): USB/IP over an already connected Hyper-V socket.
//!
//! All completions and replies are serialized by one thread. A partial header or payload never
//! blocks device completions, cancellation or unplug.
#![allow(unsafe_code)]

use std::os::windows::io::{AsRawSocket, BorrowedSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wsa_hyperv::StopToken;
use wsa_usbip::wire::{HEADER_LEN, MAX_PENDING, MAX_TRANSFER};
use wsa_usbip::{DeviceInfo, Exporter, UsbDevice, wsu1};

use crate::backend::{OpenDevice, Outstanding};
use crate::device::{Device, can_attach};
use crate::overlapped::{Call, Operation};
use crate::removal::Removal;
use crate::sys::{Event, FOREVER, wait_any};

/// Size of the receive buffer: a full transfer and its header.
const RECEIVE: usize = MAX_TRANSFER as usize + HEADER_LEN;

/// The limits of [`wsa_usbip::wsu1`] (tests use shorter ones).
#[derive(Clone, Copy, Debug)]
struct Limits {
    ack: Duration,
    announce: Duration,
    send: Duration,
}

const LIMITS: Limits = Limits {
    ack: wsu1::HOST_ACK_TIMEOUT,
    announce: wsu1::ANNOUNCE_TIMEOUT,
    send: wsu1::SEND_TIMEOUT,
};

fn millis(limit: Duration) -> u32 {
    u32::try_from(limit.as_millis()).unwrap_or(FOREVER - 1)
}

/// The connected stream and what ends the session from outside.
#[derive(Clone, Copy)]
struct Stream<'a> {
    socket: BorrowedSocket<'a>,
    ended: &'a Event,
    limits: Limits,
}

impl Stream<'_> {
    fn start(&self, receive: bool, data: Vec<u8>) -> Option<Operation> {
        let socket = self.socket.as_raw_socket() as usize;
        let call = if receive {
            Call::Receive(socket)
        } else {
            Call::Send(socket)
        };
        // SAFETY: the socket is borrowed for longer than any operation lives: `exchange` drops its
        // operations before it returns.
        unsafe { Operation::start(call, data) }.ok()
    }

    /// `Send`: all of `data`, each piece within the time limit and before the session ends.
    fn send(&self, mut data: Vec<u8>) -> bool {
        while !data.is_empty() {
            let Some(operation) = self.start(false, data) else {
                return false;
            };
            if wait_any(&[self.ended.raw(), operation.event()], millis(self.limits.send)) != Some(1) {
                return false;
            }
            match operation.finish() {
                Ok((rest, sent)) if sent > 0 => {
                    data = rest;
                    data.drain(..sent.min(data.len()));
                }
                _ => return false,
            }
        }
        true
    }

    /// Sends what the exporter queued, then tells `ready` once when the guest has selected the
    /// configuration.
    fn flush<D: UsbDevice>(&self, exporter: &mut Exporter<D>, ready: &mut dyn FnMut()) -> bool {
        if !self.send(exporter.take_output()) {
            return false;
        }
        if exporter.take_ready() {
            ready();
        }
        true
    }

    /// Hands received bytes over in small pieces, so that the replies they cause never pile up.
    fn feed<D: UsbDevice>(&self, exporter: &mut Exporter<D>, data: &[u8], ready: &mut dyn FnMut()) -> bool {
        for piece in data.chunks(HEADER_LEN) {
            if exporter.receive(piece).is_err()
                || (exporter.output().len() >= MAX_TRANSFER as usize && !self.flush(exporter, ready))
            {
                return false;
            }
        }
        self.flush(exporter, ready)
    }

    /// `Session::Run`, until the stream, the device or the caller ends it.
    fn exchange<D: UsbDevice + Outstanding>(&self, exporter: &mut Exporter<D>, ready: &mut dyn FnMut()) {
        if !self.flush(exporter, ready) {
            return;
        }
        let Some(mut receiving) = self.start(true, vec![0; RECEIVE]) else {
            return;
        };
        let mut acknowledged = false;
        let mut deadline = Instant::now() + self.limits.ack;
        let mut events = Vec::with_capacity(2 + MAX_PENDING);
        loop {
            events.clear();
            events.push(self.ended.raw());
            exporter.device().events(&mut events);
            let last = events.len();
            events.push(receiving.event());
            let timeout = if exporter.is_announced() {
                FOREVER
            } else {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return;
                }
                millis(left).max(1)
            };
            match wait_any(&events, timeout) {
                None | Some(0) => return,
                Some(index) if index < last => {
                    let (seq, completion) = exporter.device_mut().finish(index - 1);
                    if exporter.complete(seq, completion).is_err() || !self.flush(exporter, ready) {
                        return;
                    }
                }
                Some(_) => {
                    let Ok((data, bytes)) = receiving.finish() else {
                        return;
                    };
                    if bytes == 0 {
                        return; // Android closed the stream
                    }
                    if !acknowledged {
                        acknowledged = true;
                        deadline = Instant::now() + self.limits.announce;
                    }
                    if !self.feed(exporter, &data[..bytes.min(data.len())], ready) {
                        return;
                    }
                    receiving = match self.start(true, data) {
                        Some(next) => next,
                        None => return,
                    };
                }
            }
        }
    }
}

/// Exports `device` on `socket` until `stop`, its removal or the end of the stream. `ready` runs
/// once, when the guest has selected the configuration; the result says whether it did (a session
/// that got that far, not a failed connection).
pub(crate) fn serve(stop: &StopToken, socket: BorrowedSocket<'_>, device: &Device, ready: &mut dyn FnMut()) -> bool {
    if stop.is_stopped() || !can_attach(device.kind) {
        return false;
    }
    let Some((open, backend)) = OpenDevice::open(device) else {
        return false;
    };
    let Some(ended) = Event::manual().map(Arc::new) else {
        return false;
    };
    let Some(removal) = Removal::watch(open.file(), Arc::clone(&ended)) else {
        return false;
    };
    let _cancel = {
        let ended = Arc::clone(&ended);
        stop.on_stop(move || ended.set())
    };
    let info = DeviceInfo {
        vid: device.vid,
        pid: device.pid,
        name: device.name.clone(),
        manufacturer: device.manufacturer.clone(),
        product: device.product.clone(),
    };
    let mut exporter = Exporter::new(open, backend, info);
    let stream = Stream {
        socket,
        ended: &ended,
        limits: LIMITS,
    };
    stream.exchange(&mut exporter, ready);
    let announced = exporter.is_announced();
    // Cancel the device's I/O, stop watching its handle, then close it.
    exporter.close();
    drop(removal);
    announced
}

#[cfg(test)]
mod tests {
    //! Port of `Wire` in `legacy/src/usb/tests/ExporterTest.cpp`: fragmented WSU1 and USB/IP
    //! frames, cancellation and peer exit on the real overlapped Winsock path, over loopback.
    use super::*;
    use crate::backend::tests::pipe_device;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::os::windows::io::AsSocket;
    use wsa_usbip::wire::{Submit, parse_reply};
    use wsa_usbip::{Backend, Direction};

    fn sockets() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        (listener.accept().unwrap().0, client)
    }

    /// Runs an export of a pipe device; `guest` plays Android and gets the device's other end.
    /// Returns how often `ready` ran and how long the export took.
    fn export(
        tag: &str,
        backend: Backend,
        limits: Limits,
        guest: impl FnOnce(TcpStream, std::fs::File, &Event) + Send,
    ) -> (u32, Duration) {
        let (host, client) = sockets();
        let ended = Event::manual().unwrap();
        let (device, peer) = pipe_device(tag);
        let mut ready = 0;
        let started = Instant::now();
        std::thread::scope(|s| {
            let ended = &ended;
            s.spawn(move || guest(client, peer, ended));
            let mut exporter = Exporter::new(device, backend, DeviceInfo::default());
            let stream = Stream {
                socket: host.as_socket(),
                ended,
                limits,
            };
            stream.exchange(&mut exporter, &mut || ready += 1);
            assert!(ready == 0 || (ready == 1 && exporter.is_announced()));
            let _ = host.shutdown(Shutdown::Both);
        });
        (ready, started.elapsed())
    }

    fn take(s: &mut TcpStream, n: usize) -> Vec<u8> {
        let mut b = vec![0; n];
        s.read_exact(&mut b).unwrap();
        b
    }

    const GREETING: [u8; 16] = [b'W', b'S', b'U', b'1', 0, 1, 0, 1, 0, 0, 0, 2, 0, 0, 0, 0];

    fn configure(s: &mut TcpStream) {
        assert_eq!(take(s, 16), GREETING);
        s.write_all(&[0]).unwrap();
        s.write_all(&Submit::control(33, Direction::Out, 0, 0, 9, 1).encode())
            .unwrap();
        assert_eq!(parse_reply(&take(s, 48)).unwrap().seq, 33);
    }

    #[test]
    fn fragments_cancel_and_peer_loss() {
        for cancel in [false, true] {
            let tag = if cancel { "wire-cancel" } else { "wire-loss" };
            let (ready, _) = export(tag, Backend::Fido, LIMITS, |mut s, _peer, ended| {
                assert_eq!(take(&mut s, 16), GREETING);
                s.write_all(&[0]).unwrap();
                let config = Submit::control(31, Direction::In, 41, 0x80, 6, 0x200).encode();
                s.write_all(&config[..7]).unwrap();
                std::thread::sleep(Duration::from_millis(20));
                s.write_all(&config[7..]).unwrap();
                let reply = take(&mut s, 89);
                let r = parse_reply(&reply).unwrap();
                assert_eq!((r.seq, r.actual_length, reply[49]), (31, 41, 2));
                s.write_all(&Submit::control(33, Direction::Out, 0, 0, 9, 1).encode())
                    .unwrap();
                assert_eq!(parse_reply(&take(&mut s, 48)).unwrap().seq, 33);
                // A partial OUT payload must not pin the exporter if the VM exits or the user
                // detaches.
                s.write_all(&Submit::new(32, 1, Direction::Out, 64).encode()).unwrap();
                s.write_all(&[0]).unwrap();
                if cancel {
                    ended.set();
                    assert_eq!(s.read(&mut [0]).unwrap_or(0), 0);
                }
            });
            // A stop can come between the last reply and `ready`.
            assert!(ready == 1 || cancel);
        }
    }

    /// Both directions at once through the loop: device completions while the stream is idle and
    /// many commands in one segment, the last one with a 64 KiB payload.
    #[test]
    fn serial_data_flows() {
        let (ready, _) = export("flow", Backend::Serial, LIMITS, |mut s, mut peer, _| {
            configure(&mut s);
            s.write_all(&Submit::new(40, 2, Direction::In, 64).encode()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            peer.write_all(b"hello").unwrap();
            assert_eq!(&take(&mut s, 53)[48..], b"hello");

            let mut burst = Vec::new();
            for seq in 100..400 {
                burst.extend(Submit::control(seq, Direction::In, 67, 0x80, 6, 0x200).encode());
            }
            let data: Vec<u8> = (0..65_536u32).map(|i| (i * 7) as u8).collect();
            burst.extend(Submit::new(500, 2, Direction::Out, 65_536).encode());
            burst.extend(&data);
            let mut writer = s.try_clone().unwrap();
            std::thread::scope(|t| {
                t.spawn(move || writer.write_all(&burst).unwrap());
                for seq in 100..400 {
                    assert_eq!(parse_reply(&take(&mut s, 48 + 67)).unwrap().seq, seq);
                }
                let mut got = vec![0; data.len()];
                peer.read_exact(&mut got).unwrap();
                assert!(got == data);
                let r = parse_reply(&take(&mut s, 48)).unwrap();
                assert_eq!((r.seq, r.actual_length), (500, 65_536));
            });
        });
        assert_eq!(ready, 1);
    }

    #[test]
    fn device_loss_ends_an_idle_stream() {
        let (ready, _) = export("unplug", Backend::Serial, LIMITS, |mut s, peer, _| {
            configure(&mut s);
            s.write_all(&Submit::new(41, 2, Direction::In, 64).encode()).unwrap();
            std::thread::sleep(Duration::from_millis(20));
            drop(peer);
            assert_eq!(s.read(&mut [0]).unwrap_or(0), 0, "the session ended without a reply");
        });
        assert_eq!(ready, 1);
    }

    #[test]
    fn refusal_and_time_limits() {
        let limits = Limits {
            ack: Duration::from_millis(150),
            announce: Duration::from_millis(300),
            send: Duration::from_secs(5),
        };
        let wait_end = |s: &mut TcpStream| assert_eq!(s.read(&mut [0]).unwrap_or(0), 0);
        // The guest refuses.
        let (ready, _) = export("refused", Backend::Fido, LIMITS, |mut s, _, _| {
            take(&mut s, 16);
            s.write_all(&[1]).unwrap();
            wait_end(&mut s);
        });
        assert_eq!(ready, 0);
        // It never acknowledges.
        let (ready, took) = export("no-ack", Backend::Fido, limits, |mut s, _, _| {
            take(&mut s, 16);
            wait_end(&mut s);
        });
        assert!(ready == 0 && took >= Duration::from_millis(140), "{took:?}");
        // It acknowledges but never selects a configuration, however busy it is.
        let (ready, took) = export("no-config", Backend::Fido, limits, |mut s, _, _| {
            take(&mut s, 16);
            s.write_all(&[0]).unwrap();
            for seq in 0.. {
                let command = Submit::control(seq, Direction::In, 18, 0x80, 6, 0x100).encode();
                let mut reply = [0; 66];
                if s.write_all(&command).is_err() || s.read_exact(&mut reply).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        assert!(ready == 0 && took >= Duration::from_millis(290), "{took:?}");
    }

    /// What `serve` refuses before any device is opened.
    #[test]
    fn serve_preconditions() {
        let (host, _client) = sockets();
        let source = wsa_hyperv::StopSource::new();
        let mut device = Device::default();
        let mut never = || panic!("not ready");
        assert!(!serve(&source.token(), host.as_socket(), &device, &mut never));
        device.kind = crate::Kind::Serial;
        assert!(
            !serve(&source.token(), host.as_socket(), &device, &mut never),
            "no path"
        );
        source.request_stop();
        assert!(!serve(&source.token(), host.as_socket(), &device, &mut never));
    }
}
