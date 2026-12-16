// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Windows drives and folders in Android (the other direction of discussion #90): settings
//! "WindowsDrives" (every local drive, off by default) and "WindowsFolders" (the folders the user
//! added). Port of `legacy/src/host/Folders.{h,cpp}` (namespace `WN::Host`); the control messages,
//! the naming and the share table are [`wsa_9p::control`].
//!
//! DECISION 2026-12-12: Windows' own Plan9 server stays (`p9fs::Plan9FileSystem` in
//! `System32\vp9fs.dll`, the one WSL's drvfs uses); `wsa-9p`'s own 9P server is not used. While
//! something is shared and WSA runs, this host:
//! - starts that server for WSA's VM on vsock port "WSP9" in a process of its own (this app's
//!   executable with the argument `folders-server`), with the user's rights but not an
//!   administrator's (what UAC gives the user's own programs): Android reaches files as the user
//!   would in Explorer, whatever runs as root in Android;
//! - adds every drive and folder to it as a share, and tells wsa-folders in Android over vsock
//!   "WSFD" which ones to mount: drives at /sdcard/PC/C, /sdcard/PC/D..., folders at
//!   /sdcard/PC/<the folder's name>;
//! - follows changes of the settings while WSA runs, and ends it all with WSA or the settings.
//!
//! The folders-server's requests on its standard input: a u32 operation ([`Op`]), a u32 size and
//! the data; each answered with an HRESULT on its standard output.
//!
//! | C++ | Rust |
//! |---|---|
//! | `IPlan9FileSystem`, `RunFolderServer` | [`run_folder_server`]; its loop [`serve_requests`] over a [`Plan9`] |
//! | `UserToken`, `FolderServer` | [`FolderServer`], a [`ShareServer`] |
//! | `Session`, `ReadResults` | [`session`] |
//! | `WindowsShares`, `WindowsDrivesEnabled`, `WindowsFolders` | [`windows_shares`] (naming: [`wsa_9p::control::windows_shares`]) |
//! | `WindowsFoldersChanged`, `ChangedEvent` | [`windows_folders_changed`] |
//! | `RunWindowsFolders` | [`run`] |
use std::io::{Read, Write};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use wsa_9p::control::{MAX_SHARES, RESULT_MAGIC, ShareTable, WindowsShare, decode_result};
use wsa_hyperv::{Guid, StopSource, StopToken};

use crate::hooks::log;
use crate::io::{Duplex, Signals, read_exact, write_all};

mod server;
mod win;

pub use server::{FolderServer, run_folder_server};
pub use win::windows_shares;

/// The argument that makes this app's executable the Plan9 server's process.
pub const SERVER_ARGUMENT: &str = "folders-server";
/// The largest request to the folders-server.
pub const MAX_REQUEST: u32 = 64 * 1024;
/// WSL's `Plan9ShareFlags`: options after the share's name in the client's aname (uid, gid, masks:
/// what the files show as in Android). No sub-paths: Android reaches the shares and nothing else.
pub const ALLOW_OPTIONS: u32 = 0x20;
/// The setting "every local drive" (DWORD).
pub const WINDOWS_DRIVES_SETTING: &str = "WindowsDrives";
/// The setting "the folders added" (REG_MULTI_SZ).
pub const WINDOWS_FOLDERS_SETTING: &str = "WindowsFolders";

