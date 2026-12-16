// WSA-Next © 2026 Marek Wesołowski - wesmar
//! A classic (BR/EDR) device through Windows: the WinRT half of
//! `legacy/src/bluetooth/ClassicLink.cpp` (`BluetoothDevice`, the RFCOMM services with their raw
//! SDP attributes, `StreamSocket`s to them, and Windows' pairing, whose ceremony is mirrored to
//! Android).

use std::sync::{Arc, OnceLock};

use windows::Devices::Bluetooth::Rfcomm::RfcommDeviceService;
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothDevice, BluetoothError};
use windows::Devices::Enumeration::{
    DeviceInformationCustomPairing, DeviceInformationPairing, DevicePairingKinds, DevicePairingRequestedEventArgs,
    DevicePairingResult, DevicePairingResultStatus,
};
use windows::Foundation::{Deferral, IAsyncOperation, TypedEventHandler};
use windows::Networking::HostName;
use windows::Networking::Sockets::{SocketProtectionLevel, StreamSocket};
use windows::Storage::Streams::{DataReader, DataWriter, InputStreamOptions};
use windows_core::{HSTRING, Interface as _};
use wsa_bt_stack::classic::{PairingKind, RfcommService, WindowsAnswer, kept_by_windows};
use wsa_core::hooks::log;
use wsa_hyperv::StopToken;

use super::{Operation as _, bytes_of, error_text, non_null, wait, wait_or_leave};
use crate::platform::{Callback, ClassicPeer, DlcSocket, PairingEvent, Question};
use crate::session::CLASSIC_FAILED;

const READ_CHUNK: u32 = 4096;

// --- RFCOMM sockets ------------------------------------------------------------------------------

struct Connected {
    reader: DataReader,
    writer: DataWriter,
}

/// A `StreamSocket` to a service of the device.
struct Socket {
    target: windows_core::Result<(HostName, HSTRING)>,
    protection: SocketProtectionLevel,
    socket: OnceLock<StreamSocket>,
    connected: OnceLock<Connected>,
}

impl Socket {
    fn new(target: windows_core::Result<(HostName, HSTRING)>, protection: SocketProtectionLevel) -> Self {
        Self {
            target,
            protection,
            socket: OnceLock::new(),
            connected: OnceLock::new(),
        }
    }

    fn to_service(service: Option<&RfcommDeviceService>) -> Self {
        let target = service
            .ok_or_else(windows_core::Error::empty)
            .and_then(|s| Ok((s.ConnectionHostName()?, s.ConnectionServiceName()?)));
        Self::new(
            target,
            SocketProtectionLevel::BluetoothEncryptionAllowNullAuthentication,
        )
    }

    fn try_connect(&self, stop: &StopToken) -> windows_core::Result<()> {
        let (host, service) = self.target.as_ref().map_err(Clone::clone)?;
        let socket = StreamSocket::new()?;
        let _ = self.socket.set(socket.clone());
        wait(
            &socket.ConnectWithProtectionLevelAsync(host, service, self.protection)?,
            stop,
        )?;
        let reader = DataReader::CreateDataReader(&socket.InputStream()?)?;
        reader.SetInputStreamOptions(InputStreamOptions::Partial)?;
        let writer = DataWriter::CreateDataWriter(&socket.OutputStream()?)?;
        let _ = self.connected.set(Connected { reader, writer });
        Ok(())
    }

    fn connected(&self) -> windows_core::Result<&Connected> {
        self.connected.get().ok_or_else(windows_core::Error::empty)
    }

    fn try_read(&self, stop: &StopToken) -> windows_core::Result<Vec<u8>> {
        let reader = &self.connected()?.reader;
        // A stop leaves the read to `close`: cancelling it could touch what is still being written.
        let count = wait_or_leave(&reader.LoadAsync(READ_CHUNK)?.cast::<IAsyncOperation<u32>>()?, stop)?;
        let mut data = vec![0u8; count as usize];
        if !data.is_empty() {
            reader.ReadBytes(&mut data)?;
        }
        Ok(data)
    }

    fn try_write(&self, data: &[u8], stop: &StopToken) -> windows_core::Result<()> {
        let writer = &self.connected()?.writer;
        writer.WriteBytes(data)?;
        wait(&writer.StoreAsync()?.cast::<IAsyncOperation<u32>>()?, stop)?;
        Ok(())
    }
}

