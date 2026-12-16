// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! `android.hardware.biometrics.fingerprint.IFingerprint/default`, over [`crate::session`].

use std::process::ExitCode;
use std::sync::Arc;

use android_hardware_biometrics_common::aidl::android::hardware::biometrics::common::{
    CommonProps::CommonProps,
    ComponentInfo::ComponentInfo,
    DisplayState::DisplayState,
    ICancellationSignal::{BnCancellationSignal, ICancellationSignal},
    OperationContext::OperationContext,
    OperationReason::OperationReason,
    SensorStrength::SensorStrength,
};
use android_hardware_biometrics_fingerprint::aidl::android::hardware::biometrics::fingerprint::{
    Error::Error as HalError,
    FingerprintSensorType::FingerprintSensorType,
    IFingerprint::{BnFingerprint, IFingerprint},
    ISession::{BnSession, ISession},
    ISessionCallback::ISessionCallback,
    PointerContext::PointerContext,
    SensorLocation::SensorLocation,
    SensorProps::SensorProps,
};
use android_hardware_keymaster::aidl::android::hardware::keymaster::{
    HardwareAuthToken::HardwareAuthToken, HardwareAuthenticatorType::HardwareAuthenticatorType, Timestamp::Timestamp,
};
use binder::{BinderFeatures, Interface, ProcessState, Strong};
use wsa_guest::{errno, property, vsock};
use wsa_proto::hello::PORT;

use crate::link::HelloLink;
use crate::session::{Cancellation, Error, Session, System, Told};

struct Cancel(Cancellation);

impl Interface for Cancel {}

impl ICancellationSignal for Cancel {
    fn cancel(&self) -> binder::Result<()> {
        self.0.cancel();
        Ok(())
    }
}

type Signal = binder::Result<Strong<dyn ICancellationSignal>>;

fn signal(cancellation: Cancellation) -> Signal {
    Ok(BnCancellationSignal::new_binder(
        Cancel(cancellation),
        BinderFeatures::default(),
    ))
}

/// The lock screen listens while it is not shown (`Shared::wait_for_lock_screen`).
fn waits_for_lock_screen(context: &OperationContext) -> bool {
    context.reason == OperationReason::KEYGUARD && context.displayState != DisplayState::LOCKSCREEN
}

/// A framework that cannot be told is dead: nothing to do about it.
fn tell(callback: &dyn ISessionCallback, told: Told) {
    let _ = match told {
        Told::ChallengeGenerated(challenge) => callback.onChallengeGenerated(challenge),
        Told::ChallengeRevoked(challenge) => callback.onChallengeRevoked(challenge),
        Told::Error(error) => {
            let error = match error {
                Error::Unavailable => HalError::HW_UNAVAILABLE,
                Error::UnableToProcess => HalError::UNABLE_TO_PROCESS,
                Error::Canceled => HalError::CANCELED,
            };
            callback.onError(error, 0)
        }
        Told::Enrolled(id) => callback.onEnrollmentProgress(id, 0),
        Told::Authenticated(id, token) => {
            let token = HardwareAuthToken {
                challenge: token.challenge,
                userId: token.user,
                authenticatorId: token.authenticator,
                authenticatorType: HardwareAuthenticatorType::FINGERPRINT,
                timestamp: Timestamp {
                    milliSeconds: token.timestamp,
                },
                mac: Vec::new(),
            };
            callback.onAuthenticationSucceeded(id, &token)
        }
        Told::NotAuthenticated => callback.onAuthenticationFailed(),
        Told::LockoutCleared => callback.onLockoutCleared(),
        Told::Enrollments(ids) => callback.onEnrollmentsEnumerated(&ids),
        Told::Removed(ids) => callback.onEnrollmentsRemoved(&ids),
        Told::Authenticator(id) => callback.onAuthenticatorIdRetrieved(id),
        Told::Invalidated(id) => callback.onAuthenticatorIdInvalidated(id),
        Told::Closed => callback.onSessionClosed(),
    };
}

struct SessionService(Session);

impl Interface for SessionService {}

impl ISession for SessionService {
    fn generateChallenge(&self) -> binder::Result<()> {
        self.0.generate_challenge();
        Ok(())
    }

    fn revokeChallenge(&self, challenge: i64) -> binder::Result<()> {
        self.0.revoke_challenge(challenge);
        Ok(())
    }

    fn enroll(&self, _: &HardwareAuthToken) -> Signal {
        signal(self.0.enroll())
    }

    fn authenticate(&self, operation: i64) -> Signal {
        signal(self.0.authenticate(operation, false))
    }

    fn detectInteraction(&self) -> Signal {
        signal(self.0.detect_interaction())
    }

    fn enumerateEnrollments(&self) -> binder::Result<()> {
        self.0.enumerate_enrollments();
        Ok(())
    }

    fn removeEnrollments(&self, ids: &[i32]) -> binder::Result<()> {
        self.0.remove_enrollments(ids);
        Ok(())
    }

    fn getAuthenticatorId(&self) -> binder::Result<()> {
        self.0.get_authenticator_id();
        Ok(())
    }

