// WSA-Next © 2026 Marek Wesołowski - wesmar
//! What the command line (`apps/wsa-platform`) and the window (`wsa-window`) share: the settings of
//! the background host ([`host`], `support/HostEvents.h` and the setters of each feature), the
//! Google Play row ([`google_play`]), and every question to Windows or Android behind the
//! [`system::System`] trait, which the tests replace by a fake.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod google_play;
pub mod host;
pub mod sys;
pub mod system;
