// SPDX-License-Identifier: GPL-2.0-only
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! PID 1 of a diskless test VM (port of `../usbip-test.cpp`). Only a synthetic EP0 device and
//! `AF_VSOCK` `CID_LOCAL`: no Windows host, network device or USB hardware.
//!
//! It loads the release's `usbip-core.ko` and `vhci-hcd.ko`, hands VHCI a vsock stream with the code
//! of Android's daemon (`device/wsa/wsa_x86_64/usb/rust/src/session.rs`, compiled in here), answers
//! the kernel's enumeration as a USB device and checks that the device comes and goes. At the end it
//! prints `WSA_VSOCK_VHCI_OK`, which the caller looks for on the serial console, and powers off; a
//! check that fails prints its name and the error, and powers off as well.
#![deny(unsafe_code)]

#[cfg(target_os = "linux")]
#[path = "../../../../device/wsa/wsa_x86_64/usb/rust/src/session.rs"]
mod session;

#[cfg(target_os = "linux")]
mod sys;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    if std::process::id() != 1 {
        return std::process::ExitCode::from(2);
    }
    guest::run();
    std::process::ExitCode::SUCCESS
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("usbip-test is the init of a Linux guest");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
mod guest {
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    use wsa_guest::poll::{self, POLLIN};
    use wsa_guest::socket::Socket;
    use wsa_guest::{errno, vsock};
    use wsa_proto::usb::{Preface, Speed, PORT, READY};

    use crate::{session, sys};

    /// `VMADDR_CID_LOCAL`: this same machine.
    const LOCAL_CID: u32 = 1;

    const DEVICE: [u8; 18] = [18, 1, 0, 2, 0, 0, 0, 64, 0x34, 0x12, 0x78, 0x56, 0, 1, 0, 0, 0, 1];
    const CONFIG: [u8; 18] = [9, 2, 18, 0, 1, 1, 0, 128, 25, 9, 4, 0, 0, 0, 255, 0, 0, 0];

    /// Prints what failed and the last error of the system, and powers the machine off.
    fn check(ok: bool, what: &str) {
        if !ok {
            let _ = writeln!(
                std::io::stderr(),
                "{what}: {}",
                errno::text(&std::io::Error::last_os_error())
            );
            sys::power_off();
        }
    }

