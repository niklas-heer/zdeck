//! Private mode-0700 runtime directory manager hosting `zdot/` and control FIFOs.

use std::io;
use std::path::{Path, PathBuf};

/// Manages the ephemeral per-session runtime directory.
#[derive(Debug)]
pub struct RuntimeDir {
    root: PathBuf,
    zdot_dir: PathBuf,
    req_fifo: PathBuf,
    rsp_fifo: PathBuf,
}

impl RuntimeDir {
    /// Creates an empty placeholder runtime directory descriptor.
    ///
    /// # Errors
    /// Returns an `io::Error` if runtime directory creation fails.
    pub fn create(_nonce: &str) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "runtime dir not yet implemented",
        ))
    }

    /// Root runtime directory path.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Shim `ZDOTDIR` path passed to Zsh.
    #[must_use]
    pub fn zdot_dir(&self) -> &Path {
        &self.zdot_dir
    }

    /// Request FIFO path.
    #[must_use]
    pub fn req_fifo(&self) -> &Path {
        &self.req_fifo
    }

    /// Response FIFO path.
    #[must_use]
    pub fn rsp_fifo(&self) -> &Path {
        &self.rsp_fifo
    }
}
