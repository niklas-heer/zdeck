//! Private, bounded on-disk command history for opt-in persistence.
//!
//! Rows live as JSON Lines in `$XDG_STATE_HOME/zdeck/history.jsonl`, or
//! `$HOME/.local/state/zdeck/history.jsonl` when `XDG_STATE_HOME` is unset,
//! empty, or relative. Each row stores the command, its directory, exit status,
//! duration, and a Unix timestamp; [`load`] turns the timestamp into an age.
//!
//! The store is safe to share between concurrent `zdeck` processes:
//!
//! - Writers ([`append`], [`clear`], [`forget`]) hold an exclusive `flock` on a
//!   separate `history.lock` file and open the data file per call, so a writer
//!   never appends to a file that another process just replaced or removed.
//!   A process that runs after `clear` cannot resurrect cleared rows, because
//!   appends only add their own row and compaction re-reads the file on disk.
//! - Rewrites go through `history.jsonl.tmp` and an atomic rename, so readers
//!   see either the old or the new file. [`load`] takes no lock; a partially
//!   written last row is skipped like any other malformed row.
//! - Every file and the directory are opened without following symlinks and
//!   must be owned by the effective user. Files must be regular, single-link
//!   files; FIFOs, devices, and hard links are refused. Group and other
//!   permission bits are removed (`0600` files, `0700` directory).
//!
//! Loaded rows are validated, so a foreign or corrupted file cannot inject
//! control characters, invisible characters, or oversized text into the
//! editor. Invalid rows are skipped, and dropped at the next rewrite.
//!
//! The file stays bounded by both row count and bytes. An append compacts the
//! file once the row limit or twice the byte budget is exceeded. Inspect
//! only a bounded tail and keep the newest rows that fit both limits.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rustix::fs::{FileType, Mode, OFlags};
use serde::{Deserialize, Serialize};
use zdeck_core::HistoryEntry;

/// File name of the JSON Lines history inside the state directory.
const DATA_FILE: &str = "history.jsonl";
/// Temporary file used for atomic rewrites.
const TMP_FILE: &str = "history.jsonl.tmp";
/// Lock file that serializes writers across processes.
const LOCK_FILE: &str = "history.lock";

/// Row format version written by this build.
const ROW_VERSION: u8 = 1;
/// Longest command stored or loaded, in bytes.
pub const MAX_COMMAND_BYTES: usize = 4096;
/// Longest working directory stored or loaded, in bytes.
const MAX_CWD_BYTES: usize = 4096;
/// Longest serialized row considered while loading, in bytes.
const MAX_LINE_BYTES: usize = 16 * 1024;
/// Average bytes budgeted per kept row when bounding the file size.
const ROW_BUDGET_BYTES: u64 = 512;
/// Largest row count honored, so a huge `limit` cannot unbound the file.
const MAX_LIMIT: usize = zdeck_core::session::MAX_LOCAL_HISTORY;
/// Most bytes read by [`forget`], which must see the whole file.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Durations above one year are treated as unknown.
const MAX_DURATION_MS: u64 = 365 * 24 * 60 * 60 * 1000;
/// Timestamps this far in the future still count as "just now".
const CLOCK_SKEW_SECS: u64 = 300;

/// On-disk row. Short keys keep the file compact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Row {
    v: u8,
    ts: u64,
    cmd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dur: Option<u64>,
}

impl Row {
    /// Builds a row from an entry, or `None` when the command is not storable.
    fn from_entry(entry: &HistoryEntry, ts: u64) -> Option<Self> {
        Self {
            v: ROW_VERSION,
            ts,
            cmd: entry.command.clone(),
            cwd: entry.cwd.clone(),
            exit: entry.exit_code,
            dur: entry.duration_ms,
        }
        .validated()
    }

    /// Returns the row with invalid optional fields cleared, or `None` when the
    /// row itself is unusable.
    fn validated(mut self) -> Option<Self> {
        if self.v != ROW_VERSION || !valid_command(&self.cmd) {
            return None;
        }
        self.cwd = self.cwd.filter(|cwd| valid_cwd(cwd));
        self.dur = self.dur.filter(|dur| *dur <= MAX_DURATION_MS);
        Some(self)
    }

