// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Switching a device to WinUSB and back (`legacy/src/usb/DriverBinding.cpp`).
//!
//! Called only for an explicitly selected external device. SetupAPI chooses from compatible inbox
//! packages already signed for that device; this never creates a catalog, adds a driver or
//! restarts Windows. The original binding is recorded under
//! `HKLM\Software\KVC\WSA\UsbDrivers\<public ID>` before the change. Records of WSA-Next (the C++
//! app, under its own key) are neither read nor changed.
//!
//! [`Setup`] is what the change needs of Windows ([`crate::setup::Windows`]); the order of the
//! checks, the record and the install is tested with a fake one.

use wsa_core::text::{Message, Result};
use wsa_lang::ids::{IDS_USB_DRIVER_RESTART, IDS_USB_FAILED, IDS_USB_INBOX_UNAVAILABLE};
use wsa_win::handle::{RegKey, RegRoot};
use wsa_win::settings::Store;

use crate::device::{Device, Kind, State, equal_ignore_case as equal, public_id};
use crate::setup::{Windows, flush_key};

/// The service of a device bound to WinUSB.
const WINUSB: &str = "WinUSB";
/// The inbox package (`%SystemRoot%\INF\winusb.inf`).
const WINUSB_INF: &str = "winusb.inf";

/// Which driver package a device is bound to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Binding {
    /// Instance ID of the device.
    pub(crate) instance: String,
    /// Published INF name (`oem12.inf`).
    pub(crate) inf: String,
    /// Install section of the INF, without its platform extension.
    pub(crate) section: String,
    /// Driver service.
    pub(crate) service: String,
}

impl Binding {
    fn complete(&self) -> bool {
        ![&self.instance, &self.inf, &self.section, &self.service]
            .iter()
            .any(|s| s.is_empty())
    }
}

/// Which of the compatible drivers to install: (INF name, section).
pub(crate) type Wanted<'a> = &'a dyn Fn(&str, &str) -> bool;

/// What a driver change needs of Windows.
pub(crate) trait Setup {
    /// A device opened for a driver change.
    type Opened;
    /// A compatible driver of it.
    type Driver;

    fn elevated(&self) -> bool;
    /// The USB bridge's state.
    fn bridge(&self) -> State;
    fn enumerate(&self) -> Vec<Device>;
    /// Opens the device with this instance ID, for a quiet install.
    fn open(&self, instance: &str) -> Result<Self::Opened>;
    /// The first compatible driver that `wanted` accepts.
    fn candidate(&self, device: &mut Self::Opened, wanted: Wanted<'_>) -> Option<Self::Driver>;
    /// Installs it. `Ok(true)`: Windows must restart to finish; the error is the Win32 code.
    fn install(&self, device: &mut Self::Opened, driver: &Self::Driver) -> std::result::Result<bool, u32>;
    /// The current binding of the device; empty fields for what is not known.
    fn binding(&self, instance: &str) -> Binding;
}

/// The recorded original bindings.
#[derive(Clone, Debug)]
pub(crate) struct Backups {
    root: RegRoot,
    path: String,
}

impl Backups {
    /// `HKLM\Software\KVC\WSA\UsbDrivers`.
    fn machine() -> Self {
        Self {
            root: RegRoot::LocalMachine,
            path: wsa_core::config::settings_subkey("UsbDrivers"),
        }
    }

    /// `Slot`: the record's key, from the public ID of the instance.
    fn slot(&self, instance: &str) -> Store {
        let physical = Device {
            instance: instance.to_owned(),
            ..Device::default()
        };
        Store::new(self.root, &format!(r"{}\{}", self.path, public_id(&physical)))
    }

    /// `Backup`: the complete record of this instance.
    fn load(&self, instance: &str) -> Option<Binding> {
        if instance.is_empty() {
            return None;
        }
        let slot = self.slot(instance);
        let saved = Binding {
            instance: slot.read("Instance", ""),
            inf: slot.read("Inf", ""),
            section: slot.read("Section", ""),
            service: slot.read("Service", ""),
        };
        (saved.complete() && equal(&saved.instance, instance)).then_some(saved)
    }

    /// `Save`. Never overwrites an original binding. A record without `Instance`, which is written
    /// last, is what an interrupted save left: it is of no use and is written again.
    fn save(&self, binding: &Binding) -> bool {
        let slot = self.slot(&binding.instance);
        if RegKey::open_read(self.root, slot.path()).is_ok() && slot.exists("Instance") {
            return false;
        }
        let written = slot.write("Inf", &binding.inf).is_ok()
            && slot.write("Section", &binding.section).is_ok()
            && slot.write("Service", &binding.service).is_ok()
            && slot.write("Instance", &binding.instance).is_ok()
            && flush_key(self.root, slot.path());
        if !written {
            // Remove the incomplete record.
            slot.remove_key();
        }
        written
    }