impl DlcSocket for Socket {
    fn connect(&self, stop: &StopToken) -> Result<(), String> {
        self.try_connect(stop).map_err(|error| error_text(&error))
    }
    fn read(&self, stop: &StopToken) -> Result<Vec<u8>, String> {
        self.try_read(stop).map_err(|error| error_text(&error))
    }
    fn write(&self, data: &[u8], stop: &StopToken) -> Result<(), String> {
        self.try_write(data, stop).map_err(|error| error_text(&error))
    }
    fn close(&self) {
        if let Some(socket) = self.socket.get() {
            let _ = socket.Close(); // ends a pending connect, read or write
        }
    }
}

// --- Pairing -------------------------------------------------------------------------------------

/// Windows' ceremony as the core knows it; one it does not know is played as a plain confirmation.
fn pairing_kind(kind: DevicePairingKinds) -> PairingKind {
    match kind {
        DevicePairingKinds::DisplayPin => PairingKind::DisplayPin,
        DevicePairingKinds::ProvidePin => PairingKind::ProvidePin,
        DevicePairingKinds::ConfirmPinMatch => PairingKind::ConfirmPinMatch,
        _ => PairingKind::ConfirmOnly,
    }
}

fn is_paired(status: DevicePairingResultStatus) -> bool {
    matches!(
        status,
        DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired
    )
}

/// Windows' request: completed with or without an answer, at the latest when it is dropped.
struct Request {
    address: u64,
    args: DevicePairingRequestedEventArgs,
    deferral: Deferral,
}

impl Question for Request {
    fn answer(self: Box<Self>, answer: WindowsAnswer) {
        let accepted = match answer {
            WindowsAnswer::Accept => self.args.Accept(),
            WindowsAnswer::AcceptWithPin(pin) => {
                self.args.AcceptWithPin(&HSTRING::from(&*String::from_utf8_lossy(&pin)))
            }
            WindowsAnswer::Decline => Ok(()),
        };
        // In the C++ the exception skipped the deferral, and Windows waited for it. Completed
        // without an answer, the pairing fails and Android hears of it.
        if let Err(error) = accepted {
            log(&format!(
                "pairing {:012X}: Windows does not take the answer: {}",
                self.address,
                error_text(&error)
            ));
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        let _ = self.deferral.Complete();
    }
}

/// Windows' pairing under way.
struct Pairing {
    custom: DeviceInformationCustomPairing,
    requested: i64,
    operation: IAsyncOperation<DevicePairingResult>,
}

// --- The device ----------------------------------------------------------------------------------

struct Peer {
    address: u64,
    device: BluetoothDevice,
    events: Callback<PairingEvent>,
    stop: StopToken,
    services: Vec<RfcommDeviceService>,
    pairing: Option<Pairing>,
}

impl Peer {
    fn windows_pairing(&self) -> windows_core::Result<DeviceInformationPairing> {
        self.device.DeviceInformation()?.Pairing()
    }

    /// The services as Windows has them in its cache, else from the device.
    fn read_services(&self) -> windows_core::Result<Vec<RfcommDeviceService>> {
        let ask = |mode| wait(&self.device.GetRfcommServicesWithCacheModeAsync(mode)?, &self.stop);
        let mut result = ask(BluetoothCacheMode::Cached)?;
        if result.Error()? != BluetoothError::Success || result.Services()?.Size()? == 0 {
            log(&format!(
                "sdp {:012X}: no records in Windows' cache, asking the device",
                self.address
            ));
            result = ask(BluetoothCacheMode::Uncached)?;
        }
        let error = result.Error()?;
        if error != BluetoothError::Success {
            log(&format!(
                "sdp {:012X}: Windows cannot read the services (error {})",
                self.address, error.0
            ));
        }
        Ok(result.Services()?.into_iter().collect())
    }

    /// A service's raw SDP attributes.
    fn attributes(&self, service: &RfcommDeviceService) -> windows_core::Result<Vec<(u32, Vec<u8>)>> {
        let operation = service.GetSdpRawAttributesWithCacheModeAsync(BluetoothCacheMode::Cached)?;
        wait(&operation, &self.stop)?
            .into_iter()
            .map(|attribute| Ok((attribute.Key()?, bytes_of(&attribute.Value()?)?)))
            .collect()
    }

