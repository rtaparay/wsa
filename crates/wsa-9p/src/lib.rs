// WSA-Next © 2026 Marek Wesołowski - wesmar
//! 9P2000.L server logic for the Windows folders bridge (sans-IO).
//!
//! Android mounts Windows drives and folders at `/sdcard/PC/<name>` with its kernel's 9p client
//! (`trans=fd`, one vsock connection to port [`control::PLAN9_PORT`] per share), after
//! `wsa-folders` learns over [`control::FOLDERS_PORT`] what to mount.
//!
//! - [`message`]: the 9P2000.L messages, encoded and decoded with strict bounds;
//! - [`server`]: the server state machine of one connection (version, fids, walks, I/O) over a
//!   [`fs::FileSystem`]; [`name`] holds the rules for the names that reach it;
//! - [`memfs`]: a file system in memory, for tests;
//! - [`control`]: the WSFD share list and results, the host's share names and numbering
//!   (port of `legacy/src/host/Folders.cpp` and `device/wsa/wsa_x86_64/folders`).
//!
//! The C++ host does not implement 9P itself: it runs Windows' Plan9 server (`vp9fs.dll`, the
//! one WSL's drvfs uses).
//!
//! **Decision (2026-12-12): WSA-Rust keeps Windows' Plan9 server.** The Rust host ports only the
//! control side ([`control`]) and the `folders-server` process that hosts `vp9fs.dll` over COM
//! (`IPlan9FileSystem::AddSharePath`), so file-name handling stays exactly as today. The
//! [`server`], [`message`], [`name`] and [`memfs`] modules are a tested 9P2000.L server kept in
//! reserve; nothing in the product uses them.
#![forbid(unsafe_code)]

pub mod control;
pub mod errno;
pub mod fs;
pub mod memfs;
pub mod message;
pub mod name;
pub mod server;
pub mod wire;

pub use errno::Errno;
pub use fs::FileSystem;
pub use memfs::MemFs;
pub use message::{Qid, Rmessage, Tmessage};
pub use name::RelPath;
pub use server::{Config, FrameError, Server};
