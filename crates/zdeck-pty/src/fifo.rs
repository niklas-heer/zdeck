//! Unix FIFO creation and non-blocking / framed open helpers.

use std::io;
use std::path::Path;

/// Creates a Unix named pipe (FIFO) with mode `0600`.
///
/// # Errors
/// Returns an `io::Error` if `mkfifo` fails.
pub fn create_fifo(_path: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "fifo creation not yet implemented",
    ))
}
