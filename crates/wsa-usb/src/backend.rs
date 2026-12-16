// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The [`UsbDevice`] of this PC: overlapped I/O on a FIDO HID collection, a COM port or a WinUSB
//! function (`Session::Start`, `Complete` and the device part of `Serve` in
//! `legacy/src/usb/Exporter.cpp`).
#![allow(unsafe_code)]

use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::IntoRawHandle;

use windows_sys::Win32::Foundation::{ERROR_DEVICE_NOT_CONNECTED, ERROR_INVALID_HANDLE, HANDLE};
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OVERLAPPED;
use wsa_usbip::{Backend, Completion, LineCoding, ModemStatus, SubmitError, Target, Transfer, UsbDevice};

use crate::device::{Device, Kind};
use crate::overlapped::{Call, Operation, UsbInterface};
use crate::pnp::fido_caps;
use crate::serial::SerialPort;
use crate::sys::Handle;
use crate::winusb::WinUsb;

/// What the event loop needs from a device besides [`UsbDevice`].
pub(crate) trait Outstanding {
    /// Appends the completion event of each outstanding transfer, in a fixed order.
    fn events(&self, to: &mut Vec<HANDLE>);
    /// Reaps the transfer at `index` of [`Outstanding::events`], whose event is set.
    fn finish(&mut self, index: usize) -> (u32, Completion);
}

#[derive(Debug)]
struct Pending {
    seq: u32,
    /// The URB's direction. A control transfer without data may say otherwise in its setup packet.
    input: bool,
    operation: Operation,
}

/// One open interface. The fields are dropped in order: transfers are cancelled and reaped, then
/// the COM port's settings or the WinUSB interfaces go back, then the handle is closed.
pub(crate) struct OpenDevice {
    pending: Vec<Pending>,
    serial: Option<SerialPort>,
    usb: Option<WinUsb>,
    file: Handle,
}

/// Whether the code means that the device is gone, not that one transfer failed.
fn gone(code: u32) -> bool {
    matches!(code, ERROR_DEVICE_NOT_CONNECTED | ERROR_INVALID_HANDLE)
}

/// Opens a device path for this process alone, with overlapped I/O.
fn open_exclusive(path: &str) -> Option<Handle> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .open(path)
        .ok()?;
    Handle::new(file.into_raw_handle())
}

impl OpenDevice {
    /// A handle opened for overlapped I/O, with no settings to restore.
    fn new(file: Handle) -> Self {
        Self {
            pending: Vec::new(),
            serial: None,
            usb: None,
            file,
        }
    }

    /// Opens the selected interface exclusively and checks that it still is what was selected.
    pub(crate) fn open(device: &Device) -> Option<(Self, Backend)> {
        if device.path.is_empty() {
            return None;
        }
        let mut me = Self::new(open_exclusive(&device.path)?);
        let file = me.file.raw();
        let backend = match device.kind {
            Kind::Fido => fido_caps(file, Some((device.vid, device.pid))).then_some(Backend::Fido)?,
            Kind::Serial => {
                me.serial = Some(SerialPort::open(file)?);
                Backend::Serial
            }
            Kind::WinUsb => {
                let (usb, raw) = WinUsb::open(file, device.vid, device.pid)?;
                me.usb = Some(usb);
                Backend::WinUsb(raw)
            }
            Kind::Blocked | Kind::NeedsDriver => return None,
        };
        Some((me, backend))
    }

    /// The device handle, valid while `self` lives.
    pub(crate) fn file(&self) -> HANDLE {
        self.file.raw()
    }

    fn interface(&self, number: u8) -> Option<UsbInterface> {
        Some(UsbInterface {
            file: self.file.raw(),
            handle: self.usb.as_ref()?.handle(number)?,
        })
    }
}

impl UsbDevice for OpenDevice {
    fn submit(&mut self, transfer: Transfer) -> Result<(), SubmitError> {
        let input = transfer.direction.is_in();
        let file = self.file.raw();
        let call = match transfer.target {
            Target::Hid | Target::Serial if input => Call::Read(file),
            Target::Hid | Target::Serial => Call::Write(file),
            Target::Pipe { interface, endpoint } => {
                let interface = self.interface(interface).ok_or(SubmitError::Failed)?;
                if input {
                    Call::ReadPipe(interface, endpoint)
                } else {
                    Call::WritePipe(interface, endpoint)
                }
            }
            Target::Control { interface, setup } => {
                Call::Control(self.interface(interface).ok_or(SubmitError::Failed)?, setup)
            }
        };
        let data = if input { vec![0; transfer.length] } else { transfer.data };
        if let Call::Control(_, setup) = call
            && usize::from(setup.length) > data.len()
        {
            return Err(SubmitError::Failed);
        }
        // SAFETY: the file and the WinUSB interfaces belong to `self` and are closed after
        // `pending`, where the operation goes; a setup packet's length fits the buffer.
        match unsafe { Operation::start(call, data) } {
            Ok(operation) => {
                self.pending.push(Pending {
                    seq: transfer.seq,
                    input,
                    operation,
                });
                Ok(())
            }
            Err(code) if gone(code) => Err(SubmitError::Gone),
            Err(_) => Err(SubmitError::Failed),
        }
    }

