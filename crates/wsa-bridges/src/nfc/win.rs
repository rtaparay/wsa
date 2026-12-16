// WSA-Next © 2026 Marek Wesołowski - wesmar
//! winscard for the NFC bridge (`Context`, `Enumerate`, `ListReaders`, `ReaderWatch` and the PC/SC
//! calls of `Card` in `legacy/src/nfc/NfcBridge.cpp`).
#![allow(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{
    SCARD_E_CANCELLED, SCARD_E_INVALID_HANDLE, SCARD_E_NO_READERS_AVAILABLE, SCARD_E_NO_SERVICE,
    SCARD_E_READER_UNAVAILABLE, SCARD_E_SERVICE_STOPPED, SCARD_E_UNKNOWN_READER,
};
use windows_sys::Win32::Security::Credentials::{
    SCARD_IO_REQUEST, SCARD_LEAVE_CARD, SCARD_PROTOCOL_T0, SCARD_PROTOCOL_T1, SCARD_READERSTATEW, SCARD_SCOPE_USER,
    SCARD_SHARE_SHARED, SCARD_STATE_CHANGED, SCARD_STATE_UNAWARE, SCardAccessStartedEvent, SCardCancel, SCardConnectW,
    SCardDisconnect, SCardEstablishContext, SCardFreeMemory, SCardGetAttrib, SCardGetStatusChangeW, SCardListReadersW,
    SCardReleaseContext, SCardReleaseStartedEvent, SCardTransmit,
};
use windows_sys::Win32::System::Threading::INFINITE;
use wsa_hyperv::{StopSource, StopToken};
use wsa_nci::card::{MAX_ATR, MAX_RESPONSE};
use wsa_nci::{CardReader, reader_kind};
use wsa_win::wide::{from_wide, to_wide_z};

use super::{Observation, Reader, SessionShared, observe, watched_readers};
use crate::hooks::log;
use crate::sys::{Event, wait_any};

const SCARD_S_SUCCESS: i32 = 0;
/// `SCARD_AUTOALLOCATE`.
const AUTOALLOCATE: u32 = u32::MAX;
/// `SCARD_ATTR_ATR_STRING`: `SCARD_ATTR_VALUE(SCARD_CLASS_ICC_STATE, 0x0303)`.
const ATTR_ATR_STRING: u32 = (9 << 16) | 0x0303;
/// The pseudo reader whose changes are reader arrivals and removals.
const PLUG_AND_PLAY: &str = r"\\?PnP?\Notification";

/// A PC/SC context (`Context`), released on drop unless taken.
struct Context(usize);

impl Context {
    fn open() -> Result<Self, i32> {
        let mut value = 0usize;
        // SAFETY: plain out-parameter; reserved pointers are null.
        let r = unsafe { SCardEstablishContext(SCARD_SCOPE_USER, std::ptr::null(), std::ptr::null(), &mut value) };
        if r == SCARD_S_SUCCESS { Ok(Self(value)) } else { Err(r) }
    }

    fn take(mut self) -> usize {
        std::mem::take(&mut self.0)
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: a context established here, released once.
            unsafe { SCardReleaseContext(self.0) };
        }
    }
}

/// `Enumerate`: the readers PC/SC knows, sorted by name; none when it has none.
fn enumerate(context: usize) -> Result<Vec<Reader>, i32> {
    let mut names: *mut u16 = std::ptr::null_mut();
    let mut size = AUTOALLOCATE;
    // SAFETY: with SCARD_AUTOALLOCATE the reader buffer argument receives a pointer PC/SC allocates.
    let r = unsafe { SCardListReadersW(context, std::ptr::null(), (&raw mut names).cast(), &mut size) };
    if r == SCARD_E_NO_READERS_AVAILABLE {
        return Ok(Vec::new());
    }
    if r != SCARD_S_SUCCESS {
        return Err(r);
    }
    let mut readers = Vec::new();
    if !names.is_null() {
        // SAFETY: a multi-string of `size` UTF-16 units PC/SC allocated; freed below.
        let all = unsafe { std::slice::from_raw_parts(names, size as usize) };
        for name in all.split(|&c| c == 0).take_while(|n| !n.is_empty()) {
            let name = from_wide(name);
            let kind = reader_kind(&name);
            readers.push(Reader { name, kind });
        }
        // SAFETY: memory PC/SC allocated for this context.
        unsafe { SCardFreeMemory(context, names.cast()) };
    }
    readers.sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
    Ok(readers)
}

/// The PC/SC readers of this PC and how each is treated (`ListReaders`); none without the smart
/// card service.
pub fn list_readers() -> wsa_win::Result<Vec<Reader>> {
    let result = Context::open().and_then(|c| enumerate(c.0));
    match result {
        Ok(readers) => Ok(readers),
        Err(SCARD_E_NO_SERVICE | SCARD_E_SERVICE_STOPPED) => Ok(Vec::new()),
        Err(code) => Err(wsa_win::Error::new(
            wsa_lang::English::builtin()
                .text(wsa_lang::ids::IDS_MI_NFC)
                .into_owned(),
            code as u32,
        )),
    }
}

