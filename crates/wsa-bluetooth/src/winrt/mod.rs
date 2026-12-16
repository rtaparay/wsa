// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Windows' Bluetooth through WinRT: the real [`Platform`].
//!
//! | Module | Ports (`legacy/src/bluetooth/`) |
//! |---|---|
//! | [`scanner`] | `Scanner.cpp` |
//! | [`watcher`] | the device watchers of `Inquiry.cpp` and `Presence.cpp` |
//! | [`inquiry`], [`presence`] | `Inquiry.cpp`, `Presence.cpp` |
//! | [`le`] | `LeLink.cpp`: device, GATT, pairing |
//! | [`classic`] | `ClassicLink.cpp`: device, services, sockets, pairing |
//!
//! Waiting for an operation ([`wait`]) ends with the stop of the link it is for; the C++ closed a
//! link only once Windows had finished what it was doing.

use std::sync::{Arc, Condvar, Mutex, PoisonError};

use windows::Foundation::{
    AsyncActionCompletedHandler, AsyncOperationCompletedHandler, IAsyncAction, IAsyncInfo, IAsyncOperation,
};
use windows::Storage::Streams::{DataReader, DataWriter, IBuffer};
use windows_core::{HRESULT, Interface as _, RuntimeType};
use wsa_bt_stack::le_link::LinkAddresses;
use wsa_hyperv::StopToken;

use crate::platform::{self, Callback, ClassicPeer, LeConnection, LeEvents, PairingEvent, Platform, RadioEvents};

mod classic;
mod inquiry;
mod le;
mod presence;
mod scanner;
mod watcher;

pub(crate) use scanner::adapter_address;

/// "Operation aborted": what [`wait`] returns after a stop.
const E_ABORT: HRESULT = HRESULT(0x8000_4004_u32.cast_signed());

/// An asynchronous operation of WinRT whose end can be waited for.
pub(crate) trait Operation {
    type Output;
    /// Calls `done` once the operation has ended, in whatever way.
    fn on_done(&self, done: impl Fn() + Send + Sync + 'static) -> windows_core::Result<()>;
    fn results(&self) -> windows_core::Result<Self::Output>;
    fn cancel(&self);
}

impl Operation for IAsyncAction {
    type Output = ();
    fn on_done(&self, done: impl Fn() + Send + Sync + 'static) -> windows_core::Result<()> {
        self.SetCompleted(&AsyncActionCompletedHandler::new(move |_, _| {
            done();
            Ok(())
        }))
    }
    fn results(&self) -> windows_core::Result<()> {
        self.GetResults()
    }
    fn cancel(&self) {
        let _ = self.cast::<IAsyncInfo>().and_then(|info| info.Cancel());
    }
}

impl<T: RuntimeType + 'static> Operation for IAsyncOperation<T> {
    type Output = T;
    fn on_done(&self, done: impl Fn() + Send + Sync + 'static) -> windows_core::Result<()> {
        self.SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
            done();
            Ok(())
        }))
    }
    fn results(&self) -> windows_core::Result<T> {
        self.GetResults()
    }
    fn cancel(&self) {
        let _ = self.cast::<IAsyncInfo>().and_then(|info| info.Cancel());
    }
}

/// What [`wait_for`] waits on.
#[derive(Debug, Default)]
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct GateState {
    /// The operation has ended.
    done: bool,
    /// A stop came.
    stopped: bool,
}

impl Gate {
    fn set(&self, f: impl FnOnce(&mut GateState)) {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner));
        self.changed.notify_all();
    }
}

/// Waits for the operation; false when the stop came first.
fn wait_for(operation: &impl Operation, stop: &StopToken) -> windows_core::Result<bool> {
    let gate = Arc::new(Gate::default());
    let done = Arc::clone(&gate);
    operation.on_done(move || done.set(|s| s.done = true))?;
    let stopped = Arc::clone(&gate);
    let _on_stop = stop.on_stop(move || stopped.set(|s| s.stopped = true));
    let state = gate.state.lock().unwrap_or_else(PoisonError::into_inner);
    let waited = gate.changed.wait_while(state, |s| !s.done && !s.stopped);
    let done = waited.unwrap_or_else(PoisonError::into_inner).done;
    Ok(done)
}

/// The result of an operation (C++/WinRT's `.get()`); a stop cancels it and returns `E_ABORT`.
pub(crate) fn wait<O: Operation>(operation: &O, stop: &StopToken) -> windows_core::Result<O::Output> {
    if wait_for(operation, stop)? {
        operation.results()
    } else {
        operation.cancel();
        Err(E_ABORT.into())
    }
}

/// [`wait`] for an operation that a stop leaves alone (a pairing the user is busy with).
pub(crate) fn wait_or_leave<O: Operation>(operation: &O, stop: &StopToken) -> windows_core::Result<O::Output> {
    if wait_for(operation, stop)? {
        operation.results()
    } else {
        Err(E_ABORT.into())
    }
}

