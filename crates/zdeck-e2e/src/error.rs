//! Error type for the end-to-end kit.

use std::fmt;
use std::io;

/// Failure while driving `zdeck` in the outer PTY.
#[derive(Debug)]
pub enum E2eError {
    /// Building or locating the `zdeck` binary failed.
    Build(String),
    /// An OS or PTY operation failed.
    Io(io::Error),
    /// A deadline passed before the awaited condition held.
    Timeout {
        /// What the caller waited for.
        what: String,
        /// The outer screen when the deadline passed.
        screen: String,
    },
}

impl fmt::Display for E2eError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Build(message) => write!(f, "zdeck build failed: {message}"),
            Self::Io(error) => write!(f, "I/O error: {error}"),
            Self::Timeout { what, screen } => {
                write!(f, "timed out waiting for {what}; screen:\n{screen}")
            }
        }
    }
}

impl std::error::Error for E2eError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Build(_) | Self::Timeout { .. } => None,
        }
    }
}

impl From<io::Error> for E2eError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Converts any displayable PTY error into an [`E2eError::Io`].
pub fn pty_error(context: &str, error: impl fmt::Display) -> E2eError {
    E2eError::Io(io::Error::other(format!("{context}: {error}")))
}
