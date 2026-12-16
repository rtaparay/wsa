// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::io::test_support::pair;
use std::sync::Condvar;
use wsa_9p::control::{LIST_MAGIC, decode_list, encode_result};

const VM: Guid = Guid {
    data1: 0x1234_5678,
    data2: 0x9ABC,
    data3: 0xDEF0,
    data4: [1, 2, 3, 4, 5, 6, 7, 8],
};

#[test]
fn request_payloads() {
    let init = init_payload(&VM, 0x5753_5039);
    assert_eq!(&init[..4], &[0x78, 0x56, 0x34, 0x12]);
    assert_eq!(&init[8..16], &[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(&init[16..], b"9PSW");
    assert_eq!(parse_init(&init), Some((VM, 0x5753_5039)));
    assert_eq!(parse_init(&init[..19]), None);
    let texts = texts_payload(&["wsa1", "C:\\Datos ñ"]);
    assert_eq!(texts.len(), (5 + 11) * 2);
    assert_eq!(parse_texts(&texts), ["wsa1", "C:\\Datos ñ"]);
    assert_eq!(parse_texts(&texts_payload(&["x"])[..2]), ["x"], "no NUL at the end");
    assert_eq!(parse_texts(&[b'a', 0, 0, 0, 0]), ["a"], "an odd last byte is ignored");
    assert!(parse_texts(&[]).is_empty());
    let request = encode_request(Op::Remove, &[1, 2]);
    assert_eq!(request, [3, 0, 0, 0, 2, 0, 0, 0, 1, 2]);
}

#[derive(Default)]
struct FakePlan9 {
    calls: Vec<String>,
}

impl Plan9 for FakePlan9 {
    fn init(&mut self, vm: &Guid, port: u32) -> i32 {
        self.calls.push(format!("init {:08x} {port:x}", vm.data1));
        0
    }
    fn resume(&mut self) -> i32 {
        self.calls.push("resume".into());
        0
    }
    fn add_share_path(&mut self, name: &str, path: &str, flags: u32) -> i32 {
        self.calls.push(format!("add {name} {path} {flags:#x}"));
        if path.contains("missing") {
            0x8007_0003_u32 as i32
        } else {
            0
        }
    }
    fn remove_share(&mut self, name: &str) -> i32 {
        self.calls.push(format!("remove {name}"));
        0
    }
    fn teardown(&mut self) -> i32 {
        self.calls.push("teardown".into());
        0
    }
}

fn answers(out: &[u8]) -> Vec<i32> {
    out.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes(*c)).collect()
}

#[test]
fn folders_server_loop() {
    let mut input = Vec::new();
    input.extend(encode_request(Op::Add, &texts_payload(&["wsa1", "C:\\"]))); // before Init
    input.extend(encode_request(Op::Init, &init_payload(&VM, 7)));
    input.extend(encode_request(Op::Init, &init_payload(&VM, 7))); // twice
    input.extend(encode_request(Op::Add, &texts_payload(&["wsa1", "C:\\"])));
    input.extend(encode_request(Op::Add, &texts_payload(&["wsa2", "D:\\missing"])));
    input.extend(encode_request(Op::Add, &texts_payload(&["only one"])));
    input.extend(encode_request(Op::Remove, &texts_payload(&["wsa1"])));
    input.extend([9, 0, 0, 0, 0, 0, 0, 0]); // unknown operation
    let mut fake = FakePlan9::default();
    let mut out = Vec::new();
    serve_requests(&input[..], &mut out, Ok(&mut fake));
    assert_eq!(
        answers(&out),
        [
            E_INVALIDARG,
            0,
            E_INVALIDARG,
            0,
            0x8007_0003_u32 as i32,
            E_INVALIDARG,
            0,
            E_INVALIDARG
        ]
    );
    assert_eq!(
        fake.calls,
        [
            "init 12345678 7",
            "resume",
            "add wsa1 C:\\ 0x20",
            "add wsa2 D:\\missing 0x20",
            "remove wsa1",
            "teardown"
        ]
    );
}

#[test]
fn folders_server_without_com_answers_the_error_and_stops_at_big_requests() {
    let mut input = encode_request(Op::Init, &init_payload(&VM, 7));
    input.extend([2, 0, 0, 0, 0x01, 0x00, 0x01, 0x00]); // 65537 bytes: too big
    input.extend(encode_request(Op::Init, &init_payload(&VM, 7)));
    let mut out = Vec::new();
    serve_requests(&input[..], &mut out, Err(0x8004_0154_u32 as i32));
    assert_eq!(answers(&out), [0x8004_0154_u32 as i32]);
}

#[derive(Default)]
struct FakeServer {
    calls: Mutex<Vec<String>>,
    exited: Mutex<bool>,
    exit: Condvar,
    fail_init: bool,
}

impl FakeServer {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl ShareServer for FakeServer {
    fn init(&self, vm: &Guid) -> i32 {
        self.calls.lock().unwrap().push(format!("init {:08x}", vm.data1));
        if self.fail_init { E_FAIL } else { 0 }
    }
    fn add(&self, name: &str, path: &str) -> i32 {
        self.calls.lock().unwrap().push(format!("add {name} {path}"));
        0
    }
    fn remove(&self, name: &str) -> i32 {
        self.calls.lock().unwrap().push(format!("remove {name}"));
        0
    }
    fn terminate(&self) {
        *self.exited.lock().unwrap() = true;
        self.exit.notify_all();
    }
    fn wait_exit(&self, cancel: &StopToken) -> bool {
        let mut exited = self.exited.lock().unwrap();
        loop {
            if *exited {
                return true;
            }
            if cancel.is_stopped() {
                return false;
            }
            exited = self
                .exit
                .wait_timeout(exited, std::time::Duration::from_millis(10))
                .unwrap()
                .0;
        }
    }
    fn exit_code(&self) -> u32 {
        1
    }
}

fn read_list(s: &std::net::TcpStream) -> Vec<(String, String)> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if let Ok(Some((wanted, used))) = decode_list(&buf) {
            assert_eq!(used, buf.len());
            return wanted.into_iter().map(|(folder, share)| (share, folder)).collect();
        }
        assert!(read_exact(s, &mut byte));
        buf.push(byte[0]);
    }
}

