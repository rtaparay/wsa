// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The `Watch` of `legacy/src/net/Downloader.cpp`: ends a blocked WinHTTP call at once when
//! waiting on is pointless.
//!
//! The user cancels (a [`StopToken`] stop), or the address the connection goes out from leaves this
//! PC (Wi-Fi switched to a mobile network, a cable pulled). WinHTTP notices neither until its
//! receive timeout. Another thread ends a blocked synchronous call by closing its request handle
//! (`WinHttpCloseHandle`); the owner then gives the handle up instead of closing it again
//! ([`Watch::disarm`]). Windows reports the network through notifications
//! (`NotifyNetworkConnectivityHintChange`, `NotifyUnicastIpAddressChange`): nothing polls.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, GetNetworkConnectivityHint, MIB_NOTIFICATION_TYPE, MIB_UNICASTIPADDRESS_ROW,
    MibAddInstance, MibDeleteInstance, NotifyNetworkConnectivityHintChange, NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_CONNECTION_INFO, WINHTTP_OPTION_CONNECTION_INFO, WinHttpCloseHandle, WinHttpQueryOption,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, NL_NETWORK_CONNECTIVITY_HINT, NL_NETWORK_CONNECTIVITY_LEVEL_HINT,
    NetworkConnectivityLevelHintNone, NetworkConnectivityLevelHintUnknown, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_INET,
    SOCKADDR_STORAGE,
};
use wsa_hyperv::{StopCallback, StopToken};

/// The address a connection goes out from (`SOCKADDR_INET` reduced to what `SameAddress` compares).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Local {
    /// Not known (yet).
    #[default]
    Unknown,
    V4([u8; 4]),
    V6([u8; 16]),
}

impl Local {
    /// IPv4 through a dual-stack socket (`::ffff:a.b.c.d`) counts as IPv4: Windows reports it so.
    pub(crate) fn from_v6(bytes: [u8; 16]) -> Self {
        if bytes[..10].iter().all(|&b| b == 0) && bytes[10] == 0xFF && bytes[11] == 0xFF {
            Self::V4([bytes[12], bytes[13], bytes[14], bytes[15]])
        } else {
            Self::V6(bytes)
        }
    }
}

/// A request handle, not owned: the running attempt's.
#[derive(Debug, Clone, Copy)]
struct RawRequest(*mut c_void);

// SAFETY: a WinHTTP handle may be used and closed from any thread; closing it from another thread
// is WinHTTP's documented way to end a blocked synchronous call.
unsafe impl Send for RawRequest {}

#[derive(Debug)]
struct State {
    request: Option<RawRequest>,
    /// `request` was closed here ...
    closed: bool,
    /// ... because its address left.
    lost: bool,
    local: Local,
    changes: u64,
    level: NL_NETWORK_CONNECTIVITY_LEVEL_HINT,
}

impl State {
    fn close(&mut self) {
        if let Some(request) = self.request
            && !self.closed
        {
            self.closed = true;
            // SAFETY: the request is open (not closed here before, and the owner has not disarmed:
            // it would have cleared `request`); closing ends the owner's blocked call.
            unsafe { WinHttpCloseHandle(request.0) };
        }
    }
}

#[derive(Debug)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// See the [module docs](self).
#[derive(Debug)]
pub(crate) struct Watch {
    shared: Arc<Shared>,
    stop: StopToken,
    hint_notify: HANDLE,
    address_notify: HANDLE,
    on_stop: Option<StopCallback>,
}

