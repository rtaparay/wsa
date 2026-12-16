// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Keys and mouse as touches in Android games: the keymapper of the background host. Port of
//! `legacy/src/keymap/`:
//!
//! | C++ | Rust |
//! |---|---|
//! | `Profile.{h,cpp}` (and `support/Json`) | [`profile`], [`keys`], `json.rs` |
//! | `Mapper.{h,cpp}` | [`mapper`] |
//! | `Session.{h,cpp}` | `session.rs` ([`run`]), `input.rs` (the keys' state), `desk.rs` (the hooks) |
//! | `TouchLink.{h,cpp}`, `TouchProtocol.h` | `touch_link.rs` ([`TouchLink`]), [`wsa_proto::touch`] |
//! | `GameWindow.{h,cpp}` (and `AndroidWindow`, `OfWsaClient` of `host/LastWindow.cpp`) | `game_window.rs`, `watch.rs` ([`watch_game_window`]) |
//! | `Overlay.{h,cpp}` (and what it used of `gui/Theme`) | `overlay.rs`, `editor.rs`, `view.rs`, `scene.rs`, `draw.rs`, `window.rs` |
//! | `KeymapperEnabled`, `SetKeymapper` of `host/Host.cpp` | [`keymapper_enabled`], [`set_keymapper`] |
//!
//! The background host calls [`run`] on a thread of its own while [`keymapper_enabled`] says so. The
//! app installs the host's log ([`wsa_core::hooks::set_log_sink`], and `wsa_hyperv`'s hooks for the
//! connection) and the interface language ([`set_catalog`]).
//!
//! Mapping, key maps, the editor and the keys' state are plain logic, tested without Windows; Win32 is
//! in `desk.rs`, `draw.rs`, `sys.rs`, `watch.rs` and `window.rs`, the only modules with `unsafe`. The
//! legacy bugs fixed on the way are K1..K17 in the modules' docs.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod desk;
mod draw;
mod editor;
mod game_window;
mod geometry;
mod input;
mod json;
pub mod keys;
pub mod mapper;
mod overlay;
pub mod profile;
mod scene;
mod session;
mod settings;
mod sys;
mod texts;
mod touch_link;
mod view;
mod watch;
mod window;

pub use game_window::{GameWindow, package_like};
pub use geometry::Rect;
pub use mapper::Mapper;
pub use profile::{
    Control, ControlKind, Point, Profile, load_profile, parse_profile, profile_folder, save_profile, write_profile,
};
pub use session::run;
pub use settings::{KEYMAPPER_SETTING, keymapper_enabled, set_keymapper};
pub use texts::{CatalogSource, set_catalog};
pub use touch_link::TouchLink;
pub use watch::{android_window, of_wsa_client, watch_game_window};
