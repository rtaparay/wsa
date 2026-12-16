// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
use super::*;
use crate::exec::tests::{Fake, Folder};
use crate::request::tests::Random;

struct Phone {
    _folder: Folder,
    paths: Paths,
}

impl Phone {
    fn new(name: &str) -> Self {
        let folder = Folder::new(name);
        let paths = Paths {
            staging: folder.path.join("tmp"),
            obb: folder.path.join("obb"),
            data: folder.path.join("data"),
        };
        for dir in [&paths.staging, &paths.obb, &paths.data.join("com.game.x")] {
            fs::create_dir_all(dir).unwrap();
        }
        Self { _folder: folder, paths }
    }

    /// The exit code, whether "received" came, and the answer as Windows reads it.
    fn ask(&self, request: &[u8], system: &Fake) -> (i32, bool, Status, String) {
        let mut to = Vec::new();
        let code = serve(&mut &request[..], &mut to, system, &self.paths);
        assert_eq!(
            fs::read_dir(&self.paths.staging).unwrap().count(),
            0,
            "the staging folder stayed"
        );
        let (answer, used) = apk::decode_answer(&to).unwrap();
        assert_eq!(used, to.len());
        (
            code,
            answer.received,
            answer.status,
            String::from_utf8_lossy(answer.message).into_owned(),
        )
    }
}

fn request(kind: RequestKind, count: u32, package: &str) -> Vec<u8> {
    let mut out = vec![0u8; 300];
    let n = apk::encode_request(kind, count, package, &mut out).unwrap();
    out.truncate(n);
    out
}

fn file(kind: FileKind, name: &str, data: &[u8]) -> Vec<u8> {
    let record = InstallFile {
        kind: kind.raw(),
        name_length: name.len() as u32,
        size: data.len() as u64,
    };
    [record.encode().as_slice(), name.as_bytes(), data].concat()
}

/// A package manager that takes every installation and prints the APKs it read.
fn success() -> Fake<'static> {
    let fake = Fake::on_run(|args, output| {
        if args.contains(&"install") {
            for apk in &args[4..] {
                output.extend(fs::read(apk).unwrap());
            }
            output.extend(b" Success\n");
        }
        0
    });
    fake
}

#[test]
fn installs_and_places_expansion_files() {
    let phone = Phone::new("install");
    let system = success();
    let stream = [
        request(RequestKind::Install, 3, "com.game.x"),
        file(FileKind::Apk, "base.apk", b"AB"),
        file(FileKind::Obb, "main.1.com.game.x.obb", b"obb"),
        file(FileKind::Apk, "split.apk", b"C"),
    ]
    .concat();
    let answer = phone.ask(&stream, &system);
    if !crate::sys::is_root() {
        assert_eq!(answer.2, Status::Failed); // chown needs root: run the tests as root for the rest
        return;
    }
    assert_eq!(answer, (0, true, Status::Done, "ABC Success".to_owned()));
    let obb = phone.paths.obb.join("com.game.x/main.1.com.game.x.obb");
    assert_eq!(fs::read(&obb).unwrap(), b"obb");
    let mode = |path: &Path| {
        (
            fs::metadata(path).unwrap().mode() & 0o7777,
            fs::metadata(path).unwrap().gid(),
        )
    };
    assert_eq!(mode(&obb), (0o660, EXT_OBB_GROUP));
    assert_eq!(mode(obb.parent().unwrap()), (0o2770, EXT_OBB_GROUP));
    assert!(system
        .commands()
        .last()
        .unwrap()
        .starts_with("/system/bin/restorecon -R "));
}

#[test]
fn copies_across_file_systems() {
    let folder = Folder::new("copy");
    let (from, to) = (folder.path.join("a"), folder.path.join("b"));
    fs::write(&from, vec![7u8; 3 << 20]).unwrap();
    copy_file(&from, &to).unwrap();
    assert_eq!(fs::read(&to).unwrap(), fs::read(&from).unwrap());
    // A link at the target is never written through.
    let link = folder.path.join("link");
    std::os::unix::fs::symlink(&from, &link).unwrap();
    assert!(copy_file(&to, &link).is_err());
}

#[test]
fn refuses_malformed_installations() {
    let phone = Phone::new("malformed");
    let system = success();
    let head = request(RequestKind::Install, 1, "com.game.x");
    let refused = |rest: &[u8], message: &str| {
        let (code, received, status, text) = phone.ask(&[head.clone(), rest.to_vec()].concat(), &system);
        assert_eq!(
            (code, received, status, text.as_str()),
            (1, false, Status::Invalid, message)
        );
    };
    refused(&[], "Invalid file entry");
    refused(&file(FileKind::Apk, "", b""), "Invalid file entry");
    for name in ["../x", "..", ".x", "a/b", "a b", "a\0b"] {
        refused(&file(FileKind::Apk, name, b""), "Invalid file name");
    }
    let mut kind = file(FileKind::Apk, "a", b"");
    kind[0] = 9;
    refused(&kind, "Invalid file entry");
    let huge = InstallFile {
        kind: 0,
        name_length: 1,
        size: apk::MAX_BYTES + 1,
    };
    refused(&huge.encode(), "Invalid file entry");
    refused(&file(FileKind::Apk, "name", b"")[..18], "Invalid file name");

    let twice = [
        request(RequestKind::Install, 2, "com.game.x"),
        file(FileKind::Apk, "a", b""),
        file(FileKind::Apk, "a", b""),
    ];
    let answer = phone.ask(&twice.concat(), &system);
    assert_eq!(answer, (1, false, Status::Invalid, "A file name repeats: a".into()));
    let only_obb = [head.clone(), file(FileKind::Obb, "a", b"")].concat();
    assert_eq!(
        phone.ask(&only_obb, &system),
        (1, true, Status::Invalid, "No APK to install".into())
    );
    let short = [head.clone(), file(FileKind::Apk, "a", b"data")[..19].to_vec()].concat();
    assert_eq!(phone.ask(&short, &system).2, Status::Failed);
    assert!(system.commands().is_empty());
}

