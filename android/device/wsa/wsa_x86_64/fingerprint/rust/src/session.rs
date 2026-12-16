// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What `ISession` does for an Android user (`WsaSession` in `WsaFingerprint.cpp`).

use std::fs::File;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use crate::link::{Answer, HelloLink, SetProperty};

/// "persist.wsa.fingerprint.u<user>": the user's enrollments, so that the framework finds them again
/// after a restart.
const STATE_PREFIX: &str = "persist.wsa.fingerprint.u";
/// The one template: "Windows Hello".
const TEMPLATE: i32 = 1;
const PROMPT: &str = "Android in WSA-Rust asks you to verify your identity";

/// `Error`, the ones this HAL reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// `HW_UNAVAILABLE`
    Unavailable,
    /// `UNABLE_TO_PROCESS`
    UnableToProcess,
    /// `CANCELED`
    Canceled,
}

/// `HardwareAuthToken` for the one type there is, `FINGERPRINT`, and without a MAC: no TEE can sign
/// it. The sensor is WEAK, so the framework never hands it to KeyMint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    /// The operation's ID.
    pub challenge: i64,
    /// The Android user.
    pub user: i64,
    /// Changes when the enrollments are invalidated.
    pub authenticator: i64,
    /// Milliseconds on the monotonic clock.
    pub timestamp: i64,
}

/// A call of `ISessionCallback`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Told {
    /// `onChallengeGenerated`
    ChallengeGenerated(i64),
    /// `onChallengeRevoked`
    ChallengeRevoked(i64),
    /// `onError`, without a vendor code
    Error(Error),
    /// `onEnrollmentProgress` of this template, with nothing remaining
    Enrolled(i32),
    /// `onAuthenticationSucceeded`
    Authenticated(i32, Token),
    /// `onAuthenticationFailed`
    NotAuthenticated,
    /// `onLockoutCleared`
    LockoutCleared,
    /// `onEnrollmentsEnumerated`
    Enrollments(Vec<i32>),
    /// `onEnrollmentsRemoved`
    Removed(Vec<i32>),
    /// `onAuthenticatorIdRetrieved`
    Authenticator(i64),
    /// `onAuthenticatorIdInvalidated`
    Invalidated(i64),
    /// `onSessionClosed`
    Closed,
}

/// The framework (`ISessionCallback`).
pub type Tell = Box<dyn Fn(Told) + Send + Sync>;

/// What the HAL asks of Android.
#[derive(Clone, Copy)]
pub struct System {
    /// A system property's value.
    pub get: fn(&str) -> Option<String>,
    /// Sets a system property; false when that failed.
    pub set: SetProperty,
    /// Milliseconds on the monotonic clock.
    pub now: fn() -> i64,
}

/// What the HAL remembers per Android user, kept as "<authenticator id>:<template>,<template>...".
#[derive(Clone, Debug, PartialEq, Eq)]
struct UserState {
    authenticator: i64,
    enrollments: Vec<i32>,
}

impl UserState {
    fn parse(text: &str) -> Self {
        let parsed = text.split_once(':').filter(|(_, ids)| !ids.contains(':'));
        let (authenticator, ids) = parsed.unwrap_or_default();
        Self {
            authenticator: authenticator
                .parse()
                .ok()
                .filter(|&id| id != 0)
                .unwrap_or_else(random_id),
            enrollments: ids
                .split(',')
                .filter_map(|id| id.parse().ok())
                .filter(|&id| id > 0)
                .collect(),
        }
    }

    fn text(&self) -> String {
        let ids: Vec<String> = self.enrollments.iter().map(i32::to_string).collect();
        format!("{}:{}", self.authenticator, ids.join(","))
    }
}

/// Never 0, which means none.
fn random_id() -> i64 {
    let mut bytes = [0; 8];
    File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .expect("random bytes");
    match i64::from_ne_bytes(bytes) {
        0 => 1,
        id => id,
    }
}

/// Ends the operation it was given for (`ICancellationSignal`).
#[derive(Clone)]
pub struct Cancellation {
    canceled: Arc<AtomicBool>,
    link: Arc<HelloLink>,
}

