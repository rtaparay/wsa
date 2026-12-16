// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the kernel's SMB server asks and how the daemon answers
//! (`fs/smb/server/ksmbd_netlink.h`), the parts used here: one account, one share, no RPC.
//!
//! The structures are C's, with their padding; the tests pin their sizes to the ones the C++
//! daemon asserts.

use wsa_proto::smb::{ACCOUNT, PASSWORD_HASH_SIZE, SERVER_SID_SIZE, SHARE};

/// The generic netlink family.
pub const FAMILY: &str = "SMBD_GENL";

/// `KSMBD_EVENT_STARTING_UP`.
pub const STARTING_UP: u8 = 2;
const LOGIN_REQUEST: u8 = 4;
const LOGIN_RESPONSE: u8 = 5;
const SHARE_CONFIG_REQUEST: u8 = 6;
const SHARE_CONFIG_RESPONSE: u8 = 7;
const TREE_CONNECT_REQUEST: u8 = 8;
const TREE_CONNECT_RESPONSE: u8 = 9;
const RPC_REQUEST: u8 = 12;
const RPC_RESPONSE: u8 = 13;
const LOGIN_REQUEST_EXT: u8 = 16;
const LOGIN_RESPONSE_EXT: u8 = 17;

const ACCOUNT_SIZE: usize = 48;
const HASH_SIZE: usize = 18;
const SHARE_NAME_SIZE: usize = 64;

const GLOBAL_SMB2_ENCRYPTION_OFF: u32 = 1 << 3; // loopback and vsock: signing is enough
const SIGNING_AUTO: u32 = 2;
const USER_OK: u16 = 1 << 0;
const USER_BAD_USER: u16 = 1 << 3;
const USER_EXTENSION: u16 = 1 << 6;
const SHARE_AVAILABLE: u32 = 1 << 0;
const SHARE_BROWSEABLE: u32 = 1 << 1;
const SHARE_WRITEABLE: u32 = 1 << 2;
const SHARE_OPLOCKS: u32 = 1 << 7;
const SHARE_PIPE: u32 = 1 << 8;
const SHARE_HIDE_DOT_FILES: u32 = 1 << 9;
const SHARE_NO_FORCED_ID: u16 = 0xFFFF;
const TREE_OK: u16 = 0;
const TREE_NO_SHARE: u16 = 2;
const TREE_WRITABLE: u16 = 1 << 2;
const RPC_NOT_IMPLEMENTED: u32 = 0x40;

// Files are touched as media_rw with ext_data_rw and ext_obb_rw, the IDs MediaProvider uses, so
// that apps' own folders in Android/data can be read.
const MEDIA_RW: u32 = 1023;
const EXT_DATA_RW: u32 = 1078;
const EXT_OBB_RW: u32 = 1079;

/// The folder of the share: the storage apps see as /sdcard. An Android path: WSA runs Android in a
/// container (mount and PID namespaces of its own, made by WSA's init from WSL), and the server
/// resolves share paths from the root of the process that started it, this one (kernel patch 0004;
/// its kernel threads alone would look in the VM's root).
pub const SHARE_PATH: &str = "/data/media/0";
/// Hidden from Windows: WSA's mount of the Windows user folder and PC, where wsa-folders mounts the
/// Windows drives and folders the host shares (`device/wsa/wsa_x86_64/folders`): the drive would
/// show Windows its own folders again (the server does not cross mounts anyway). NUL-separated.
const VETO_LIST: &[u8] = b"Windows\0PC";
const IPC_SHARE: &str = "IPC$";

/// A C structure on its way to the kernel.
#[derive(Default)]
struct Structure(Vec<u8>);

impl Structure {
    fn u8(mut self, value: u8) -> Self {
        self.0.push(value);
        self
    }

    fn u16(mut self, value: u16) -> Self {
        self.0.extend_from_slice(&value.to_ne_bytes());
        self
    }

    fn u32(mut self, value: u32) -> Self {
        self.0.extend_from_slice(&value.to_ne_bytes());
        self
    }

    fn bytes(mut self, value: &[u8]) -> Self {
        self.0.extend_from_slice(value);
        self
    }

    fn zeroes(mut self, count: usize) -> Self {
        self.0.resize(self.0.len() + count, 0);
        self
    }

    /// `char[size]`, cut to leave at least one NUL (`strlcpy`).
    fn text(self, value: &[u8], size: usize) -> Self {
        let value = &value[..value.len().min(size.saturating_sub(1))];
        self.bytes(value).zeroes(size - value.len())
    }
}

