// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The WSFD control protocol and the host's share naming (`legacy/src/host/Folders.cpp`,
//! `device/wsa/wsa_x86_64/folders`).

use wsa_9p::control::{
    ControlError, LIST_MAGIC, ListedShare, MAX_SHARES, MountResult, RESULT_MAGIC, ShareTable, WindowsShare,
    decode_list, decode_result, encode_list, encode_result, folder_name, valid_folder, valid_share, windows_shares,
};

fn listed(share: &str, folder: &str) -> ListedShare {
    ListedShare {
        share: share.into(),
        folder: folder.into(),
    }
}

fn raw_list(count: u32, names: &[&[u8]]) -> Vec<u8> {
    let mut out = LIST_MAGIC.to_le_bytes().to_vec();
    out.extend_from_slice(&count.to_le_bytes());
    for name in names {
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(name);
    }
    out
}

#[test]
fn list_bytes_and_round_trip() {
    let list = encode_list(&[listed("wsa1", "C"), listed("wsa2", "Photos")]).unwrap();
    let mut expected = b"FLDS".to_vec();
    expected.extend_from_slice(&[2, 0, 0, 0, 4, 0]);
    expected.extend_from_slice(b"wsa1");
    expected.extend_from_slice(&[1, 0, b'C', 4, 0]);
    expected.extend_from_slice(b"wsa2");
    expected.extend_from_slice(&[6, 0]);
    expected.extend_from_slice(b"Photos");
    assert_eq!(list, expected);
    let (wanted, used) = decode_list(&list).unwrap().unwrap();
    assert_eq!(used, list.len());
    assert_eq!(
        wanted.into_iter().collect::<Vec<_>>(),
        [
            ("C".to_owned(), "wsa1".to_owned()),
            ("Photos".to_owned(), "wsa2".to_owned())
        ]
    );
    // Every prefix is "not yet"; bytes after the list are left.
    for end in 0..list.len() {
        assert_eq!(decode_list(&list[..end]), Ok(None), "{end}");
    }
    let mut more = list.clone();
    more.extend_from_slice(b"FLDS");
    assert_eq!(decode_list(&more).unwrap().unwrap().1, list.len());
    // An empty list unmounts everything.
    let empty = encode_list(&[]).unwrap();
    assert_eq!(decode_list(&empty).unwrap().unwrap().0.len(), 0);
}

#[test]
fn list_errors() {
    let mut wrong = raw_list(0, &[]);
    wrong[0] = b'X';
    assert_eq!(
        decode_list(&wrong),
        Err(ControlError::UnknownMagic(u32::from_le_bytes(*b"XLDS")))
    );
    assert_eq!(decode_list(&raw_list(65, &[])), Err(ControlError::TooManyShares(65)));
    assert_eq!(decode_list(&raw_list(1, &[b"", b"C"])), Err(ControlError::BadLength(0)));
    assert_eq!(
        decode_list(&raw_list(1, &[b"wsa1", &[b'a'; 1025]])),
        Err(ControlError::BadLength(1025))
    );
    // A length over the limit fails before its bytes come.
    let mut header = raw_list(1, &[]);
    header.extend_from_slice(&2000u16.to_le_bytes());
    assert_eq!(decode_list(&header), Err(ControlError::BadLength(2000)));
    for (share, folder) in [
        (&b"wsa 1"[..], &b"C"[..]),
        (b"../x", b"C"),
        (b"wsa1;uid=0", b"C"),
        (b"wsa1", b".hidden"),
        (b"wsa1", b"a/b"),
        (b"wsa1", b"a\0b"),
        (b"wsa1", &[b'a'; 256]),
        (b"wsa1", &[0xFF, 0xFE]),
    ] {
        assert_eq!(
            decode_list(&raw_list(1, &[share, folder])),
            Err(ControlError::InvalidName),
            "{share:?} {folder:?}"
        );
    }
    assert!(decode_list(&raw_list(1, &[b"wsa1", &[b'a'; 255]])).unwrap().is_some());
    // A later invalid share fails the whole list, even after valid ones.
    assert_eq!(
        decode_list(&raw_list(2, &[b"wsa1", b"C", b"bad name", b"D"])),
        Err(ControlError::InvalidName)
    );
    // A folder listed twice keeps the last share.
    let (wanted, _) = decode_list(&raw_list(2, &[b"wsa1", b"C", b"wsa2", b"C"]))
        .unwrap()
        .unwrap();
    assert_eq!(wanted.get("C").map(String::as_str), Some("wsa2"));
    assert_eq!(
        encode_list(&[listed(&"x".repeat(70_000), "C")]),
        Err(ControlError::TooLong)
    );
}

#[test]
fn guest_name_rules() {
    assert!(valid_share("wsa1") && valid_share("a-b_c.d") && valid_share("..")); // '.' is allowed, as in the guest
    assert!(!valid_share("") && !valid_share("wsa/1") && !valid_share("wsa 1") && !valid_share("ñ"));
    assert!(valid_folder("Photos (2)") && valid_folder("C") && valid_folder("Zdjęcia"));
    assert!(
        !valid_folder("") && !valid_folder(".x") && !valid_folder("..") && !valid_folder("a/b") && !valid_folder("a\0")
    );
    assert!(valid_folder(&"a".repeat(255)) && !valid_folder(&"a".repeat(256)));
}