#[test]
fn session_sends_lists_and_follows_changes() {
    let server = Arc::new(FakeServer::default());
    let wanted = Mutex::new(vec![
        WindowsShare {
            name: "C".into(),
            path: "C:\\".into(),
        },
        WindowsShare {
            name: "Photos".into(),
            path: "D:\\Photos".into(),
        },
    ]);
    let shares = || wanted.lock().unwrap().clone();
    let (host, android) = pair();
    std::thread::scope(|s| {
        let worker = s.spawn(|| session(&host, &StopToken::never(), &VM, Some(Arc::clone(&server)), &shares));
        let first = read_list(&android);
        assert_eq!(first, [("wsa1".into(), "C".into()), ("wsa2".into(), "Photos".into())]);
        assert!(write_all(&android, &encode_result("C", 0).unwrap()));
        assert!(write_all(&android, &encode_result("Photos", 13).unwrap()));
        // The settings change: Photos goes, Music comes.
        *wanted.lock().unwrap() = vec![
            WindowsShare {
                name: "C".into(),
                path: "c:\\".into(),
            }, // same path, other case
            WindowsShare {
                name: "Music".into(),
                path: "E:\\Music".into(),
            },
        ];
        windows_folders_changed();
        let second = read_list(&android);
        assert_eq!(second, [("wsa1".into(), "C".into()), ("wsa3".into(), "Music".into())]);
        // Nothing changed: nothing is sent; Android goes: the session ends.
        windows_folders_changed();
        android.shutdown_send();
        worker.join().unwrap();
    });
    assert_eq!(
        server.calls(),
        [
            "init 12345678",
            "add wsa1 C:\\",
            "add wsa2 D:\\Photos",
            "add wsa3 E:\\Music",
            "remove wsa2"
        ]
    );
    assert_eq!(LIST_MAGIC, 0x5344_4C46);
}

#[test]
fn a_server_that_ends_is_not_started_again_until_the_end() {
    let server = Arc::new(FakeServer::default());
    let shares = Vec::new;
    let (host, android) = pair();
    std::thread::scope(|s| {
        let worker = s.spawn(|| session(&host, &StopToken::never(), &VM, Some(Arc::clone(&server)), &shares));
        assert!(read_list(&android).is_empty());
        server.terminate(); // the process ends by itself
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!worker.is_finished(), "waits for WSA or the setting to end");
        android.shutdown_send();
        worker.join().unwrap();
    });
}

#[test]
fn a_server_that_does_not_start_keeps_the_connection() {
    let server = Arc::new(FakeServer {
        fail_init: true,
        ..FakeServer::default()
    });
    let source = wsa_hyperv::StopSource::new();
    let (host, _android) = pair();
    std::thread::scope(|s| {
        let token = source.token();
        let (host, server) = (&host, Arc::clone(&server));
        let worker = s.spawn(move || session(host, &token, &VM, Some(server), &Vec::new));
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(!worker.is_finished());
        source.request_stop();
        host.abort(); // what serve()'s stop callback does
        worker.join().unwrap();
    });
    assert!(*server.exited.lock().unwrap(), "the stop terminated the process");
}

#[test]
fn shares_from_the_settings() {
    let store = crate::identity::tests::TestStore::new("folders");
    assert!(win::windows_shares_in(&store.0).is_empty());
    store
        .0
        .write_list(WINDOWS_FOLDERS_SETTING, &["D:\\Photos", "E:\\Photos"])
        .unwrap();
    let shares = win::windows_shares_in(&store.0);
    assert_eq!(
        shares.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["Photos", "Photos (2)"]
    );
    store.0.write_dword(WINDOWS_DRIVES_SETTING, 1).unwrap();
    let shares = win::windows_shares_in(&store.0);
    assert!(shares.iter().any(|s| s.path == "C:\\"), "the system drive is fixed");
}

#[test]
#[ignore = "starts Windows' Plan9 server process against real folders (needs the folders-server binary)"]
fn starts_the_real_folders_server() {
    let _ = FolderServer::start();
}