/// The C string in a `char[size]` at `at`, whose last byte counts as NUL; `None` when the
/// structure, of `whole` bytes, is cut short.
fn text_in(data: &[u8], whole: usize, at: usize, size: usize) -> Option<&[u8]> {
    let field = data.get(..whole)?.get(at..at + size - 1)?;
    field.split(|&b| b == 0).next()
}

/// The server's settings: SMB 3.0 to 3.1.1, listening on lo only. `sid` is its SID's
/// sub-authorities, stable per installation.
pub fn startup(sid: &[u8; SERVER_SID_SIZE]) -> Vec<u8> {
    const INTERFACES: &[u8] = b"lo\0"; // each with its NUL
    Structure::default()
        .u32(GLOBAL_SMB2_ENCRYPTION_OFF)
        .u32(SIGNING_AUTO)
        .text(b"SMB3_00", 16)
        .text(b"SMB3_11", 16)
        .text(b"ANDROID", 16)
        .text(b"WORKGROUP", 64)
        .text(b"WSA-Rust Android", 64)
        .u16(445)
        .u16(0) // ipc_timeout in seconds; 0: no heartbeat from the kernel
        .u32(0) // deadtime
        .u32(10_000) // file_max
        .zeroes(3 * 4) // smb2_max_write, smb2_max_read, smb2_max_trans: the kernel's own
        .u32(64) // FILE_SUPPORTS_SPARSE_FILES, as ksmbd-tools
        .bytes(sid)
        .zeroes(3 * 4) // smb2_max_credits, smbd_max_io_size, max_connections
        .u8(1) // bind_interfaces_only
        .zeroes(4 + 499) // max_ip_connections, reserved
        .u32(INTERFACES.len() as u32)
        .bytes(INTERFACES)
        .0
}

/// The answer to one of the server's questions.
#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    /// The event it is sent as.
    pub event: u8,
    /// Its structure.
    pub data: Vec<u8>,
    /// The account of a sign-in that was refused, for the log.
    pub refused: Option<String>,
}

/// Answers a question of the server; `password` is the account's NT hash while the drive is on.
/// `None`: the question is cut short, or needs no answer (heartbeats, tree disconnects, logouts).
pub fn answer(event: u8, question: &[u8], password: Option<&[u8; PASSWORD_HASH_SIZE]>) -> Option<Answer> {
    let handle = u32::from_ne_bytes(question.get(..4)?.try_into().ok()?);
    let answer = |event: u8, structure: Structure| {
        Some(Answer {
            event,
            data: structure.0,
            refused: None,
        })
    };
    match event {
        LOGIN_REQUEST => login(handle, login_account(question)?, password),
        LOGIN_REQUEST_EXT => {
            login_account(question)?;
            // The groups that come with the account (USER_EXTENSION).
            let groups = Structure::default()
                .u32(handle)
                .u32(2)
                .zeroes(128)
                .u32(EXT_DATA_RW)
                .u32(EXT_OBB_RW);
            answer(LOGIN_RESPONSE_EXT, groups)
        }
        SHARE_CONFIG_REQUEST => {
            let name = text_in(question, 4 + SHARE_NAME_SIZE + 64, 4, SHARE_NAME_SIZE)?;
            answer(SHARE_CONFIG_RESPONSE, share_config(handle, name))
        }
        TREE_CONNECT_REQUEST => {
            let share = text_in(question, 264, 24 + ACCOUNT_SIZE, SHARE_NAME_SIZE)?;
            let (status, flags) = match password {
                Some(_) if is(share, SHARE) => (TREE_OK, TREE_WRITABLE),
                Some(_) if is(share, IPC_SHARE) => (TREE_OK, 0),
                _ => (TREE_NO_SHARE, 0),
            };
            answer(
                TREE_CONNECT_RESPONSE,
                Structure::default().u32(handle).u16(status).u16(flags).zeroes(64),
            )
        }
        // No RPC over IPC$ (lists of shares): Windows maps the share by its name.
        RPC_REQUEST if question.len() >= 12 => answer(
            RPC_RESPONSE,
            Structure::default().u32(handle).u32(RPC_NOT_IMPLEMENTED).u32(0),
        ),
        _ => None,
    }
}

fn is(name: &[u8], expected: &str) -> bool {
    name.eq_ignore_ascii_case(expected.as_bytes())
}

/// The account of a login request.
fn login_account(question: &[u8]) -> Option<&[u8]> {
    text_in(question, 4 + ACCOUNT_SIZE + 64, 4, ACCOUNT_SIZE)
}

