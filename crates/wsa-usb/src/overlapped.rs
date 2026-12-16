// WSA-Next © 2026 Marek Wesołowski - wesmar
//! One overlapped operation on a file, pipe, socket or WinUSB interface (`SocketIo` and `Transfer`
//! of `legacy/src/usb/Exporter.cpp`, `Finish` of `UsbBridge.cpp`).
//!
//! The buffer and the `OVERLAPPED` live in one heap allocation that only the kernel touches while
//! the operation is outstanding. It is freed after the operation was reaped: by
//! [`Operation::finish`], or on drop, which cancels it first.
#![allow(unsafe_code)]

use std::ptr::NonNull;

use windows_sys::Win32::Devices::Usb::{
    WINUSB_INTERFACE_HANDLE, WINUSB_SETUP_PACKET, WinUsb_ControlTransfer, WinUsb_GetOverlappedResult, WinUsb_ReadPipe,
    WinUsb_WritePipe,
};
use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, HANDLE};
use windows_sys::Win32::Networking::WinSock::{
    SOCKET, WSABUF, WSAGetLastError, WSAGetOverlappedResult, WSARecv, WSASend,
};
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::ConnectNamedPipe;
use wsa_usbip::SetupPacket;

use crate::sys::{Event, last_error, wait_any};

/// A WinUSB interface handle and the device handle its I/O is cancelled on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UsbInterface {
    pub(crate) file: HANDLE,
    pub(crate) handle: WINUSB_INTERFACE_HANDLE,
}

/// What to do asynchronously. Handles are open for overlapped I/O.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Call {
    /// `ReadFile`.
    Read(HANDLE),
    /// `WriteFile`.
    Write(HANDLE),
    /// `ConnectNamedPipe` (no data).
    Connect(HANDLE),
    /// `WSARecv`.
    Receive(SOCKET),
    /// `WSASend`.
    Send(SOCKET),
    /// `WinUsb_ReadPipe`.
    ReadPipe(UsbInterface, u8),
    /// `WinUsb_WritePipe`.
    WritePipe(UsbInterface, u8),
    /// `WinUsb_ControlTransfer`.
    Control(UsbInterface, SetupPacket),
}

struct Shared {
    io: OVERLAPPED,
    data: Vec<u8>,
}

/// An operation in progress (or completed and not reaped yet).
#[derive(Debug)]
pub(crate) struct Operation {
    call: Call,
    event: Event,
    /// From `Box::into_raw`; `None` once reaped and freed.
    shared: Option<NonNull<Shared>>,
}

impl Operation {
    /// Starts `call` with `data` as its buffer (filled by reads, sent by writes). The error is the
    /// Win32 (or Winsock) code.
    ///
    /// # Safety
    /// The handles or the socket in `call` are valid and stay open until the operation is finished
    /// or dropped. A setup packet's length is at most `data.len()`.
    pub(crate) unsafe fn start(call: Call, data: Vec<u8>) -> Result<Self, u32> {
        let event = Event::manual().ok_or_else(last_error)?;
        let size = u32::try_from(data.len()).map_err(|_| 87u32)?; // ERROR_INVALID_PARAMETER
        let shared = Box::into_raw(Box::new(Shared {
            io: OVERLAPPED {
                hEvent: event.raw(),
                ..Default::default()
            },
            data,
        }));
        // SAFETY: `shared` was just allocated and nothing else refers to it.
        let (io, buffer) = unsafe {
            let buffer = if size == 0 {
                std::ptr::null_mut()
            } else {
                (*shared).data.as_mut_ptr()
            };
            (&raw mut (*shared).io, buffer)
        };
        let none = std::ptr::null_mut();
        let file_error = |ok: i32| if ok != 0 { 0 } else { last_error() };
        // SAFETY: valid handles per this function's contract; `io` and `buffer` (`size` bytes) live
        // in `shared`, which is freed only after the operation has been reaped, or below when it
        // did not start.
        let error = unsafe {
            match call {
                Call::Read(file) => file_error(ReadFile(file, buffer, size, none, io)),
                Call::Write(file) => file_error(WriteFile(file, buffer, size, none, io)),
                Call::Connect(pipe) => file_error(ConnectNamedPipe(pipe, io)),
                Call::Receive(socket) => {
                    let (part, mut flags) = (WSABUF { len: size, buf: buffer }, 0u32);
                    match WSARecv(socket, &part, 1, none, &mut flags, io, None) {
                        0 => 0,
                        _ => WSAGetLastError() as u32,
                    }
                }
                Call::Send(socket) => {
                    let part = WSABUF { len: size, buf: buffer };
                    match WSASend(socket, &part, 1, none, 0, io, None) {
                        0 => 0,
                        _ => WSAGetLastError() as u32,
                    }
                }
                Call::ReadPipe(usb, pipe) => file_error(WinUsb_ReadPipe(usb.handle, pipe, buffer, size, none, io)),
                Call::WritePipe(usb, pipe) => file_error(WinUsb_WritePipe(usb.handle, pipe, buffer, size, none, io)),
                Call::Control(usb, setup) => {
                    let packet = WINUSB_SETUP_PACKET {
                        RequestType: setup.request_type,
                        Request: setup.request,
                        Value: setup.value,
                        Index: setup.index,
                        Length: setup.length,
                    };
                    file_error(WinUsb_ControlTransfer(usb.handle, packet, buffer, size, none, io))
                }
            }
        };
        if error != 0 && error != ERROR_IO_PENDING {
            // SAFETY: the operation did not start: nothing else uses the allocation made above.
            drop(unsafe { Box::from_raw(shared) });
            return Err(error);
        }
        Ok(Self {
            call,
            event,
            shared: NonNull::new(shared),
        })
    }

