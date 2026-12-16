// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The daemon over real sockets, with a script in place of the launcher and the bridge's side of
//! the protocol played by the test.

use std::net::Shutdown;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::thread::JoinHandle;
use std::time::Duration;

use wsa_proto::elevation::{Op, Status};

use super::*;
use crate::exec::tests::Folder;
use crate::request::tests::Random;

const WINDOWS: u32 = vsock::HOST_CID;

fn from_windows(listener: &Socket) -> io::Result<(Socket, Option<u32>)> {
    Ok((listener.accept()?, Some(WINDOWS)))
}

fn from_android(listener: &Socket) -> io::Result<(Socket, Option<u32>)> {
    Ok((listener.accept()?, Some(3)))
}

fn from_nowhere(listener: &Socket) -> io::Result<(Socket, Option<u32>)> {
    Ok((listener.accept()?, None))
}

struct Phone {
    folder: Folder,
    daemon: Arc<Daemon>,
    bridge: PathBuf,
}

impl Phone {
    /// A phone whose launcher is a shell script; it runs after the line that leaves its arguments
    /// in the file "ran".
    fn new(name: &str, launcher: &str, accept: Accept) -> Self {
        let folder = Folder::new(&format!("daemon-{name}"));
        let at = |file: &str| folder.path.join(file);
        let config = Config {
            launcher: at("launcher"),
            su_link: at("su"),
            zero: "/system_ext/bin/0".into(),
            packages_list: at("packages.list"),
            magisk: Mode {
                name: "Magisk",
                apk: at("magisk.apk"),
                flag: at("magisk"),
            },
            kernel_su: Mode {
                name: "KernelSU-Next",
                apk: at("manager.apk"),
                flag: at("kernelsu"),
            },
            kernel_su_module: at("kernelsu.ko"),
        };
        let script = format!("#!/bin/sh\necho \"$@\" > {}\n{launcher}\n", at("ran").display());
        std::fs::write(at("launcher"), script).unwrap();
        std::fs::set_permissions(at("launcher"), PermissionsExt::from_mode(0o755)).unwrap();
        let bridge = at("bridge");
        let listener = Socket::from(OwnedFd::from(UnixListener::bind(&bridge).unwrap()));
        let daemon = Daemon::new(config).unwrap();
        let serving = Arc::clone(&daemon);
        thread::spawn(move || serving.serve_bridge(&listener, accept));
        Self { folder, daemon, bridge }
    }

    /// Connects as the bridge, and waits until the daemon has it.
    fn connect(&self) -> Bridge {
        let mut bridge = Bridge(UnixStream::connect(&self.bridge).unwrap());
        bridge.0.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        // The daemon answers this one, so it has taken the connection.
        bridge.send(&proto::encode_config(proto::CONFIG_KNOWS_MAGISK));
        assert_eq!(bridge.header().op(), Ok(Op::Config));
        bridge
    }

    /// Connects as a client; the daemon serves it in a thread.
    fn client(&self) -> (UnixStream, JoinHandle<()>) {
        let (client, served) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let daemon = Arc::clone(&self.daemon);
        (
            client,
            thread::spawn(move || daemon.serve(&Socket::from(OwnedFd::from(served)))),
        )
    }

    fn ran(&self) -> Option<String> {
        std::fs::read_to_string(self.folder.path.join("ran")).ok()
    }

    /// What the client of a request gets, until the daemon closes the connection.
    fn ask(&self, request: &[u8]) -> Vec<u8> {
        let (mut client, serving) = self.client();
        client.write_all(request).unwrap();
        let mut reply = Vec::new();
        // A refused request may stay partly unread, which resets the connection after the reply.
        let _ = client.read_to_end(&mut reply);
        serving.join().unwrap();
        reply
    }
}

struct Bridge(UnixStream);

impl Bridge {
    fn send(&mut self, bytes: &[u8]) {
        self.0.write_all(bytes).unwrap();
    }

    fn header(&mut self) -> FrameHeader {
        let mut header = [0u8; FrameHeader::SIZE];
        self.0.read_exact(&mut header).unwrap();
        FrameHeader::decode(&header).unwrap()
    }

    /// The next message, which names a request: its operation and the request's id.
    fn named(&mut self) -> (Op, u32, Vec<u8>) {
        let header = self.header();
        let mut payload = vec![0u8; usize::from(header.payload_len)];
        self.0.read_exact(&mut payload).unwrap();
        (header.op().unwrap(), proto::decode_id(&payload).unwrap(), payload)
    }