/// `E_FAIL`.
pub const E_FAIL: i32 = 0x8000_4005_u32 as i32;
/// `E_INVALIDARG`.
pub const E_INVALIDARG: i32 = 0x8007_0057_u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_BROKEN_PIPE)`.
pub const BROKEN_PIPE: i32 = 0x8007_006D_u32 as i32;

/// A request to the folders-server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Op {
    /// The VM's GUID (16 bytes) and the vsock port (u32): `Init` and `Resume`.
    Init = 1,
    /// Two texts, the share's name and the Windows path: `AddSharePath`.
    Add = 2,
    /// One text, the share's name: `RemoveShare`.
    Remove = 3,
}

/// A request's bytes: the operation, the size, the data.
#[must_use]
pub fn encode_request(op: Op, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + data.len());
    out.extend_from_slice(&(op as u32).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// The data of [`Op::Init`]: the GUID as Windows lays it out in memory, then the port.
#[must_use]
pub fn init_payload(vm: &Guid, port: u32) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[..4].copy_from_slice(&vm.data1.to_le_bytes());
    out[4..6].copy_from_slice(&vm.data2.to_le_bytes());
    out[6..8].copy_from_slice(&vm.data3.to_le_bytes());
    out[8..16].copy_from_slice(&vm.data4);
    out[16..].copy_from_slice(&port.to_le_bytes());
    out
}

/// The GUID and port of [`init_payload`] bytes.
#[must_use]
pub fn parse_init(data: &[u8]) -> Option<(Guid, u32)> {
    if data.len() != 20 {
        return None;
    }
    let vm = Guid {
        data1: u32::from_le_bytes(data[..4].try_into().ok()?),
        data2: u16::from_le_bytes(data[4..6].try_into().ok()?),
        data3: u16::from_le_bytes(data[6..8].try_into().ok()?),
        data4: data[8..16].try_into().ok()?,
    };
    Some((vm, u32::from_le_bytes(data[16..].try_into().ok()?)))
}

/// Texts as the folders-server takes them: NUL-terminated UTF-16LE strings, one after the other.
#[must_use]
pub fn texts_payload(texts: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for text in texts {
        for unit in text.encode_utf16().chain(std::iter::once(0)) {
            out.extend_from_slice(&unit.to_le_bytes());
        }
    }
    out
}

/// The texts of a request (`wcsnlen` up to each NUL; the last may end without one; an odd last
/// byte is ignored).
#[must_use]
pub fn parse_texts(data: &[u8]) -> Vec<String> {
    let units: Vec<u16> = data.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let mut texts = Vec::new();
    let mut at = 0;
    while at < units.len() {
        let len = units[at..].iter().position(|&u| u == 0).unwrap_or(units.len() - at);
        texts.push(String::from_utf16_lossy(&units[at..at + len]));
        at += len + 1;
    }
    texts
}

/// Windows' Plan9 file server, as the folders-server uses it.
pub trait Plan9 {
    /// `Init(vmId, port)`.
    fn init(&mut self, vm: &Guid, port: u32) -> i32;
    /// `Resume()`: without it the server takes no connection.
    fn resume(&mut self) -> i32;
    /// `AddSharePath(name, path, flags)`.
    fn add_share_path(&mut self, name: &str, path: &str, flags: u32) -> i32;
    /// `RemoveShare(name)`.
    fn remove_share(&mut self, name: &str) -> i32;
    /// `Teardown()`.
    fn teardown(&mut self) -> i32;
}

fn failed(hr: i32) -> bool {
    hr < 0
}

/// The folders-server's loop (`RunFolderServer` after `CoCreateInstance`): requests from `input`,
/// one HRESULT each to `output`, until the input ends, a request is larger than [`MAX_REQUEST`] or
/// an answer cannot be written. `server` is the Plan9 server, or the HRESULT that creating it
/// failed with (then every request answers that). Tears the server down at the end if it ran.
pub fn serve_requests(mut input: impl Read, mut output: impl Write, mut server: Result<&mut dyn Plan9, i32>) {
    let mut running = false;
    loop {
        let mut header = [0u8; 8];
        if input.read_exact(&mut header).is_err() {
            break;
        }
        let op = u32::from_le_bytes(header[..4].try_into().unwrap_or_default());
        let size = u32::from_le_bytes(header[4..].try_into().unwrap_or_default());
        if size > MAX_REQUEST {
            break;
        }
        let mut data = vec![0u8; size as usize];
        if input.read_exact(&mut data).is_err() {
            break;
        }
        let texts = parse_texts(&data);
        let hr = match &mut server {
            Err(hr) => *hr,
            Ok(server) => match op {
                1 => match parse_init(&data) {
                    Some((vm, port)) if !running => {
                        let mut hr = server.init(&vm, port);
                        if !failed(hr) {
                            hr = server.resume();
                        }
                        running = !failed(hr);
                        hr
                    }
                    _ => E_INVALIDARG,
                },
                2 if running && texts.len() == 2 => server.add_share_path(&texts[0], &texts[1], ALLOW_OPTIONS),
                3 if running && texts.len() == 1 => server.remove_share(&texts[0]),
                _ => E_INVALIDARG,
            },
        };
        if output
            .write_all(&hr.to_le_bytes())
            .and_then(|()| output.flush())
            .is_err()
        {
            break;
        }
    }
    if let Ok(server) = server
        && running
    {
        server.teardown();
    }
}

/// The folders-server process as the session uses it.
pub trait ShareServer: Send + Sync {
    /// [`Op::Init`] for WSA's VM `vm` on [`wsa_9p::control::PLAN9_PORT`].
    fn init(&self, vm: &Guid) -> i32;
    /// [`Op::Add`].
    fn add(&self, name: &str, path: &str) -> i32;
    /// [`Op::Remove`].
    fn remove(&self, name: &str) -> i32;
    /// From another thread (a stop request): ends the process at once, so a request blocked on its
    /// pipes returns.
    fn terminate(&self);
    /// Waits until the process ends (true) or `cancel` is requested (false).
    fn wait_exit(&self, cancel: &StopToken) -> bool;
    /// The process's exit code, once ended.
    fn exit_code(&self) -> u32;
}

/// The stop was requested (manual reset).
const STOP: u32 = 0;
/// The settings changed.
const CHANGED: u32 = 1;
/// Android or WSA ended the connection (manual reset).
const ENDED: u32 = 2;
/// The file server's process ended (manual reset).
const SERVER_GONE: u32 = 3;

/// The running sessions, told by [`windows_folders_changed`].
static LISTENERS: Mutex<Vec<Weak<Signals>>> = Mutex::new(Vec::new());

/// The settings changed: a running session sends Android the new list (`WindowsFoldersChanged`).
pub fn windows_folders_changed() {
    let mut listeners = LISTENERS.lock().unwrap_or_else(PoisonError::into_inner);
    listeners.retain(|l| {
        l.upgrade().is_some_and(|s| {
            s.set(CHANGED);
            true
        })
    });
}

/// `ReadResults`: Android's answers, a share mounted or not, until the stream ends or is not one.
fn read_results<D: Duplex + ?Sized>(control: &D) {
    loop {
        let mut head = [0u8; 6];
        if !read_exact(control, &mut head) || u32::from_le_bytes([head[0], head[1], head[2], head[3]]) != RESULT_MAGIC {
            return;
        }
        let size = usize::from(u16::from_le_bytes([head[4], head[5]]));
        let mut rest = vec![0u8; size + 4];
        if !read_exact(control, &mut rest) {
            return;
        }
        let message = [&head[..], &rest].concat();
        let Ok(Some((result, _))) = decode_result(&message) else {
            return;
        };
        if result.error == 0 {
            log!("windows folders: /sdcard/PC/{} mounted", result.folder);
        } else {
            log!(
                "windows folders: Android cannot mount /sdcard/PC/{} (errno {})",
                result.folder,
                result.error
            );
        }
    }
}

/// One connection to wsa-folders: the shares while it lasts (`Session`). `server` is the started
/// folders-server (`None`: it did not start); `shares` reads what the settings share now. Without a
/// server the connection is kept until it ends (a session that ended would be connected again at
/// once); when the server's process ends, nothing is started again until WSA or the setting ends.
pub fn session<D: Duplex + ?Sized, S: ShareServer + 'static>(
    control: &D,
    stop: &StopToken,
    vm: &Guid,
    server: Option<Arc<S>>,
    shares: &dyn Fn() -> Vec<WindowsShare>,
) {
    // A stop ends the file server's process: a request to it that is blocked on its pipes then
    // fails at once.
    let _kill_on_stop = server.as_ref().map(|s| {
        let s = Arc::clone(s);
        stop.on_stop(move || s.terminate())
    });
    let hr = server.as_ref().map_or(E_FAIL, |s| s.init(vm));
    let server = match server {
        Some(s) if !failed(hr) => s,
        _ => {
            if !stop.is_stopped() {
                log!(
                    "windows folders: Windows' Plan9 file server did not start (0x{:08X})",
                    hr as u32
                );
            }
            crate::io::wait_for_end(control);
            return;
        }
    };
    log!(
        "windows folders: Windows' Plan9 file server runs for WSA's VM (vsock port 0x{:08X})",
        wsa_9p::control::PLAN9_PORT
    );
    let signals = Arc::new(Signals::new((1 << STOP) | (1 << ENDED) | (1 << SERVER_GONE), 0));
    LISTENERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Arc::downgrade(&signals));
    let _on_stop = {
        let s = Arc::clone(&signals);
        stop.on_stop(move || s.set(STOP))
    };
    let watch_end = StopSource::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            read_results(control);
            signals.set(ENDED);
        });
        scope.spawn(|| {
            if server.wait_exit(&watch_end.token()) {
                signals.set(SERVER_GONE);
            }
        });
        let mut table = ShareTable::new();
        while !stop.is_stopped() {
            let wanted = shares();
            if wanted.len() > MAX_SHARES {
                log!(
                    "windows folders: {} shares, the first {MAX_SHARES} are served",
                    wanted.len()
                );
            }
            let update = table.update(&wanted, |name, path| {
                let added = server.add(name, path);
                if failed(added) {
                    log!("windows folders: cannot share {path} (0x{:08X})", added as u32);
                }
                !failed(added)
            });
            if let Some(list) = &update.list {
                if !write_all(control, list) {
                    break;
                }
                let names: Vec<String> = table.served().into_iter().map(|s| s.folder).collect();
                log!(
                    "windows folders: shared in /sdcard/PC: {}",
                    if names.is_empty() {
                        "nothing".to_owned()
                    } else {
                        names.join(", ")
                    }
                );
            }
            for name in &update.removed {
                server.remove(name); // Android has unmounted it
            }
            match signals.wait(u32::MAX) {
                CHANGED => continue,
                SERVER_GONE => {
                    log!(
                        "windows folders: the file server's process ended (exit code 0x{:08X})",
                        server.exit_code()
                    );
                    // Not started again until WSA or the setting ends.
                    signals.wait((1 << STOP) | (1 << ENDED));
                }
                _ => {}
            }
            break;
        }
        watch_end.request_stop();
        control.abort(); // ends the reader
    });
}

/// Keeps the shares in Android while WSA runs, until `stop` (`RunWindowsFolders`). Administrator.
pub fn run(stop: &StopToken) {
    wsa_hyperv::serve(
        wsa_9p::control::FOLDERS_PORT,
        "Windows folders",
        |socket, token| {
            let Some(vm) = wsa_hyperv::find_wsa_vm() else { return };
            let server = FolderServer::start().map(Arc::new);
            if let Some(s) = &server
                && token.is_stopped()
            {
                s.terminate(); // asked to stop before the process had its job
            }
            session(socket, token, &vm.id, server, &windows_shares);
        },
        stop,
    );
}

#[cfg(test)]
mod tests;
