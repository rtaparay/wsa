// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Android's storage as a drive in Windows (discussion #90): setting "AndroidDrive", off by
//! default. Port of `legacy/src/host/Share.{h,cpp}` (namespace `WN::Host`); the wire format is
//! [`wsa_proto::smb`].
//!
//! In Android, wsa-smbd hands /sdcard (/data/media/0) to the kernel's SMB server, which listens on
//! Android's loopback only. While the setting is on and WSA runs, this host:
//! - turns the drive on in Android over vsock "WSSM" with the NT hash of its password. The password
//!   is derived from the seed DPAPI keeps for this Windows user ([`crate::identity`]): nobody types
//!   it, and it is not stored anywhere;
//! - listens on 127.0.0.1 on a port Windows picks (Windows' SMB client reaches no other loopback
//!   address) and relays each connection to Android over vsock. The drive does not depend on WSA's
//!   network mode or Android's address, and nothing outside this PC reaches it;
//! - maps `\\127.0.0.1\Android` to a free drive letter in the user's own logon session (this host
//!   runs elevated, Explorer does not) with that port, and removes the mapping when WSA or the
//!   setting ends. SMB on a port other than 445 needs Windows 11 24H2 (build 26100).
//!
//! | C++ | Rust |
//! |---|---|
//! | `Password`, `NtHash` | [`password_from_key`] (pure), [`nt_hash`] |
//! | `FreeLetter` | [`free_letter`] (pure) |
//! | `ShellToken`, `AsShellUser`, `SessionUses`, `Map`, `Unmap`, `TellExplorer` | [`NetUseMapper`], a [`DriveMapper`] |
//! | `Session`, `Accept`, `Relay`, `WaitForEnd` | [`session`] over a [`DriveEnv`] |
//! | `AndroidDriveSupported`, `AndroidDriveLetter` | [`android_drive_supported`], [`android_drive_letter`] |
//! | `RunAndroidDrive` | [`run`] |
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use wsa_hyperv::{StopSource, StopToken};
use wsa_proto::smb::{ControlHello, DATA_HELLO, PASSWORD_HASH_SIZE, Reply, SERVER_SID_SIZE};
use wsa_win::settings::Store;

use crate::crypto::{md4, wipe, wipe_string};
use crate::hooks::log;
use crate::io::{Duplex, read_exact, relay, wait_for_end, wake_accept, write_all};

mod win;

pub use win::{NetUseMapper, android_drive_supported};

/// The share Windows maps (the guest's share name and address: part of the protocol).
pub const REMOTE: &str = r"\\127.0.0.1\Android";
/// Explorer's label of the drive ("Android").
pub const LABEL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\MountPoints2\##127.0.0.1#Android";
/// HMAC message of the password ([`crate::identity::identity_key`]).
pub const PASSWORD_LABEL: &str = "WSA-Next Android drive password 1";
/// HMAC message of the server SID: apart from the password, as clients see the SID.
pub const SID_LABEL: &str = "WSA-Next Android drive SID 1";
/// The letter while mapped ("Z:"), empty otherwise.
pub const DRIVE_SETTING: &str = "AndroidDriveLetter";
/// The letter mapped last: taken again when free.
pub const LAST_DRIVE_SETTING: &str = "AndroidDriveLast";
/// How long one SMB connection waits for Android's server.
pub const CONNECT_LIMIT_MS: u32 = 10_000;
/// The most SMB connections relayed at once.
pub const MAX_RELAYS: usize = 64;
/// The first Windows build that maps SMB shares on another port than 445.
pub const ALTERNATIVE_PORT_BUILD: u32 = 26100;
/// Copy buffer of each direction (`Pump` of `Share.cpp`).
const BUFFER_SIZE: usize = 256 * 1024;
const WSAECONNRESET: i32 = 10054;

/// The share's password: 24 characters (URL-safe base64 alphabet) from the first 18 bytes of the
/// installation's secret for [`PASSWORD_LABEL`] (`Password`).
#[must_use]
pub fn password_from_key(key: &[u8; 32]) -> String {
    const CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut password = String::with_capacity(24);
    for chunk in key[..18].as_chunks::<3>().0 {
        let bits = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        for shift in [18, 12, 6, 0] {
            password.push(char::from(CHARS[((bits >> shift) & 63) as usize]));
        }
    }
    password
}