/// "0x8007048F The device is not connected." for the log.
pub(crate) fn error_text(error: &windows_core::Error) -> String {
    format!("0x{:08X} {}", error.code().0, error.message())
        .trim_end()
        .to_owned()
}

/// windows-rs reports a null object where one was asked for as an error without a code.
pub(crate) fn non_null<T>(result: windows_core::Result<T>) -> windows_core::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code().is_ok() => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn bytes_of(buffer: &IBuffer) -> windows_core::Result<Vec<u8>> {
    let mut bytes = vec![0u8; buffer.Length()? as usize];
    if !bytes.is_empty() {
        DataReader::FromBuffer(buffer)?.ReadBytes(&mut bytes)?;
    }
    Ok(bytes)
}

pub(crate) fn buffer_of(bytes: &[u8]) -> windows_core::Result<IBuffer> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(bytes)?;
    writer.DetachBuffer()
}

/// The watchers on the radio thread.
struct Radio {
    scanner: scanner::Scanner,
    inquiry: inquiry::Inquiry,
    _presence: Option<watcher::Watcher>,
}

impl platform::Radio for Radio {
    fn start_scan(&mut self, active: bool) {
        self.scanner.start(active);
    }
    fn stop_scan(&mut self) {
        self.scanner.stop();
    }
    fn start_inquiry(&mut self) {
        self.inquiry.start();
    }
    fn stop_inquiry(&mut self) {
        self.inquiry.stop();
    }
}

/// The PC's Bluetooth.
#[derive(Debug, Default)]
pub(crate) struct WinRt;

impl Platform for WinRt {
    fn radio(&self, events: RadioEvents) -> Box<dyn platform::Radio> {
        Box::new(Radio {
            scanner: scanner::Scanner::new(events.advertisement),
            inquiry: inquiry::Inquiry::new(events.device),
            _presence: presence::start(events.audio),
        })
    }

    fn connect_le(&self, addresses: &LinkAddresses, events: LeEvents, stop: &StopToken) -> Result<LeConnection, u8> {
        le::connect(addresses, events, stop)
    }

    fn connect_classic(
        &self,
        address: u64,
        pairing: Callback<PairingEvent>,
        stop: &StopToken,
    ) -> Result<Box<dyn ClassicPeer>, u8> {
        classic::connect(address, pairing, stop)
    }

    fn windows_name(&self, address: u64, stop: &StopToken) -> String {
        classic::windows_name(address, stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Networking::HostName;
    use windows::Networking::Sockets::StreamSocket;
    use windows_core::HSTRING;
    use wsa_hyperv::StopSource;
    use wsa_win::com::ComApartment;

    #[test]
    fn buffers_round_trip() {
        let _com = ComApartment::mta();
        for data in [&[][..], &[1], &[0xAB; 600]] {
            assert_eq!(bytes_of(&buffer_of(data).unwrap()).unwrap(), data);
        }
    }

    #[test]
    fn errors_are_written_with_their_code() {
        let text = error_text(&E_ABORT.into());
        assert!(text.starts_with("0x80004004"), "{text}");
        assert!(non_null::<()>(Err(E_ABORT.into())).is_err());
        assert_eq!(non_null::<()>(Err(windows_core::Error::empty())).unwrap(), None);
        assert_eq!(non_null(Ok(1)).unwrap(), Some(1));
    }

    /// WinRT sockets over TCP loopback stand in for the RFCOMM ones.
    #[test]
    fn a_wait_returns_results_errors_and_stops() {
        let _com = ComApartment::mta();
        let never = StopToken::never();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = HSTRING::from(listener.local_addr().unwrap().port().to_string());
        let host = HostName::CreateHostName(&"127.0.0.1".into()).unwrap();
        let socket = StreamSocket::new().unwrap();
        wait(&socket.ConnectAsync(&host, &port).unwrap(), &never).unwrap();

        // Nothing is sent: only the stop ends the read.
        let reader = DataReader::CreateDataReader(&socket.InputStream().unwrap()).unwrap();
        let load: IAsyncOperation<u32> = reader.LoadAsync(1).unwrap().cast().unwrap();
        let stop = StopSource::new();
        let token = stop.token();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            stop.request_stop();
        });
        let started = Instant::now();
        assert_eq!(wait(&load, &token).unwrap_err().code(), E_ABORT);
        assert!(started.elapsed() < Duration::from_secs(5));
        stopper.join().unwrap();
        socket.Close().unwrap();
        drop(listener);

        // Nobody listens any more: the operation's own error.
        let socket = StreamSocket::new().unwrap();
        let refused = wait(&socket.ConnectAsync(&host, &port).unwrap(), &never).unwrap_err();
        assert!(refused.code().is_err() && refused.code() != E_ABORT);
    }
}