#[test]
fn a_package_name_never_leaves_its_folder() {
    let phone = Phone::new("escape");
    let system = success();
    for package in ["..", ".", "../x.y", ".x.y", "nodot", "a/b.c"] {
        let stream = [request(RequestKind::Install, 1, package), file(FileKind::Apk, "a", b"")].concat();
        let answer = phone.ask(&stream, &system);
        assert_eq!(
            answer,
            (1, false, Status::Invalid, "Invalid package name".into()),
            "{package}"
        );
    }
    assert!(system.commands().is_empty());
}

#[test]
fn unsupported_requests() {
    let phone = Phone::new("unsupported");
    let system = Fake::default();
    let mut version = request(RequestKind::Query, 0, "a.b");
    version[4] = 2;
    let mut magic = request(RequestKind::Query, 0, "a.b");
    magic[0] = b'X';
    for bad in [
        version,
        magic,
        request(RequestKind::Query, 0, ""),
        request(RequestKind::Install, 0, "a.b"),
        request(RequestKind::Install, 65, "a.b"),
        request(RequestKind::Developer, 2, ""),
        request(RequestKind::RefreshGooglePlay, 1, ""),
        request(RequestKind::InstalledPackages, 0, "a.b"),
    ] {
        assert_eq!(
            phone.ask(&bad, &system),
            (1, false, Status::Invalid, "Unsupported request".into())
        );
    }
    let mut to = Vec::new();
    assert_eq!(serve(&mut &b"WSAI"[..], &mut to, &system, &phone.paths), 1);
    assert!(to.is_empty() && system.commands().is_empty());
}

#[test]
fn the_other_requests() {
    let phone = Phone::new("others");
    let system = Fake::on_run(|args, output| {
        let said: &str = match args[1..] {
            ["package", "a.b"] => "Package [a.b]\n versionCode=5 x\n versionName=1.2\n",
            ["package", "c.d"] => "Unable to find package: c.d",
            ["package", "list", "packages", "-3", ..] => "package:a.b versionCode:5 label:L\n",
            ["package", "list", "packages", "--user", "0"] => "package:a.b\npackage:c.d\n",
            ["package", "uninstall", "a.b"] => "Success\n",
            ["package", "clear", ..] => "Failed\n",
            _ => "",
        };
        output.extend(said.bytes());
        0
    });
    let ask = |kind, count, package| phone.ask(&request(kind, count, package), &system);
    let ok = |text: &str| (0, false, Status::Done, text.to_owned());
    assert_eq!(ask(RequestKind::Query, 0, "a.b"), ok("5\n1.2"));
    assert_eq!(
        ask(RequestKind::Query, 0, "c.d"),
        (0, false, Status::NotInstalled, String::new())
    );
    assert_eq!(ask(RequestKind::List, 0, ""), ok("a.b 5 L\n"));
    assert_eq!(
        ask(RequestKind::InstalledPackages, 0, ""),
        ok("package:a.b\npackage:c.d\n")
    );
    assert_eq!(ask(RequestKind::Uninstall, 0, "a.b"), ok("Success"));
    assert_eq!(
        ask(RequestKind::Clear, 0, "a.b"),
        (1, false, Status::Failed, "Failed".into())
    );
    assert_eq!(ask(RequestKind::Developer, 1, ""), ok(""));
    let commands = system.commands();
    assert!(commands.contains(&"/system/bin/cmd settings put global adb_enabled 1".to_owned()));
    assert!(commands
        .last()
        .unwrap()
        .contains("package enable com.android.settings/"));

    // Android still starting: queries say so, the rest waited in vain.
    let starting = Fake {
        booted: false,
        ..Fake::default()
    };
    for (kind, package, status) in [
        (RequestKind::Query, "a.b", Status::NotReady),
        (RequestKind::Developer, "", Status::NotReady),
        (RequestKind::InstalledPackages, "", Status::NotReady),
        (RequestKind::Uninstall, "a.b", Status::Failed),
        (RequestKind::List, "", Status::Failed),
        (RequestKind::RefreshGooglePlay, "", Status::Failed),
    ] {
        assert_eq!(phone.ask(&request(kind, 0, package), &starting).2, status);
    }
    assert!(starting.commands().is_empty());
    // A command that did not run.
    let nothing = Fake::on_run(|_, _| -1);
    let answer = phone.ask(&request(RequestKind::Uninstall, 0, "a.b"), &nothing);
    assert_eq!(
        answer,
        (1, false, Status::Failed, "The package manager did not run".into())
    );
}

#[test]
fn random_requests_never_panic() {
    let phone = Phone::new("random");
    let system = Fake::default();
    let mut random = Random::new(5);
    for _ in 0..3_000 {
        let mut stream = request(RequestKind::Install, 1 + random.next() as u32 % 3, "a.b");
        for _ in 0..random.next() % 3 {
            stream.extend(file(FileKind::Apk, "a", &random.bytes(4)));
        }
        for _ in 0..random.next() % 4 {
            let at = (random.next() % stream.len() as u64) as usize;
            stream[at] = random.next() as u8;
        }
        stream.extend(random.bytes(20));
        let _ = serve(&mut stream.as_slice(), Vec::new(), &system, &phone.paths);
    }
    assert_eq!(fs::read_dir(&phone.paths.staging).unwrap().count(), 0);
}
