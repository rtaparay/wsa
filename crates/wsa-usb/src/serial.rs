// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The COM port behind the CDC-ACM function (`SerialSettings` and the CDC requests of
//! `Session::Control` in `legacy/src/usb/Exporter.cpp`).
#![allow(unsafe_code)]

use windows_sys::Win32::Devices::Communication::{
    CLRDTR, CLRRTS, COMMTIMEOUTS, ClearCommBreak, DCB, EscapeCommFunction, GetCommModemStatus, GetCommState,
    GetCommTimeouts, MS_DSR_ON, MS_RLSD_ON, SETDTR, SETRTS, SetCommBreak, SetCommState, SetCommTimeouts,
};
use windows_sys::Win32::Foundation::HANDLE;
use wsa_usbip::{LineCoding, ModemStatus};

// DCB's bit fields (winbase.h).
const BINARY: u32 = 1;
const PARITY: u32 = 1 << 1;
const OUTX_CTS_FLOW: u32 = 1 << 2;
const OUTX_DSR_FLOW: u32 = 1 << 3;
const DTR_CONTROL: u32 = 3 << 4;
const DTR_ENABLE: u32 = 1 << 4;
const DSR_SENSITIVITY: u32 = 1 << 6;
const OUT_X: u32 = 1 << 8;
const IN_X: u32 = 1 << 9;
const ERROR_CHAR: u32 = 1 << 10;
const NULL: u32 = 1 << 11;
const RTS_CONTROL: u32 = 3 << 12;
const RTS_ENABLE: u32 = 1 << 12;
const ABORT_ON_ERROR: u32 = 1 << 14;

/// Fixed part of a write's time limit.
const WRITE_LIMIT_MS: u32 = 5000;

/// An open COM port; its settings and time-outs are put back on drop.
pub(crate) struct SerialPort {
    file: HANDLE,
    saved: DCB,
    timeouts: COMMTIMEOUTS,
}

fn state(file: HANDLE) -> Option<DCB> {
    let mut dcb = DCB {
        DCBlength: size_of::<DCB>() as u32,
        ..Default::default()
    };
    // SAFETY: an open COM handle and a sized out-parameter.
    (unsafe { GetCommState(file, &mut dcb) } != 0).then_some(dcb)
}

/// Reads: wait for the first byte, then deliver a short read after a 2 ms inter-byte gap.
/// Writes: 5 s plus the time the bytes take on the line. The C++ had only the 5 s: at 2400 baud and
/// below, cdc-acm's 1280-byte writes timed out half-way, and Linux ignores the short count, so the
/// rest of the data was lost.
fn active_timeouts(baud: u32) -> COMMTIMEOUTS {
    COMMTIMEOUTS {
        ReadIntervalTimeout: 2,
        ReadTotalTimeoutMultiplier: 0,
        ReadTotalTimeoutConstant: 0,
        // A byte is at most 12 bits: start, 8 data, parity and 2 stop bits.
        WriteTotalTimeoutMultiplier: 12_000u32.div_ceil(baud.max(1)),
        WriteTotalTimeoutConstant: WRITE_LIMIT_MS,
    }
}

/// SET_LINE_CODING: binary mode, no flow control, parity checked unless it is none. Nothing a
/// previous program left may drop or replace bytes, or stop all I/O after a line error.
fn apply_coding(dcb: &mut DCB, coding: LineCoding) {
    dcb.BaudRate = coding.baud;
    dcb.StopBits = coding.stop_bits;
    dcb.Parity = coding.parity;
    dcb.ByteSize = coding.data_bits;
    dcb._bitfield &=
        !(PARITY | OUT_X | IN_X | NULL | OUTX_CTS_FLOW | OUTX_DSR_FLOW | DSR_SENSITIVITY | ERROR_CHAR | ABORT_ON_ERROR);
    dcb._bitfield |= BINARY;
    if coding.parity != 0 {
        dcb._bitfield |= PARITY;
    }
}

/// SET_CONTROL_LINE_STATE: both lines under manual control, enabled or disabled.
fn apply_lines(dcb: &mut DCB, dtr: bool, rts: bool) {
    dcb._bitfield &= !(DTR_CONTROL | RTS_CONTROL);
    if dtr {
        dcb._bitfield |= DTR_ENABLE;
    }
    if rts {
        dcb._bitfield |= RTS_ENABLE;
    }
}

impl SerialPort {
    /// `SerialSettings::Init` on an open COM port, which must outlive the returned value.
    pub(crate) fn open(file: HANDLE) -> Option<Self> {
        let saved = state(file)?;
        let mut timeouts = COMMTIMEOUTS::default();
        // SAFETY: an open COM handle; an out-parameter.
        if unsafe { GetCommTimeouts(file, &mut timeouts) } == 0 {
            return None;
        }
        // SAFETY: an open COM handle; a complete structure.
        if unsafe { SetCommTimeouts(file, &active_timeouts(saved.BaudRate)) } == 0 {
            return None;
        }
        Some(Self { file, saved, timeouts })
    }