    /// Whether the daemon has closed the connection.
    fn is_closed(&mut self) -> bool {
        matches!(self.0.read(&mut [0u8; 1]), Ok(0) | Err(_))
    }
}

fn request(argv: &[&str]) -> Vec<u8> {
    let env = format!("PATH={}", std::env::var("PATH").unwrap());
    let mut strings = Vec::new();
    for text in ["/tmp"].iter().chain(argv).chain(&[env.as_str()]) {
        strings.extend(text.bytes());
        strings.push(0);
    }
    let header = local::Request {
        argc: argv.len() as u32,
        envc: 1,
        length: strings.len() as u32,
        ..Default::default()
    };
    [header.encode().as_slice(), &strings].concat()
}

const DONE: [u8; 6] = [b'G', b'X', 0, 3, 0, 0]; // granted, then exit code 3

#[test]
fn runs_what_windows_granted() {
    let phone = Phone::new("granted", "exit 3", from_windows);
    let mut bridge = phone.connect();
    let answering = thread::spawn(move || {
        let (op, id, payload) = bridge.named();
        let request = proto::Request::decode_payload(&payload).unwrap();
        assert_eq!((op, request.command), (Op::Request, &b"/bin/ls '-l x'"[..]));
        assert_eq!(request.uid, std::fs::metadata("/proc/self").unwrap().uid());
        bridge.send(&proto::encode_answer(Status::Granted, id));
        bridge
    });
    assert_eq!(phone.ask(&request(&["/bin/ls", "-l x"])), DONE);
    assert_eq!(phone.ran().unwrap(), "3 0 1 2 0 /tmp /bin/ls -l x\n");
    answering.join().unwrap();
}

#[test]
fn refuses_what_windows_refused() {
    let phone = Phone::new("refused", "", from_windows);
    let mut bridge = phone.connect();
    let answers = [(2, b'D'), (3, b'H'), (4, b'B'), (0, b'D'), (5, b'D'), (0xFF, b'D')];
    let answering = thread::spawn(move || {
        for (status, _) in answers {
            let (_, id, _) = bridge.named();
            let mut answer = proto::encode_answer(Status::Denied, id);
            answer[5] = status;
            bridge.send(&answer);
        }
        bridge
    });
    for (status, reply) in answers {
        assert_eq!(phone.ask(&request(&["/bin/id"])), [reply], "status {status}");
    }
    assert_eq!(phone.ran(), None);
    answering.join().unwrap();
}

#[test]
fn refuses_everything_without_a_bridge() {
    let phone = Phone::new("nobridge", "", from_windows);
    assert_eq!(phone.ask(&request(&["/bin/id"])), b"U");
    let bridge = phone.connect();
    drop(bridge);
    let link = phone.folder.path.join("magisk"); // never turned on
    assert!(!link.exists());
    while phone.daemon.host.state.lock().unwrap().connection.is_some() {
        thread::yield_now();
    }
    assert_eq!(phone.ask(&request(&["/bin/id"])), b"U");
    assert_eq!(phone.ran(), None);
}

#[test]
fn only_windows_is_a_bridge() {
    for (name, accept) in [("android", from_android as Accept), ("nowhere", from_nowhere)] {
        let phone = Phone::new(name, "", accept);
        let mut bridge = Bridge(UnixStream::connect(&phone.bridge).unwrap());
        assert!(bridge.is_closed());
        assert_eq!(phone.ask(&request(&["/bin/id"])), b"U");
        assert_eq!(phone.ran(), None);
    }
}

#[test]
fn an_answer_grants_its_own_request_only() {
    let phone = Phone::new("ids", "", from_windows);
    let mut bridge = phone.connect();
    let answering = thread::spawn(move || {
        // Grants for every other id, before and after the request, are not for it.
        bridge.send(&proto::encode_answer(Status::Granted, 1));
        let (_, first, _) = bridge.named();
        for id in [first.wrapping_sub(1), first + 1, 0, u32::MAX] {
            bridge.send(&proto::encode_answer(Status::Granted, id));
        }
        bridge.send(&proto::encode_answer(Status::Denied, first));
        // A second answer for the first request comes while the next one waits.
        let (_, second, _) = bridge.named();
        assert_ne!(first, second);
        bridge.send(&proto::encode_answer(Status::Granted, first));
        bridge.send(&proto::encode_answer(Status::Denied, second));
        bridge
    });
    assert_eq!(phone.ask(&request(&["/bin/id"])), b"D");
    assert_eq!(phone.ask(&request(&["/bin/id"])), b"D");
    assert_eq!(phone.ran(), None);
    answering.join().unwrap();
}