impl Watch {
    /// `network`: also watch the network (downloads; a short request needs only the stop).
    pub(crate) fn new(stop: &StopToken, network: bool) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                request: None,
                closed: false,
                lost: false,
                local: Local::Unknown,
                changes: 0,
                level: NetworkConnectivityLevelHintUnknown,
            }),
            changed: Condvar::new(),
        });
        let mut hint_notify: HANDLE = std::ptr::null_mut();
        let mut address_notify: HANDLE = std::ptr::null_mut();
        if network {
            let mut hint = NL_NETWORK_CONNECTIVITY_HINT::default();
            // SAFETY: `hint` is a writable NL_NETWORK_CONNECTIVITY_HINT.
            if unsafe { GetNetworkConnectivityHint(&raw mut hint) } == NO_ERROR {
                shared.lock().level = hint.ConnectivityLevel;
            }
            let context: *const c_void = Arc::as_ptr(&shared).cast();
            // SAFETY: `context` points to `Shared`, kept alive by `self.shared` until Drop has
            // cancelled both notifications (CancelMibChangeNotify2 waits for a running callback).
            unsafe {
                if NotifyNetworkConnectivityHintChange(Some(on_hint), context, 0, &raw mut hint_notify) != NO_ERROR {
                    hint_notify = std::ptr::null_mut();
                }
                if NotifyUnicastIpAddressChange(AF_UNSPEC, Some(on_address), context, 0, &raw mut address_notify)
                    != NO_ERROR
                {
                    address_notify = std::ptr::null_mut();
                }
            }
        }
        let on_stop_shared = Arc::clone(&shared);
        let on_stop = stop.on_stop(move || {
            on_stop_shared.lock().close();
            on_stop_shared.changed.notify_all(); // ends a pause
        });
        Self {
            shared,
            stop: stop.clone(),
            hint_notify,
            address_notify,
            on_stop: Some(on_stop),
        }
    }

    /// The request of the running attempt, closed at once if the stop came first.
    pub(crate) fn arm(&self, request: *mut c_void) {
        let mut state = self.shared.lock();
        state.request = Some(RawRequest(request));
        state.closed = false;
        state.lost = false;
        state.local = Local::Unknown;
        if self.stop.is_stopped() {
            state.close();
        }
    }

    /// The request is sent: the local address of its connection is known now.
    pub(crate) fn connected(&self) {
        let mut state = self.shared.lock();
        let Some(request) = state.request else { return };
        if state.closed {
            return;
        }
        let mut info = WINHTTP_CONNECTION_INFO {
            cbSize: size_of::<WINHTTP_CONNECTION_INFO>() as u32,
            ..Default::default()
        };
        let mut size = size_of::<WINHTTP_CONNECTION_INFO>() as u32;
        // SAFETY: an open request (checked under the lock that closing takes); `info` is writable
        // for `size` bytes.
        if unsafe {
            WinHttpQueryOption(
                request.0,
                WINHTTP_OPTION_CONNECTION_INFO,
                (&raw mut info).cast(),
                &raw mut size,
            )
        } == 0
        {
            return;
        }
        state.local = local_of_storage(&{ info.LocalAddress });
    }

    /// The owner closes the request: true = it is closed already (the handle is only given up).
    pub(crate) fn disarm(&self) -> bool {
        let mut state = self.shared.lock();
        let closed = state.closed;
        state.request = None;
        state.closed = false;
        closed
    }

    /// Network changes so far (addresses added or removed, connectivity).
    pub(crate) fn changes(&self) -> u64 {
        self.shared.lock().changes
    }

    /// The last request was closed because its address left this PC.
    pub(crate) fn lost(&self) -> bool {
        self.shared.lock().lost
    }

    /// Windows reports no network at all.
    pub(crate) fn offline(&self) -> bool {
        self.shared.lock().level == NetworkConnectivityLevelHintNone
    }

    /// Between attempts: up to `pause`, ended early by a network change; while Windows reports no
    /// network at all, until there is one. A stop ends both.
    pub(crate) fn pause(&self, pause: Duration) {
        let deadline = Instant::now() + pause;
        let mut state = self.shared.lock();
        let seen = state.changes;
        while state.changes == seen && !self.stop.is_stopped() {
            let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
                break;
            };
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        while state.level == NetworkConnectivityLevelHintNone && !self.stop.is_stopped() {
            state = self.shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Both wait for a notification that is running (CancelMibChangeNotify2, the stop guard).
        // SAFETY: handles returned by the Notify* calls in `new`, cancelled once.
        unsafe {
            if !self.address_notify.is_null() {
                CancelMibChangeNotify2(self.address_notify);
            }
            if !self.hint_notify.is_null() {
                CancelMibChangeNotify2(self.hint_notify);
            }
        }
        self.on_stop.take();
    }
}

fn local_of_storage(storage: &SOCKADDR_STORAGE) -> Local {
    let family = storage.ss_family;
    if family == AF_INET {
        // SAFETY: the family says the storage holds a SOCKADDR_IN; SOCKADDR_STORAGE is larger and
        // suitably aligned for it.
        let v4 = unsafe { &*std::ptr::from_ref(storage).cast::<SOCKADDR_IN>() };
        // SAFETY: every bit pattern of IN_ADDR's union is a valid u32.
        Local::V4(unsafe { v4.sin_addr.S_un.S_addr }.to_ne_bytes())
    } else if family == AF_INET6 {
        // SAFETY: the family says the storage holds a SOCKADDR_IN6; SOCKADDR_STORAGE is larger and
        // suitably aligned for it.
        let v6 = unsafe { &*std::ptr::from_ref(storage).cast::<SOCKADDR_IN6>() };
        // SAFETY: every bit pattern of IN6_ADDR's union is valid bytes.
        Local::from_v6(unsafe { v6.sin6_addr.u.Byte })
    } else {
        Local::Unknown
    }
}

