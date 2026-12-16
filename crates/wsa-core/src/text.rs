// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Messages and log levels (`Result<>`, `Level`, `LogFn` of `legacy/src/support/Common.h`).
//!
//! The C++ built every message at once in the interface language (`Text::Get`, `Text::Format`,
//! `ErrorText`). Here a [`Message`] keeps the string id and its arguments, so the GUI renders it
//! in its language and the command line in English ([`Message::render`], `Display`). Errors are
//! messages too: `Result<T> = std::result::Result<T, Message>`.
use std::fmt;
use wsa_lang::{Catalog, English};
use wsa_net::NetError;

/// How a log line is shown (`WN::Level`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

/// A user-visible text: a string id with its arguments, or text that needs no translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// `Text::Get(id)`.
    Id(u32),
    /// `Text::Format(id, args...)`.
    Format(u32, Vec<Message>),
    /// Text as it is (paths, numbers, versions, system texts).
    Plain(String),
    /// `ErrorText(what, code)`: "<what>: <system message> (code <n>)".
    Error { what: Box<Message>, code: u32 },
    /// An error of the downloader, rendered by `wsa-net`.
    Net(NetError),
    /// A line the downloader logs (resume, retry, network), rendered by `wsa-net`.
    NetLog(wsa_net::LogEvent),
    /// The parts one after the other (the C++ `std::format(L"{}: {} (0x{:08X})", ...)` of
    /// deployment errors, whose first part is translated).
    Concat(Vec<Message>),
}

/// `Result` with a [`Message`] as the error (`WN::Result`).
pub type Result<T = (), E = Message> = std::result::Result<T, E>;

impl Message {
    /// `ErrorText(what, code)`.
    pub fn error(what: impl Into<Message>, code: u32) -> Self {
        Self::Error {
            what: Box::new(what.into()),
            code,
        }
    }

    /// The text in the language of `catalog`.
    #[must_use]
    pub fn render(&self, catalog: &Catalog<'_>) -> String {
        match self {
            Self::Id(id) => catalog.get(*id).into_owned(),
            Self::Format(id, args) => {
                let texts: Vec<String> = args.iter().map(|a| a.render(catalog)).collect();
                let refs: Vec<&dyn fmt::Display> = texts.iter().map(|t| t as &dyn fmt::Display).collect();
                catalog.format(*id, &refs)
            }
            Self::Plain(text) => text.clone(),
            Self::Error { what, code } => wsa_win::error_text_in(catalog, &what.render(catalog), *code),
            Self::Net(error) => error.message(catalog),
            Self::NetLog(event) => event.message(catalog),
            Self::Concat(parts) => parts.iter().map(|p| p.render(catalog)).collect(),
        }
    }

    /// Whether this is the plain "Canceled." message.
    #[must_use]
    pub fn is_canceled(&self) -> bool {
        matches!(self, Self::Id(id) if *id == wsa_lang::ids::IDS_CANCELED)
            || matches!(self, Self::Net(e) if e.is_canceled())
    }
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.render(&Catalog::english_only(English::builtin())))
    }
}

impl std::error::Error for Message {}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Self::Plain(text)
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        Self::Plain(text.to_owned())
    }
}

impl From<&String> for Message {
    fn from(text: &String) -> Self {
        Self::Plain(text.clone())
    }
}

impl From<NetError> for Message {
    fn from(error: NetError) -> Self {
        Self::Net(error)
    }
}

impl From<&wsa_net::LogEvent> for Message {
    fn from(event: &wsa_net::LogEvent) -> Self {
        Self::NetLog(event.clone())
    }
}

impl From<wsa_win::Error> for Message {
    fn from(error: wsa_win::Error) -> Self {
        Self::error(error.context(), error.code())
    }
}

macro_rules! plain_from {
    ($($t:ty),*) => {$(
        impl From<$t> for Message {
            fn from(value: $t) -> Self {
                Self::Plain(value.to_string())
            }
        }
    )*};
}
plain_from!(u32, u64, i32, usize, char);

/// `Text::Format(id, a, b, ...)`.
macro_rules! msg {
    ($id:expr) => { $crate::text::Message::Id($id) };
    ($id:expr, $($arg:expr),+ $(,)?) => {
        $crate::text::Message::Format($id, vec![$($crate::text::Message::from($arg)),+])
    };
}
pub(crate) use msg;

/// A path as a message argument (`path.wstring()`).
pub(crate) fn path_arg(path: &std::path::Path) -> Message {
    Message::Plain(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsa_lang::ids::{IDS_CANCELED, IDS_CTX_OPEN, IDS_UNPACK_FAILED};

    #[test]
    fn renders_english() {
        assert_eq!(Message::Id(IDS_CANCELED).to_string(), "Canceled.");
        let nested = msg!(IDS_UNPACK_FAILED, "system.vhdx", Message::Id(IDS_CANCELED));
        assert!(nested.to_string().contains("system.vhdx"));
        assert!(nested.to_string().contains("Canceled."));
        let error = Message::error(msg!(IDS_CTX_OPEN, "x.zst"), 2);
        assert!(error.to_string().contains("x.zst"), "{error}");
        assert!(
            error.to_string().contains("(2)") || error.to_string().contains('2'),
            "{error}"
        );
    }

    #[test]
    fn canceled_is_recognized() {
        assert!(Message::Id(IDS_CANCELED).is_canceled());
        assert!(Message::Net(NetError::Canceled).is_canceled());
        assert!(!Message::from("x").is_canceled());
    }
}
