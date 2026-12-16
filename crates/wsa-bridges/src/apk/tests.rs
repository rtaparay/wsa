// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::io::{read_exact, write_all};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use wsa_hyperv::StopSource;

fn app(package: &str, label: &str) -> LauncherApp {
    LauncherApp {
        package: package.into(),
        label: label.into(),
        wsa_alias: true,
        ..LauncherApp::default()
    }
}

#[test]
fn installed_versions() {
    let done = Status::Done.raw();
    assert_eq!(
        parse_installed(done, "42\n1.2.3"),
        (
            Some(InstalledVersion {
                code: 42,
                name: "1.2.3".into()
            }),
            true
        )
    );
    assert_eq!(
        parse_installed(done, "42"),
        (
            Some(InstalledVersion {
                code: 42,
                name: String::new()
            }),
            true
        )
    );
    assert_eq!(parse_installed(Status::NotInstalled.raw(), ""), (None, true));
    assert_eq!(parse_installed(Status::NotReady.raw(), "42"), (None, false));
    assert_eq!(parse_installed(done, ""), (None, false));
    assert_eq!(parse_installed(done, "4a\nx"), (None, false));
    assert_eq!(parse_installed(done, &"9".repeat(20)), (None, false));
    assert_eq!(
        parse_installed(done, &"9".repeat(19)).0.unwrap().code,
        9_999_999_999_999_999_999
    );
}

#[test]
fn app_lists_take_labels_and_sort_without_case() {
    let text = "com.b.app 3 Bravo\ncom.a.app 12 alpha tool\ncom.c.app 7\n\ncom.d.app 5 com.d.app\ncom.e.app";
    let apps = parse_app_list(text, &[app("com.c.app", "Charlie (Start)")]);
    let summary: Vec<_> = apps
        .iter()
        .map(|a| (a.package.as_str(), a.version_code, a.label.as_str()))
        .collect();
    assert_eq!(
        summary,
        [
            ("com.a.app", 12, "alpha tool"),
            ("com.b.app", 3, "Bravo"),
            ("com.c.app", 7, "Charlie (Start)"),
            ("com.d.app", 5, ""), // Android's name is the package: no label
            ("com.e.app", 0, ""),
        ]
    );
}

#[test]
fn wcstoull_like_the_crt() {
    assert_eq!(wcstoull("12 x"), (12, " x"));
    assert_eq!(wcstoull("  +7z"), (7, "z"));
    assert_eq!(wcstoull("x"), (0, "x"));
    assert_eq!(wcstoull("99999999999999999999 y"), (u64::MAX, " y"));
    assert_eq!(wcstoull("-1"), (u64::MAX, ""));
}

#[test]
fn installed_packages() {
    let set = parse_installed_packages("package:com.android.settings\r\npackage:a.b\n").unwrap();
    assert!(set.contains("com.android.settings") && set.contains("a.b") && set.len() == 2);
    assert!(parse_installed_packages("package:a\nnot a line").is_none());
    assert!(parse_installed_packages("package:").is_none());
    assert!(parse_installed_packages("").unwrap().is_empty());
}

#[test]
fn google_answers() {
    let now = 1_800_000_000_000;
    let a = parse_google_answer(
        "android_id=123\nuncertified_status=1\nuncertified_status_expiration_time_ms=1900000000000\n",
        now,
    );
    assert_eq!(
        a,
        GoogleAnswer {
            id: "123".into(),
            allowed: true,
            until: 1_900_000_000_000
        }
    );
    let expired = parse_google_answer(
        "android_id=123\nuncertified_status=1\nuncertified_status_expiration_time_ms=1700000000000",
        now,
    );
    assert_eq!(
        expired,
        GoogleAnswer {
            id: "123".into(),
            allowed: false,
            until: 0
        }
    );
    let refused = parse_google_answer("android_id=123\nuncertified_status=0", now);
    assert!(!refused.allowed);
    assert_eq!(
        parse_google_answer("android_id=123\nuncertified_status=", now),
        GoogleAnswer::default()
    );
    assert_eq!(
        parse_google_answer("android_id=12a\nuncertified_status=1", now),
        GoogleAnswer::default()
    );
    assert_eq!(parse_google_answer("", now), GoogleAnswer::default());
    let open = parse_google_answer("android_id=9\nuncertified_status=1", now);
    assert_eq!((open.allowed, open.until), (true, 0));
    assert_eq!(
        google_answer_setting(&a),
        format!("{} 1 1900000000000", crate::registration::google_play_id_digest("123"))
    );
}

