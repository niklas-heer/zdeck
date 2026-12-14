//! Private, bounded file for saved workflows and sessions.
//!
//! The data lives in `workflows.json` next to the local history, in
//! `$XDG_STATE_HOME/zdeck` (or `~/.local/state/zdeck`). The safety rules match
//! the history store:
//!
//! - The directory and files are opened without following symlinks and must
//!   be owned by the effective user. Files must be regular, single-link files.
//!   Group and other permission bits are removed (`0600` files, `0700` dir).
//! - Writers hold an exclusive `flock` on `workflows.lock`, re-read the file,
//!   and replace it through `workflows.json.tmp` and an atomic rename.
//! - Reads are bounded to [`MAX_FILE_BYTES`]. Every loaded record is validated
//!   again and invalid records are dropped, so a foreign or corrupted file
//!   cannot inject control characters or oversized text into the editor.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};

use rustix::fs::{FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};

use super::model::{MAX_SESSIONS, MAX_WORKFLOWS, SavedSession, Workflow};

const DATA_FILE: &str = "workflows.json";
const TMP_FILE: &str = "workflows.json.tmp";
const LOCK_FILE: &str = "workflows.lock";
/// File format version written by this build.
const VERSION: u8 = 1;
/// Largest file read or written, in bytes.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Everything saved in the file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    #[serde(default)]
    version: u8,
    /// Saved workflows, sorted by name.
    #[serde(default)]
    pub workflows: Vec<Workflow>,
    /// Saved sessions, sorted by name.
    #[serde(default)]
    pub sessions: Vec<SavedSession>,
}

impl Saved {
    /// Drops invalid and duplicate records and sorts by name.
    fn sanitized(mut self) -> Self {
        self.workflows.retain(|flow| flow.validate().is_ok());
        self.workflows.sort_by(|a, b| a.name.cmp(&b.name));
        self.workflows.dedup_by(|a, b| a.name == b.name);
        self.workflows.truncate(MAX_WORKFLOWS);
        self.sessions.retain(|session| session.validate().is_ok());
        self.sessions.sort_by(|a, b| a.name.cmp(&b.name));
        self.sessions.dedup_by(|a, b| a.name == b.name);
        self.sessions.truncate(MAX_SESSIONS);
        self
    }

    /// Finds a workflow by name.
    #[must_use]
    pub fn workflow(&self, name: &str) -> Option<&Workflow> {
        self.workflows.iter().find(|flow| flow.name == name)
    }

    /// Finds a session by name.
    #[must_use]
    pub fn session(&self, name: &str) -> Option<&SavedSession> {
        self.sessions.iter().find(|session| session.name == name)
    }

    /// Finds a session by name for editing.
    pub fn session_mut(&mut self, name: &str) -> Option<&mut SavedSession> {
        self.sessions
            .iter_mut()
            .find(|session| session.name == name)
    }
}

/// The state directory from the environment, shared with local history.
#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    crate::history_store::state_dir()
}

/// Loads saved records. A missing directory or file loads as empty.
///
/// # Errors
///
/// Fails when a path is unsafe, the file is too large, unreadable, or not a
/// supported format.
pub fn load(dir: &Path) -> io::Result<Saved> {
    let Some(dir_fd) = open_dir(dir, false)? else {
        return Ok(Saved::default());
    };
    read(&dir_fd)
}

/// Applies `change` to the saved records under the writer lock and writes the
/// result. Nothing is written when `change` fails.
///
/// # Errors
///
/// Fails with `change`'s message (as [`io::ErrorKind::InvalidInput`]), or
/// when a path is unsafe or cannot be written.
pub fn update<T>(
    dir: &Path,
    change: impl FnOnce(&mut Saved) -> Result<T, String>,
) -> io::Result<T> {
    let dir_fd = open_dir(dir, true)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let _lock = lock(&dir_fd)?;
    let mut saved = read(&dir_fd)?;
    let result =
        change(&mut saved).map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
    saved.version = VERSION;
    let saved = saved.sanitized();
    let mut bytes = serde_json::to_vec_pretty(&saved).map_err(io::Error::other)?;
    bytes.push(b'\n');
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "saved workflows would exceed 1 MiB; forget some first",
        ));
    }
    rewrite(&dir_fd, &bytes)?;
    Ok(result)
}