#[test]
fn results() {
    let bytes = encode_result("Photos", 13).unwrap();
    let mut expected = b"FRES".to_vec();
    expected.extend_from_slice(&[6, 0]);
    expected.extend_from_slice(b"Photos");
    expected.extend_from_slice(&13i32.to_le_bytes());
    assert_eq!(bytes, expected);
    assert_eq!(
        decode_result(&bytes),
        Ok(Some((
            MountResult {
                folder: "Photos".into(),
                error: 13
            },
            bytes.len()
        )))
    );
    for end in 0..bytes.len() {
        assert_eq!(decode_result(&bytes[..end]), Ok(None));
    }
    assert_eq!(
        decode_result(&encode_result("", 0).unwrap()).unwrap().unwrap().0,
        MountResult {
            folder: String::new(),
            error: 0
        }
    );
    let mut wrong = bytes.clone();
    wrong[3] = 0;
    assert!(matches!(decode_result(&wrong), Err(ControlError::UnknownMagic(_))));
    assert_eq!(RESULT_MAGIC.to_le_bytes(), *b"FRES");
    let mut odd = b"FRES".to_vec();
    odd.extend_from_slice(&[1, 0, 0xFF]);
    odd.extend_from_slice(&(-1i32).to_le_bytes());
    assert_eq!(
        decode_result(&odd).unwrap().unwrap().0,
        MountResult {
            folder: "\u{FFFD}".into(),
            error: -1
        }
    );
}

#[test]
fn folder_names() {
    for (path, name) in [
        ("C:\\", "C"),
        ("C:\\\\", "C"),
        ("E:", "E"),
        ("D:\\Photos", "Photos"),
        ("D:\\Photos\\", "Photos"),
        ("D:\\Photos\\\\/", "Photos"),
        ("D:/Users/Ana/Music", "Music"),
        ("\\\\server\\share", "share"),
        ("\\\\server\\share\\", "share"),
        ("D:\\.config", "config"),
        ("D:\\ . x", "x"),
        ("D:\\...", "Folder"),
        ("D:\\a:b", "ab"),
        ("D:\\Zdjęcia z wakacji", "Zdjęcia z wakacji"),
        ("", "Folder"),
    ] {
        assert_eq!(folder_name(path), name, "{path:?}");
    }
    assert_eq!(folder_name(&format!("D:\\{}", "a".repeat(100))), "a".repeat(80));
    assert_eq!(folder_name(&format!("D:\\{}", "日".repeat(100))), "日".repeat(80));
    // Characters outside the BMP take two UTF-16 units: 40 of them fit.
    assert_eq!(folder_name(&format!("D:\\{}", "😀".repeat(50))), "😀".repeat(40));
}

#[test]
fn share_names() {
    let folders: Vec<String> = ["D:\\", "E:\\Photos", "F:\\Photos", "e:\\PHOTOS", "G:\\c", "H:\\Photos"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let shares = windows_shares(&['C', 'D'], &folders);
    let got: Vec<(&str, &str)> = shares.iter().map(|s| (s.name.as_str(), s.path.as_str())).collect();
    assert_eq!(
        got,
        [
            ("C", "C:\\"),
            ("D", "D:\\"),
            ("Photos", "E:\\Photos"),
            ("Photos (2)", "F:\\Photos"),
            ("c (2)", "G:\\c"),
            ("Photos (3)", "H:\\Photos"),
        ]
    );
    assert!(windows_shares(&[], &[]).is_empty());
}

fn share(name: &str, path: &str) -> WindowsShare {
    WindowsShare {
        name: name.into(),
        path: path.into(),
    }
}

#[test]
fn share_table() {
    let mut table = ShareTable::new();
    let mut added = Vec::new();
    let wanted = [share("Photos", "E:\\Photos"), share("C", "C:\\")];
    let update = table.update(&wanted, |s, p| {
        added.push((s.to_owned(), p.to_owned()));
        true
    });
    assert_eq!(
        added,
        [
            ("wsa1".to_owned(), "E:\\Photos".to_owned()),
            ("wsa2".to_owned(), "C:\\".to_owned())
        ]
    );
    // Listed in path order, without case.
    assert_eq!(table.served(), [listed("wsa2", "C"), listed("wsa1", "Photos")]);
    assert_eq!(update.list, Some(encode_list(&table.served()).unwrap()));
    assert!(update.removed.is_empty());

    // Nothing changed: nothing to send, nothing added.
    let update = table.update(&wanted, |_, _| panic!("no new share"));
    assert_eq!(update, Default::default());
    // Another name for the same path (case aside): a new list, no new share.
    let renamed = [share("Pictures", "e:\\photos"), share("C", "C:\\")];
    let update = table.update(&renamed, |_, _| panic!("no new share"));
    assert!(update.list.is_some());
    assert_eq!(table.served(), [listed("wsa2", "C"), listed("wsa1", "Pictures")]);
    // One goes, one that cannot be shared keeps its number from being given again.
    let update = table.update(&[share("C", "C:\\"), share("X", "X:\\")], |_, _| false);
    assert_eq!(update.removed, ["wsa1"]);
    assert_eq!(table.served(), [listed("wsa2", "C")]);
    let mut names = Vec::new();
    table.update(&[share("C", "C:\\"), share("X", "X:\\")], |s, _| {
        names.push(s.to_owned());
        true
    });
    assert_eq!(names, ["wsa4"]);
    let (wanted, _) = decode_list(&encode_list(&table.served()).unwrap()).unwrap().unwrap();
    assert_eq!(wanted.get("X").map(String::as_str), Some("wsa4"));

    // At most 64 shares.
    let many: Vec<WindowsShare> = (0..70)
        .map(|i| share(&format!("F{i}"), &format!("Z:\\{i:03}")))
        .collect();
    let mut fresh = ShareTable::new();
    let update = fresh.update(&many, |_, _| true);
    assert_eq!(update.dropped, 6);
    assert_eq!(fresh.served().len(), MAX_SHARES);
    assert!(
        decode_list(&update.list.unwrap()).unwrap().is_some(),
        "the guest takes a full list"
    );
}