    pub(crate) fn line_coding(&self) -> Option<LineCoding> {
        state(self.file).map(|dcb| LineCoding {
            baud: dcb.BaudRate,
            stop_bits: dcb.StopBits,
            parity: dcb.Parity,
            data_bits: dcb.ByteSize,
        })
    }

    pub(crate) fn set_line_coding(&self, coding: LineCoding) -> bool {
        let Some(mut dcb) = state(self.file) else {
            return false;
        };
        apply_coding(&mut dcb, coding);
        // SAFETY: an open COM handle; complete structures.
        unsafe {
            if SetCommState(self.file, &dcb) == 0 {
                return false;
            }
            SetCommTimeouts(self.file, &active_timeouts(coding.baud));
        }
        true
    }

    pub(crate) fn set_control_lines(&self, dtr: bool, rts: bool) -> bool {
        let Some(mut dcb) = state(self.file) else {
            return false;
        };
        apply_lines(&mut dcb, dtr, rts);
        // SAFETY: an open COM handle; a complete DCB.
        unsafe {
            SetCommState(self.file, &dcb) != 0
                && EscapeCommFunction(self.file, if dtr { SETDTR } else { CLRDTR }) != 0
                && EscapeCommFunction(self.file, if rts { SETRTS } else { CLRRTS }) != 0
        }
    }

    pub(crate) fn set_break(&self, on: bool) -> bool {
        // SAFETY: an open COM handle.
        unsafe {
            if on {
                SetCommBreak(self.file) != 0
            } else {
                ClearCommBreak(self.file) != 0
            }
        }
    }

    pub(crate) fn modem_status(&self) -> ModemStatus {
        let mut lines = 0;
        // SAFETY: an open COM handle; a failure leaves `lines` at 0.
        unsafe { GetCommModemStatus(self.file, &mut lines) };
        ModemStatus {
            dcd: lines & MS_RLSD_ON != 0,
            dsr: lines & MS_DSR_ON != 0,
        }
    }
}

impl Drop for SerialPort {
    fn drop(&mut self) {
        // SAFETY: the COM handle is still open (its owner drops this first); saved structures.
        unsafe {
            SetCommState(self.file, &self.saved);
            SetCommTimeouts(self.file, &self.timeouts);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_coding_clears_flow_control() {
        let mut dcb = DCB {
            _bitfield: u32::MAX,
            ..Default::default()
        };
        let coding = LineCoding {
            baud: 115_200,
            stop_bits: 2,
            parity: 0,
            data_bits: 7,
        };
        apply_coding(&mut dcb, coding);
        assert_eq!(
            (dcb.BaudRate, dcb.StopBits, dcb.Parity, dcb.ByteSize),
            (115_200, 2, 0, 7)
        );
        // Kept: DTR and RTS control (bits 4-5, 12-13), fTXContinueOnXoff (7) and the unused bits.
        assert_eq!(dcb._bitfield, !0b0100_1111_0100_1110);
        apply_coding(&mut dcb, LineCoding { parity: 2, ..coding });
        assert_eq!(dcb._bitfield & (BINARY | PARITY), BINARY | PARITY);
    }

    #[test]
    fn control_lines() {
        let mut dcb = DCB {
            _bitfield: BINARY | DTR_CONTROL | RTS_CONTROL, // RTS toggle control
            ..Default::default()
        };
        apply_lines(&mut dcb, true, false);
        assert_eq!(dcb._bitfield, BINARY | DTR_ENABLE);
        apply_lines(&mut dcb, false, true);
        assert_eq!(dcb._bitfield, BINARY | RTS_ENABLE);
    }

    /// Any write the guest may queue fits its time limit at any speed.
    #[test]
    fn slow_lines_have_time_to_write() {
        for baud in [50u64, 300, 1200, 2400, 9600, 19_200, 115_200, 921_600, 3_000_000] {
            let t = active_timeouts(baud as u32);
            assert_eq!((t.ReadIntervalTimeout, t.ReadTotalTimeoutConstant), (2, 0));
            for bytes in [1u64, 1280, 65_536] {
                let limit = u64::from(t.WriteTotalTimeoutConstant) + bytes * u64::from(t.WriteTotalTimeoutMultiplier);
                assert!(limit > bytes * 12 * 1000 / baud, "{bytes} bytes at {baud} baud");
            }
        }
        assert_eq!(active_timeouts(0).WriteTotalTimeoutMultiplier, 12_000);
    }

    #[test]
    fn not_a_com_port() {
        let event = crate::sys::Event::manual().unwrap();
        assert!(SerialPort::open(event.raw()).is_none());
    }
}
