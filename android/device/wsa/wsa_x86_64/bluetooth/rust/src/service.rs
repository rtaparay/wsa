// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `android.hardware.bluetooth.IBluetoothHci/default`, over [`crate::hal`].

use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};

use android_hardware_bluetooth::aidl::android::hardware::bluetooth::{
    IBluetoothHci::{BnBluetoothHci, IBluetoothHci},
    IBluetoothHciCallbacks::IBluetoothHciCallbacks,
    Status::Status as HciStatus,
};
use binder::{BinderFeatures, DeathRecipient, ExceptionCode, IBinder, Interface, ProcessState, StatusCode, Strong};
use wsa_guest::{errno, property, vsock};
use wsa_proto::bluetooth::{PacketType, PORT};

use crate::hal::{Callbacks, Hal, Refused, Status};

/// The Bluetooth stack's callbacks, and the notification of its death while they are held.
struct Client {
    callbacks: Strong<dyn IBluetoothHciCallbacks>,
    death: Mutex<Option<DeathRecipient>>,
}

impl Callbacks for Client {
    fn watch(&self, died: Box<dyn Fn() + Send + Sync>) -> bool {
        let mut recipient = DeathRecipient::new(died);
        let linked = self.callbacks.as_binder().link_to_death(&mut recipient).is_ok();
        *self.death.lock().unwrap_or_else(PoisonError::into_inner) = Some(recipient);
        linked
    }

    fn initialization_complete(&self, status: Status) -> bool {
        let status = match status {
            Status::Success => HciStatus::SUCCESS,
            Status::AlreadyInitialized => HciStatus::ALREADY_INITIALIZED,
            Status::UnableToOpenInterface => HciStatus::UNABLE_TO_OPEN_INTERFACE,
        };
        self.callbacks.initializationComplete(status).is_ok()
    }

    fn received(&self, kind: PacketType, packet: &[u8]) {
        // A stack that cannot be told is dead: its death closes the HAL.
        let _ = match kind {
            PacketType::Event => self.callbacks.hciEventReceived(packet),
            PacketType::Acl => self.callbacks.aclDataReceived(packet),
            PacketType::Sco => self.callbacks.scoDataReceived(packet),
            PacketType::Iso => self.callbacks.isoDataReceived(packet),
            PacketType::Command => Ok(()),
        };
    }
}

struct Service(Arc<Hal>);

impl Interface for Service {}

impl IBluetoothHci for Service {
    fn initialize(&self, callback: &Strong<dyn IBluetoothHciCallbacks>) -> binder::Result<()> {
        let client = Client {
            callbacks: callback.clone(),
            death: Mutex::new(None),
        };
        self.0.initialize(Arc::new(client)).map_err(status)
    }

    fn close(&self) -> binder::Result<()> {
        self.0.close();
        Ok(())
    }

    fn sendHciCommand(&self, command: &[u8]) -> binder::Result<()> {
        self.0.send(PacketType::Command, command).map_err(status)
    }

    fn sendAclData(&self, data: &[u8]) -> binder::Result<()> {
        self.0.send(PacketType::Acl, data).map_err(status)
    }

    fn sendScoData(&self, data: &[u8]) -> binder::Result<()> {
        self.0.send(PacketType::Sco, data).map_err(status)
    }

    fn sendIsoData(&self, data: &[u8]) -> binder::Result<()> {
        self.0.send(PacketType::Iso, data).map_err(status)
    }
}

fn status(refused: Refused) -> binder::Status {
    match refused {
        Refused::Empty => ExceptionCode::ILLEGAL_ARGUMENT.into(),
        Refused::NotOpen => ExceptionCode::ILLEGAL_STATE.into(),
        Refused::ClientGone => binder::Status::new_service_specific_error(StatusCode::FAILED_TRANSACTION as i32, None),
    }
}

fn set_property(name: &str, value: &str) {
    if let Err(e) = property::set(name, value) {
        log::error!("{name}: {}", errno::text(&e));
    }
}

/// The service; returns only when it cannot start.
pub fn run() -> ExitCode {
    wsa_guest::logger::init("android.hardware.bluetooth.service.wsa");
    log::info!("Bluetooth HAL starting");
    ProcessState::set_thread_pool_max_thread_count(0);
    let hal = match Hal::new(set_property) {
        Ok(hal) => hal,
        Err(e) => {
            log::error!("No socket pair: {}", errno::text(&e));
            return ExitCode::FAILURE;
        }
    };
    let serving = hal.clone();
    // Lives as long as the process.
    std::thread::spawn(move || match vsock::listen(PORT, 1) {
        Ok(listener) => serving.serve(&listener, vsock::accept_host),
        Err(e) => log::error!("Cannot listen on vsock port {PORT:#010x}: {}", errno::text(&e)),
    });
    let service = BnBluetoothHci::new_binder(Service(hal), BinderFeatures::default());
    let instance = format!("{}/default", Service::get_descriptor());
    if let Err(e) = binder::add_service(&instance, service.as_binder()) {
        log::error!("Could not register {instance}: {e}");
        return ExitCode::FAILURE;
    }
    ProcessState::join_thread_pool();
    ExitCode::SUCCESS
}