    fn into_entry(self, now: u64) -> HistoryEntry {
        HistoryEntry {
            command: self.cmd,
            cwd: self.cwd,
            exit_code: self.exit,
            duration_ms: self.dur,
            age_secs: age_secs(self.ts, now),
        }
    }

    /// Serializes the row as one newline-terminated line.
    fn to_line(&self) -> io::Result<Vec<u8>> {
        let mut line = serde_json::to_vec(self).map_err(io::Error::other)?;
        line.push(b'\n');
        Ok(line)
    }
}

/// Returns the history file path from the process environment, if any.
#[must_use]
pub fn path() -> Option<PathBuf> {
    path_from_env(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

/// Loads up to `limit` valid rows, oldest first.
///
/// Returns an empty list when the file or its directory does not exist, or
/// when no state directory can be derived.
///
/// # Errors
///
/// Fails when the directory or file is unsafe (symlink, foreign owner,
/// non-regular file, hard link) or cannot be read.
pub fn load(limit: usize) -> io::Result<Vec<HistoryEntry>> {
    state_dir().map_or_else(|| Ok(Vec::new()), |dir| load_in(&dir, limit, now_secs()))
}

/// Appends one entry stamped with the current time, compacting when needed.
///
/// A `limit` of zero stores nothing.
///
/// # Errors
///
/// Fails with [`io::ErrorKind::InvalidInput`] when the command is empty,
/// too long, or holds control or invisible characters; with
/// [`io::ErrorKind::NotFound`] when no state directory can be derived; or when
/// the directory or file is unsafe or cannot be written.
pub fn append(entry: &HistoryEntry, limit: usize) -> io::Result<()> {
    append_in(&require_state_dir()?, entry, limit, now_secs())
}

/// Removes every stored row.
///
/// # Errors
///
/// Fails when the directory is unsafe or the file cannot be removed.
pub fn clear() -> io::Result<()> {
    clear_in(&require_state_dir()?)
}

/// Removes every row whose command exactly equals `command` and returns how
/// many were removed.
///
/// # Errors
///
/// Fails when the directory or file is unsafe or cannot be rewritten.
pub fn forget(command: &str) -> io::Result<usize> {
    forget_in(&require_state_dir()?, command)
}

/// Builds the history path from `XDG_STATE_HOME` or `HOME`, without reading
/// the environment. Empty or relative values count as unset.
fn path_from_env(
    xdg_state_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let absolute = |value: Option<std::ffi::OsString>| {
        value.map(PathBuf::from).filter(|path| path.is_absolute())
    };
    let base = match absolute(xdg_state_home) {
        Some(dir) => dir,
        None => absolute(home)?.join(".local").join("state"),
    };
    Some(base.join("zdeck").join(DATA_FILE))
}

pub fn state_dir() -> Option<PathBuf> {
    path().and_then(|file| file.parent().map(Path::to_path_buf))
}

fn require_state_dir() -> io::Result<PathBuf> {
    state_dir().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "cannot locate history: set HOME or XDG_STATE_HOME",
        )
    })
}

fn load_in(dir: &Path, limit: usize, now: u64) -> io::Result<Vec<HistoryEntry>> {
    let limit = limit.min(MAX_LIMIT);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let Some(dir_fd) = open_dir(dir, false)? else {
        return Ok(Vec::new());
    };
    let Some(file) = open_file(&dir_fd, DATA_FILE, OFlags::RDONLY)? else {
        return Ok(Vec::new());
    };
    let budget = compact_threshold(limit).saturating_add(byte_len(MAX_LINE_BYTES));
    let bytes = read_tail(&file, budget)?;
    let rows = parse_rows(&bytes);
    let skip = rows.len().saturating_sub(limit);
    Ok(rows
        .into_iter()
        .skip(skip)
        .map(|row| row.into_entry(now))
        .collect())
}

