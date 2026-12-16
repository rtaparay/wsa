// WSA-Next © 2026 Marek Wesołowski - wesmar
//! The names of the host's kernel objects, window classes and logon task (the constants at the top
//! of `legacy/src/host/Host.cpp`, `Host.h`, `Tray.cpp` and `legacy/src/support/HostEvents.h`),
//! with WSA-Rust where the C++ has WSA-Next, so that both products' hosts run side by side.
//!
//! | Object | C++ | Here |
//! |---|---|---|
//! | mutex the host owns while it runs | `Local\WSA-Next.Host` | `Local\WSA-Rust.Host` |
//! | event: stop (manual reset) | `Local\WSA-Next.Host.Stop` | `Local\WSA-Rust.Host.Stop` |
//! | event: read the settings again | `Local\WSA-Next.Host.Reload` | `Local\WSA-Rust.Host.Reload` |
//! | event: register with Google Play | `Local\WSA-Next.Host.Register` | `Local\WSA-Rust.Host.Register` |
//! | event: the state changed (made by the window) | `Local\WSA-Next.Host.Changed` | `Local\WSA-Rust.Host.Changed` |
//!
//! From session 0 (the Setup's custom actions) the objects of session `id` are
//! `Global\Session\<id>\WSA-Rust.Host...`: [`Names::of_session`].
use wsa_core::config::PRODUCT;

/// The logon task in the Task Scheduler's root folder (`kAutostartTask`).
pub const AUTOSTART_TASK: &str = PRODUCT;
/// The class of the notification icon's hidden window (`kClass` of Tray.cpp).
pub const TRAY_CLASS: &str = "WSA-Rust.Tray";
/// The class of the app's main window (`WSANext.MainWindow` in the C++): the icon's "Open" brings
/// a window of this class to the front. The GUI registers its window with it.
pub const MAIN_WINDOW_CLASS: &str = "WSARust.MainWindow";

/// The kernel objects of one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    /// The mutex the host owns from its start to its end.
    pub mutex: String,
    /// Manual-reset event: the host ends.
    pub stop: String,
    /// Auto-reset event: the host reads its settings again.
    pub reload: String,
    /// Auto-reset event: the host registers the device ID with Google Play.
    pub register: String,
    /// Auto-reset event of the window: the host's state changed.
    pub changed: String,
}

impl Names {
    /// The host of this session.
    #[must_use]
    pub fn local() -> Self {
        Self::with_prefix(&format!(r"Local\{PRODUCT}.Host"))
    }

    /// The host of session `id`, as a process of session 0 reaches it.
    #[must_use]
    pub fn of_session(id: u32) -> Self {
        Self::with_prefix(&format!(r"Global\Session\{id}\{PRODUCT}.Host"))
    }

    /// Any other host (the tests use names of their own).
    #[must_use]
    pub fn with_prefix(prefix: &str) -> Self {
        Self {
            mutex: prefix.to_owned(),
            stop: format!("{prefix}.Stop"),
            reload: format!("{prefix}.Reload"),
            register: format!("{prefix}.Register"),
            changed: format!("{prefix}.Changed"),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Names no other test and no real host uses.
    pub(crate) fn unique() -> Names {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Names::with_prefix(&format!(r"Local\wsa-host-test.{}.{n}", std::process::id()))
    }

    #[test]
    fn products_own_names() {
        let names = Names::local();
        assert_eq!(names.mutex, r"Local\WSA-Rust.Host");
        assert_eq!(names.stop, r"Local\WSA-Rust.Host.Stop");
        assert_eq!(names.reload, r"Local\WSA-Rust.Host.Reload");
        assert_eq!(names.register, r"Local\WSA-Rust.Host.Register");
        assert_eq!(names.changed, r"Local\WSA-Rust.Host.Changed");
        assert_eq!(Names::of_session(2).mutex, r"Global\Session\2\WSA-Rust.Host");
        assert_eq!(Names::of_session(2).stop, r"Global\Session\2\WSA-Rust.Host.Stop");
        assert_eq!(AUTOSTART_TASK, "WSA-Rust");
    }
}
