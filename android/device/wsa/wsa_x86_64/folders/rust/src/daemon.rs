// SPDX-License-Identifier: Apache-2.0
// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The daemon (`folders.cpp:62-316`): one connection from the Windows host at a time, its list of
//! shares mounted with the kernel's 9p client at /sdcard/PC/<folder>, everything unmounted when
//! the connection ends. A newer connection replaces an older one.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::ErrorKind;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use log::{error, info, warn};
use wsa_guest::socket::Socket;
use wsa_guest::{errno, property, vsock};
use wsa_proto::folders::{MountResult, MAX_FOLDER_BYTES, PLAN9_PORT, PORT};

use crate::plan::{self, ListRead, Shares};
use crate::sys;

struct State {
    /// Of the newest connection.
    generation: u64,
    /// The newest connection, while open (shut down when a newer one comes).
    connection: Option<Arc<Socket>>,
    /// Folder name under /sdcard/PC -> share name.
    mounted: Shares,
}

static STATE: Mutex<State> = Mutex::new(State {
    generation: 0,
    connection: None,
    mounted: Shares::new(),
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn path(bytes: &[u8]) -> &Path {
    Path::new(std::ffi::OsStr::from_bytes(bytes))
}

/// What `strerror` says of an errno.
fn text(error: i32) -> String {
    errno::text(&std::io::Error::from_raw_os_error(error))
}

fn errno_of(e: &std::io::Error) -> i32 {
    e.raw_os_error().unwrap_or(libc::EIO)
}

/// The context MediaProvider gives /sdcard's folders (with the user's MLS categories).
fn storage_context() -> Option<Vec<u8>> {
    match sys::file_context(plan::CONTEXT_SOURCE) {
        Ok(context) if plan::usable_context(&context) => Some(context),
        Ok(_) => {
            error!("Unusable SELinux context on {}", plan::CONTEXT_SOURCE);
            None
        }
        Err(e) => {
            error!("No SELinux context on {}: {}", plan::CONTEXT_SOURCE, errno::text(&e));
            None
        }
    }
}

/// A folder of /sdcard as MediaProvider makes them: media_rw's (this daemon's user), setgid, with
/// the storage's context (`folders.cpp:123-128`).
fn make_folder(target: &[u8], context: &[u8]) -> Result<(), i32> {
    match DirBuilder::new().mode(0o2770).create(path(target)) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(errno_of(&e)),
    }
    // mkdir's mode went through the umask.
    let _ = fs::set_permissions(path(target), fs::Permissions::from_mode(0o2770));
    if let Err(e) = sys::set_file_context(target, context) {
        warn!("Cannot label {}: {}", plan::shown(target), errno::text(&e));
    }
    Ok(())
}

fn make_root(context: &[u8]) -> bool {
    if let Err(error) = make_folder(plan::ROOT.as_bytes(), context) {
        error!(
            "Cannot make {}: {}",
            plan::ROOT,
            std::io::Error::from_raw_os_error(error)
        );
        return false;
    }
    if let Ok(file) = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o660)
        .custom_flags(libc::O_NOFOLLOW)
        .open(plan::NO_MEDIA)
    {
        let _ = sys::set_fd_context(file.as_fd(), context);
    }
    true
}

/// PC goes once nothing is mounted in it (a folder the user made there keeps it).
fn remove_root() {
    let _ = fs::remove_file(plan::NO_MEDIA);
    let _ = fs::remove_dir(plan::ROOT);
}

/// Mounts Windows' share `share` at /sdcard/PC/<folder>: 0, or errno (`folders.cpp:150-172`).
fn mount(folder: &[u8], share: &[u8], context: &[u8]) -> i32 {
    let target = plan::folder_path(folder);
    if let Err(error) = make_folder(&target, context) {
        return error;
    }
    let connection = match vsock::connect(vsock::HOST_CID, PLAN9_PORT) {
        Ok(fd) => fd,
        Err(e) => {
            let _ = fs::remove_dir(path(&target));
            return errno_of(&e);
        }
    };
    let options = plan::mount_options(connection.as_raw_fd(), share, context);
    let error = sys::mount(
        "windows",
        &target,
        "9p",
        libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
        &options,
    );
    drop(connection); // the 9p client holds the connection itself
    if error != 0 {
        let _ = fs::remove_dir(path(&target));
    }
    error
}

/// Detached: files Android still has open there fail from now on, the mount goes when they close.
fn unmount(folder: &[u8]) {
    let target = plan::folder_path(folder);
    let error = sys::umount_detached(&target);
    if error != 0 && error != libc::EINVAL && error != libc::ENOENT {
        warn!("Cannot unmount {}: {}", plan::shown(&target), text(error));
    }
    let _ = fs::remove_dir(path(&target));
}