/// MD4 of the UTF-16LE password: what the SMB server checks NTLM sign-ins against (`NtHash`).
#[must_use]
pub fn nt_hash(password: &str) -> Option<[u8; PASSWORD_HASH_SIZE]> {
    let mut bytes: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let hash = md4(&bytes);
    wipe(&mut bytes);
    hash
}

/// The bit of drive `letter` ("Z:" or 'Z') in a mask of used letters (A = bit 0).
#[must_use]
pub fn letter_bit(letter: char) -> u32 {
    let upper = letter.to_ascii_uppercase();
    if upper.is_ascii_uppercase() {
        1 << (upper as u32 - 'A' as u32)
    } else {
        0
    }
}

/// A letter free in `used`, from Z: down to D:, the one mapped last (`last`, "X:") first
/// (`FreeLetter`); `None` when all are taken.
#[must_use]
pub fn free_letter(used: u32, last: &str) -> Option<String> {
    let mut chars = last.chars();
    if let (Some(c), Some(':'), None) = (chars.next(), chars.next(), chars.next())
        && ('D'..='Z').contains(&c)
        && used & letter_bit(c) == 0
    {
        return Some(last.to_owned());
    }
    ('D'..='Z')
        .rev()
        .find(|&c| used & letter_bit(c) == 0)
        .map(|c| format!("{c}:"))
}

/// The drive letter while the drive is mapped ("Z:"); empty otherwise. Any process.
#[must_use]
pub fn android_drive_letter() -> String {
    Store::user().read(DRIVE_SETTING, "")
}

/// A mapping made by a [`DriveMapper`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapped {
    /// "Z:".
    pub letter: String,
    /// Also mapped in this host's own (elevated) logon session.
    pub elevated: bool,
}

/// Maps the share to a drive letter and removes the mapping.
pub trait DriveMapper: Sync {
    /// Maps [`REMOTE`] on 127.0.0.1:`port` with `password`; `None` when it could not (logged).
    fn map(&self, password: &str, port: u16, stop: &StopToken) -> Option<Mapped>;
    /// Removes a mapping [`DriveMapper::map`] made.
    fn unmap(&self, mapped: &Mapped);
}

/// What a drive session needs: Android's SMB server and the mapping.
pub trait DriveEnv: Sync {
    /// A connection to wsa-smbd.
    type Stream: Duplex + 'static;
    /// `Guest::ConnectWhenReady(WSSM, stop, CONNECT_LIMIT_MS)`.
    fn connect_android(&self, stop: &StopToken) -> Option<Self::Stream>;
    /// The mapping.
    fn mapper(&self) -> &dyn DriveMapper;
}

/// One connection of Windows' SMB client (`Relay`): to the server in Android over vsock, the data
/// magic, then both ways.
fn relay_one<E: DriveEnv>(client: TcpStream, env: &E, stop: &StopToken) {
    let Some(vm) = env.connect_android(stop) else { return };
    if !write_all(&vm, &DATA_HELLO) {
        return;
    }
    let client = Arc::new(client);
    let vm = Arc::new(vm);
    let _end = {
        let (c, v) = (Arc::clone(&client), Arc::clone(&vm));
        stop.on_stop(move || {
            c.abort();
            v.abort();
        })
    };
    relay(&*client, &*vm, BUFFER_SIZE);
}

/// `Accept`: the SMB client's connections until the listener is closed (`closed` set first), each
/// relayed on a thread of its own; returning stops and joins the relays.
fn accept<E: DriveEnv>(listener: &TcpListener, closed: &AtomicBool, env: &E) {
    let relays_stop = StopSource::new();
    std::thread::scope(|s| {
        let mut relays: Vec<std::thread::ScopedJoinHandle<'_, ()>> = Vec::new();
        loop {
            let client = match listener.accept() {
                Ok((c, _)) => c,
                Err(e) => {
                    if closed.load(Ordering::SeqCst) {
                        break;
                    }
                    if e.raw_os_error() != Some(WSAECONNRESET) {
                        log!("android drive: accept failed (error {})", e.raw_os_error().unwrap_or(0));
                        break;
                    }
                    continue;
                }
            };
            if closed.load(Ordering::SeqCst) {
                break; // the wake-up connection
            }
            relays.retain(|r| !r.is_finished());
            if relays.len() >= MAX_RELAYS {
                continue;
            }
            let token = relays_stop.token();
            relays.push(s.spawn(move || relay_one(client, env, &token)));
        }
        relays_stop.request_stop();
    });
}