    fn describe(&self, service: &RfcommDeviceService) -> windows_core::Result<RfcommService> {
        let uuid = service.ServiceId()?.Uuid()?.to_u128().to_be_bytes();
        // Nobody asks for the attributes of a service that stays with Windows. Without them (an
        // error) the record is rebuilt from the service's ID.
        let attributes = if kept_by_windows(&uuid) {
            None
        } else {
            self.attributes(service).ok()
        };
        Ok(RfcommService { uuid, attributes })
    }

    fn try_start_pairing(&mut self) -> windows_core::Result<()> {
        let custom = self.windows_pairing()?.Custom()?;
        let (address, events) = (self.address, Arc::clone(&self.events));
        type Requested = TypedEventHandler<DeviceInformationCustomPairing, DevicePairingRequestedEventArgs>;
        let requested = custom.PairingRequested(&Requested::new(move |_, args| {
            let args = args.ok()?;
            let question = Box::new(Request {
                address,
                args: args.clone(),
                deferral: args.GetDeferral()?,
            });
            events(PairingEvent::Request {
                kind: pairing_kind(args.PairingKind()?),
                pin: args.Pin()?.to_string_lossy(),
                question,
            });
            Ok(())
        }))?;
        let operation = custom.PairAsync(
            DevicePairingKinds::ConfirmOnly
                | DevicePairingKinds::DisplayPin
                | DevicePairingKinds::ProvidePin
                | DevicePairingKinds::ConfirmPinMatch,
        );
        let operation = operation.inspect_err(|_| {
            let _ = custom.RemovePairingRequested(requested);
        })?;
        let events = Arc::clone(&self.events);
        self.pairing = Some(Pairing {
            custom,
            requested,
            operation: operation.clone(),
        });
        operation.when(move |result| {
            let status = result.and_then(|result| result.Status());
            if let Ok(status) = status {
                log(&format!("pairing {address:012X}: Windows pairing result {}", status.0));
            }
            events(PairingEvent::Done(status.is_ok_and(is_paired)));
        })
    }
}

impl ClassicPeer for Peer {
    fn services(&mut self) -> Vec<RfcommService> {
        let services = self.read_services().unwrap_or_else(|error| {
            log(&format!(
                "sdp {:012X}: cannot read the services: {}",
                self.address,
                error_text(&error)
            ));
            Vec::new()
        });
        let mut described = Vec::new();
        for service in services {
            // One that Windows cannot even name is left out; the others keep their place in both lists.
            if let Ok(description) = self.describe(&service) {
                described.push(description);
                self.services.push(service);
            }
        }
        described
    }

    fn socket(&mut self, index: usize) -> Arc<dyn DlcSocket> {
        Arc::new(Socket::to_service(self.services.get(index)))
    }

    fn paired(&mut self) -> bool {
        self.windows_pairing().and_then(|p| p.IsPaired()).unwrap_or(false)
    }

    fn can_pair(&mut self) -> bool {
        // When Windows cannot say, the attempt shows it: "cannot" would count as paired.
        self.windows_pairing().and_then(|p| p.CanPair()).unwrap_or(true)
    }

    fn start_pairing(&mut self) {
        if let Err(error) = self.try_start_pairing() {
            // The C++ left Android waiting for an answer here.
            log(&format!(
                "pairing {:012X}: Windows cannot pair: {}",
                self.address,
                error_text(&error)
            ));
            self.end_pairing(true);
            (self.events)(PairingEvent::Done(false));
        }
    }