fn login(handle: u32, account: &[u8], password: Option<&[u8; PASSWORD_HASH_SIZE]>) -> Option<Answer> {
    let password = password.filter(|_| is(account, ACCOUNT));
    let (id, status) = match password {
        Some(_) => (MEDIA_RW, USER_OK | USER_EXTENSION),
        None => (0, USER_BAD_USER),
    };
    let hash: &[u8] = password.map_or(&[], |hash| hash);
    let data = Structure::default()
        .u32(handle)
        .u32(id)
        .u32(id)
        .text(account, ACCOUNT_SIZE)
        .u16(status)
        .u16(hash.len() as u16)
        .bytes(hash)
        .zeroes(HASH_SIZE - hash.len() + 2 + 64) // the rest of the hash, padding, reserved
        .0;
    let refused = password
        .is_none()
        .then(|| String::from_utf8_lossy(account).into_owned());
    Some(Answer {
        event: LOGIN_RESPONSE,
        data,
        refused,
    })
}

/// One share, /data/media/0. Mounts below it are not followed, and the Windows folders mounted
/// there are hidden. Any other name has flags 0: "no such share".
fn share_config(handle: u32, name: &[u8]) -> Structure {
    let storage = is(name, SHARE);
    let flags = if storage {
        SHARE_AVAILABLE | SHARE_BROWSEABLE | SHARE_WRITEABLE | SHARE_OPLOCKS | SHARE_HIDE_DOT_FILES
    } else if is(name, IPC_SHARE) {
        SHARE_AVAILABLE | SHARE_PIPE
    } else {
        0
    };
    let modes: [u16; 4] = if storage { [0o660, 0o770, 0o660, 0o770] } else { [0; 4] };
    // The veto list, a NUL, then the path and its NUL.
    let payload = if storage {
        [VETO_LIST, b"\0", SHARE_PATH.as_bytes(), b"\0"].concat()
    } else {
        Vec::new()
    };
    Structure::default()
        .u32(handle)
        .u32(flags)
        .u16(modes[0]) // create_mask
        .u16(modes[1]) // directory_mask
        .u16(modes[2]) // force_create_mode
        .u16(modes[3]) // force_directory_mode
        .u16(SHARE_NO_FORCED_ID) // force_uid
        .u16(SHARE_NO_FORCED_ID) // force_gid
        .text(name, SHARE_NAME_SIZE)
        .zeroes(111 * 4)
        .u32(payload.len() as u32)
        .u32(if storage { VETO_LIST.len() as u32 } else { 0 })
        .bytes(&payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netlink::tests::Random;

    const HASH: [u8; 16] = *b"0123456789abcdef";

    fn login_request(account: &str) -> Vec<u8> {
        Structure::default()
            .u32(9)
            .text(account.as_bytes(), ACCOUNT_SIZE)
            .zeroes(64)
            .0
    }

    fn share_request(name: &str) -> Vec<u8> {
        Structure::default()
            .u32(9)
            .text(name.as_bytes(), SHARE_NAME_SIZE)
            .zeroes(64)
            .0
    }

    fn tree_request(share: &str) -> Vec<u8> {
        let head = Structure::default()
            .u32(9)
            .zeroes(20)
            .text(ACCOUNT.as_bytes(), ACCOUNT_SIZE);
        head.text(share.as_bytes(), SHARE_NAME_SIZE).zeroes(128).0
    }

    fn ask(event: u8, question: &[u8], on: bool) -> Vec<u8> {
        answer(event, question, on.then_some(&HASH)).unwrap().data
    }

    #[test]
    fn sizes_are_the_kernels() {
        // smbd.cpp: static_assert on each structure.
        assert_eq!(startup(&[0; 12]).len(), 744 + 3);
        assert_eq!(login_request("x").len(), 116);
        assert_eq!(ask(LOGIN_REQUEST, &login_request("x"), true).len(), 148);
        assert_eq!(ask(LOGIN_REQUEST_EXT, &login_request("x"), true).len(), 136 + 8);
        assert_eq!(ask(SHARE_CONFIG_REQUEST, &share_request("x"), true).len(), 536);
        assert_eq!(
            ask(SHARE_CONFIG_REQUEST, &share_request("Android"), true).len(),
            536 + 11 + 14
        );
        assert_eq!(tree_request("x").len(), 264);
        assert_eq!(ask(TREE_CONNECT_REQUEST, &tree_request("x"), true).len(), 72);
        assert_eq!(ask(RPC_REQUEST, &[0; 12], true).len(), 12);
    }

    #[test]
    fn startup_listens_on_lo_only() {
        let settings = startup(b"abcdefghijkl");
        assert_eq!(&settings[184..188], [0xBD, 1, 0, 0]); // port 445, no heartbeat
        assert_eq!(&settings[212..224], b"abcdefghijkl");
        assert_eq!(settings[236], 1); // bind_interfaces_only
        assert_eq!(&settings[740..], [3, 0, 0, 0, b'l', b'o', 0]);
    }

    #[test]
    fn one_account_while_the_drive_is_on() {
        for account in ["wsa-next", "WSA-Next"] {
            let found = answer(LOGIN_REQUEST, &login_request(account), Some(&HASH)).unwrap();
            assert_eq!((found.event, found.refused), (LOGIN_RESPONSE, None));
            assert_eq!(&found.data[..12], [9, 0, 0, 0, 0xFF, 3, 0, 0, 0xFF, 3, 0, 0]);
            assert_eq!(&found.data[60..64], [0x41, 0, 16, 0]);
            assert_eq!(&found.data[64..80], HASH);
        }
        for (account, on) in [("wsa-next", false), ("guest", true), ("", true), ("wsa-next2", true)] {
            let found = answer(LOGIN_REQUEST, &login_request(account), on.then_some(&HASH)).unwrap();
            assert_eq!(found.refused.as_deref(), Some(account));
            assert_eq!(&found.data[60..64], [8, 0, 0, 0]);
            assert!(
                found.data[4..12].iter().chain(&found.data[64..]).all(|&b| b == 0),
                "no IDs, no hash"
            );
        }
    }

    #[test]
    fn one_share_and_its_path_is_fixed() {
        let found = ask(SHARE_CONFIG_REQUEST, &share_request("android"), true);
        assert_eq!(&found[4..8], (0x287u32).to_ne_bytes());
        assert_eq!(&found[16..20], [0xFF; 4]);
        assert_eq!(&found[528..536], [25, 0, 0, 0, 10, 0, 0, 0]);
        assert_eq!(&found[536..], b"Windows\0PC\0/data/media/0\0");
        let ipc = ask(SHARE_CONFIG_REQUEST, &share_request("ipc$"), true);
        assert_eq!((&ipc[4..8], ipc.len()), (&(0x101u32).to_ne_bytes()[..], 536));
        // No other name, however it looks, reaches a path.
        for name in [
            "",
            "C$",
            "Android/..",
            "Android\\..",
            "..",
            "/data",
            "Android ",
            "media",
        ] {
            let found = ask(SHARE_CONFIG_REQUEST, &share_request(name), true);
            assert_eq!((&found[4..8], found.len()), (&[0; 4][..], 536), "{name}");
            assert_eq!(
                &ask(TREE_CONNECT_REQUEST, &tree_request(name), true)[4..8],
                [2, 0, 0, 0],
                "{name}"
            );
        }
    }

    #[test]
    fn trees_need_the_drive_on() {
        assert_eq!(
            &ask(TREE_CONNECT_REQUEST, &tree_request("Android"), true)[..8],
            [9, 0, 0, 0, 0, 0, 4, 0]
        );
        assert_eq!(&ask(TREE_CONNECT_REQUEST, &tree_request("IPC$"), true)[4..8], [0; 4]);
        assert_eq!(
            &ask(TREE_CONNECT_REQUEST, &tree_request("Android"), false)[4..8],
            [2, 0, 0, 0]
        );
        assert_eq!(
            &ask(TREE_CONNECT_REQUEST, &tree_request("IPC$"), false)[4..8],
            [2, 0, 0, 0]
        );
    }

    #[test]
    fn names_without_their_nul() {
        let mut long = login_request("");
        long[4..52].fill(b'a');
        let found = answer(LOGIN_REQUEST, &long, Some(&HASH)).unwrap();
        assert_eq!(found.refused.unwrap().len(), 47);
        assert_eq!((found.data[58], found.data[59]), (b'a', 0));
    }

    #[test]
    fn short_questions_have_no_answer() {
        for (event, question) in [
            (LOGIN_REQUEST, login_request("wsa-next")),
            (LOGIN_REQUEST_EXT, login_request("wsa-next")),
            (SHARE_CONFIG_REQUEST, share_request("Android")),
            (TREE_CONNECT_REQUEST, tree_request("Android")),
            (RPC_REQUEST, vec![0; 12]),
        ] {
            assert!(answer(event, &question, Some(&HASH)).is_some());
            for n in 0..question.len() {
                assert_eq!(
                    answer(event, &question[..n], Some(&HASH)),
                    None,
                    "event {event}, {n} bytes"
                );
            }
        }
        for event in [0, 1, 3, 10, 11, 14, 15, 18, 255] {
            assert_eq!(answer(event, &[0; 300], Some(&HASH)), None);
        }
    }

    #[test]
    fn random_questions_never_panic() {
        let mut random = Random::new(2);
        for _ in 0..20_000 {
            let mut question = random.bytes(300);
            question.resize(question.len().max(random.next() as usize % 300), 0);
            let _ = answer(random.next() as u8 % 20, &question, Some(&HASH));
        }
    }
}