fn unmount_all(state: &mut State) {
    for folder in state.mounted.keys() {
        unmount(folder);
        info!("/sdcard/PC/{} unmounted", plan::shown(folder));
    }
    state.mounted.clear();
    remove_root();
}

/// What a daemon that did not end cleanly left in PC: every folder there is a mount point or empty.
fn unmount_leftovers() {
    let Ok(entries) = fs::read_dir(plan::ROOT) else { return };
    let names: Vec<Vec<u8>> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().as_bytes().to_vec())
        .filter(|name| name.first() != Some(&b'.'))
        .collect();
    for name in &names {
        unmount(name);
    }
    remove_root();
}

fn send_result(fd: &Socket, folder: &[u8], error: i32) {
    let mut buf = [0u8; 4 + 2 + MAX_FOLDER_BYTES + 4];
    if let Ok(n) = (MountResult { folder, error }).encode(&mut buf) {
        let _ = fd.send_all(&buf[..n]);
    }
}

/// Makes the mounts match `wanted` (`folders.cpp:216-249`).
fn apply(fd: &Socket, wanted: &Shares, generation: u64) {
    if !wanted.is_empty() {
        property::wait_for(plan::STORAGE_READY, "true", None);
    }
    let mut state = state();
    if generation != state.generation {
        return; // a newer connection took over
    }
    let todo = plan::plan(&state.mounted, wanted);
    for folder in &todo.unmount {
        unmount(folder);
        info!("/sdcard/PC/{} unmounted", plan::shown(folder));
        state.mounted.remove(folder);
    }
    let mut context: Option<Vec<u8>> = None;
    for (folder, share) in &todo.mount {
        let mut error = 0;
        if context.is_none() {
            match storage_context() {
                Some(c) if make_root(&c) => context = Some(c),
                _ => error = libc::EIO,
            }
        }
        if let (0, Some(c)) = (error, &context) {
            error = mount(folder, share, c);
        }
        if error == 0 {
            state.mounted.insert(folder.clone(), share.clone());
            info!("/sdcard/PC/{} mounted", plan::shown(folder));
        } else {
            error!("Cannot mount /sdcard/PC/{}: {}", plan::shown(folder), text(error));
            context = None; // tried again for the next one
        }
        send_result(fd, folder, error);
    }
    if state.mounted.is_empty() {
        remove_root();
    }
}

fn serve(fd: Arc<Socket>, generation: u64) {
    'connection: loop {
        let mut buf = vec![0u8; 8];
        if fd.recv_exact(&mut buf).is_err() {
            break;
        }
        let wanted = loop {
            match plan::read_list(&buf) {
                ListRead::Done(wanted, _) => break wanted,
                ListRead::Need(needed) => {
                    let have = buf.len();
                    buf.resize(needed, 0);
                    if fd.recv_exact(&mut buf[have..]).is_err() {
                        break 'connection;
                    }
                }
                ListRead::Unknown(magic) => {
                    warn!("Unknown message 0x{magic:08x} from the host");
                    break 'connection;
                }
                ListRead::Invalid => {
                    warn!("Invalid share in the host's list");
                    break 'connection;
                }
            }
        };
        apply(&fd, &wanted, generation);
    }
    let mut state = state();
    if generation == state.generation {
        unmount_all(&mut state);
        state.connection = None;
    }
}

/// The daemon's main loop; returns only when it cannot listen.
pub fn run() -> ExitCode {
    unmount_leftovers();
    let listener = match vsock::listen(PORT, 4) {
        Ok(listener) => listener,
        Err(e) => {
            error!("Cannot listen on vsock port 0x{PORT:08x}: {}", errno::text(&e));
            return ExitCode::FAILURE;
        }
    };
    loop {
        let Ok(Some(connection)) = vsock::accept_host(&listener) else {
            continue;
        };
        let connection = Arc::new(connection);
        let generation = {
            // The older connection's shares were served by the Plan9 server of an earlier session
            // of the host: they are gone with it. Its thread ends once the connection is shut down.
            let mut state = state();
            if let Some(old) = state.connection.take() {
                old.shutdown_both();
            }
            unmount_all(&mut state);
            state.connection = Some(Arc::clone(&connection));
            state.generation += 1;
            state.generation
        };
        if let Err(e) = std::thread::Builder::new().spawn(move || serve(connection, generation)) {
            error!("Cannot start the connection's thread: {e}");
            state().connection = None; // closed: the host connects again
        }
    }
}