impl Cancellation {
    /// `cancel`: the Windows Hello dialog closes. Harmless once the operation has ended.
    pub fn cancel(&self) {
        if !self.canceled.swap(true, Ordering::SeqCst) {
            self.link.notify();
        }
    }
}

/// What an operation's thread needs of its session.
struct Shared {
    user: i32,
    tell: Tell,
    link: Arc<HelloLink>,
    system: System,
    state: Mutex<UserState>,
    /// The running authentication waits for the lock screen to be shown.
    ///
    /// The lock screen listens for a finger also while it is not shown: the screen is off or dozing
    /// (display state NO_UI, AOD, SCREENSAVER) or it is not known yet, so that a touch of the sensor
    /// wakes and unlocks a phone. A phone's sensor then waits silently for a finger; opening Windows
    /// Hello for it asked the person every time Android went to sleep (each 15 seconds without
    /// input, and whenever the last Android window closed). So the HAL waits too, and asks Windows
    /// only once the lock screen is shown. Apps (BiometricPrompt) are asked at once.
    wait_for_lock_screen: AtomicBool,
}

struct Operation {
    thread: JoinHandle<()>,
    cancellation: Cancellation,
}

/// One operation at a time. A new operation, `close` and the end of the session first cancel one
/// that is still running (the Windows Hello dialog closes) and then wait for it: the binder thread,
/// the only one, never waits for a person.
pub struct Session {
    shared: Arc<Shared>,
    operation: Mutex<Option<Operation>>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, UserState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn save(&self, state: &UserState) {
        if !(self.system.set)(&format!("{STATE_PREFIX}{}", self.user), &state.text()) {
            log::error!("Could not save the fingerprint state of user {}", self.user);
        }
    }

    fn tell(&self, told: Told) {
        (self.tell)(told);
    }

    /// Linking needs Windows Hello to be there, not a verification (every use is verified).
    fn enroll(&self) {
        if !self.link.available() {
            log::warn!("enroll: Windows Hello is not available");
            return self.tell(Told::Error(Error::Unavailable));
        }
        {
            let mut state = self.state();
            if !state.enrollments.contains(&TEMPLATE) {
                state.enrollments.push(TEMPLATE);
            }
            self.save(&state);
        }
        log::info!("enrolled: Windows Hello linked for user {}", self.user);
        self.tell(Told::Enrolled(TEMPLATE));
    }

    fn authenticate(&self, operation: i64, canceled: &AtomicBool) {
        let state = self.state().clone();
        if state.enrollments.is_empty() {
            return self.tell(Told::Error(Error::UnableToProcess));
        }
        if self.wait_for_lock_screen.load(Ordering::SeqCst) {
            log::info!("authenticate: the lock screen asks while it is not shown, waiting like a sensor");
            if !self.link.wait_while(canceled, &self.wait_for_lock_screen) {
                return self.tell(Told::Error(Error::Canceled));
            }
            log::info!("authenticate: the lock screen is shown, asking Windows Hello");
        }
        self.tell(match self.link.authenticate(PROMPT, canceled) {
            Answer::Canceled => Told::Error(Error::Canceled),
            Answer::Unavailable => Told::Error(Error::Unavailable),
            Answer::Failed => Told::NotAuthenticated,
            Answer::Verified => {
                let token = Token {
                    challenge: operation,
                    user: i64::from(self.user),
                    authenticator: state.authenticator,
                    timestamp: (self.system.now)(),
                };
                Told::Authenticated(TEMPLATE, token)
            }
        });
    }
}

impl Session {
    /// `IFingerprint.createSession`
    pub fn new(user: i32, tell: Tell, link: Arc<HelloLink>, system: System) -> Self {
        let saved = (system.get)(&format!("{STATE_PREFIX}{user}")).unwrap_or_default();
        let shared = Shared {
            user,
            tell,
            link,
            system,
            state: Mutex::new(UserState::parse(&saved)),
            wait_for_lock_screen: AtomicBool::new(false),
        };
        Self {
            shared: Arc::new(shared),
            operation: Mutex::new(None),
        }
    }

