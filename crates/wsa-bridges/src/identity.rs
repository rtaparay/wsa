// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The installation's own identity in Android: a serial number (`ro.serialno`) of its own on every
//! PC and for every Windows user, so installations are not one device many times over. Port of
//! `legacy/src/host/Identity.{h,cpp}` (namespace `WN::Host`); the wire format is
//! [`wsa_proto::identity`].
//!
//! A random seed of 32 bytes, made once, stays in the user's settings protected by DPAPI
//! (`CryptProtectData`: only this Windows user on this PC reads it back), as the binary value
//! [`SEED_VALUE`] of the app's own key, `HKCU\Software\KVC\WSA` ([`wsa_win::settings::REG_KEY`];
//! the C++ used `...\WSA-Next`, so the Rust app is a device of its own). The serial number is
//! HMAC-SHA256(seed, label) written as 14 characters of 0-9 and A-Z without I and O, the way phone
//! serial numbers look. An uninstallation that keeps the Android data keeps the settings, and the
//! seed with them; "remove everything" deletes both.
//!
//! In Android, wsa-elevated listens on vsock "WSID" and keeps the number in
//! `persist.wsa.serialno`, from which init sets `ro.serialno`.
//!
//! | C++ | Rust |
//! |---|---|
//! | `DeviceSerial` | [`device_serial`] (cached), [`device_serial_in`] |
//! | `IdentityKey` | [`identity_key`], [`identity_key_in`] |
//! | `LoadSeed`, `Protect`, `Unprotect`, `Hmac` | `load_seed` and [`crate::crypto`] |
//! | `SerialText` | [`serial_text`] (pure) |
//! | `RunIdentity` | [`run`]; one connection: [`serve_identity`] |
use std::sync::{Mutex, PoisonError};

use wsa_hyperv::StopToken;
use wsa_proto::identity::{HOST_SERIAL_ALPHABET, Reply};
use wsa_win::settings::Store;

use crate::crypto::{hmac_sha256, protect, random, unprotect, wipe};
use crate::hooks::log;
use crate::io::{Duplex, read_exact, wait_for_end, write_all};

/// The DPAPI blob of the seed: `REG_BINARY` under the app's key.
pub const SEED_VALUE: &str = "IdentitySeed";
/// DPAPI's additional entropy. Kept as the C++ wrote it: a cryptographic input, not a name shown
/// anywhere (the seed and its key are the Rust app's own anyway).
const ENTROPY: &[u8] = b"WSA-Next device identity";
/// The HMAC message of the serial number; other numbers get labels of their own. Kept as the C++
/// wrote it (a cryptographic label).
pub const SERIAL_LABEL: &str = "WSA-Next serial number 1";

type Seed = [u8; 32];

/// The first use makes the seed: one maker at a time.
static SEED_LOCK: Mutex<()> = Mutex::new(());

/// 14 characters: 7 from each of the first two little-endian 64-bit words of the HMAC, in the
/// 34-character alphabet without I and O (34^7 < 2^64: a bias of no account) (`SerialText`).
#[must_use]
pub fn serial_text(mac: &[u8; 32]) -> String {
    let radix = HOST_SERIAL_ALPHABET.len() as u64;
    let mut serial = String::with_capacity(14);
    for word in 0..2 {
        let mut value = u64::from_le_bytes(mac[word * 8..word * 8 + 8].try_into().unwrap_or_default());
        for _ in 0..7 {
            serial.push(char::from(HOST_SERIAL_ALPHABET[(value % radix) as usize]));
            value /= radix;
        }
    }
    serial
}

/// `LoadSeed`: the seed DPAPI keeps for this user in `store`; made and stored the first time
/// (`make`). A stored blob this user cannot open (settings copied from another PC or user) is
/// replaced: that is another device.
fn load_seed(store: &Store, make: bool) -> Option<Seed> {
    if let Some(stored) = store.read_binary(SEED_VALUE).filter(|b| !b.is_empty()) {
        if let Some(mut plain) = unprotect(&stored, ENTROPY) {
            let seed: Option<Seed> = plain.as_slice().try_into().ok();
            wipe(&mut plain);
            if seed.is_some() {
                return seed;
            }
        }
        if !make {
            return None;
        }
        log!("identity: the stored seed belongs to another Windows user or PC, a new one is made");
    }
    if !make {
        return None;
    }
    let mut seed: Seed = random()?;
    let description = format!("{} device identity", crate::PRODUCT);
    let blob = protect(&seed, &description, ENTROPY);
    if blob.as_ref().is_none_or(|b| store.write_binary(SEED_VALUE, b).is_err()) {
        wipe(&mut seed);
        return None; // a seed that is not kept would give another number at every start
    }
    log!("identity: a new device seed was made for this Windows user (DPAPI)");
    Some(seed)
}

/// This installation's serial number with the seed in `store`; empty when DPAPI or the random
/// generator fails, or (`make` false) when there is no seed yet. Not cached.
#[must_use]
pub fn device_serial_in(store: &Store, make: bool) -> String {
    let _guard = SEED_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(mut seed) = load_seed(store, make) else {
        return String::new();
    };
    let serial = hmac_sha256(&seed, SERIAL_LABEL.as_bytes()).map(|mac| serial_text(&mac));
    wipe(&mut seed);
    serial.unwrap_or_default()
}