fn append_in(dir: &Path, entry: &HistoryEntry, limit: usize, now: u64) -> io::Result<()> {
    let limit = limit.min(MAX_LIMIT);
    let row = Row::from_entry(entry, now).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "command is empty, too long, or holds control characters",
        )
    })?;
    if limit == 0 {
        return Ok(());
    }
    let line = row.to_line()?;
    let dir_fd = open_dir(dir, true)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let _lock = lock(&dir_fd)?;
    let mut file = open_file(
        &dir_fd,
        DATA_FILE,
        OFlags::RDWR | OFlags::APPEND | OFlags::CREATE,
    )?
    .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    // A crashed writer may have left a row without its newline; start a fresh
    // line so this row stays parseable.
    let mut buf = Vec::with_capacity(line.len().saturating_add(1));
    if !ends_with_newline(&mut file)? {
        buf.push(b'\n');
    }
    buf.extend_from_slice(&line);
    file.write_all(&buf)?;
    let threshold = compact_threshold(limit);
    let tail = read_tail(&file, threshold.saturating_add(byte_len(MAX_LINE_BYTES)))?;
    if file_len(&file)? > threshold
        || tail
            .split_inclusive(|&byte| byte == b'\n')
            .nth(limit)
            .is_some()
    {
        let rows = parse_rows(&tail);
        rewrite(&dir_fd, &select_newest(&rows, limit)?)?;
    }
    Ok(())
}

fn clear_in(dir: &Path) -> io::Result<()> {
    let Some(dir_fd) = open_dir(dir, false)? else {
        return Ok(());
    };
    let _lock = lock(&dir_fd)?;
    remove(&dir_fd, TMP_FILE)?;
    remove(&dir_fd, DATA_FILE)
}

fn forget_in(dir: &Path, command: &str) -> io::Result<usize> {
    let Some(dir_fd) = open_dir(dir, false)? else {
        return Ok(0);
    };
    let _lock = lock(&dir_fd)?;
    let Some(file) = open_file(&dir_fd, DATA_FILE, OFlags::RDONLY)? else {
        return Ok(0);
    };
    let rows = parse_rows(&read_tail(&file, MAX_FILE_BYTES)?);
    let before = rows.len();
    let kept: Vec<Row> = rows.into_iter().filter(|row| row.cmd != command).collect();
    let removed = before.saturating_sub(kept.len());
    if removed > 0 {
        let lines = kept
            .iter()
            .map(Row::to_line)
            .collect::<io::Result<Vec<_>>>()?;
        rewrite(&dir_fd, &lines)?;
    }
    Ok(removed)
}

/// Keeps the newest rows that fit both `limit` and the byte budget, returned
/// oldest first as serialized lines. The newest row is always kept.
fn select_newest(rows: &[Row], limit: usize) -> io::Result<Vec<Vec<u8>>> {
    let budget = row_budget(limit);
    let mut used: u64 = 0;
    let mut lines = Vec::new();
    for row in rows.iter().rev() {
        if lines.len() >= limit {
            break;
        }
        let line = row.to_line()?;
        used = used.saturating_add(byte_len(line.len()));
        if used > budget && !lines.is_empty() {
            break;
        }
        lines.push(line);
    }
    lines.reverse();
    Ok(lines)
}

/// Replaces the data file atomically with `lines`, or removes it when empty.
fn rewrite(dir_fd: &OwnedFd, lines: &[Vec<u8>]) -> io::Result<()> {
    rewrite_named(dir_fd, lines, DATA_FILE, TMP_FILE)
}

pub fn rewrite_named(
    dir_fd: &OwnedFd,
    lines: &[Vec<u8>],
    data: &str,
    temp_name: &str,
) -> io::Result<()> {
    if lines.is_empty() {
        return remove(dir_fd, data);
    }
    remove(dir_fd, temp_name)?;
    let fd = rustix::fs::openat(
        dir_fd,
        temp_name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        private_file_mode(),
    )?;
    let mut tmp = File::from(fd);
    let result = lines
        .iter()
        .try_for_each(|line| tmp.write_all(line))
        .and_then(|()| tmp.sync_all());
    if let Err(err) = result {
        drop(remove(dir_fd, temp_name));
        return Err(err);
    }
    rustix::fs::renameat(dir_fd, temp_name, dir_fd, data)?;
    Ok(())
}

/// Parses complete, valid rows; malformed or oversized lines are skipped.
fn parse_rows(bytes: &[u8]) -> Vec<Row> {
    bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty() && line.len() <= MAX_LINE_BYTES)
        .filter_map(|line| serde_json::from_slice::<Row>(line).ok())
        .filter_map(Row::validated)
        .collect()
}

