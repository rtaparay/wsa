// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The uinput device (`Touchscreen::Create` of `../touch.cpp`).

use std::ffi::CStr;
use std::io;

use wsa_guest::errno;
use wsa_guest::input::{
    ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID, ABS_X, ABS_Y, BTN_TOUCH, BUS_VIRTUAL,
    EV_ABS, EV_KEY, EV_SYN, INPUT_PROP_DIRECT,
};
use wsa_guest::uinput::{Device, Identity};
use wsa_proto::touch::{MAX_COORDINATE, SLOTS, VERSION};

/// Its input device configuration: /system_ext/usr/idc/wsa-next-touch.idc.
const NAME: &str = "wsa-next-touch";
/// The input port a display can be tied to.
const PHYS: &CStr = c"wsa-next/touch0";

fn set_up(device: &mut Device) -> io::Result<()> {
    device.set_evbit(EV_SYN)?;
    device.set_evbit(EV_KEY)?;
    device.set_evbit(EV_ABS)?;
    device.set_keybit(BTN_TOUCH)?;
    device.set_propbit(INPUT_PROP_DIRECT)?;
    device.abs_setup(ABS_MT_SLOT, i32::from(SLOTS) - 1)?;
    device.abs_setup(ABS_MT_TRACKING_ID, 0xFFFF)?;
    for axis in [ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_X, ABS_Y] {
        device.abs_setup(axis, i32::from(MAX_COORDINATE))?;
    }
    device.dev_setup(&Identity {
        bustype: BUS_VIRTUAL,
        vendor: 0x5753,  // 'W','S'
        product: 0x4B4D, // 'K','M'
        version: VERSION as u16,
        name: NAME,
    })?;
    device.set_phys(PHYS)?;
    device.create()
}

/// The touchscreen; a failure is logged.
pub fn create() -> Option<Device> {
    let mut device = Device::open()
        .inspect_err(|e| log::error!("Cannot open /dev/uinput: {}", errno::text(e)))
        .ok()?;
    set_up(&mut device)
        .inspect_err(|e| log::error!("Cannot create the touchscreen: {}", errno::text(e)))
        .ok()?;
    log::info!(
        "touchscreen {NAME} ({}) created, {SLOTS} fingers",
        PHYS.to_string_lossy()
    );
    Some(device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_guest::input::{InputEvent, SYN_REPORT};

    /// A real device of the test machine: needs /dev/uinput, so root.
    #[test]
    #[ignore = "needs root and /dev/uinput"]
    fn the_kernel_takes_the_touchscreen() {
        let device = create().unwrap();
        let list = std::fs::read_to_string("/proc/bus/input/devices").unwrap();
        let ours = list.split("\n\n").find(|d| d.contains(NAME)).unwrap();
        println!("{ours}");
        for line in [
            "I: Bus=0006 Vendor=5753 Product=4b4d Version=0002",
            "P: Phys=wsa-next/touch0",
            "B: PROP=2",
            "B: EV=b",
            "B: ABS=260800000000003",
        ] {
            assert!(ours.contains(line), "{line}");
        }
        let finger = [
            InputEvent::new(EV_ABS, ABS_MT_SLOT, 0),
            InputEvent::new(EV_ABS, ABS_MT_TRACKING_ID, 1),
            InputEvent::new(EV_SYN, SYN_REPORT, 0),
        ];
        device.write_events(&finger).unwrap();
        drop(device);
        let list = std::fs::read_to_string("/proc/bus/input/devices").unwrap();
        assert!(!list.contains(NAME));
    }
}