    /// Ends the running operation, if any.
    fn end_operation(&self) {
        let operation = self.operation.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(Operation { thread, cancellation }) = operation {
            cancellation.cancel();
            let _ = thread.join();
        }
    }

    fn start(&self, work: impl FnOnce(&Shared, &AtomicBool) + Send + 'static) -> Cancellation {
        self.end_operation();
        let cancellation = Cancellation {
            canceled: Arc::default(),
            link: self.shared.link.clone(),
        };
        let (shared, canceled) = (self.shared.clone(), cancellation.canceled.clone());
        let thread = thread::spawn(move || work(&shared, &canceled));
        let operation = Operation {
            thread,
            cancellation: cancellation.clone(),
        };
        *self.operation.lock().unwrap_or_else(PoisonError::into_inner) = Some(operation);
        cancellation
    }

    /// `generateChallenge`
    pub fn generate_challenge(&self) {
        self.shared.tell(Told::ChallengeGenerated(random_id()));
    }

    /// `revokeChallenge`
    pub fn revoke_challenge(&self, challenge: i64) {
        self.shared.tell(Told::ChallengeRevoked(challenge));
    }

    /// `enroll`
    pub fn enroll(&self) -> Cancellation {
        self.start(|shared, _| shared.enroll())
    }

    /// `authenticate`. With `wait_for_lock_screen`, Windows is asked once
    /// [`Session::context_changed`] says that the lock screen is shown.
    pub fn authenticate(&self, operation: i64, wait_for_lock_screen: bool) -> Cancellation {
        self.end_operation(); // first: the flag below belongs to the new one only
        self.shared
            .wait_for_lock_screen
            .store(wait_for_lock_screen, Ordering::SeqCst);
        self.start(move |shared, canceled| shared.authenticate(operation, canceled))
    }

    /// The running operation's context changed, e.g. the lock screen came up after the screen woke.
    /// True when that makes a difference.
    pub fn context_changed(&self, wait_for_lock_screen: bool) -> bool {
        let before = self
            .shared
            .wait_for_lock_screen
            .swap(wait_for_lock_screen, Ordering::SeqCst);
        if before != wait_for_lock_screen {
            self.shared.link.notify();
        }
        before != wait_for_lock_screen
    }

    /// `detectInteraction`: not supported (supportsDetectInteraction = false)
    pub fn detect_interaction(&self) -> Cancellation {
        self.shared.tell(Told::Error(Error::UnableToProcess));
        Cancellation {
            canceled: Arc::default(),
            link: self.shared.link.clone(),
        }
    }

    /// `enumerateEnrollments`
    pub fn enumerate_enrollments(&self) {
        let enrollments = self.shared.state().enrollments.clone();
        self.shared.tell(Told::Enrollments(enrollments));
    }

    /// `removeEnrollments`
    pub fn remove_enrollments(&self, ids: &[i32]) {
        {
            let mut state = self.shared.state();
            state.enrollments.retain(|id| !ids.contains(id));
            self.shared.save(&state);
        }
        self.shared.tell(Told::Removed(ids.to_vec()));
    }

    /// `getAuthenticatorId`
    pub fn get_authenticator_id(&self) {
        let id = self.shared.state().authenticator;
        self.shared.tell(Told::Authenticator(id));
    }

    /// `invalidateAuthenticatorId`
    pub fn invalidate_authenticator_id(&self) {
        let id = random_id();
        {
            let mut state = self.shared.state();
            state.authenticator = id;
            self.shared.save(&state);
        }
        self.shared.tell(Told::Invalidated(id));
    }

    /// `resetLockout`: Windows Hello keeps its own lockout
    pub fn reset_lockout(&self) {
        self.shared.tell(Told::LockoutCleared);
    }

    /// `close`
    pub fn close(&self) {
        self.end_operation();
        self.shared.tell(Told::Closed);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.end_operation();
    }
}

#[cfg(test)]
mod tests;
