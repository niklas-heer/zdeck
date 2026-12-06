//! Unix FIFO creation and deadlock-free open helpers.

use std::fs::{File, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;

use nix::sys::stat::Mode;
use nix::unistd::mkfifo;

/// Permission bits applied to every FIFO: owner read/write only.
const FIFO_MODE: u32 = 0o600;

/// Creates a Unix named pipe (FIFO) with mode `0600`.
///
/// The mode is applied explicitly after creation so a restrictive or permissive process
/// `umask` cannot change the resulting permissions.
///
/// ```
/// use std::io::{Read, Write};
/// use zdeck_pty::fifo::{create_fifo, open_fifo_rdwr};
///
/// let dir = tempfile::tempdir()?;
/// let path = dir.path().join("events");
/// create_fifo(&path)?;
/// let mut pipe = open_fifo_rdwr(&path)?;
/// pipe.write_all(b"ping")?;
/// let mut buf = [0_u8; 4];
/// pipe.read_exact(&mut buf)?;
/// assert_eq!(&buf, b"ping");
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// # Errors
/// Returns an `io::Error` if the FIFO cannot be created (for example when `path` already
/// exists) or its permissions cannot be set.
pub fn create_fifo(path: &Path) -> io::Result<()> {
    mkfifo(path, Mode::S_IRUSR | Mode::S_IWUSR).map_err(io::Error::from)?;
    std::fs::set_permissions(path, Permissions::from_mode(FIFO_MODE))
}

/// Opens an existing FIFO for both reading and writing with `O_CLOEXEC`.
///
/// Opening read-write never blocks waiting for a peer, so the host can open its end before
/// Zsh has started. Holding a writer also keeps reads from seeing a spurious EOF when the
/// remote writer closes and reopens the pipe between messages.
///
/// # Errors
/// Returns an `io::Error` if the path cannot be opened, or `InvalidInput` if it is not a FIFO.
pub fn open_fifo_rdwr(path: &Path) -> io::Result<File> {
    // `std` always opens files with `O_CLOEXEC` on Unix.
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    if file.metadata()?.file_type().is_fifo() {
        Ok(file)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a FIFO", path.display()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn create_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.fifo");
        create_fifo(&path).unwrap();

        let meta = std::fs::metadata(&path).unwrap();
        assert!(meta.file_type().is_fifo());
        assert_eq!(meta.mode() & 0o777, 0o600);

        // Both opens return immediately even though no other process holds the pipe.
        let mut writer = open_fifo_rdwr(&path).unwrap();
        let reader = open_fifo_rdwr(&path).unwrap();
        writer.write_all(b"hello fifo\n").unwrap();
        writer.flush().unwrap();

        let mut line = String::new();
        BufReader::new(reader).read_line(&mut line).unwrap();
        assert_eq!(line, "hello fifo\n");
    }

    #[test]
    fn create_fails_when_path_exists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("taken");
        std::fs::write(&path, b"").unwrap();
        assert_eq!(
            create_fifo(&path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn open_rejects_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain");
        std::fs::write(&path, b"").unwrap();
        assert_eq!(
            open_fifo_rdwr(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