#[test]
fn a_client_that_went_away_gets_nothing() {
    let phone = Phone::new("gone", "", from_windows);
    let mut bridge = phone.connect();
    let (mut client, serving) = phone.client();
    client.write_all(&request(&["/bin/id"])).unwrap();
    let (op, id, _) = bridge.named();
    assert_eq!(op, Op::Request);
    drop(client);
    let (op, canceled, _) = bridge.named();
    assert_eq!((op, canceled), (Op::Cancel, id));
    // The user's yes came too late.
    bridge.send(&proto::encode_answer(Status::Granted, id));
    serving.join().unwrap();
    assert_eq!(phone.ran(), None);
}

#[test]
fn a_bridge_that_goes_away_grants_nothing() {
    let phone = Phone::new("lost", "", from_windows);
    for how in 0..4 {
        let mut bridge = phone.connect();
        let (mut client, serving) = phone.client();
        client.write_all(&request(&["/bin/id"])).unwrap();
        let (_, id, _) = bridge.named();
        let granted = proto::encode_answer(Status::Granted, id);
        let mut other = None;
        match how {
            0 => bridge.0.shutdown(Shutdown::Both).unwrap(),
            // A grant cut short, or out of step, is none.
            1 => {
                bridge.send(&granted[..granted.len() - 1]);
                bridge.0.shutdown(Shutdown::Write).unwrap();
            }
            2 => bridge.send(&[0, 0, 0, 0, 2, 1, 4, 0, id as u8, 0, 0, 0]),
            // A new bridge replaces this one, and never heard of the request.
            _ => other = Some(phone.connect()),
        }
        let mut reply = Vec::new();
        client.read_to_end(&mut reply).unwrap();
        assert_eq!(reply, b"U", "case {how}");
        serving.join().unwrap();
        if let Some(mut other) = other {
            assert!(bridge.is_closed());
            other.send(&proto::encode_answer(Status::Granted, id));
            other.send(&proto::encode_config(proto::CONFIG_KNOWS_MAGISK));
            assert_eq!(other.header().op(), Ok(Op::Config));
        }
    }
    assert_eq!(phone.ran(), None);
}

#[test]
fn refuses_malformed_requests() {
    let phone = Phone::new("malformed", "", from_windows);
    let _bridge = phone.connect(); // any request to it would end the test's wait for a reply
    let good = request(&["/bin/id"]);
    let mut magic = good.clone();
    magic[0] = b'X';
    let mut descriptor = good.clone();
    descriptor[11] = 0xFF;
    let mut count = good.clone();
    count[24] = 9;
    let mut cut = good.clone();
    *cut.last_mut().unwrap() = b'x';
    for bad in [magic, descriptor, count, cut] {
        assert_eq!(phone.ask(&bad), b"I");
    }
    // Cut short: the client is told, if it only stopped writing.
    for n in [5, 35, 36, good.len() - 1] {
        let (mut client, serving) = phone.client();
        client.write_all(&good[..n]).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut reply = Vec::new();
        client.read_to_end(&mut reply).unwrap();
        assert_eq!(reply, b"I", "{n} bytes");
        serving.join().unwrap();
    }
    // Whole, but nobody waits for an answer any more: Windows is not asked.
    let (mut client, serving) = phone.client();
    client.write_all(&good).unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    serving.join().unwrap();
    assert_eq!(phone.ran(), None);
}

