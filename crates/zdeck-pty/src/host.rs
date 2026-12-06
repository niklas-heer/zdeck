//! Persistent Zsh PTY spawning, sizing, reading, writing, and process reaping.

use std::io;
use std::path::PathBuf;
use zdeck_core::Size;

/// Configuration for spawning the persistent Zsh PTY child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnConfig {
    /// Path to `zsh` executable (defaults to `"zsh"`).
    pub zsh_path: PathBuf,
    /// Initial terminal size.
    pub size: Size,
    /// Optional shim `ZDOTDIR` path.
    pub zdot_dir: Option<PathBuf>,
    /// Original user `ZDOTDIR` value, if previously set.
    pub user_zdot_dir: Option<String>,
    /// Whether to launch Zsh as a login shell (`-l`).
    pub login: bool,
    /// Working directory for Zsh.
    pub cwd: Option<PathBuf>,
}

/// Handle to a running persistent Zsh PTY session.
#[derive(Debug)]
pub struct PtyHost {
    size: Size,
}

impl PtyHost {
    /// Spawns a new persistent Zsh PTY session.
    ///
    /// # Errors
    /// Returns an `io::Error` if PTY creation or child spawning fails.
    pub fn spawn(_config: &SpawnConfig) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PTY host not yet implemented",
        ))
    }

    /// Returns the last configured PTY size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }
}