    fn cancel(&mut self, seq: u32) {
        // Dropping an operation cancels it and waits until it is reaped.
        self.pending.retain(|p| p.seq != seq);
    }

    fn line_coding(&mut self) -> Option<LineCoding> {
        self.serial.as_ref()?.line_coding()
    }

    fn set_line_coding(&mut self, coding: LineCoding) -> bool {
        self.serial.as_ref().is_some_and(|port| port.set_line_coding(coding))
    }

    fn set_control_lines(&mut self, dtr: bool, rts: bool) -> bool {
        self.serial
            .as_ref()
            .is_some_and(|port| port.set_control_lines(dtr, rts))
    }

    fn set_break(&mut self, on: bool) -> bool {
        self.serial.as_ref().is_some_and(|port| port.set_break(on))
    }

    fn modem_status(&mut self) -> ModemStatus {
        self.serial
            .as_ref()
            .map_or_else(ModemStatus::default, SerialPort::modem_status)
    }

    fn set_alternate(&mut self, interface: u8, alternate: u8) -> bool {
        self.usb
            .as_mut()
            .is_some_and(|usb| usb.set_alternate(interface, alternate))
    }

    fn reset_pipe(&mut self, interface: u8, endpoint: u8) -> bool {
        self.usb.as_ref().is_some_and(|usb| usb.reset_pipe(interface, endpoint))
    }
}

impl Outstanding for OpenDevice {
    fn events(&self, to: &mut Vec<HANDLE>) {
        to.extend(self.pending.iter().map(|p| p.operation.event()));
    }

