// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Attach/detach lifecycle of the one exported interface (`Session` in
//! `legacy/src/usb/UsbBridge.cpp` without the named pipe, worker thread or Hyper-V socket).
//!
//! Exactly one worker. The control side calls [`Lifecycle::handle`]; the worker reports
//! [`Lifecycle::connected`] when the exporter announces readiness and
//! [`Lifecycle::finished`] when it ends. It never retries or reattaches after unplug.

/// Inventory class of a USB interface (`WN::Usb::Kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Never shared (keyboards, mice, hubs, storage, network...).
    Blocked,
    /// FIDO HID collection.
    Fido,
    /// USB-backed COM port.
    Serial,
    /// Already bound to WinUSB.
    WinUsb,
    /// Could be shared after an explicit switch to WinUSB.
    NeedsDriver,
}

/// Whether an interface of this kind can be attached.
pub const fn can_attach(kind: Kind) -> bool {
    matches!(kind, Kind::Fido | Kind::Serial | Kind::WinUsb)
}

/// Connection state shown to the UI (`WN::Usb::State`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No background host.
    Offline,
    /// Nothing attached.
    Idle,
    /// Worker running, configuration not yet selected.
    Connecting,
    /// The guest selected the configuration.
    Connected,
    /// The last attempt ended before the guest selected the configuration.
    Failed,
}

/// Longest device path the pipe protocol carries (1024 UTF-16 units with the terminator).
pub const MAX_PATH_UNITS: usize = 1023;

/// What the UI asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Report the state.
    Query,
    /// Attach the interface at `path`, if it still has this kind and VID:PID.
    Attach {
        /// Inventory class of the selection.
        kind: Kind,
        /// Vendor ID of the selection.
        vid: u16,
        /// Product ID of the selection.
        pid: u16,
        /// Device interface path (may contain a serial number: never log it).
        path: String,
    },
    /// Stop the active worker.
    Detach,
}

/// The answer to a [`Request`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// State after handling the request.
    pub state: State,
    /// Whether the request was taken.
    pub accepted: bool,
    /// The active path while connecting or connected, empty otherwise.
    pub path: String,
}

/// What the caller must do after [`Lifecycle::handle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing.
    None,
    /// Start the one worker for this selection.
    Start {
        /// Inventory class to match.
        kind: Kind,
        /// VID to match.
        vid: u16,
        /// PID to match.
        pid: u16,
        /// Path to match.
        path: String,
    },
    /// Request the worker to stop.
    Stop,
}

/// The worker's identity check against a fresh enumeration.
pub fn matches(selection: (Kind, u16, u16, &str), candidate: (Kind, u16, u16, &str)) -> bool {
    selection == candidate
}

/// The attach state machine.
#[derive(Clone, Debug)]
pub struct Lifecycle {
    state: State,
    path: String,
}

impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            state: State::Idle,
            path: String::new(),
        }
    }
}

impl Lifecycle {
    /// Idle, nothing attached.
    pub fn new() -> Self {
        Self::default()
    }

    /// Current state.
    pub fn state(&self) -> State {
        self.state
    }

    fn active(&self) -> bool {
        matches!(self.state, State::Connecting | State::Connected)
    }

    /// Handles one request and says what to do with the worker.
    pub fn handle(&mut self, request: &Request) -> (Reply, Action) {
        let mut accepted = false;
        let mut action = Action::None;
        match request {
            Request::Query => accepted = true,
            Request::Attach { kind, vid, pid, path } => {
                let units = path.encode_utf16().count();
                if !self.active() && units != 0 && units <= MAX_PATH_UNITS && !path.contains('\0') && can_attach(*kind)
                {
                    self.path.clone_from(path);
                    self.state = State::Connecting;
                    action = Action::Start {
                        kind: *kind,
                        vid: *vid,
                        pid: *pid,
                        path: path.clone(),
                    };
                    accepted = true;
                }
            }
            Request::Detach => {
                if self.active() {
                    action = Action::Stop;
                }
                accepted = true;
            }
        }
        let path = if self.active() {
            self.path.clone()
        } else {
            String::new()
        };
        (
            Reply {
                state: self.state,
                accepted,
                path,
            },
            action,
        )
    }

    /// The exporter announced readiness (the guest selected the configuration).
    pub fn connected(&mut self) {
        if self.state == State::Connecting {
            self.state = State::Connected;
        }
    }

    /// The worker ended; `stopped` if a detach or host stop asked it to.
    pub fn finished(&mut self, stopped: bool) {
        self.state = if stopped || self.state == State::Connected {
            State::Idle
        } else {
            State::Failed
        };
    }
}