/// Reads at most `budget` bytes from the end of `file`, dropping a leading
/// partial line when the read starts mid-file.
fn read_tail(file: &File, budget: u64) -> io::Result<Vec<u8>> {
    let len = file_len(file)?;
    let start = len.saturating_sub(budget);
    let mut reader = file;
    reader.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    reader.take(budget).read_to_end(&mut bytes)?;
    if start > 0 {
        match bytes.iter().position(|byte| *byte == b'\n') {
            Some(pos) => drop(bytes.drain(..=pos)),
            None => bytes.clear(),
        }
    }
    Ok(bytes)
}

fn ends_with_newline(file: &mut File) -> io::Result<bool> {
    let len = file_len(file)?;
    if len == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::Start(len.saturating_sub(1)))?;
    let mut last = [0_u8; 1];
    file.read_exact(&mut last)?;
    Ok(last == *b"\n")
}

fn file_len(file: &File) -> io::Result<u64> {
    let stat = rustix::fs::fstat(file)?;
    u64::try_from(stat.st_size).map_err(io::Error::other)
}

/// Opens the state directory without following a final symlink, creating it
/// (mode `0700`) when `create` is set. Returns `None` when it does not exist
/// and `create` is unset.
pub fn open_dir(dir: &Path, create: bool) -> io::Result<Option<OwnedFd>> {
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
        return Err(unsafe_msg("history directory is not a directory"));
    }
    ensure_private(&fd, &stat, Mode::RWXU)?;
    Ok(Some(fd))
}

/// Opens `name` inside the state directory as a private regular file.
/// Returns `None` when it does not exist and `flags` lacks `CREATE`.
pub fn open_file(dir_fd: &OwnedFd, name: &str, flags: OFlags) -> io::Result<Option<File>> {
    let flags = flags | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = match rustix::fs::openat(dir_fd, name, flags, private_file_mode()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) if !flags.contains(OFlags::CREATE) => return Ok(None),
        Err(err) => return Err(unsafe_path(&err.into(), name)),
    };
    let stat = rustix::fs::fstat(&fd)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(unsafe_msg("history file is not a regular file"));
    }
    if stat.st_nlink > 1 {
        return Err(unsafe_msg("history file has more than one hard link"));
    }
    ensure_private(&fd, &stat, private_file_mode())?;
    Ok(Some(File::from(fd)))
}

/// Takes the cross-process writer lock; it is released when the guard drops.
pub fn lock(dir_fd: &OwnedFd) -> io::Result<File> {
    acquire_lock(|| {
        open_file(dir_fd, LOCK_FILE, OFlags::RDWR | OFlags::CREATE)?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
    })
}

