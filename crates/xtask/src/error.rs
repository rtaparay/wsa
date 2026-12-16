// WSA-Next © 2026 Marek Wesołowski - wesmar
//! One error type: a message for the person at the console, and the exit code.

use std::fmt;
use std::io;
use std::path::Path;

/// A failure: 2 for a wrong command line, 1 for anything else (as `package-release.sh`).
#[derive(Debug)]
pub struct Error {
    pub code: u8,
    message: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

pub fn fail(message: impl Into<String>) -> Error {
    Error {
        code: 1,
        message: message.into(),
    }
}

pub fn usage(message: impl Into<String>) -> Error {
    Error {
        code: 2,
        message: message.into(),
    }
}

/// Names the file an I/O error is about.
pub trait At<T> {
    fn at(self, path: &Path) -> Result<T>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T> {
        self.map_err(|e| fail(format!("{}: {e}", path.display())))
    }
}
