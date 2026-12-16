// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Safe wrappers over Win32, COM and WinRT used by WSA-Rust (the only crate family with unsafe).
//!
//! Windows only: on other systems the crate is empty, so `cargo build --workspace` still works.
//!
//! Each module ports specific files of `legacy/src/` (named in its docs) and keeps their
//! behaviour. Every `unsafe` block lives in a module that allows it and carries a `// SAFETY:`
//! comment; the public API is safe (the few `unsafe fn` take ownership of raw handles, like
//! `std::os::windows::io::FromRawHandle`).
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod browser;
pub mod com;
pub mod error;
pub mod handle;
pub mod language;
pub mod msi;
pub mod release;
pub mod settings;
pub mod sha256;
pub mod signature;
pub mod system;
pub mod text;
pub mod wide;
pub mod windows_list;
pub mod wmi;

pub use error::{Error, Result, error_text, error_text_in};
