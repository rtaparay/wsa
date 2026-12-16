// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::identity::tests::TestStore;
use crate::io::test_support::pair;
use std::cell::Cell;
use std::sync::atomic::AtomicUsize;

#[test]
fn digest_is_fnv1a_upper_hex() {
    assert_eq!(google_play_id_digest(""), "CBF29CE484222325");
    assert_eq!(google_play_id_digest("a"), "AF63DC4C8601EC8C"); // FNV-1a 64 of "a"
    assert_eq!(google_play_id_digest("3987654321012345678").len(), 16);
    assert_ne!(google_play_id_digest("1"), google_play_id_digest("2"));
}

struct FakeEnv {
    store: TestStore,
    icon: bool,
    notices: AtomicUsize,
    copied: Mutex<Vec<String>>,
    opened: Mutex<Vec<String>>,
}

impl RegistrationEnv for FakeEnv {
    fn store(&self) -> &Store {
        &self.store.0
    }
    fn notice(&self) -> bool {
        self.notices.fetch_add(1, Ordering::SeqCst);
        self.icon
    }
    fn copy_to_clipboard(&self, text: &str) -> bool {
        self.copied.lock().unwrap().push(text.into());
        true
    }
    fn open_in_browser(&self, url: &str) {
        self.opened.lock().unwrap().push(url.into());
    }
}

fn env(tag: &str, icon: bool) -> FakeEnv {
    FakeEnv {
        store: TestStore::new(tag),
        icon,
        notices: AtomicUsize::new(0),
        copied: Mutex::new(Vec::new()),
        opened: Mutex::new(Vec::new()),
    }
}

fn offer(id: &str) -> Vec<u8> {
    let mut buf = [0u8; 32];
    let n = wsa_proto::registration::encode_offer(id, &mut buf).unwrap();
    buf[..n].to_vec()
}

fn exchange(reg: &Registration, env: &FakeEnv, offers: &[&str]) -> Vec<u8> {
    let (host, android) = pair();
    std::thread::scope(|s| {
        let worker = s.spawn(|| reg.serve(&host, env));
        let mut replies = Vec::new();
        for id in offers {
            assert!(write_all(&android, &offer(id)));
            let mut r = [0u8; 1];
            assert!(read_exact(&android, &mut r));
            replies.push(r[0]);
        }
        android.shutdown_send();
        worker.join().unwrap();
        replies
    })
}

#[test]
fn offers_are_shown_once_then_done_after_registering() {
    let reg = Registration::new();
    let env = env("reg-shown", true);
    assert_eq!(exchange(&reg, &env, &["123", "123"]), b"SS");
    assert_eq!(env.notices.load(Ordering::SeqCst), 1, "shown once for the same ID");
    assert_eq!(reg.pending_id(), "123");
    assert_eq!(env.store.0.read(ID_SETTING, ""), google_play_id_digest("123"));
    assert_eq!(env.store.0.read_dword(ID_KNOWN_SETTING, 0), 1);
    assert!(reg.register_with_google(&env));
    assert_eq!(*env.copied.lock().unwrap(), ["123"]);
    assert_eq!(*env.opened.lock().unwrap(), [PAGE]);
    assert_eq!(env.store.0.read(REGISTERED_SETTING, ""), google_play_id_digest("123"));
    assert_eq!(exchange(&reg, &env, &["123"]), b"O", "registered before");
    // A new ID (Android's data reset) is offered again.
    assert_eq!(exchange(&reg, &env, &["456"]), b"S");
}

#[test]
fn without_an_icon_android_shows_its_own() {
    let reg = Registration::new();
    let env = env("reg-noicon", false);
    assert_eq!(exchange(&reg, &env, &["9"]), b"N");
}

#[test]
fn a_request_before_the_id_is_done_when_it_comes() {
    let reg = Registration::new();
    let env = env("reg-request", true);
    reg.request(&env);
    assert!(env.opened.lock().unwrap().is_empty(), "no ID yet");
    assert_eq!(exchange(&reg, &env, &["77"]), b"O");
    assert_eq!(*env.copied.lock().unwrap(), ["77"]);
    assert_eq!(env.notices.load(Ordering::SeqCst), 0);
    // Once is enough: the request does not stay.
    let reg2 = Registration::new();
    assert!(!reg2.register_with_google(&env));
}

#[test]
fn bad_offers_end_the_connection_without_a_reply() {
    let reg = Registration::new();
    let env = env("reg-bad", true);
    for bad in [&b"RGIX\x011"[..], b"RGID\x00", b"RGID\x15", b"RGID\x021a"] {
        let (host, android) = pair();
        let done = Cell::new(false);
        std::thread::scope(|s| {
            let worker = s.spawn(|| reg.serve(&host, &env));
            assert!(write_all(&android, bad));
            worker.join().unwrap();
            done.set(true);
        });
        assert!(done.get());
        drop(host);
        let mut r = [0u8; 1];
        assert!(!read_exact(&android, &mut r));
    }
}