/// One control connection to wsa-smbd: the drive while it lasts (`Session`). Sends the hello with
/// `hash` and `sid`; when Android's kernel runs the SMB server, listens on 127.0.0.1, has the share
/// mapped, and waits for the end of the connection (Android or WSA ended, or a stop); then removes
/// the mapping and stops the relays.
pub fn session<D: Duplex + ?Sized, E: DriveEnv>(
    control: &D,
    stop: &StopToken,
    hash: &[u8; PASSWORD_HASH_SIZE],
    sid: &[u8; SERVER_SID_SIZE],
    password: &str,
    env: &E,
) {
    let mut hello = ControlHello {
        password_hash: *hash,
        server_sid: *sid,
    }
    .encode();
    let sent = write_all(control, &hello);
    wipe(&mut hello);
    let mut reply = [0u8; 1];
    if !sent || !read_exact(control, &mut reply) {
        return;
    }
    if reply[0] != Reply::Started.raw() {
        log!("android drive: Android's kernel has no SMB server");
        wait_for_end(control); // a session that ends would be connected again at once
        return;
    }
    let listener = match TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr().map(|a| (l, a.port()))) {
        Ok(l) => l,
        Err(e) => {
            log!(
                "android drive: cannot listen on 127.0.0.1 (error {})",
                e.raw_os_error().unwrap_or(0)
            );
            wait_for_end(control);
            return;
        }
    };
    let (listener, port) = listener;
    let closed = AtomicBool::new(false);
    std::thread::scope(|s| {
        // Windows' SMB client connects while NetUseAdd runs: connections are taken from the start.
        s.spawn(|| accept(&listener, &closed, env));
        let mapped = env.mapper().map(password, port, stop);
        wait_for_end(control); // Android or WSA ended, or the drive was turned off (a stop)
        if let Some(mapped) = &mapped {
            env.mapper().unmap(mapped);
        }
        closed.store(true, Ordering::SeqCst);
        wake_accept(&listener); // ends the acceptor, which stops and joins the relays
    });
}

/// The real environment: vsock "WSSM" of WSA's VM and `NetUseAdd`.
#[derive(Debug)]
pub struct WsaDrive {
    mapper: NetUseMapper,
}

impl DriveEnv for WsaDrive {
    type Stream = wsa_hyperv::HvSocket;
    fn connect_android(&self, stop: &StopToken) -> Option<Self::Stream> {
        wsa_hyperv::connect_when_ready(wsa_proto::smb::PORT, stop, CONNECT_LIMIT_MS, || {})
    }
    fn mapper(&self) -> &dyn DriveMapper {
        &self.mapper
    }
}

/// Keeps the drive while WSA runs, until `stop` (`RunAndroidDrive`). Administrator.
pub fn run(stop: &StopToken) {
    let password = crate::identity::identity_key(PASSWORD_LABEL).map(|mut key| {
        let p = password_from_key(&key);
        wipe(&mut key);
        p
    });
    let hash = password.as_deref().and_then(nt_hash);
    let sid_key = crate::identity::identity_key(SID_LABEL);
    let (Some(mut password), Some(mut hash), Some(mut sid_key)) = (password, hash, sid_key) else {
        log!("android drive: no password (DPAPI failed)");
        return;
    };
    let mut sid = [0u8; SERVER_SID_SIZE];
    sid.copy_from_slice(&sid_key[..SERVER_SID_SIZE]);
    wipe(&mut sid_key);
    let store = Store::user();
    let _ = store.write(DRIVE_SETTING, ""); // what a host that did not end cleanly left
    let env = WsaDrive {
        mapper: NetUseMapper::new(store),
    };
    wsa_hyperv::serve(
        wsa_proto::smb::PORT,
        "Android drive",
        |socket, s| session(socket, s, &hash, &sid, &password, &env),
        stop,
    );
    wipe_string(&mut password);
    wipe(&mut hash);
    wipe(&mut sid);
}

#[cfg(test)]
mod tests;
