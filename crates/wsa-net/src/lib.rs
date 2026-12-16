// WSA-Next © 2026 Marek Wesołowski - wesmar
//! WinHTTP downloader: resumable range requests, retries, IPv6 to IPv4 and HTTP/2 to HTTP/1.1 fallbacks.
//!
//! Port of `legacy/src/net/Downloader.{h,cpp}` (namespace `WN::Net`):
//!
//! | C++ | Rust |
//! |---|---|
//! | `Download` | [`download`] |
//! | `FetchText` | [`fetch_text`] (bytes as received; the size cap is `limit`) |
//! | `HashFile` | [`hash_file`] |
//! | `Config::kDownloadAttempts` | [`DOWNLOAD_ATTEMPTS`] (5) |
//! | the retry loop, `FetchText`'s HTTP/1.1 retry, status rules, `IsLoopback` | [`policy`] (pure, unit-tested) |
//! | `Result<>` with `Text::Get` / `ErrorText` strings | [`NetError`] (string id + arguments; [`NetError::message`] localizes) |
//! | `LogFn` with localized lines | `FnMut(&`[`LogEvent`]`)` |
//! | `std::stop_token` | [`StopToken`] of `wsa-hyperv` (re-exported) |
//!
//! HTTPS everywhere; plain HTTP only to this computer (`localhost`, `127.0.0.1`, `[::1]`: a test
//! server), checked before any request ([`policy::check_scheme`]); `https` → `http` redirects are
//! refused (WinHTTP redirect policy). Each request uses the system proxy settings
//! (`WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`) and IPv6 fast fallback.
//!
//! **Cancellation:** a [`StopToken`] rather than a polled `Fn() -> bool`: as in the C++ (a
//! `std::stop_callback`), a stop request closes the blocked WinHTTP request handle at once from the
//! requesting thread, so a cancel never waits for a receive time-out (60 s). The token type is
//! `wsa-hyperv`'s, so the whole app shares one cancellation type.
//!
//! Windows only: on other systems the crate is empty, so `cargo build --workspace` still works.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod download;
mod error;
mod http;
pub mod policy;
mod sys;
mod watch;

#[cfg(test)]
mod local_server_tests;

pub use download::{DOWNLOAD_ATTEMPTS, FETCH_CONNECT_MS, FETCH_IO_MS, download, fetch_text, hash_file};
pub use error::{FileOp, LogEvent, NetError, Step, format_bytes};
pub use http::USER_AGENT;
pub use wsa_hyperv::{StopSource, StopToken};