    fn finish(&mut self, index: usize) -> (u32, Completion) {
        let Pending { seq, input, operation } = self.pending.remove(index);
        let completion = match operation.finish() {
            Ok((mut data, bytes)) if input => {
                data.truncate(bytes);
                Completion::Read(data)
            }
            Ok((_, bytes)) => Completion::Written(bytes),
            Err(code) if gone(code) => Completion::Gone,
            Err(_) => Completion::Failed,
        };
        (seq, completion)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! The asynchronous part of `Check` in `legacy/src/usb/tests/ExporterTest.cpp`: a private
    //! named pipe stands in for HIDClass and usbser, so the real `ReadFile`, `WriteFile`,
    //! `CancelIoEx` and completion path runs without touching USB.
    use super::*;
    use crate::sys::wait_any;
    use std::fs::File;
    use std::io::{Read, Write};
    use wsa_usbip::wire::{Submit, encode_unlink, parse_reply, status};
    use wsa_usbip::{Close, DeviceInfo, Direction, Exporter};

    /// The device end of a private pipe, opened as a device is, and the test's end.
    pub(crate) fn pipe_device(tag: &str) -> (OpenDevice, File) {
        let name = format!(r"\\.\pipe\WsaUsbTest-{tag}-{}", std::process::id());
        let server = crate::pipe::tests::plain_pipe(&name);
        let device = OpenDevice::new(open_exclusive(&name).unwrap());
        (device, File::from(server))
    }

    const INFO: (u16, u16) = (0x1234, 0x5678);

    fn exporter(tag: &str, backend: Backend) -> (Exporter<OpenDevice>, File) {
        let (device, peer) = pipe_device(tag);
        let info = DeviceInfo {
            vid: INFO.0,
            pid: INFO.1,
            ..Default::default()
        };
        let mut e = Exporter::new(device, backend, info);
        e.receive(&[0]).unwrap();
        e.take_output();
        call(&mut e, Submit::control(5, Direction::Out, 0, 0, 9, 1), &[]);
        assert!(e.take_ready());
        (e, peer)
    }

    fn call(e: &mut Exporter<OpenDevice>, s: Submit, payload: &[u8]) -> Vec<u8> {
        e.receive(&s.encode()).unwrap();
        e.receive(payload).unwrap();
        e.take_output()
    }

    /// Waits for the transfer at `index` and reports it.
    fn complete(e: &mut Exporter<OpenDevice>, index: usize) -> Result<Vec<u8>, Close> {
        let mut events = Vec::new();
        e.device().events(&mut events);
        assert_eq!(wait_any(&events[index..=index], 1000), Some(0));
        let (seq, completion) = e.device_mut().finish(index);
        e.complete(seq, completion)?;
        Ok(e.take_output())
    }

    #[test]
    fn hid_reports_in_and_out() {
        let (mut e, mut peer) = exporter("hid", Backend::Fido);
        assert!(call(&mut e, Submit::new(6, 1, Direction::In, 64), &[]).is_empty());
        let mut out = [0u8; 64];
        (out[0], out[63]) = (0xaa, 0x55);
        call(&mut e, Submit::new(7, 1, Direction::Out, 64), &out);
        assert_eq!(e.pending(), 2);
        let reply = complete(&mut e, 1).unwrap();
        let r = parse_reply(&reply).unwrap();
        assert_eq!((reply.len(), r.seq, r.actual_length, r.status), (48, 7, 64, 0));
        let mut packet = [0u8; 65];
        peer.read_exact(&mut packet).unwrap();
        assert_eq!((packet[0], packet[1], packet[64]), (0, 0xaa, 0x55));
        peer.write_all(&packet).unwrap();
        let reply = complete(&mut e, 0).unwrap();
        assert_eq!((reply.len(), parse_reply(&reply).unwrap().seq), (112, 6));
        assert_eq!((reply[48], reply[111]), (0xaa, 0x55));

        // Unlink reaps the read; a second unlink finds nothing.
        call(&mut e, Submit::new(8, 1, Direction::In, 64), &[]);
        for expected in [status::UNLINKED, 0] {
            e.receive(&encode_unlink(9, 8)).unwrap();
            assert_eq!(parse_reply(&e.take_output()).unwrap().status, expected);
            assert!(e.device().pending.is_empty());
        }
        // A short report ends the session: HIDClass never delivers one.
        call(&mut e, Submit::new(10, 1, Direction::In, 64), &[]);
        peer.write_all(&packet[..12]).unwrap();
        assert_eq!(complete(&mut e, 0), Err(Close::BadCompletion(10)));
    }

    #[test]
    fn serial_short_reads_bound_and_loss() {
        let (mut e, mut peer) = exporter("serial", Backend::Serial);
        call(&mut e, Submit::new(12, 2, Direction::In, 4096), &[]);
        peer.write_all(&[0xaa, 1, 2, 3, 4, 5, 6]).unwrap();
        let reply = complete(&mut e, 0).unwrap();
        assert_eq!((reply.len(), reply[48]), (55, 0xaa));
        assert_eq!(parse_reply(&reply).unwrap().actual_length, 7);
        let mut last = Vec::new();
        for seq in 13..=45 {
            last = call(&mut e, Submit::new(seq, 2, Direction::In, 64), &[]);
        }
        assert_eq!(e.pending(), 32);
        assert_eq!(parse_reply(&last).unwrap().status, status::NO_SPACE);
        drop(peer);
        assert_eq!(complete(&mut e, 0), Err(Close::DeviceFailed));
        assert!(e.device().pending.is_empty(), "closing reaps the rest");
    }

    /// Dropping a device with reads outstanding neither hangs nor leaves the kernel a freed buffer.
    #[test]
    fn drop_reaps() {
        let (mut device, mut peer) = pipe_device("drop");
        for seq in 0..3 {
            device
                .submit(Transfer {
                    seq,
                    target: Target::Serial,
                    direction: Direction::In,
                    length: 512,
                    data: Vec::new(),
                })
                .unwrap();
        }
        device.cancel(1);
        assert_eq!(device.pending.iter().map(|p| p.seq).collect::<Vec<_>>(), [0, 2]);
        drop(device);
        assert!(peer.write_all(&[1]).is_err(), "the handle is closed");
    }

    #[test]
    fn wrong_backend_is_refused() {
        let (mut device, _peer) = pipe_device("refuse");
        let target = Target::Pipe {
            interface: 0,
            endpoint: 0x81,
        };
        let transfer = Transfer {
            seq: 1,
            target,
            direction: Direction::In,
            length: 8,
            data: Vec::new(),
        };
        assert_eq!(device.submit(transfer), Err(SubmitError::Failed));
        assert!(device.line_coding().is_none() && !device.set_break(true) && !device.set_alternate(0, 0));
        assert!(OpenDevice::open(&Device::default()).is_none());
        let missing = Device {
            kind: Kind::Serial,
            path: r"\\.\pipe\WsaUsbTest-no-such-pipe".into(),
            ..Default::default()
        };
        assert!(OpenDevice::open(&missing).is_none());
    }
}