#[test]
fn passes_the_signals_it_may() {
    let phone = Phone::new("signals", "exec sleep 60", from_windows);
    let mut bridge = phone.connect();
    let mut start = |phone: &Phone| {
        let (mut client, serving) = phone.client();
        client.write_all(&request(&["/bin/id"])).unwrap();
        let (_, id, _) = bridge.named();
        bridge.send(&proto::encode_answer(Status::Granted, id));
        let mut reply = [0u8; 1];
        client.read_exact(&mut reply).unwrap();
        assert_eq!(reply, *b"G");
        while phone.ran().is_none() {
            thread::yield_now(); // the script runs: the signal reaches it, not the fork
        }
        (client, serving)
    };
    let signal = |number: i32| [&[local::SIGNAL][..], &number.to_le_bytes()].concat();
    let (mut client, serving) = start(&phone);
    // Not one of the allowed ones: nothing happens, the client stays.
    for number in [libc::SIGSEGV, 0, -1, i32::MIN, 1000] {
        client.write_all(&signal(number)).unwrap();
    }
    client.write_all(&signal(libc::SIGTERM)).unwrap();
    let mut end = Vec::new();
    client.read_to_end(&mut end).unwrap();
    assert_eq!(end, [b'X', libc::SIGTERM as u8, 0, 0, 0]);
    serving.join().unwrap();
    // A client that goes away, or sends something else, hangs its command up.
    let (client, serving) = start(&phone);
    drop(client);
    serving.join().unwrap();
    let (mut client, serving) = start(&phone);
    client.write_all(b"?").unwrap();
    serving.join().unwrap();
}

#[test]
fn turns_modes_on_and_off() {
    let phone = Phone::new("modes", "", from_windows);
    let file = |name: &str| phone.folder.path.join(name);
    let mut bridge = phone.connect();
    let mut config = |bits: u8| {
        bridge.send(&proto::encode_config(bits));
        let header = bridge.header();
        assert_eq!(header.op(), Ok(Op::Config));
        header.status
    };
    let (knows_magisk, magisk) = (proto::CONFIG_KNOWS_MAGISK, proto::CONFIG_MAGISK);
    let (knows_ksu, ksu) = (proto::CONFIG_KNOWS_KERNEL_SU, proto::CONFIG_KERNEL_SU);
    // No APK yet: not on.
    assert_eq!(config(proto::CONFIG_SU | knows_magisk | magisk), knows_magisk);
    assert_eq!(std::fs::read_link(file("su")).unwrap(), Path::new("/system_ext/bin/0"));
    std::fs::write(file("magisk.apk"), "apk").unwrap();
    std::fs::write(file("manager.apk"), "apk").unwrap();
    // An image without KernelSU-Next's module does not know the mode.
    assert_eq!(config(knows_magisk | magisk | knows_ksu | ksu), knows_magisk | magisk);
    assert!(file("magisk").exists() && std::fs::symlink_metadata(file("su")).is_err());
    std::fs::write(file("kernelsu.ko"), "").unwrap();
    // One of the two at a time.
    assert_eq!(
        config(knows_magisk | magisk | knows_ksu | ksu),
        knows_magisk | magisk | knows_ksu
    );
    assert_eq!(config(knows_magisk | knows_ksu | ksu), knows_magisk | knows_ksu | ksu);
    assert!(!file("magisk").exists() && file("kernelsu").exists());
    assert_eq!(std::fs::metadata(file("kernelsu")).unwrap().mode() & 0o777, 0o600);
    assert_eq!(config(proto::CONFIG_SU | knows_ksu), knows_ksu);
    assert!(!file("kernelsu").exists());
    // The link goes with the bridge.
    drop(bridge);
    while std::fs::symlink_metadata(file("su")).is_ok() {
        thread::yield_now();
    }
}

#[test]
fn stores_apks_whole_or_not_at_all() {
    let phone = Phone::new("apks", "", from_windows);
    let stored = phone.folder.path.join("magisk.apk");
    let mut bridge = phone.connect();
    let data: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
    bridge.send(&proto::encode_apk_preamble(Op::MagiskApk, data.len() as u32).unwrap());
    bridge.send(&data);
    let header = bridge.header();
    assert_eq!((header.op(), header.status), (Ok(Op::MagiskApk), proto::APK_STORED));
    assert_eq!(std::fs::read(&stored).unwrap(), data);
    // Cut short: the one that is there stays.
    bridge.send(&proto::encode_apk_preamble(Op::MagiskApk, 10).unwrap());
    bridge.send(b"cut");
    drop(bridge);
    while phone.daemon.host.state.lock().unwrap().connection.is_some() {
        thread::yield_now();
    }
    assert_eq!(std::fs::read(&stored).unwrap(), data);
    assert!(!phone.folder.path.join("magisk.apk.new").exists());
    // Too long: refused.
    let mut bridge = phone.connect();
    let mut long = proto::encode_apk_preamble(Op::KernelSuApk, 1).unwrap();
    long[8..].copy_from_slice(&(proto::MAX_APK + 1).to_le_bytes());
    bridge.send(&long);
    let header = bridge.header();
    assert_eq!((header.op(), header.status), (Ok(Op::KernelSuApk), proto::APK_FAILED));
}

