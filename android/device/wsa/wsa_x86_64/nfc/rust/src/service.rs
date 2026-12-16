// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `android.hardware.nfc.INfc/default`, over [`crate::hal`].

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use android_hardware_nfc::aidl::android::hardware::nfc::{
    INfc::{BnNfc, INfc},
    INfcClientCallback::INfcClientCallback,
    NfcCloseType::NfcCloseType,
    NfcConfig::NfcConfig,
    NfcEvent::NfcEvent,
    NfcStatus::NfcStatus,
    PresenceCheckAlgorithm::PresenceCheckAlgorithm,
    ProtocolDiscoveryConfig::ProtocolDiscoveryConfig,
};
use binder::{BinderFeatures, DeathRecipient, IBinder, Interface, ProcessState, Strong};
use wsa_guest::socket::Socket;
use wsa_guest::{errno, vsock};
use wsa_nci::controller::MAX_APDU;
use wsa_nci::framing::PORT;

use crate::hal::{Callbacks, Event, Failed, Nfc, Worker};

/// The NFC stack's callbacks, and the notification of its death while they are held.
struct Client {
    callbacks: Strong<dyn INfcClientCallback>,
    death: Mutex<Option<DeathRecipient>>,
}

impl Callbacks for Client {
    fn watch(&self, died: Box<dyn Fn() + Send + Sync>) {
        let mut recipient = DeathRecipient::new(died);
        // Dead already: telling it fails, which is noticed.
        let _ = self.callbacks.as_binder().link_to_death(&mut recipient);
        *self.death.lock().unwrap_or_else(PoisonError::into_inner) = Some(recipient);
    }

    fn send_data(&self, packet: &[u8]) -> bool {
        self.callbacks.sendData(packet).is_ok()
    }

    fn send_event(&self, event: Event) -> bool {
        let event = match event {
            Event::Opened => NfcEvent::OPEN_CPLT,
            Event::Closed => NfcEvent::CLOSE_CPLT,
            Event::PostInit => NfcEvent::POST_INIT_CPLT,
            Event::PreDiscover => NfcEvent::PRE_DISCOVER_CPLT,
        };
        self.callbacks.sendEvent(event, NfcStatus::OK).is_ok()
    }
}

struct Service {
    nfc: Arc<Nfc>,
    verbose: AtomicBool,
}

impl Interface for Service {}

fn failure(_: Failed) -> binder::Status {
    binder::Status::new_service_specific_error(NfcStatus::FAILED.0, None)
}

impl INfc for Service {
    fn open(&self, callback: &Strong<dyn INfcClientCallback>) -> binder::Result<()> {
        let client = Client {
            callbacks: callback.clone(),
            death: Mutex::new(None),
        };
        self.nfc.open(Box::new(client)).map_err(failure)
    }

    fn close(&self, _: NfcCloseType) -> binder::Result<()> {
        self.nfc.close().map_err(failure)
    }

    fn coreInitialized(&self) -> binder::Result<()> {
        self.nfc.core_initialized().map_err(failure)
    }

    fn preDiscover(&self) -> binder::Result<()> {
        self.nfc.pre_discover().map_err(failure)
    }

    fn powerCycle(&self) -> binder::Result<()> {
        self.nfc.power_cycle().map_err(failure)
    }

    fn factoryReset(&self) -> binder::Result<()> {
        Ok(()) // no persistent controller state
    }

    fn getConfig(&self) -> binder::Result<NfcConfig> {
        Ok(NfcConfig {
            maxIsoDepTransceiveLength: MAX_APDU as i32,
            presenceCheckAlgorithm: PresenceCheckAlgorithm::ISO_DEP_NAK,
            nfaProprietaryCfg: ProtocolDiscoveryConfig {
                protocol18092Active: -1,
                protocolBPrime: -1,
                protocolDual: -1,
                protocol15693: -1,
                protocolKovio: -1,
                protocolMifare: -1,
                discoveryPollKovio: -1,
                discoveryPollBPrime: -1,
                discoveryListenBPrime: -1,
                protocolChineseId: -1,
            },
            ..NfcConfig::default()
        })
    }

    fn write(&self, data: &[u8]) -> binder::Result<i32> {
        self.nfc.write(data).map(|n| n as i32).map_err(failure)
    }

    fn setEnableVerboseLogging(&self, enable: bool) -> binder::Result<()> {
        self.verbose.store(enable, Ordering::Relaxed);
        Ok(())
    }

    fn isVerboseLoggingEnabled(&self) -> binder::Result<bool> {
        Ok(self.verbose.load(Ordering::Relaxed))
    }

    fn controlGranted(&self) -> binder::Result<NfcStatus> {
        Ok(NfcStatus::OK) // no vendor operations need to take control
    }
}

fn listen() -> Option<Socket> {
    // Not blocking: a connection can be gone again before it is accepted.
    let listener = vsock::listen(PORT, 1).and_then(|listener| listener.set_nonblocking().map(|()| listener));
    listener
        .map_err(|e| log::error!("Cannot listen on NFC vsock port: {}", errno::text(&e)))
        .ok()
}

/// The service; returns only when it cannot start.
pub fn run() -> ExitCode {
    wsa_guest::logger::init("android.hardware.nfc.wsa");
    ProcessState::set_thread_pool_max_thread_count(0);
    let (nfc, worker) = match Worker::new(Box::new(listen), vsock::accept_host) {
        Ok(hal) => hal,
        Err(e) => {
            log::error!("No socket pair: {}", errno::text(&e));
            return ExitCode::FAILURE;
        }
    };
    std::thread::spawn(move || worker.run());
    let service = Service {
        nfc,
        verbose: AtomicBool::new(false),
    };
    let service = BnNfc::new_binder(service, BinderFeatures::default());
    let instance = format!("{}/default", Service::get_descriptor());
    if let Err(e) = binder::add_service(&instance, service.as_binder()) {
        log::error!("Could not register {instance}: {e}");
        return ExitCode::FAILURE;
    }
    ProcessState::join_thread_pool();
    ExitCode::SUCCESS
}