    fn invalidateAuthenticatorId(&self) -> binder::Result<()> {
        self.0.invalidate_authenticator_id();
        Ok(())
    }

    fn resetLockout(&self, _: &HardwareAuthToken) -> binder::Result<()> {
        self.0.reset_lockout();
        Ok(())
    }

    fn close(&self) -> binder::Result<()> {
        self.0.close();
        Ok(())
    }

    fn onPointerDown(&self, _: i32, _: i32, _: i32, _: f32, _: f32) -> binder::Result<()> {
        Ok(())
    }

    fn onPointerUp(&self, _: i32) -> binder::Result<()> {
        Ok(())
    }

    fn onUiReady(&self) -> binder::Result<()> {
        Ok(())
    }

    fn authenticateWithContext(&self, operation: i64, context: &OperationContext) -> Signal {
        log::info!(
            "authenticate: reason {}, display state {}",
            context.reason.0,
            context.displayState.0
        );
        signal(self.0.authenticate(operation, waits_for_lock_screen(context)))
    }

    fn enrollWithContext(&self, token: &HardwareAuthToken, _: &OperationContext) -> Signal {
        self.enroll(token)
    }

    fn detectInteractionWithContext(&self, _: &OperationContext) -> Signal {
        self.detectInteraction()
    }

    fn onPointerDownWithContext(&self, _: &PointerContext) -> binder::Result<()> {
        Ok(())
    }

    fn onPointerUpWithContext(&self, _: &PointerContext) -> binder::Result<()> {
        Ok(())
    }

    fn onContextChanged(&self, context: &OperationContext) -> binder::Result<()> {
        if self.0.context_changed(waits_for_lock_screen(context)) {
            log::info!(
                "context changed: reason {}, display state {}",
                context.reason.0,
                context.displayState.0
            );
        }
        Ok(())
    }

    fn onPointerCancelWithContext(&self, _: &PointerContext) -> binder::Result<()> {
        Ok(())
    }

    fn setIgnoreDisplayTouches(&self, _: bool) -> binder::Result<()> {
        Ok(())
    }
}

struct Service(Arc<HelloLink>);

impl Interface for Service {}

impl IFingerprint for Service {
    fn getSensorProps(&self) -> binder::Result<Vec<SensorProps>> {
        let hardware = ComponentInfo {
            componentId: "windowsHello".into(),
            hardwareVersion: "WSA-Rust".into(),
            firmwareVersion: "Windows Hello".into(),
            ..ComponentInfo::default()
        };
        // WEAK: verified by Windows, not by an Android TEE (no KeyMint-bound keys).
        let common = CommonProps {
            sensorId: 1,
            sensorStrength: SensorStrength::WEAK,
            maxEnrollmentsPerUser: 1, // "Windows Hello"
            componentInfo: vec![hardware],
        };
        // It navigates, detects and lights nothing (the defaults).
        Ok(vec![SensorProps {
            commonProps: common,
            sensorType: FingerprintSensorType::REAR,
            sensorLocations: vec![SensorLocation::default()],
            ..SensorProps::default()
        }])
    }

    fn createSession(
        &self,
        _sensor: i32, // there is only one
        user: i32,
        callback: &Strong<dyn ISessionCallback>,
    ) -> binder::Result<Strong<dyn ISession>> {
        let callback = callback.clone();
        let tell = Box::new(move |told| tell(&*callback, told));
        let session = Session::new(user, tell, self.0.clone(), SYSTEM);
        Ok(BnSession::new_binder(
            SessionService(session),
            BinderFeatures::default(),
        ))
    }
}

const SYSTEM: System = System {
    get: property::get,
    set: set_property,
    now: monotonic_milliseconds,
};

fn set_property(name: &str, value: &str) -> bool {
    property::set(name, value).is_ok()
}

#[allow(unsafe_code)]
fn monotonic_milliseconds() -> i64 {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `now` is valid for writes; the clock always exists.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec * 1000 + now.tv_nsec / 1_000_000
}

/// The service; returns only when it cannot start.
pub fn run() -> ExitCode {
    wsa_guest::logger::init("android.hardware.biometrics.fingerprint.wsa");
    log::info!("WSA Windows Hello Fingerprint HAL starting");
    ProcessState::set_thread_pool_max_thread_count(0);
    let link = HelloLink::new(set_property);
    let serving = link.clone();
    // Lives as long as the process.
    std::thread::spawn(move || match vsock::listen(PORT, 1) {
        Ok(listener) => serving.serve(&listener, vsock::accept_host),
        Err(e) => log::error!("Cannot listen on vsock port {PORT:#010x}: {}", errno::text(&e)),
    });
    let service = BnFingerprint::new_binder(Service(link), BinderFeatures::default());
    let instance = format!("{}/default", Service::get_descriptor());
    if let Err(e) = binder::add_service(&instance, service.as_binder()) {
        log::error!("Could not register {instance}: {e}");
        return ExitCode::FAILURE;
    }
    ProcessState::join_thread_pool();
    ExitCode::SUCCESS
}