#[test]
fn pipe_names_and_security() {
    assert_eq!(pipe_name(3), r"\\.\pipe\WSA-Rust.Apk.3");
    let sddl = pipe_security().unwrap();
    assert!(sddl.starts_with("D:P(A;;GA;;;SY)(A;;0x12019b;;;S-1-"));
    assert!(sddl.ends_with(")S:(ML;;NW;;;ME)"));
    assert_eq!(
        ApkError::Android("Failure [X]".into()).message(&Catalog::english_only(wsa_lang::English::builtin())),
        "Failure [X]"
    );
    assert!(!ApkError::Busy.to_string().is_empty());
}

/// A fake wsa-elevated: answers every request with Done and a text, for an installation after
/// `Received`; records what it got.
/// What the fake received: the magic, the package and each file (kind, name, bytes).
type Received = (u32, String, Vec<(u32, String, Vec<u8>)>);

struct FakeAndroid {
    listener: TcpListener,
    got: Mutex<Vec<Received>>,
}

impl FakeAndroid {
    fn serve_one(&self) {
        let (s, _) = self.listener.accept().unwrap();
        let mut h = [0u8; InstallHeader::SIZE];
        assert!(read_exact(&s, &mut h));
        let header = InstallHeader::decode(&h).unwrap();
        let mut package = vec![0u8; header.package_length as usize];
        assert!(read_exact(&s, &mut package));
        let kind = header.kind().unwrap();
        let mut files = Vec::new();
        if kind == RequestKind::Install {
            for _ in 0..header.count {
                let mut f = [0u8; InstallFile::SIZE];
                assert!(read_exact(&s, &mut f));
                let file = InstallFile::decode(&f, 0).unwrap();
                let mut name = vec![0u8; file.name_length as usize];
                assert!(read_exact(&s, &mut name));
                let mut bytes = vec![0u8; file.size as usize];
                assert!(read_exact(&s, &mut bytes));
                files.push((file.kind, String::from_utf8(name).unwrap(), bytes));
            }
            assert!(write_all(&s, b"R"));
        }
        let text: &[u8] = match kind {
            RequestKind::List => b"com.x.app 3 X app\n",
            RequestKind::Query => b"7\n1.0",
            _ => b"Success",
        };
        let mut answer = vec![Status::Done.raw()];
        answer.extend_from_slice(&(text.len() as u16).to_le_bytes());
        answer.extend_from_slice(text);
        assert!(write_all(&s, &answer));
        self.got
            .lock()
            .unwrap()
            .push((header.magic, String::from_utf8(package).unwrap(), files));
    }
}

struct FakeHost {
    pipe: String,
    android: Arc<FakeAndroid>,
    running: bool,
    started: AtomicUsize,
    store: crate::identity::tests::TestStore,
}

impl ApkHost for FakeHost {
    type Stream = TcpStream;
    fn vm_running(&self) -> bool {
        self.running
    }
    fn start_android(&self) {
        self.started.fetch_add(1, Ordering::SeqCst);
    }
    fn x64_build_on_arm64(&self) -> bool {
        false
    }
    fn virtualization_off_in_firmware(&self) -> bool {
        false
    }
    fn connect_android(&self, stop: &StopToken, _limit_ms: u32, start: &dyn Fn()) -> Option<TcpStream> {
        if !self.running {
            start();
        }
        if stop.is_stopped() {
            return None;
        }
        TcpStream::connect(self.android.listener.local_addr().unwrap()).ok()
    }
    fn is_elevated(&self) -> bool {
        false // only the pipe is tried
    }
    fn pipe_name(&self) -> String {
        self.pipe.clone()
    }
    fn android_app_traces(&self) -> Vec<String> {
        Vec::new()
    }
    fn remove_android_app_traces(&self, _package: &str) {}
    fn store(&self) -> &Store {
        &self.store.0
    }
}

fn host(tag: &str, running: bool) -> FakeHost {
    FakeHost {
        pipe: format!(r"\\.\pipe\WSA-Rust.Apk.test-{tag}-{}", std::process::id()),
        android: Arc::new(FakeAndroid {
            listener: TcpListener::bind("127.0.0.1:0").unwrap(),
            got: Mutex::new(Vec::new()),
        }),
        running,
        started: AtomicUsize::new(0),
        store: crate::identity::tests::TestStore::new(&format!("apk-{tag}")),
    }
}