    fn remove(&self, instance: &str) -> bool {
        self.slot(instance).remove_key()
    }

    /// [`has_driver_backup`].
    fn can_restore(&self, device: &Device) -> bool {
        matches!(device.kind, Kind::WinUsb | Kind::Blocked) && self.load(&device.instance).is_some()
    }
}

fn failed<T>() -> Result<T> {
    Err(Message::Id(IDS_USB_FAILED))
}

/// `Change`: to WinUSB, or back to the recorded binding (`restore`).
fn change<S: Setup>(
    windows: &S,
    backups: &Backups,
    changed: &dyn Fn(),
    selected: &Device,
    restore: bool,
) -> Result<()> {
    if !windows.elevated() || selected.instance.is_empty() {
        return failed();
    }
    if matches!(windows.bridge(), State::Connecting | State::Connected) {
        return failed();
    }
    let devices = windows.enumerate();
    let Some(actual) = devices
        .iter()
        .find(|row| equal(&row.instance, &selected.instance) && row.vid == selected.vid && row.pid == selected.pid)
    else {
        return failed();
    };
    let possible = if restore {
        matches!(actual.kind, Kind::WinUsb | Kind::Blocked)
    } else {
        actual.kind == Kind::NeedsDriver
    };
    if !possible {
        return failed();
    }
    let original = backups.load(&actual.instance);
    if restore && original.is_none() {
        return failed();
    }

    let mut device = windows.open(&actual.instance)?;
    let current = windows.binding(&actual.instance);
    let on_winusb = equal(&current.service, WINUSB);
    if restore != on_winusb || (!restore && !current.complete()) {
        return failed();
    }
    let driver = windows.candidate(&mut device, &|inf, section| match &original {
        Some(saved) if restore => equal(inf, &saved.inf) && equal(section, &saved.section),
        _ => equal(inf, WINUSB_INF),
    });
    let Some(driver) = driver else {
        return Err(Message::Id(if restore {
            IDS_USB_FAILED
        } else {
            IDS_USB_INBOX_UNAVAILABLE
        }));
    };
    if !restore {
        match &original {
            None if !backups.save(&current) => return failed(),
            Some(saved) if !equal(&saved.inf, &current.inf) || !equal(&saved.section, &current.section) => {
                return failed();
            }
            _ => {}
        }
    }

    let restart = match windows.install(&mut device, &driver) {
        Ok(restart) => restart,
        Err(code) => {
            // The record made above describes a change that did not happen. Left behind, it would
            // refuse every later switch once the vendor's driver was updated.
            if !restore && original.is_none() && !equal(&windows.binding(&actual.instance).service, WINUSB) {
                backups.remove(&actual.instance);
            }
            return Err(Message::error(Message::Id(IDS_USB_FAILED), code));
        }
    };
    changed();
    if restart {
        return Err(Message::Id(IDS_USB_DRIVER_RESTART)); // do not restart Windows
    }
    let now = windows.binding(&actual.instance);
    match &original {
        Some(saved) if restore => {
            if !equal(&now.service, &saved.service)
                || !equal(&now.inf, &saved.inf)
                || !equal(&now.section, &saved.section)
                || !backups.remove(&actual.instance)
            {
                return failed();
            }
        }
        _ if !equal(&now.service, WINUSB) => return failed(),
        _ => {}
    }
    Ok(())
}

/// Whether [`restore_driver`] can be offered for the device: it is bound to WinUSB (or shown as
/// unavailable) and its original binding was recorded. (The C++ `HasDriverBackup` was also true
/// for a device back on its own driver: the window then offered a restore that always failed
/// instead of the switch.)
#[must_use]
pub fn has_driver_backup(device: &Device) -> bool {
    Backups::machine().can_restore(device)
}

/// Switches the device ([`Kind::NeedsDriver`]) to Windows' inbox WinUSB driver, after recording its
/// current one. Elevated; refused while a device is attached to Android. The error is ready to
/// show; "restart needed" is one too (nothing is restarted).
pub fn switch_driver(device: &Device) -> Result<()> {
    change(
        &Windows,
        &Backups::machine(),
        &crate::bridge::notify_changed,
        device,
        false,
    )
}

/// Puts the recorded driver back and removes the record. See [`switch_driver`].
pub fn restore_driver(device: &Device) -> Result<()> {
    change(
        &Windows,
        &Backups::machine(),
        &crate::bridge::notify_changed,
        device,
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const INSTANCE: &str = r"USB\VID_1A86&PID_5512\6&ABC&0&2";

    /// A throwaway registry key, removed afterwards.
    struct Temp(Backups);

    impl Temp {
        fn new(tag: &str) -> Self {
            let path = format!(r"Software\KVC\WSA-Test-usb-{tag}-{}", std::process::id());
            Self(Backups {
                root: RegRoot::CurrentUser,
                path,
            })
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            Store::new(self.0.root, &self.0.path).remove_key();
        }
    }

    struct Fake {
        elevated: bool,
        state: State,
        device: RefCell<Device>,
        binding: RefCell<Binding>,
        drivers: Vec<(&'static str, &'static str, &'static str)>,
        outcome: Cell<std::result::Result<bool, u32>>,
        installs: Cell<u32>,
        changes: Cell<u32>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                elevated: true,
                state: State::Idle,
                device: RefCell::new(Device {
                    kind: Kind::NeedsDriver,
                    vid: 0x1a86,
                    pid: 0x5512,
                    instance: INSTANCE.into(),
                    ..Device::default()
                }),
                binding: RefCell::new(Binding {
                    instance: INSTANCE.into(),
                    inf: "oem12.inf".into(),
                    section: "CH341_Inst".into(),
                    service: "CH341PAR".into(),
                }),
                drivers: vec![
                    ("oem12.inf", "Other", "Other"),
                    ("oem12.inf", "CH341_INST", "CH341PAR"),
                    ("WinUSB.inf", "WINUSB.Dev", "WINUSB"),
                ],
                outcome: Cell::new(Ok(false)),
                installs: Cell::new(0),
                changes: Cell::new(0),
            }
        }

        fn change(&self, backups: &Backups, restore: bool) -> Result<()> {
            let selected = self.device.borrow().clone();
            change(
                self,
                backups,
                &|| self.changes.set(self.changes.get() + 1),
                &selected,
                restore,
            )
        }
    }

    impl Setup for Fake {
        type Opened = ();
        type Driver = usize;
        fn elevated(&self) -> bool {
            self.elevated
        }
        fn bridge(&self) -> State {
            self.state
        }
        fn enumerate(&self) -> Vec<Device> {
            vec![Device::default(), self.device.borrow().clone()]
        }
        fn open(&self, instance: &str) -> Result<()> {
            assert_eq!(instance, INSTANCE);
            Ok(())
        }
        fn candidate(&self, (): &mut (), wanted: Wanted<'_>) -> Option<usize> {
            self.drivers.iter().position(|(inf, section, _)| wanted(inf, section))
        }
        fn install(&self, (): &mut (), driver: &usize) -> std::result::Result<bool, u32> {
            self.installs.set(self.installs.get() + 1);
            let outcome = self.outcome.get();
            if outcome.is_ok() {
                let (inf, section, service) = self.drivers[*driver];
                let mut binding = self.binding.borrow_mut();
                (binding.inf, binding.section, binding.service) = (inf.into(), section.into(), service.into());
                self.device.borrow_mut().kind = if service == "WINUSB" {
                    Kind::WinUsb
                } else {
                    Kind::NeedsDriver
                };
            }
            outcome
        }
        fn binding(&self, _: &str) -> Binding {
            self.binding.borrow().clone()
        }
    }

    fn id(result: Result<()>) -> u32 {
        match result {
            Err(Message::Id(id)) => id,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn switch_and_restore() {
        let temp = Temp::new("round-trip");
        let (pc, backups) = (Fake::new(), &temp.0);
        let original = pc.binding(INSTANCE);
        pc.change(backups, false).unwrap();
        assert_eq!(pc.binding(INSTANCE).service, "WINUSB");
        assert_eq!(backups.load(&INSTANCE.to_ascii_lowercase()), Some(original.clone()));
        assert!(backups.can_restore(&pc.device.borrow()));
        assert_eq!(id(pc.change(backups, false)), IDS_USB_FAILED, "already on WinUSB");
        pc.change(backups, true).unwrap();
        assert_eq!(pc.binding(INSTANCE).service, original.service);
        assert!(backups.load(INSTANCE).is_none(), "the record is gone");
        assert_eq!(id(pc.change(backups, true)), IDS_USB_FAILED);
        assert_eq!((pc.installs.get(), pc.changes.get()), (2, 2));
    }

    #[test]
    fn refusals_install_nothing() {
        let temp = Temp::new("refuse");
        let backups = &temp.0;
        let refuse = |prepare: &dyn Fn(&mut Fake), expected: u32| {
            let mut pc = Fake::new();
            prepare(&mut pc);
            assert_eq!(id(pc.change(backups, false)), expected);
            assert_eq!((pc.installs.get(), pc.changes.get()), (0, 0));
            assert!(backups.load(INSTANCE).is_none());
        };
        refuse(&|pc| pc.elevated = false, IDS_USB_FAILED);
        refuse(&|pc| pc.state = State::Connected, IDS_USB_FAILED);
        refuse(&|pc| pc.state = State::Connecting, IDS_USB_FAILED);
        refuse(&|pc| pc.device.get_mut().kind = Kind::Serial, IDS_USB_FAILED);
        refuse(&|pc| pc.device.get_mut().instance.clear(), IDS_USB_FAILED);
        refuse(&|pc| pc.binding.get_mut().inf.clear(), IDS_USB_FAILED);
        refuse(&|pc| pc.binding.get_mut().service = "winusb".into(), IDS_USB_FAILED);
        refuse(&|pc| pc.drivers.truncate(2), IDS_USB_INBOX_UNAVAILABLE);
        // The row the user saw is another device now.
        let pc = Fake::new();
        let mut selected = pc.device.borrow().clone();
        selected.pid = 1;
        assert_eq!(id(change(&pc, backups, &|| {}, &selected, false)), IDS_USB_FAILED);
    }

    #[test]
    fn a_failed_install_leaves_no_record() {
        let temp = Temp::new("failed");
        let (pc, backups) = (Fake::new(), &temp.0);
        pc.outcome.set(Err(5));
        let error = pc.change(backups, false).unwrap_err();
        assert!(matches!(error, Message::Error { code: 5, .. }), "{error:?}");
        assert!(backups.load(INSTANCE).is_none());
        assert_eq!(pc.changes.get(), 0);
        // The next attempt starts from scratch.
        pc.outcome.set(Ok(false));
        pc.change(backups, false).unwrap();
        // A failed restore keeps the record.
        pc.outcome.set(Err(5));
        assert!(pc.change(backups, true).is_err());
        assert!(backups.load(INSTANCE).is_some());
    }

    #[test]
    fn restart_is_reported_and_keeps_the_record() {
        let temp = Temp::new("restart");
        let (pc, backups) = (Fake::new(), &temp.0);
        pc.outcome.set(Ok(true));
        assert_eq!(id(pc.change(backups, false)), IDS_USB_DRIVER_RESTART);
        assert!(backups.load(INSTANCE).is_some() && pc.changes.get() == 1);
        assert_eq!(id(pc.change(backups, true)), IDS_USB_DRIVER_RESTART);
        // Back on its own driver with a record: the switch is offered, not a restore.
        assert!(backups.load(INSTANCE).is_some() && !backups.can_restore(&pc.device.borrow()));
        pc.outcome.set(Ok(false));
        pc.change(backups, false).unwrap();
    }

    #[test]
    fn records() {
        let temp = Temp::new("records");
        let backups = &temp.0;
        let binding = Fake::new().binding(INSTANCE);
        // An interrupted save is completed, a complete record never overwritten.
        backups.slot(INSTANCE).write("Inf", "half.inf").unwrap();
        assert!(backups.load(INSTANCE).is_none());
        assert!(backups.save(&binding));
        let other = Binding {
            inf: "oem99.inf".into(),
            ..binding.clone()
        };
        assert!(!backups.save(&other));
        assert_eq!(backups.load(INSTANCE), Some(binding));
        assert!(backups.load("").is_none());
        assert!(backups.remove(INSTANCE) && backups.load(INSTANCE).is_none());
        // A different original binding on record refuses the switch (never overwritten).
        assert!(backups.save(&other));
        let pc = Fake::new();
        assert_eq!(id(pc.change(backups, false)), IDS_USB_FAILED);
        assert_eq!(pc.installs.get(), 0);
    }

    #[test]
    fn the_real_key_is_this_products() {
        let backups = Backups::machine();
        assert_eq!(backups.path, r"Software\KVC\WSA\UsbDrivers");
        assert!(
            backups
                .slot(INSTANCE)
                .path()
                .starts_with(r"Software\KVC\WSA\UsbDrivers\")
        );
    }
}