    /// The value, or the end of the test.
    fn expect<T>(result: std::io::Result<T>, what: &str) -> T {
        match result {
            Ok(value) => value,
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "{what}: {}", errno::text(&e));
                sys::power_off()
            }
        }
    }

    /// Whether a device behind a hub is there: a folder `<bus>-<port>` of sysfs with a configuration
    /// value, which has to be 1 with `configured`.
    fn present(configured: bool) -> bool {
        let Ok(devices) = std::fs::read_dir("/sys/bus/usb/devices") else {
            return false;
        };
        devices.flatten().any(|device| {
            let value = device.path().join("bConfigurationValue");
            if !device.file_name().as_encoded_bytes().contains(&b'-') || !value.exists() {
                return false;
            }
            let mut first = [0];
            !configured
                || std::fs::File::open(value).is_ok_and(|mut f| f.read_exact(&mut first).is_ok() && first == *b"1")
        })
    }

    /// Up to two seconds for [`present`] to become `wanted`.
    fn settled(configured: bool, wanted: bool) -> bool {
        for _ in 0..100 {
            if present(configured) == wanted {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        present(configured) == wanted
    }

    /// A whole message in one `send`, as the kernel's reader needs no more than that.
    fn send(stream: &Socket, data: &[u8], what: &str) {
        let sent = expect(stream.send(data, false), what);
        check(sent == data.len(), what);
    }

    /// The answer of the device to one URB (48 bytes, changed in place to its `RET_SUBMIT`): the
    /// data after the header, and whether the URB set the configuration.
    pub fn answer(urb: &mut [u8; 48]) -> (&'static [u8], bool) {
        let [.., request_type, request, value_low, value_high, _, _, length_low, length_high] = *urb;
        let mut data: &'static [u8] = &[];
        let mut status = -libc::EPIPE;
        let mut configured = false;
        if request_type == 128 && request == 6 && (value_high == 1 || value_high == 2) {
            let descriptor = if value_high == 1 { &DEVICE } else { &CONFIG };
            let length = usize::from(u16::from_le_bytes([length_low, length_high]));
            data = &descriptor[..length.min(descriptor.len())];
            status = 0;
        } else if request_type == 0 && (request == 5 || request == 9) {
            status = 0;
            configured = request == 9 && value_low == 1;
        }
        urb[8..].fill(0);
        urb[3] = 3; // RET_SUBMIT; preserve sequence number.
        urb[20..24].copy_from_slice(&status.to_be_bytes());
        urb[27] = data.len() as u8; // at most 18
        (data, configured)
    }

    /// The test. Returns only when everything passed and the machine did not power off.
    pub fn run() {
        expect(sys::mount_sysfs(), "mount /sys");
        for module in ["/usbip-core.ko", "/vhci-hcd.ko"] {
            let file = expect(std::fs::File::open(module), module);
            expect(sys::load_module(&file), module);
        }
        check(!present(false), "no USB device yet");

        let listener = expect(vsock::listen(PORT, 1), "listen");
        let host = expect(vsock::connect(LOCAL_CID, PORT), "connect");
        let (guest, _) = expect(vsock::accept(&listener), "accept");
        drop(listener);
        send(&host, &Preface { speed: Speed::Full }.encode(), "send the preface");
        check(session::import(&guest, session::STATUS, session::ATTACH), "import");
        drop(guest); // VHCI owns the only remaining reference on this side.
        let mut ack = [0xff];
        check(matches!(host.recv(&mut ack, false), Ok(1)) && ack == [READY], "ready");

        let mut configured = false;
        for _ in 0..32 {
            let mut wait = [poll::entry(host.as_raw_fd(), POLLIN)];
            check(
                matches!(poll::poll(&mut wait, 3000), Ok(1)),
                "a URB within three seconds",
            );
            let mut urb = [0; 48];
            expect(host.recv_exact(&mut urb), "read a URB");
            check(urb[3] == 1 && urb[19] == 0, "CMD_SUBMIT, endpoint zero");
            let (data, done) = answer(&mut urb);
            send(&host, &urb, "send RET_SUBMIT");
            if !data.is_empty() {
                send(&host, data, "send a descriptor");
            }
            if done {
                configured = true;
                break;
            }
        }
        check(configured, "configured");
        check(settled(true, true), "the device is there");
        drop(host);
        check(settled(false, false), "the device is gone");
        let _ = writeln!(std::io::stdout(), "WSA_VSOCK_VHCI_OK");
        sys::power_off();
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn urb(setup: [u8; 8]) -> [u8; 48] {
            let mut urb = [0xaa; 48];
            urb[..4].copy_from_slice(&[0, 0, 0, 1]);
            urb[4..8].copy_from_slice(&[0, 0, 0, 7]);
            urb[40..].copy_from_slice(&setup);
            urb
        }

        fn reply(setup: [u8; 8]) -> (Vec<u8>, &'static [u8], bool) {
            let mut urb = urb(setup);
            let (data, configured) = answer(&mut urb);
            (urb.to_vec(), data, configured)
        }

        fn header(status: i32, length: u8) -> Vec<u8> {
            let mut out = vec![0, 0, 0, 3, 0, 0, 0, 7];
            out.resize(48, 0);
            out[20..24].copy_from_slice(&status.to_be_bytes());
            out[27] = length;
            out
        }

        #[test]
        fn descriptors_are_cut_to_what_is_asked() {
            assert_eq!(reply([128, 6, 0, 1, 0, 0, 64, 0]), (header(0, 18), &DEVICE[..], false));
            assert_eq!(reply([128, 6, 0, 2, 0, 0, 9, 0]), (header(0, 9), &CONFIG[..9], false));
            assert_eq!(reply([128, 6, 0, 2, 0, 0, 0, 1]), (header(0, 18), &CONFIG[..], false));
            // Strings: the device has none.
            assert_eq!(reply([128, 6, 0, 3, 0, 0, 255, 0]), (header(-32, 0), &[][..], false));
        }

        #[test]
        fn address_and_configuration() {
            assert_eq!(reply([0, 5, 2, 0, 0, 0, 0, 0]), (header(0, 0), &[][..], false));
            assert_eq!(reply([0, 9, 1, 0, 0, 0, 0, 0]), (header(0, 0), &[][..], true));
            assert_eq!(reply([0, 9, 0, 0, 0, 0, 0, 0]), (header(0, 0), &[][..], false));
            assert_eq!(reply([0, 1, 0, 0, 0, 0, 0, 0]), (header(-32, 0), &[][..], false));
        }
    }
}