#[test]
fn only_the_registration_app_gets_the_id() {
    let phone = Phone::new("gsf", "printf 1234567890123456789", from_windows);
    let gfid = local::GSF_ID_MAGIC.to_le_bytes();
    let rgwn = local::REGISTER_ON_WINDOWS_MAGIC.to_le_bytes();
    assert_eq!(phone.ask(&gfid), b"D");
    assert_eq!(phone.ask(&rgwn), b"D");
    let uid = std::fs::metadata("/proc/self").unwrap().uid();
    let list =
        |name: &str| std::fs::write(phone.folder.path.join("packages.list"), format!("{name} {uid} 0\n")).unwrap();
    list("com.other");
    assert_eq!(phone.ask(&gfid), b"D");
    assert_eq!(phone.ran(), None);
    list(local::REGISTRATION_PACKAGE);
    if uid == 0 {
        assert_eq!(phone.ask(&gfid), b"D"); // root is "root", whatever the list says
        return;
    }
    assert_eq!(phone.ask(&gfid), b"G\x131234567890123456789");
    assert_eq!(phone.ran().unwrap(), "--gsf-id\n");
    // On Windows: only with the host there, whose byte is the answer.
    assert_eq!(phone.ask(&rgwn), b"U");
    let (mut host, guest) = UnixStream::pair().unwrap();
    *held(&phone.daemon.registration) = Some(Socket::from(OwnedFd::from(guest)));
    let hosting = thread::spawn(move || {
        let mut offer = [0u8; 24];
        host.read_exact(&mut offer).unwrap();
        assert_eq!(registration::decode_offer(&offer).unwrap().0, "1234567890123456789");
        host.write_all(&[registration::Reply::Shown.raw()]).unwrap();
        host
    });
    assert_eq!(phone.ask(&rgwn), b"S");
    drop(hosting.join().unwrap()); // gone without an answer to the next one
    assert_eq!(phone.ask(&rgwn), b"U");
    assert!(held(&phone.daemon.registration).is_none());
}

#[test]
fn a_bad_id_is_none() {
    for (name, launcher) in [
        ("none", "exit 1"),
        ("failed", "printf 123; exit 1"),
        ("text", "printf 12a"),
        ("long", "printf 123456789012345678901"),
        ("endless", "while echo 1; do :; done"),
        ("empty", ""),
    ] {
        assert_eq!(
            Phone::new(name, launcher, from_windows).daemon.read_gsf_id(),
            None,
            "{name}"
        );
    }
}

#[test]
fn reads_serial_numbers() {
    let message = |serial: &str| {
        let mut out = [0u8; 30];
        let n = identity::encode(serial, &mut out).unwrap();
        out[..n].to_vec()
    };
    let good = message("WSA0123456789Z");
    assert_eq!(read_serial(&mut good.as_slice()).unwrap(), "WSA0123456789Z");
    assert_eq!(
        read_serial(&mut message("A1B2C3D4E5F6G7H8I9J0").as_slice())
            .unwrap()
            .len(),
        20
    );
    for n in 0..good.len() {
        assert_eq!(read_serial(&mut &good[..n]), None);
    }
    for (at, byte) in [(0, b'X'), (4, 5), (4, 21), (4, 255), (5, b'a'), (6, b'\n')] {
        let mut bad = good.clone();
        bad[at] = byte;
        bad.resize(300, b'0');
        assert_eq!(read_serial(&mut bad.as_slice()), None, "{byte} at {at}");
    }
}

#[test]
fn random_clients_and_bridges_never_grant() {
    let phone = Phone::new("random", "", from_windows);
    let mut random = Random::new(6);
    for _ in 0..300 {
        let mut bytes = request(&["/bin/id"]);
        for _ in 0..1 + random.next() % 3 {
            let at = (random.next() % 40) as usize;
            bytes[at] = random.next() as u8;
        }
        let (mut client, serving) = phone.client();
        let _ = client.write_all(&bytes);
        let _ = client.shutdown(Shutdown::Write);
        serving.join().unwrap();
    }
    for _ in 0..300 {
        let mut bridge = UnixStream::connect(&phone.bridge).unwrap();
        let mut bytes = proto::MAGIC.to_le_bytes().to_vec();
        bytes.push(1 + random.next() as u8 % 8);
        bytes.extend(random.bytes(80));
        let _ = bridge.write_all(&bytes);
    }
    assert_eq!(phone.ran(), None);
}