fn local_of_inet(address: &SOCKADDR_INET) -> Local {
    // SAFETY: `si_family` overlays the family field of both union members, always initialized.
    let family = unsafe { address.si_family };
    if family == AF_INET {
        // SAFETY: the family says the union holds Ipv4; IN_ADDR's bits are a valid u32.
        Local::V4(unsafe { address.Ipv4.sin_addr.S_un.S_addr }.to_ne_bytes())
    } else if family == AF_INET6 {
        // SAFETY: the family says the union holds Ipv6; IN6_ADDR's bits are valid bytes.
        Local::V6(unsafe { address.Ipv6.sin6_addr.u.Byte })
    } else {
        Local::Unknown
    }
}

/// `SameAddress`: same family and address; an unknown address matches nothing.
pub(crate) fn same_address(a: Local, b: Local) -> bool {
    a != Local::Unknown && a == b
}

unsafe extern "system" fn on_hint(context: *const c_void, hint: NL_NETWORK_CONNECTIVITY_HINT) {
    // SAFETY: `context` is the `Shared` registered in `Watch::new`, alive until the notification is
    // cancelled (which waits for this callback).
    let shared = unsafe { &*context.cast::<Shared>() };
    {
        let mut state = shared.lock();
        state.level = hint.ConnectivityLevel;
        state.changes += 1;
    }
    shared.changed.notify_all();
}

unsafe extern "system" fn on_address(
    context: *const c_void,
    row: *const MIB_UNICASTIPADDRESS_ROW,
    kind: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: Windows passes a valid row for the duration of the call, or null (checked).
    let Some(row) = (unsafe { row.as_ref() }) else { return };
    if kind != MibAddInstance && kind != MibDeleteInstance {
        return;
    }
    // SAFETY: as in `on_hint`.
    let shared = unsafe { &*context.cast::<Shared>() };
    {
        let mut state = shared.lock();
        state.changes += 1;
        if kind == MibDeleteInstance
            && state.request.is_some()
            && !state.closed
            && same_address(state.local, local_of_inet(&row.Address))
        {
            state.lost = true;
            state.close();
        }
    }
    shared.changed.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_hyperv::StopSource;

    #[test]
    fn mapped_ipv4_counts_as_ipv4() {
        let mut b = [0u8; 16];
        b[10] = 0xFF;
        b[11] = 0xFF;
        b[12..].copy_from_slice(&[192, 168, 1, 7]);
        assert_eq!(Local::from_v6(b), Local::V4([192, 168, 1, 7]));
        b[0] = 0xFE;
        assert!(matches!(Local::from_v6(b), Local::V6(_)));
    }

    #[test]
    fn same_address_rules() {
        assert!(same_address(Local::V4([10, 0, 0, 1]), Local::V4([10, 0, 0, 1])));
        assert!(!same_address(Local::V4([10, 0, 0, 1]), Local::V4([10, 0, 0, 2])));
        assert!(!same_address(Local::V4([0; 4]), Local::V6([0; 16])));
        assert!(!same_address(Local::Unknown, Local::Unknown));
    }

    #[test]
    fn storage_and_inet_decoding() {
        let mut inet = SOCKADDR_INET::default();
        inet.Ipv4.sin_family = AF_INET;
        inet.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        assert_eq!(local_of_inet(&inet), Local::V4([127, 0, 0, 1]));
        let mut storage = SOCKADDR_STORAGE::default();
        // SAFETY: SOCKADDR_STORAGE is large enough and aligned for SOCKADDR_IN6.
        let v6 = unsafe { &mut *std::ptr::from_mut(&mut storage).cast::<SOCKADDR_IN6>() };
        v6.sin6_family = AF_INET6;
        v6.sin6_addr.u.Byte = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 10, 1, 2, 3];
        assert_eq!(local_of_storage(&storage), Local::V4([10, 1, 2, 3]));
        assert_eq!(local_of_storage(&SOCKADDR_STORAGE::default()), Local::Unknown);
    }

    #[test]
    fn pause_ends_on_stop_and_after_its_time() {
        let source = StopSource::new();
        let watch = Watch::new(&source.token(), true);
        let t = Instant::now();
        if !watch.offline() {
            watch.pause(Duration::from_millis(50));
            assert!(t.elapsed() >= Duration::from_millis(40));
        }
        let token = source.token();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            source.request_stop();
        });
        let t = Instant::now();
        watch.pause(Duration::from_secs(30));
        assert!(t.elapsed() < Duration::from_secs(10) && token.is_stopped());
        stopper.join().unwrap();
        assert!(!watch.disarm());
        assert!(!watch.lost());
        let _ = watch.changes();
    }
}