fn read(dir_fd: &OwnedFd) -> io::Result<Saved> {
    let Some(file) = open_file(dir_fd, DATA_FILE, OFlags::RDONLY)? else {
        return Ok(Saved::default());
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "workflows.json is larger than 1 MiB",
        ));
    }
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Saved::default());
    }
    let saved: Saved = serde_json::from_slice(&bytes).map_err(|err| {
        io::Error::new(io::ErrorKind::InvalidData, format!("workflows.json: {err}"))
    })?;
    if saved.version > VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "workflows.json was written by a newer zdeck",
        ));
    }
    Ok(saved.sanitized())
}

fn rewrite(dir_fd: &OwnedFd, bytes: &[u8]) -> io::Result<()> {
    remove(dir_fd, TMP_FILE)?;
    let fd = rustix::fs::openat(
        dir_fd,
        TMP_FILE,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        private_file_mode(),
    )?;
    let mut tmp = File::from(fd);
    if let Err(err) = tmp.write_all(bytes).and_then(|()| tmp.sync_all()) {
        drop(remove(dir_fd, TMP_FILE));
        return Err(err);
    }
    rustix::fs::renameat(dir_fd, TMP_FILE, dir_fd, DATA_FILE)?;
    Ok(())
}

fn open_dir(dir: &Path, create: bool) -> io::Result<Option<OwnedFd>> {
    if create {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = match rustix::fs::open(dir, flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) if !create => return Ok(None),
        Err(err) => return Err(unsafe_path(&err.into(), dir.display())),
    };
    let stat = rustix::fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Err(unsafe_msg("workflow directory is not a directory"));
    }
    ensure_private(&fd, &stat, Mode::RWXU)?;
    Ok(Some(fd))
}

fn open_file(dir_fd: &OwnedFd, name: &str, flags: OFlags) -> io::Result<Option<File>> {
    let flags = flags | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match rustix::fs::openat(dir_fd, name, flags, private_file_mode()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) if !flags.contains(OFlags::CREATE) => return Ok(None),
        Err(err) => return Err(unsafe_path(&err.into(), name)),
    };
    let stat = rustix::fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(unsafe_msg("workflow file is not a regular file"));
    }
    if stat.st_nlink > 1 {
        return Err(unsafe_msg("workflow file has more than one hard link"));
    }
    ensure_private(&fd, &stat, private_file_mode())?;
    Ok(Some(File::from(fd)))
}

fn lock(dir_fd: &OwnedFd) -> io::Result<File> {
    for attempt in 0..100 {
        match open_file(dir_fd, LOCK_FILE, OFlags::RDWR | OFlags::CREATE) {
            Ok(Some(file)) => match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(err)) => return Err(err),
            },
            Ok(None) => {}
            // Concurrent first opens with O_CREAT can return ENOENT on macOS.
            Err(err) if err.kind() == io::ErrorKind::NotFound && attempt < 3 => {}
            Err(err) => return Err(err),
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "saved workflows are busy",
    ))
}

fn remove(dir_fd: &OwnedFd, name: &str) -> io::Result<()> {
    match rustix::fs::unlinkat(dir_fd, name, rustix::fs::AtFlags::empty()) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn ensure_private(fd: impl AsFd, stat: &rustix::fs::Stat, allowed: Mode) -> io::Result<()> {
    if stat.st_uid != rustix::process::geteuid().as_raw() {
        return Err(unsafe_msg("workflow path is owned by another user"));
    }
    let mode = Mode::from_raw_mode(stat.st_mode) & (Mode::RWXU | Mode::RWXG | Mode::RWXO);
    if !mode.difference(allowed).is_empty() {
        rustix::fs::fchmod(fd, mode & allowed)?;
    }
    Ok(())
}

fn private_file_mode() -> Mode {
    Mode::RUSR | Mode::WUSR
}

fn unsafe_msg(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message.to_owned())
}

