// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Linux input events as `/dev/uinput` reads them (`linux/input.h`, `linux/input-event-codes.h`).

/// `EV_SYN`.
pub const EV_SYN: u16 = 0x00;
/// `EV_KEY`.
pub const EV_KEY: u16 = 0x01;
/// `EV_ABS`.
pub const EV_ABS: u16 = 0x03;
/// `SYN_REPORT`.
pub const SYN_REPORT: u16 = 0;
/// `BTN_TOUCH`.
pub const BTN_TOUCH: u16 = 0x14a;
/// `ABS_X`.
pub const ABS_X: u16 = 0x00;
/// `ABS_Y`.
pub const ABS_Y: u16 = 0x01;
/// `ABS_MT_SLOT`.
pub const ABS_MT_SLOT: u16 = 0x2f;
/// `ABS_MT_POSITION_X`.
pub const ABS_MT_POSITION_X: u16 = 0x35;
/// `ABS_MT_POSITION_Y`.
pub const ABS_MT_POSITION_Y: u16 = 0x36;
/// `ABS_MT_TRACKING_ID`.
pub const ABS_MT_TRACKING_ID: u16 = 0x39;
/// `INPUT_PROP_DIRECT`.
pub const INPUT_PROP_DIRECT: u16 = 0x01;
/// `BUS_VIRTUAL`.
pub const BUS_VIRTUAL: u16 = 0x06;

/// One `struct input_event` without its time (the kernel stamps events written to uinput).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEvent {
    /// `type` (`EV_*`).
    pub kind: u16,
    /// `code`.
    pub code: u16,
    /// `value`.
    pub value: i32,
}

impl InputEvent {
    /// An event.
    #[must_use]
    pub const fn new(kind: u16, code: u16, value: i32) -> Self {
        Self { kind, code, value }
    }
}

/// Bytes of one `struct input_event` on this target: a `struct timeval` of two `long`s (the size of
/// a pointer on Linux), then `__u16 type`, `__u16 code` and `__s32 value`.
pub const EVENT_SIZE: usize = 2 * core::mem::size_of::<usize>() + 8;

/// The events as one buffer for a single `write`, so that the kernel stamps them with one time.
#[must_use]
pub fn encode(events: &[InputEvent]) -> Vec<u8> {
    let time = 2 * core::mem::size_of::<usize>();
    let mut out = Vec::with_capacity(events.len() * EVENT_SIZE);
    for e in events {
        out.resize(out.len() + time, 0);
        out.extend_from_slice(&e.kind.to_ne_bytes());
        out.extend_from_slice(&e.code.to_ne_bytes());
        out.extend_from_slice(&e.value.to_ne_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_have_the_kernel_layout() {
        let bytes = encode(&[
            InputEvent::new(EV_ABS, ABS_MT_TRACKING_ID, -1),
            InputEvent::new(EV_SYN, SYN_REPORT, 0),
        ]);
        assert_eq!(bytes.len(), 2 * EVENT_SIZE);
        let t = EVENT_SIZE - 8;
        assert!(bytes[..t].iter().all(|&b| b == 0));
        assert_eq!(&bytes[t..t + 2], &EV_ABS.to_ne_bytes());
        assert_eq!(&bytes[t + 2..t + 4], &ABS_MT_TRACKING_ID.to_ne_bytes());
        assert_eq!(&bytes[t + 4..t + 8], &(-1i32).to_ne_bytes());
        if cfg!(target_pointer_width = "64") {
            assert_eq!(EVENT_SIZE, 24);
        }
    }
}