    fn end_pairing(&mut self, cancel: bool) {
        if let Some(pairing) = self.pairing.take() {
            if cancel {
                pairing.operation.cancel();
            }
            let _ = pairing.custom.RemovePairingRequested(pairing.requested);
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.end_pairing(true);
        let _ = self.device.Close();
    }
}

/// Finds the device in Windows (`ClassicLink::Connect`).
pub(super) fn connect(
    address: u64,
    events: Callback<PairingEvent>,
    stop: &StopToken,
) -> Result<Box<dyn ClassicPeer>, u8> {
    let found = find(address, stop).and_then(|device| match device {
        Some(device) => Ok(Some((device.Name()?.to_string_lossy(), device))),
        None => Ok(None),
    });
    match found {
        Ok(Some((name, device))) => {
            log(&format!("classic {address:012X}: \"{name}\""));
            Ok(Box::new(Peer {
                address,
                device,
                events,
                stop: stop.clone(),
                services: Vec::new(),
                pairing: None,
            }))
        }
        Ok(None) => {
            log(&format!("classic {address:012X}: Windows does not know the device"));
            Err(CLASSIC_FAILED)
        }
        Err(error) => {
            log(&format!(
                "classic {address:012X}: cannot reach the device: {}",
                error_text(&error)
            ));
            Err(CLASSIC_FAILED)
        }
    }
}

fn find(address: u64, stop: &StopToken) -> windows_core::Result<Option<BluetoothDevice>> {
    non_null(wait(&BluetoothDevice::FromBluetoothAddressAsync(address)?, stop))
}

/// The name Windows knows for a classic device, empty when it knows none
/// (`ClassicLink::WindowsName`).
pub(super) fn windows_name(address: u64, stop: &StopToken) -> String {
    let Ok(Some(device)) = find(address, stop) else {
        return String::new();
    };
    let name = device.Name().map(|name| name.to_string_lossy()).unwrap_or_default();
    let _ = device.Close();
    name
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use wsa_hyperv::StopSource;
    use wsa_win::com::ComApartment;

    #[test]
    fn ceremonies_and_results() {
        assert_eq!(pairing_kind(DevicePairingKinds::ConfirmOnly), PairingKind::ConfirmOnly);
        assert_eq!(pairing_kind(DevicePairingKinds::DisplayPin), PairingKind::DisplayPin);
        assert_eq!(pairing_kind(DevicePairingKinds::ProvidePin), PairingKind::ProvidePin);
        assert_eq!(
            pairing_kind(DevicePairingKinds::ConfirmPinMatch),
            PairingKind::ConfirmPinMatch
        );
        assert_eq!(
            pairing_kind(DevicePairingKinds::ProvidePasswordCredential),
            PairingKind::ConfirmOnly
        );
        assert!(is_paired(DevicePairingResultStatus::Paired));
        assert!(is_paired(DevicePairingResultStatus::AlreadyPaired));
        assert!(!is_paired(DevicePairingResultStatus::RejectedByHandler));
    }

    /// The `StreamSocket` code over TCP loopback.
    #[test]
    fn a_socket_connects_reads_writes_and_stops() {
        let _com = ComApartment::mta();
        let never = StopToken::never();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let target = || Ok((HostName::CreateHostName(&"127.0.0.1".into())?, HSTRING::from(&port)));
        let socket = Socket::new(target(), SocketProtectionLevel::PlainSocket);
        assert!(socket.read(&never).is_err(), "not connected yet");
        socket.connect(&never).unwrap();
        let (mut device, _) = listener.accept().unwrap();

        socket.write(b"to the device", &never).unwrap();
        let mut got = [0u8; 13];
        device.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"to the device");
        device.write_all(b"hello").unwrap();
        assert_eq!(socket.read(&never).unwrap(), b"hello"); // at once, not a full chunk
        drop(device);
        assert!(matches!(socket.read(&never), Ok(data) if data.is_empty()));
        socket.close();

        // After a stopped read Android's last bytes still go out, then the device sees the end.
        let stop = StopSource::new();
        let socket = Socket::new(target(), SocketProtectionLevel::PlainSocket);
        socket.connect(&never).unwrap();
        let (mut device, _) = listener.accept().unwrap();
        std::thread::scope(|scope| {
            let reading = scope.spawn(|| socket.read(&stop.token()));
            std::thread::sleep(std::time::Duration::from_millis(50));
            stop.request_stop();
            assert!(reading.join().unwrap().is_err());
        });
        socket.write(b"bye", &never).unwrap();
        socket.close();
        let mut got = Vec::new();
        device.read_to_end(&mut got).unwrap();
        assert_eq!(got, b"bye");

        let nowhere = Socket::to_service(None);
        assert!(nowhere.connect(&never).is_err());
        nowhere.close();
    }
}