    /// The event that is set when the operation completes.
    pub(crate) fn event(&self) -> HANDLE {
        self.event.raw()
    }

    /// Waits for the completion and frees the operation: the buffer (its full size) and the bytes
    /// moved, or the error code.
    pub(crate) fn finish(mut self) -> Result<(Vec<u8>, usize), u32> {
        let Some(shared) = self.shared.take() else {
            return Err(6); // ERROR_INVALID_HANDLE; never: only `finish` and `drop` take it
        };
        // SAFETY: the operation's own allocation, taken out of `self` exactly once.
        unsafe { self.reap(shared, false) }
    }

    /// [`Operation::finish`] when it completes within `timeout_ms`; cancelled otherwise.
    pub(crate) fn finish_within(self, timeout_ms: u32) -> Option<(Vec<u8>, usize)> {
        wait_any(&[self.event()], timeout_ms)?;
        self.finish().ok()
    }

    /// Cancels (`cancel`), waits for the end and frees the allocation.
    ///
    /// # Safety
    /// `shared` is this operation's allocation, not reaped before and not used afterwards.
    unsafe fn reap(&self, shared: NonNull<Shared>, cancel: bool) -> Result<(Vec<u8>, usize), u32> {
        let (mut bytes, mut flags) = (0u32, 0u32);
        // SAFETY: the OVERLAPPED of an operation started on these handles, which are still open
        // (contract of `start`). The wait returns once the kernel is done with the allocation, so
        // it can be owned again.
        unsafe {
            let io = &raw const (*shared.as_ptr()).io;
            if cancel {
                let file = match self.call {
                    Call::Read(file) | Call::Write(file) | Call::Connect(file) => file,
                    Call::Receive(socket) | Call::Send(socket) => socket as HANDLE,
                    Call::ReadPipe(usb, _) | Call::WritePipe(usb, _) | Call::Control(usb, _) => usb.file,
                };
                CancelIoEx(file, io);
            }
            let error = match self.call {
                Call::Read(file) | Call::Write(file) | Call::Connect(file) => {
                    (GetOverlappedResult(file, io, &mut bytes, 1) == 0).then(last_error)
                }
                Call::Receive(socket) | Call::Send(socket) => {
                    (WSAGetOverlappedResult(socket, io, &mut bytes, 1, &mut flags) == 0)
                        .then(|| WSAGetLastError() as u32)
                }
                Call::ReadPipe(usb, _) | Call::WritePipe(usb, _) | Call::Control(usb, _) => {
                    (WinUsb_GetOverlappedResult(usb.handle, io, &mut bytes, 1) == 0).then(last_error)
                }
            };
            let data = Box::from_raw(shared.as_ptr()).data;
            match error {
                None => Ok((data, bytes as usize)),
                Some(code) => Err(code),
            }
        }
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.take() {
            // SAFETY: the operation's own allocation, taken out of `self` exactly once.
            let _ = unsafe { self.reap(shared, true) };
        }
    }
}