/// The card in the reader the bridge shares, on winscard (`Card`): shared connection with T=0 or
/// T=1, its ATR, APDUs as the app sent them. The context is opened again once if the smart card
/// service restarted.
#[derive(Debug, Default)]
pub struct WinCard {
    context: usize,
    card: usize,
    protocol: u32,
}

// SAFETY: PC/SC context and card handles may be used from any thread (one at a time here).
unsafe impl Send for WinCard {}

impl WinCard {
    /// No context yet: made at the first card.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn connect_raw(&mut self, reader: &[u16]) -> i32 {
        // SAFETY: an established context and a NUL-terminated reader name; out-parameters writable.
        unsafe {
            SCardConnectW(
                self.context,
                reader.as_ptr(),
                SCARD_SHARE_SHARED,
                SCARD_PROTOCOL_T0 | SCARD_PROTOCOL_T1,
                &mut self.card,
                &mut self.protocol,
            )
        }
    }

    fn release_context(&mut self) {
        if self.context != 0 {
            // SAFETY: the context established by this card, released once.
            unsafe { SCardReleaseContext(std::mem::take(&mut self.context)) };
        }
    }
}

impl CardReader for WinCard {
    fn connect(&mut self, reader: &str) -> Option<Vec<u8>> {
        self.disconnect();
        if self.context == 0 {
            self.context = Context::open().ok()?.take();
        }
        let wide = to_wide_z(reader);
        let mut result = self.connect_raw(&wide);
        if result == SCARD_E_INVALID_HANDLE || result == SCARD_E_SERVICE_STOPPED {
            self.release_context();
            if let Ok(c) = Context::open() {
                self.context = c.take();
                result = self.connect_raw(&wide);
            }
        }
        if result != SCARD_S_SUCCESS {
            self.card = 0;
            return None;
        }
        let mut atr = [0u8; MAX_ATR]; // same bound as SCARD_READERSTATEW::rgbAtr
        let mut size = MAX_ATR as u32;
        // SAFETY: a connected card; `atr` is writable for `size` bytes.
        let r = unsafe { SCardGetAttrib(self.card, ATTR_ATR_STRING, atr.as_mut_ptr(), &mut size) };
        if r != SCARD_S_SUCCESS || size as usize > MAX_ATR {
            self.disconnect();
            return None;
        }
        Some(atr[..size as usize].to_vec())
    }

    fn transmit(&mut self, apdu: &[u8]) -> Option<Vec<u8>> {
        if self.card == 0 {
            return None;
        }
        let pci = SCARD_IO_REQUEST {
            dwProtocol: if self.protocol == SCARD_PROTOCOL_T0 {
                SCARD_PROTOCOL_T0
            } else {
                SCARD_PROTOCOL_T1
            },
            cbPciLength: size_of::<SCARD_IO_REQUEST>() as u32,
        };
        let mut response = vec![0u8; MAX_RESPONSE]; // short APDU: up to 256 bytes plus SW1/SW2
        let mut size = MAX_RESPONSE as u32;
        // SAFETY: a connected card; `apdu` readable and `response` writable for their lengths.
        let r = unsafe {
            SCardTransmit(
                self.card,
                &pci,
                apdu.as_ptr(),
                apdu.len() as u32,
                std::ptr::null_mut(),
                response.as_mut_ptr(),
                &mut size,
            )
        };
        if r != SCARD_S_SUCCESS || size < 2 || size as usize > MAX_RESPONSE {
            return None;
        }
        response.truncate(size as usize);
        Some(response)
    }

    fn disconnect(&mut self) {
        if self.card != 0 {
            // SAFETY: a connected card, left in the reader and disconnected once.
            unsafe { SCardDisconnect(std::mem::take(&mut self.card), SCARD_LEAVE_CARD) };
        }
    }
}

impl Drop for WinCard {
    fn drop(&mut self) {
        self.disconnect();
        self.release_context();
    }
}