fn acquire_lock(mut open: impl FnMut() -> io::Result<File>) -> io::Result<File> {
    // Concurrent first opens with O_CREAT can return ENOENT on macOS.
    // Share the lock wait budget and repeat all path checks on each open.
    for attempt in 0..100 {
        match open() {
            Ok(file) => match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(err)) => return Err(err),
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound && attempt < 3 => {}
            Err(err) => return Err(err),
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Err(io::Error::new(io::ErrorKind::WouldBlock, "history is busy"))
}

pub fn remove(dir_fd: &OwnedFd, name: &str) -> io::Result<()> {
    match rustix::fs::unlinkat(dir_fd, name, rustix::fs::AtFlags::empty()) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// Requires the effective user to own `fd` and strips permission bits beyond
/// `allowed`.
fn ensure_private(fd: impl AsFd, stat: &rustix::fs::Stat, allowed: Mode) -> io::Result<()> {
    if stat.st_uid != rustix::process::geteuid().as_raw() {
        return Err(unsafe_msg("history path is owned by another user"));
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
    // ELOOP means a symlink sat where a file or directory was expected.
    if err.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
        return unsafe_msg(&format!("refusing symlink at history path {name}"));
    }
    io::Error::new(err.kind(), format!("{name}: {err}"))
}

/// Accepts commands that are safe to put back into the editor buffer.
/// Newlines are allowed for multi-line commands; other control characters and
/// invisible formatting characters are not.
fn valid_command(command: &str) -> bool {
    !command.trim().is_empty()
        && command.len() <= MAX_COMMAND_BYTES
        && command.chars().all(|ch| ch == '\n' || safe_char(ch))
}

fn valid_cwd(cwd: &str) -> bool {
    cwd.starts_with('/') && cwd.len() <= MAX_CWD_BYTES && cwd.chars().all(safe_char)
}

const fn safe_char(ch: char) -> bool {
    !ch.is_control() && !zdeck_core::output::is_invisible(ch)
}

const fn age_secs(ts: u64, now: u64) -> Option<u64> {
    if ts > now.saturating_add(CLOCK_SKEW_SECS) {
        return None;
    }
    Some(now.saturating_sub(ts))
}

/// Byte budget for the rows kept after compaction.
fn row_budget(limit: usize) -> u64 {
    byte_len(limit).saturating_mul(ROW_BUDGET_BYTES)
}

/// File size that triggers compaction: twice the kept budget, so compaction
/// runs at most once per `limit`-sized batch of average rows.
fn compact_threshold(limit: usize) -> u64 {
    row_budget(limit).saturating_mul(2)
}

fn byte_len(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const NOW: u64 = 1_800_000_000;

    fn entry(command: &str) -> HistoryEntry {
        HistoryEntry {
            command: command.to_owned(),
            cwd: Some("/home/user/project".to_owned()),
            exit_code: Some(0),
            duration_ms: Some(42),
            age_secs: None,
        }
    }

    fn commands(entries: &[HistoryEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.command.as_str()).collect()
    }

    fn state() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("state").join("zdeck");
        (root, dir)
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn path_prefers_absolute_xdg_state_home() {
        assert_eq!(
            path_from_env(Some("/x/state".into()), Some("/home/u".into())),
            Some(PathBuf::from("/x/state/zdeck/history.jsonl"))
        );
        assert_eq!(
            path_from_env(Some("relative".into()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.local/state/zdeck/history.jsonl"))
        );
        assert_eq!(
            path_from_env(Some("".into()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.local/state/zdeck/history.jsonl"))
        );
        assert_eq!(path_from_env(None, Some("".into())), None);
        assert_eq!(path_from_env(None, None), None);
    }

    #[test]
    fn round_trips_oldest_first_with_age_and_private_modes() {
        let (_root, dir) = state();
        append_in(&dir, &entry("ls"), 10, NOW - 60).unwrap();
        append_in(&dir, &entry("git status"), 10, NOW).unwrap();
        let loaded = load_in(&dir, 10, NOW).unwrap();
        assert_eq!(commands(&loaded), ["ls", "git status"]);
        assert_eq!(loaded[0].age_secs, Some(60));
        assert_eq!(loaded[1].age_secs, Some(0));
        assert_eq!(loaded[0].cwd.as_deref(), Some("/home/user/project"));
        assert_eq!(loaded[0].exit_code, Some(0));
        assert_eq!(loaded[0].duration_ms, Some(42));
        assert_eq!(mode_of(&dir.join(DATA_FILE)), 0o600);
        assert_eq!(mode_of(&dir.join(LOCK_FILE)), 0o600);
        assert_eq!(mode_of(&dir), 0o700);
    }

    #[test]
    fn missing_store_loads_empty_and_clear_forget_are_noops() {
        let (_root, dir) = state();
        assert_eq!(load_in(&dir, 10, NOW).unwrap(), []);
        clear_in(&dir).unwrap();
        assert_eq!(forget_in(&dir, "ls").unwrap(), 0);
        assert!(!dir.exists());
    }

    #[test]
    fn load_returns_only_the_newest_limit_rows() {
        let (_root, dir) = state();
        for index in 0..5 {
            append_in(&dir, &entry(&format!("cmd {index}")), 100, NOW).unwrap();
        }
        let loaded = load_in(&dir, 2, NOW).unwrap();
        assert_eq!(commands(&loaded), ["cmd 3", "cmd 4"]);
        assert_eq!(load_in(&dir, 0, NOW).unwrap(), []);
    }

    #[test]
    fn append_compacts_to_the_limit_and_stays_bounded() {
        let (_root, dir) = state();
        let limit = 3;
        for index in 0..200 {
            append_in(&dir, &entry(&format!("command number {index}")), limit, NOW).unwrap();
            assert!(
                std::fs::read_to_string(dir.join(DATA_FILE))
                    .unwrap()
                    .lines()
                    .count()
                    <= limit
            );
            let len = std::fs::metadata(dir.join(DATA_FILE)).unwrap().len();
            assert!(len <= compact_threshold(limit) + byte_len(MAX_LINE_BYTES));
        }
        let loaded = load_in(&dir, limit, NOW).unwrap();
        assert_eq!(
            commands(&loaded),
            [
                "command number 197",
                "command number 198",
                "command number 199"
            ]
        );
        assert!(!dir.join(TMP_FILE).exists());
    }

    #[test]
    fn compaction_respects_the_byte_budget_for_long_rows() {
        let rows: Vec<Row> = (0..10)
            .map(|index| {
                Row::from_entry(&entry(&format!("{index}{}", "x".repeat(700))), NOW).unwrap()
            })
            .collect();
        let kept = select_newest(&rows, 5).unwrap();
        let bytes: usize = kept.iter().map(Vec::len).sum();
        assert!(byte_len(bytes) <= row_budget(5));
        assert!(!kept.is_empty() && kept.len() < 5);
        assert!(kept.last().unwrap().starts_with(b"{\"v\":1"));
        assert!(String::from_utf8_lossy(kept.last().unwrap()).contains("\"cmd\":\"9x"));
    }

    #[test]
    fn rejects_unsafe_commands_on_append() {
        let (_root, dir) = state();
        for bad in [
            "",
            "   ",
            "echo \u{1b}[31m",
            "a\rb",
            "x\u{200b}y",
            &"y".repeat(MAX_COMMAND_BYTES + 1),
        ] {
            let err = append_in(&dir, &entry(bad), 10, NOW).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
        append_in(&dir, &entry("for f in *; do\n  echo $f\ndone"), 10, NOW).unwrap();
        assert_eq!(load_in(&dir, 10, NOW).unwrap().len(), 1);
    }

    #[test]
    fn load_skips_corrupt_foreign_and_truncated_rows() {
        let (_root, dir) = state();
        append_in(&dir, &entry("good one"), 10, NOW).unwrap();
        let mut contents = std::fs::read(dir.join(DATA_FILE)).unwrap();
        contents.extend_from_slice(b"not json\n");
        contents.extend_from_slice(b"{\"v\":2,\"ts\":1,\"cmd\":\"future\"}\n");
        contents.extend_from_slice(b"{\"v\":1,\"ts\":1,\"cmd\":\"rm -rf ~\\u001b[2J\"}\n");
        contents.extend_from_slice(b"{\"v\":1,\"ts\":1,\"cmd\":\"\\u202ehidden\"}\n");
        contents.extend_from_slice(
            b"{\"v\":1,\"ts\":1,\"cmd\":\"ok\",\"cwd\":\"rel\\u0007\",\"dur\":99999999999999}\n",
        );
        contents.extend_from_slice(b"\xff\xfe\n");
        contents.extend_from_slice(b"{\"v\":1,\"ts\":1,\"cmd\":\"trunc");
        std::fs::write(dir.join(DATA_FILE), contents).unwrap();

        let loaded = load_in(&dir, 10, NOW).unwrap();
        assert_eq!(commands(&loaded), ["good one", "ok"]);
        assert_eq!(loaded[1].cwd, None);
        assert_eq!(loaded[1].duration_ms, None);

        // An append after a truncated row starts on a fresh line.
        append_in(&dir, &entry("after crash"), 10, NOW).unwrap();
        let loaded = load_in(&dir, 10, NOW).unwrap();
        assert_eq!(commands(&loaded), ["good one", "ok", "after crash"]);
    }

    #[test]
    fn future_timestamps_have_unknown_age() {
        assert_eq!(age_secs(NOW + CLOCK_SKEW_SECS + 1, NOW), None);
        assert_eq!(age_secs(NOW + 10, NOW), Some(0));
        assert_eq!(age_secs(NOW - 5, NOW), Some(5));
    }

    #[test]
    fn forget_removes_all_exact_matches_only() {
        let (_root, dir) = state();
        for command in [
            "secret --token x",
            "ls",
            "secret --token x",
            "secret --token",
        ] {
            append_in(&dir, &entry(command), 10, NOW).unwrap();
        }
        assert_eq!(forget_in(&dir, "secret --token x").unwrap(), 2);
        assert_eq!(forget_in(&dir, "missing").unwrap(), 0);
        let loaded = load_in(&dir, 10, NOW).unwrap();
        assert_eq!(commands(&loaded), ["ls", "secret --token"]);
        assert_eq!(mode_of(&dir.join(DATA_FILE)), 0o600);
        assert_eq!(forget_in(&dir, "ls").unwrap(), 1);
        assert_eq!(forget_in(&dir, "secret --token").unwrap(), 1);
        assert!(!dir.join(DATA_FILE).exists());
    }

    #[test]
    fn clear_removes_rows_and_later_appends_start_fresh() {
        let (_root, dir) = state();
        append_in(&dir, &entry("before"), 10, NOW).unwrap();
        clear_in(&dir).unwrap();
        assert_eq!(load_in(&dir, 10, NOW).unwrap(), []);
        append_in(&dir, &entry("after"), 10, NOW).unwrap();
        assert_eq!(commands(&load_in(&dir, 10, NOW).unwrap()), ["after"]);
    }

    #[test]
    fn refuses_symlinked_file_and_directory() {
        let (root, dir) = state();
        std::fs::create_dir_all(&dir).unwrap();
        let target = root.path().join("elsewhere");
        std::fs::write(&target, "").unwrap();
        std::os::unix::fs::symlink(&target, dir.join(DATA_FILE)).unwrap();
        let err = append_in(&dir, &entry("ls"), 10, NOW).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(load_in(&dir, 10, NOW).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"");

        let real = root.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let linked = root.path().join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        assert!(append_in(&linked, &entry("ls"), 10, NOW).is_err());
        assert!(!real.join(DATA_FILE).exists());
    }

    #[test]
    fn refuses_fifo_and_hard_link_without_blocking() {
        let (root, dir) = state();
        std::fs::create_dir_all(&dir).unwrap();
        nix::unistd::mkfifo(
            dir.join(DATA_FILE).as_path(),
            nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
        )
        .unwrap();
        assert!(load_in(&dir, 10, NOW).is_err());
        assert!(append_in(&dir, &entry("ls"), 10, NOW).is_err());
        std::fs::remove_file(dir.join(DATA_FILE)).unwrap();

        let outside = root.path().join("outside");
        std::fs::write(&outside, "").unwrap();
        std::fs::hard_link(&outside, dir.join(DATA_FILE)).unwrap();
        assert!(append_in(&dir, &entry("ls"), 10, NOW).is_err());
        assert_eq!(std::fs::read(&outside).unwrap(), b"");
    }

    #[test]
    fn tightens_loose_permissions() {
        let (_root, dir) = state();
        append_in(&dir, &entry("ls"), 10, NOW).unwrap();
        std::fs::set_permissions(dir.join(DATA_FILE), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        load_in(&dir, 10, NOW).unwrap();
        assert_eq!(mode_of(&dir.join(DATA_FILE)), 0o600);
        assert_eq!(mode_of(&dir), 0o700);
    }

    #[test]
    fn concurrent_creation_retries_only_transient_missing_locks() {
        let mut calls = 0;
        let guard = acquire_lock(|| {
            calls += 1;
            if calls == 1 {
                Err(io::ErrorKind::NotFound.into())
            } else {
                tempfile::tempfile()
            }
        })
        .unwrap();
        assert_eq!(calls, 2);
        drop(guard);
        let err = acquire_lock(|| {
            calls += 1;
            Err(io::ErrorKind::PermissionDenied.into())
        })
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(calls, 3);
    }

    #[test]
    fn concurrent_appends_keep_every_row() {
        let (_root, dir) = state();
        let threads: Vec<_> = (0..4)
            .map(|thread| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    for index in 0..25 {
                        append_in(&dir, &entry(&format!("t{thread} {index}")), 1000, NOW).unwrap();
                    }
                })
            })
            .collect();
        for handle in threads {
            handle.join().unwrap();
        }
        assert_eq!(load_in(&dir, 1000, NOW).unwrap().len(), 100);
    }
}