/// Waits until the relay's next pipe instance takes a client. Between two clients the host closes
/// one instance and creates the next; a client that comes in that moment gets `Busy` (as in the
/// C++, see the module's report on `Transfer.cpp`).
fn wait_available(name: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !pipe::available(name) {
        assert!(
            std::time::Instant::now() < deadline,
            "the next pipe instance never came"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Runs the relay on the host's pipe while `body` runs, then stops it.
fn with_relay(host: &FakeHost, body: impl FnOnce()) {
    let source = StopSource::new();
    std::thread::scope(|s| {
        let token = source.token();
        let relay = s.spawn(move || run_relay_on(&host.pipe, &token, host));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !pipe::exists(&host.pipe) {
            assert!(std::time::Instant::now() < deadline, "the pipe never appeared");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        body();
        source.request_stop();
        relay.join().unwrap();
    });
}

#[test]
fn requests_go_through_the_hosts_pipe() {
    let host = host("requests", true);
    let android = Arc::clone(&host.android);
    with_relay(&host, || {
        std::thread::scope(|s| {
            let a = s.spawn(|| {
                android.serve_one();
                android.serve_one();
                android.serve_one();
            });
            assert_eq!(
                clear_app_data("com.x.app", &StopToken::never(), &host).unwrap(),
                "Success"
            );
            wait_available(&host.pipe);
            let apps = list_apps(&StopToken::never(), true, &host).unwrap();
            wait_available(&host.pipe);
            assert_eq!(
                apps,
                [AppEntry {
                    package: "com.x.app".into(),
                    version_code: 3,
                    label: "X app".into()
                }]
            );
            assert_eq!(
                query_installed("com.x.app", &host),
                (
                    Some(InstalledVersion {
                        code: 7,
                        name: "1.0".into()
                    }),
                    true
                )
            );
            a.join().unwrap();
        });
    });
    let got = android.got.lock().unwrap();
    assert_eq!(got[0].0, wsa_proto::apk::CLEAR_MAGIC);
    assert_eq!(got[0].1, "com.x.app");
    assert_eq!(got[1].0, wsa_proto::apk::LIST_MAGIC);
    assert_eq!(got[2].0, wsa_proto::apk::QUERY_MAGIC);
    assert_eq!(host.started.load(Ordering::SeqCst), 0, "Android ran");
}

#[test]
fn a_query_never_starts_android_and_an_install_does() {
    let host = host("start", false);
    let android = Arc::clone(&host.android);
    with_relay(&host, || {
        assert_eq!(
            query_installed("com.x.app", &host),
            (None, false),
            "Android off: no answer"
        );
        assert_eq!(host.started.load(Ordering::SeqCst), 0);
        wait_available(&host.pipe);
        assert!(!apply_developer_mode(true, &host));
        wait_available(&host.pipe);
        // An installation of a two-part bundle starts Android and sends both parts.
        let zip = make_xapk();
        let mut bundle = wsa_apk::Bundle::open(std::io::Cursor::new(zip), wsa_apk::HostArch::X86_64).unwrap();
        let stages = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            let a = s.spawn(|| android.serve_one());
            let message = install(
                &mut bundle,
                &mut |stage, done, total| stages.lock().unwrap().push((stage, done, total)),
                &StopToken::never(),
                &host,
            )
            .unwrap();
            assert_eq!(message, "Success");
            a.join().unwrap();
        });
        let stages = stages.lock().unwrap();
        assert_eq!(stages.first().unwrap().0, Stage::Connecting);
        assert!(stages.iter().any(|s| s.0 == Stage::StartingAndroid));
        assert!(stages.iter().any(|s| s.0 == Stage::Installing));
    });
    assert_eq!(host.started.load(Ordering::SeqCst), 1);
    let got = android.got.lock().unwrap();
    assert_eq!(got[0].0, wsa_proto::apk::INSTALL_MAGIC);
    assert!(!got[0].2.is_empty());
}

#[test]
fn without_a_host_and_not_elevated_there_is_no_way() {
    let host = host("nohost", true);
    let e = clear_app_data("com.x.app", &StopToken::never(), &host).unwrap_err();
    assert!(matches!(e, ApkError::NoHost), "{e:?}");
}

/// A minimal APK (a ZIP with an AndroidManifest.xml the parser accepts) is not trivial to build
/// here, so the bundle comes from wsa-apk's own test helpers' format: a stored ZIP with a binary
/// manifest. Falls back to skipping the install half when wsa-apk refuses it.
fn make_xapk() -> Vec<u8> {
    crate::apk::tests::fixtures::minimal_apk("com.x.app")
}

pub(crate) mod fixtures;