/// `ReaderWatch::Watch`: follows the watched readers' cards and PnP reader arrivals until an error,
/// the end of the service, or `stop` (`SCARD_E_CANCELLED`).
fn watch(context: usize, selection: &str, shared: &SessionShared, stop: &StopToken) -> i32 {
    let pnp = to_wide_z(PLUG_AND_PLAY);
    let mut names: Vec<(String, Vec<u16>)> = Vec::new();
    let mut states: Vec<SCARD_READERSTATEW> = Vec::new();
    let mut previous = Observation::default();
    let (mut enumerate_now, mut vanished) = (true, false);
    let mut plug = SCARD_STATE_UNAWARE;
    while !stop.is_stopped() {
        if enumerate_now {
            let readers = match enumerate(context) {
                Ok(r) => r,
                Err(r) => return r,
            };
            names = watched_readers(&readers, selection)
                .into_iter()
                .map(|n| (n.to_owned(), to_wide_z(n)))
                .collect();
            states.clear();
            states.push(SCARD_READERSTATEW {
                szReader: pnp.as_ptr(),
                dwCurrentState: plug,
                ..Default::default()
            });
            for (_, wide) in &names {
                states.push(SCARD_READERSTATEW {
                    szReader: wide.as_ptr(),
                    ..Default::default()
                });
            }
        }
        // SAFETY: `states` points at names in `pnp` and `names`, which live through the call.
        let r = unsafe { SCardGetStatusChangeW(context, INFINITE, states.as_mut_ptr(), states.len() as u32) };
        // A reader unplugged between the listing and the wait: list again, once. A second failure
        // in a row ends the watch, so this never spins.
        if (r == SCARD_E_UNKNOWN_READER || r == SCARD_E_READER_UNAVAILABLE) && !vanished && !stop.is_stopped() {
            vanished = true;
            enumerate_now = true;
            continue;
        }
        if r != SCARD_S_SUCCESS {
            return r;
        }
        vanished = false;
        if stop.is_stopped() {
            break;
        }
        plug = states[0].dwEventState & !SCARD_STATE_CHANGED;
        enumerate_now = states[0].dwEventState & SCARD_STATE_CHANGED != 0;
        for state in &mut states[1..] {
            state.dwCurrentState = state.dwEventState & !SCARD_STATE_CHANGED;
        }
        let now = observe(
            names
                .iter()
                .zip(&states[1..])
                .map(|((name, _), s)| (name.as_str(), s.dwEventState)),
            &previous,
        );
        previous = now.clone();
        shared.publish(now);
    }
    SCARD_E_CANCELLED
}

/// One watch on its own `context`, released at the end: by the stop callback (after
/// `SCardCancel`, which invalidates the handle even if the stop landed just before the blocking
/// call entered PC/SC), or here.
fn watch_context(context: usize, selection: &str, shared: &SessionShared, stop: &StopToken) -> i32 {
    let released = Arc::new(AtomicBool::new(false));
    let r = {
        let flag = Arc::clone(&released);
        let _cancel = stop.on_stop(move || {
            // SAFETY: the watch's own context, cancelled and released once (the flag tells the
            // owner it is gone).
            unsafe {
                SCardCancel(context);
                SCardReleaseContext(context);
            }
            flag.store(true, Ordering::SeqCst);
        });
        watch(context, selection, shared, stop)
    };
    if !released.load(Ordering::SeqCst) {
        // SAFETY: the callback is deregistered and did not run: the context is released once here.
        unsafe { SCardReleaseContext(context) };
    }
    shared.publish(Observation::default());
    r
}

/// `ReaderWatch::Run`: the watch, again after the smart card service restarts (it waits for
/// `SCardAccessStartedEvent`); ends on another error or `stop`.
fn run_watch(selection: &str, shared: &SessionShared, stop: &StopToken) {
    let Ok(canceled) = Event::new(true, false).map(Arc::new) else {
        return;
    };
    let _wake = {
        let e = Arc::clone(&canceled);
        stop.on_stop(move || e.set())
    };
    while !stop.is_stopped() {
        let result = match Context::open() {
            Ok(c) => watch_context(c.take(), selection, shared, stop),
            Err(r) => r,
        };
        if stop.is_stopped() {
            return;
        }
        if result != SCARD_E_NO_SERVICE && result != SCARD_E_SERVICE_STOPPED {
            return log!("nfc: PC/SC reader watch ended (0x{:08X})", result as u32);
        }
        // SAFETY: no arguments; the handle stays valid until SCardReleaseStartedEvent.
        let started = unsafe { SCardAccessStartedEvent() };
        if started.is_null() {
            return;
        }
        let woke = wait_any(&[canceled.raw(), started], None);
        // SAFETY: pairs the SCardAccessStartedEvent above.
        unsafe { SCardReleaseStartedEvent() };
        if woke != Some(1) {
            return;
        }
    }
}

/// The PC/SC watch thread of one session (`ReaderWatch`): publishes the card it sees in the
/// session's shared state. Dropping it stops and joins the thread.
#[derive(Debug)]
pub struct ReaderWatch {
    stop: StopSource,
    thread: Option<JoinHandle<()>>,
}

impl ReaderWatch {
    /// Starts watching the readers `selection` names (empty: the contactless ones).
    #[must_use]
    pub fn start(selection: String, shared: Arc<SessionShared>) -> Self {
        let stop = StopSource::new();
        let token = stop.token();
        let thread = std::thread::spawn(move || run_watch(&selection, &shared, &token));
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for ReaderWatch {
    fn drop(&mut self) {
        self.stop.request_stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