/// This installation's serial number (`DeviceSerial`), kept once known; empty when DPAPI or the
/// random generator fails. `make`: make and store the seed when there is none yet (the background
/// host); false only reads (`status`, which must not leave settings behind after a total removal).
#[must_use]
pub fn device_serial(make: bool) -> String {
    static SERIAL: Mutex<String> = Mutex::new(String::new());
    let mut cached = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
    if cached.is_empty() {
        *cached = device_serial_in(&Store::user(), make);
    }
    cached.clone()
}

/// Another secret of this installation: HMAC-SHA256(seed in `store`, `label`), the seed made when
/// there is none. `None` when DPAPI fails.
#[must_use]
pub fn identity_key_in(store: &Store, label: &str) -> Option<[u8; 32]> {
    let _guard = SEED_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let mut seed = load_seed(store, true)?;
    let key = hmac_sha256(&seed, label.as_bytes());
    wipe(&mut seed);
    key
}

/// [`identity_key_in`] the app's settings (`IdentityKey`; the Android drive's password and SID
/// come from it).
#[must_use]
pub fn identity_key(label: &str) -> Option<[u8; 32]> {
    identity_key_in(&Store::user(), label)
}

/// One connection to wsa-elevated: the magic, the number's length and the number; its answer;
/// then the connection is kept until Android or a stop ends it (a session that ended would be
/// connected again at once).
pub fn serve_identity<D: Duplex + ?Sized>(socket: &D, serial: &str) {
    let mut message = [0u8; 5 + wsa_proto::identity::MAX_LEN];
    let Ok(n) = wsa_proto::identity::encode(serial, &mut message) else {
        return;
    };
    let mut reply = [0u8; 1];
    if !write_all(socket, &message[..n]) || !read_exact(socket, &mut reply) {
        return;
    }
    if reply[0] != Reply::Stored.raw() {
        log!("identity: Android refused the serial number");
    }
    wait_for_end(socket);
}

/// Hands the serial number to Android at every start of WSA, until `stop` (`RunIdentity`).
pub fn run(stop: &StopToken) {
    let serial = device_serial(true);
    if serial.is_empty() {
        log!("identity: no serial number for Android (DPAPI or the random generator failed)");
        return;
    }
    wsa_hyperv::serve(
        wsa_proto::identity::PORT,
        "Android identity",
        |socket, _| serve_identity(socket, &serial),
        stop,
    );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::io::test_support::pair;
    use wsa_win::handle::RegRoot;

    /// A throwaway settings key of this test process, removed on drop.
    pub(crate) struct TestStore(pub(crate) Store);

    impl TestStore {
        pub(crate) fn new(tag: &str) -> Self {
            Self(Store::new(
                RegRoot::CurrentUser,
                &format!(r"Software\KVC\WSA-Test-bridges-{tag}-{}", std::process::id()),
            ))
        }
    }

    impl Drop for TestStore {
        fn drop(&mut self) {
            self.0.remove_key();
        }
    }

    #[test]
    fn serial_text_uses_the_alphabet() {
        assert_eq!(serial_text(&[0; 32]), "00000000000000");
        let mut mac = [0u8; 32];
        mac[0] = 35; // 35 = 1*34 + 1
        assert_eq!(&serial_text(&mac)[..3], "110");
        mac[8] = 33;
        assert_eq!(&serial_text(&mac)[7..8], "Z");
        let s = serial_text(&[0xFF; 32]);
        assert_eq!(s.len(), 14);
        assert!(wsa_proto::identity::is_valid(s.as_bytes()));
        assert!(!s.contains('I') && !s.contains('O'));
    }

    #[test]
    fn seed_is_made_once_and_gives_the_same_serial() {
        let store = TestStore::new("seed");
        assert_eq!(device_serial_in(&store.0, false), "", "reading makes nothing");
        assert!(!store.0.exists(SEED_VALUE));
        let serial = device_serial_in(&store.0, true);
        assert_eq!(serial.len(), 14);
        assert!(store.0.exists(SEED_VALUE));
        assert_eq!(device_serial_in(&store.0, false), serial);
        assert_eq!(device_serial_in(&store.0, true), serial);
        let a = identity_key_in(&store.0, "A").unwrap();
        assert_eq!(identity_key_in(&store.0, "A").unwrap(), a);
        assert_ne!(identity_key_in(&store.0, "B").unwrap(), a);
    }

    #[test]
    fn a_seed_of_another_user_is_replaced() {
        let store = TestStore::new("foreign");
        store.0.write_binary(SEED_VALUE, b"not a DPAPI blob").unwrap();
        assert_eq!(device_serial_in(&store.0, false), "");
        let serial = device_serial_in(&store.0, true);
        assert_eq!(serial.len(), 14);
        assert_ne!(store.0.read_binary(SEED_VALUE).unwrap(), b"not a DPAPI blob");
    }

    #[test]
    fn serves_the_serial_and_waits_for_the_end() {
        let (host, android) = pair();
        std::thread::scope(|s| {
            let worker = s.spawn(|| serve_identity(&host, "R58N123ABCZ"));
            let mut message = [0u8; 16];
            assert!(read_exact(&android, &mut message));
            assert_eq!(wsa_proto::identity::decode(&message).unwrap(), ("R58N123ABCZ", 16));
            assert!(write_all(&android, b"E"));
            std::thread::sleep(std::time::Duration::from_millis(30));
            assert!(!worker.is_finished(), "kept open after the answer");
            android.shutdown_send();
            worker.join().unwrap();
        });
    }

    #[test]
    fn a_serial_the_daemon_refuses_is_not_sent() {
        let (host, android) = pair();
        serve_identity(&host, "abc");
        drop(host);
        let mut b = [0u8; 1];
        assert!(!read_exact(&android, &mut b));
    }
}