fn unsafe_path(err: &io::Error, name: impl std::fmt::Display) -> io::Error {
    if err.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
        return unsafe_msg(&format!("refusing symlink at workflow path {name}"));
    }
    io::Error::new(err.kind(), format!("{name}: {err}"))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::super::model::Param;
    use super::*;

    fn flow(name: &str) -> Workflow {
        Workflow {
            name: name.into(),
            template: "echo {x}".into(),
            params: vec![Param {
                name: "x".into(),
                default: Some("hi".into()),
            }],
            description: None,
            dir: None,
        }
    }

    #[test]
    fn round_trips_with_private_permissions() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("zdeck");
        assert_eq!(load(&dir).expect("load missing"), Saved::default());
        update(&dir, |saved| {
            saved.workflows.push(flow("b"));
            saved.workflows.push(flow("a"));
            Ok(())
        })
        .expect("update");
        let saved = load(&dir).expect("load");
        let names: Vec<&str> = saved.workflows.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["a", "b"]);
        let file_mode = std::fs::metadata(dir.join(DATA_FILE))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(file_mode & 0o777, 0o600);
        let dir_mode = std::fs::metadata(&dir).expect("meta").permissions().mode();
        assert_eq!(dir_mode & 0o777, 0o700);
    }

    #[test]
    fn failed_change_writes_nothing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let result: io::Result<()> = update(tmp.path(), |saved| {
            saved.workflows.push(flow("a"));
            Err("nope".into())
        });
        assert_eq!(
            result.expect_err("fails").kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(!tmp.path().join(DATA_FILE).exists());
    }

    #[test]
    fn tampered_records_are_dropped_on_load() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let body = r#"{"version":1,"workflows":[
            {"name":"ok","template":"make"},
            {"name":"evil","template":"echo \u001b]52;c;aGk=\u0007"},
            {"name":"../x","template":"ls"}
        ],"sessions":[{"name":"s","cwd":"relative"}]}"#;
        std::fs::write(tmp.path().join(DATA_FILE), body).expect("write");
        std::fs::set_permissions(
            tmp.path().join(DATA_FILE),
            std::fs::Permissions::from_mode(0o644),
        )
        .expect("chmod");
        let saved = load(tmp.path()).expect("load");
        assert_eq!(saved.workflows.len(), 1);
        assert_eq!(saved.sessions, Vec::new());
        let mode = std::fs::metadata(tmp.path().join(DATA_FILE))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "group/other bits are stripped");
    }

    #[test]
    fn refuses_symlinks_and_oversized_files() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target = tmp.path().join("elsewhere.json");
        std::fs::write(&target, "{}").expect("write");
        std::os::unix::fs::symlink(&target, tmp.path().join(DATA_FILE)).expect("symlink");
        assert!(load(tmp.path()).is_err());

        let big = tempfile::tempdir().expect("tempdir");
        let size = usize::try_from(MAX_FILE_BYTES)
            .expect("fits")
            .saturating_add(10);
        std::fs::write(big.path().join(DATA_FILE), vec![b' '; size]).expect("write");
        assert_eq!(
            load(big.path()).expect_err("too big").kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn newer_versions_are_not_overwritten() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::write(tmp.path().join(DATA_FILE), r#"{"version":9}"#).expect("write");
        assert!(load(tmp.path()).is_err());
        assert!(update(tmp.path(), |_| Ok(())).is_err());
        let body = std::fs::read_to_string(tmp.path().join(DATA_FILE)).expect("read");
        assert_eq!(body, r#"{"version":9}"#);
    }
}
