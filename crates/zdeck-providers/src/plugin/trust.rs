//! Persistent and session-only trust decisions for repository-local plugins.
//!
//! Every decision is keyed by `(git_common_dir, rel_path, source_sha256)`, so
//! linked worktrees of one repository share approvals and any edit to a plugin
//! file changes its hash and asks again. `AllowAlways` and `Deny` persist to
//! `$XDG_STATE_HOME/zdeck/trusted-plugins.json`; `AllowSession` lives in
//! memory only.
//!
//! Persistence is hardened against local tampering and concurrent terminals:
//!
//! - the state directory is created `0700` and the file `0600`;
//! - the trust file, its lock, and temp files are opened with `O_NOFOLLOW`, so
//!   a planted symlink is refused instead of followed;
//! - read-modify-write runs under an advisory `flock` on a sibling `.lock`
//!   file, so two terminals approving at once never drop each other's records;
//! - writes go to a unique temp file in the same directory, are `fsync`ed, and
//!   atomically renamed over the trust file;
//! - a missing, oversized, or corrupt file reads as "no trust" (fail closed).

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::fs::{FlockOperation, Mode, OFlags};
use serde::{Deserialize, Serialize};
use zdeck_core::TrustDecision;

/// File name of the persisted trust store inside the `zdeck` state directory.
pub const TRUST_FILE_NAME: &str = "trusted-plugins.json";

/// Upper bound on the trust file size read from disk (1 MiB).
const MAX_TRUST_FILE_BYTES: u64 = 1024 * 1024;

/// Current on-disk schema version.
const TRUST_FILE_VERSION: u32 = 1;

/// Maximum persisted hashes retained per `(git_common_dir, rel_path)` so
/// parallel worktrees or branches do not evict each other's approvals.
const MAX_HASHES_PER_PATH: usize = 4;

/// Maximum time spent waiting for the advisory trust-file lock.
const LOCK_DEADLINE: Duration = Duration::from_millis(500);

/// Unique suffix counter for temp files written by this process.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Identity of one exact repository plugin version.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TrustKey {
    /// Canonical Git common directory shared by all linked worktrees.
    pub git_common_dir: String,
    /// Path relative to the repository root, such as `.zdeck/plugins/deploy.mr`.
    pub rel_path: String,
    /// Lowercase hex SHA-256 of the raw `.mr` source bytes.
    pub source_sha256: String,
}

impl TrustKey {
    /// Creates a key from its three parts.
    #[must_use]
    pub fn new(
        git_common_dir: impl Into<String>,
        rel_path: impl Into<String>,
        source_sha256: impl Into<String>,
    ) -> Self {
        Self {
            git_common_dir: git_common_dir.into(),
            rel_path: rel_path.into(),
            source_sha256: source_sha256.into(),
        }
    }

    /// Stable opaque identifier `<git_common_dir>::<rel_path>::<source_sha256>`.
    #[must_use]
    pub fn id(&self) -> String {
        format!(
            "{}::{}::{}",
            self.git_common_dir, self.rel_path, self.source_sha256
        )
    }
}

/// Failure while persisting a trust decision.
#[derive(Debug)]
pub enum TrustStoreError {
    /// No persistent location is configured (no `XDG_STATE_HOME` or `HOME`).
    NoStatePath,
    /// The state directory or trust file is a symlink or not a regular file/dir.
    UnsafePath(PathBuf),
    /// An OS error while locking, writing, or renaming.
    Io(io::Error),
    /// The record set could not be serialized.
    Encode(String),
}

impl fmt::Display for TrustStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoStatePath => f.write_str("no state directory for plugin trust"),
            Self::UnsafePath(path) => write!(f, "refusing unsafe trust path {}", path.display()),
            Self::Io(err) => write!(f, "plugin trust store I/O error: {err}"),
            Self::Encode(msg) => write!(f, "plugin trust store encode error: {msg}"),
        }
    }
}

impl std::error::Error for TrustStoreError {}

impl From<io::Error> for TrustStoreError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<rustix::io::Errno> for TrustStoreError {
    fn from(err: rustix::io::Errno) -> Self {
        Self::Io(err.into())
    }
}

/// Persisted decision (session approvals are never written).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PersistedDecision {
    AllowAlways,
    Deny,
}

impl PersistedDecision {
    const fn to_decision(self) -> TrustDecision {
        match self {
            Self::AllowAlways => TrustDecision::AllowAlways,
            Self::Deny => TrustDecision::Deny,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TrustRecord {
    git_common_dir: String,
    rel_path: String,
    source_sha256: String,
    decision: PersistedDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reach_snapshot_json: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TrustFile {
    version: u32,
    #[serde(default)]
    records: Vec<TrustRecord>,
}

/// Trust decisions for repository plugins: a persisted file plus an
/// in-memory session overlay.
#[derive(Debug, Default)]
pub struct TrustStore {
    path: Option<PathBuf>,
    session: HashMap<TrustKey, TrustDecision>,
    session_snapshots: HashMap<(String, String), String>,
}

impl TrustStore {
    /// Opens the store persisted at `path` (nothing is read until queried).
    #[must_use]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
            session: HashMap::new(),
            session_snapshots: HashMap::new(),
        }
    }

    /// Opens the store at [`default_trust_path`], or a session-only store when
    /// no state directory is known.
    #[must_use]
    pub fn open_default() -> Self {
        Self {
            path: default_trust_path(),
            session: HashMap::new(),
            session_snapshots: HashMap::new(),
        }
    }

    /// Creates a store that never persists (every decision is session-only).
    #[must_use]
    pub fn session_only() -> Self {
        Self::default()
    }

    /// Persisted trust file path, if any.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Returns the decision for `key`: session decisions first, then the
    /// persisted file. `None` means undecided.
    #[must_use]
    pub fn lookup(&self, key: &TrustKey) -> Option<TrustDecision> {
        if let Some(decision) = self.session.get(key) {
            return Some(*decision);
        }
        self.load_persisted().get(key).copied()
    }

    /// Returns the in-memory decision made for `key` during this session.
    #[must_use]
    pub fn session_decision(&self, key: &TrustKey) -> Option<TrustDecision> {
        self.session.get(key).copied()
    }

    /// Reads every persisted decision. Missing, unsafe, oversized, or corrupt
    /// files yield an empty map (fail closed).
    #[must_use]
    pub fn load_persisted(&self) -> HashMap<TrustKey, TrustDecision> {
        let Some(path) = self.path.as_deref() else {
            return HashMap::new();
        };
        read_trust_file(path)
            .map(|file| {
                file.records
                    .into_iter()
                    .map(|record| {
                        (
                            TrustKey::new(
                                record.git_common_dir,
                                record.rel_path,
                                record.source_sha256,
                            ),
                            record.decision.to_decision(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Records `decision` for `key`.
    ///
    /// The decision always takes effect for this session. `AllowAlways` and
    /// `Deny` are also persisted, replacing any earlier decision for the same
    /// `(git_common_dir, rel_path)`.
    ///
    /// # Errors
    ///
    /// Returns [`TrustStoreError`] when persisting fails. The session decision
    /// still applies, so a read-only state directory never blocks a session.
    pub fn record(
        &mut self,
        key: &TrustKey,
        decision: TrustDecision,
    ) -> Result<(), TrustStoreError> {
        self.record_with_snapshot(key, decision, None)
    }

    /// Records `decision` for `key`, optionally storing a serialized
    /// `morrow::ReachSnapshot` JSON so future edits to `(git_common_dir, rel_path)`
    /// can display a static permission diff in `Alt-P`.
    ///
    /// # Errors
    ///
    /// Returns [`TrustStoreError`] when persisting fails. The session decision
    /// still applies, so a read-only state directory never blocks a session.
    pub fn record_with_snapshot(
        &mut self,
        key: &TrustKey,
        decision: TrustDecision,
        reach_snapshot_json: Option<String>,
    ) -> Result<(), TrustStoreError> {
        self.session.insert(key.clone(), decision);
        if matches!(
            decision,
            TrustDecision::AllowSession | TrustDecision::AllowAlways
        ) && let Some(snapshot) = &reach_snapshot_json
        {
            self.session_snapshots.insert(
                (key.git_common_dir.clone(), key.rel_path.clone()),
                snapshot.clone(),
            );
        }
        let persisted = match decision {
            TrustDecision::AllowSession => return Ok(()),
            TrustDecision::AllowAlways => PersistedDecision::AllowAlways,
            TrustDecision::Deny => PersistedDecision::Deny,
        };
        let path = self.path.clone().ok_or(TrustStoreError::NoStatePath)?;
        persist_record(
            &path,
            TrustRecord {
                git_common_dir: key.git_common_dir.clone(),
                rel_path: key.rel_path.clone(),
                source_sha256: key.source_sha256.clone(),
                decision: persisted,
                reach_snapshot_json: if decision == TrustDecision::AllowAlways {
                    reach_snapshot_json
                } else {
                    None
                },
            },
        )
    }

    /// Returns the most recently approved `ReachSnapshot` JSON for
    /// `(git_common_dir, rel_path)`, if any exists in session or persisted storage.
    #[must_use]
    pub fn latest_approved_snapshot(&self, git_common_dir: &str, rel_path: &str) -> Option<String> {
        if let Some(snap) = self
            .session_snapshots
            .get(&(git_common_dir.to_owned(), rel_path.to_owned()))
        {
            return Some(snap.clone());
        }
        let path = self.path.as_deref()?;
        let file = read_trust_file(path)?;
        file.records.into_iter().rev().find_map(|rec| {
            (rec.decision == PersistedDecision::AllowAlways
                && rec.git_common_dir == git_common_dir
                && rec.rel_path == rel_path)
                .then_some(rec.reach_snapshot_json)
                .flatten()
        })
    }

    /// Lists every persisted decision in deterministic sorted order.
    #[must_use]
    pub fn list_persisted(&self) -> Vec<(TrustKey, TrustDecision)> {
        let mut entries: Vec<(TrustKey, TrustDecision)> =
            self.load_persisted().into_iter().collect();
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));
        entries
    }

    /// Removes persisted trust decisions matching `filter` (or all decisions when
    /// `filter` is `None`), returning how many records were removed.
    ///
    /// # Errors
    ///
    /// Returns [`TrustStoreError`] when the trust file cannot be updated safely.
    pub fn forget(&mut self, filter: Option<&str>) -> Result<usize, TrustStoreError> {
        let matches = |key: &TrustKey| {
            filter.is_none_or(|needle| {
                key.git_common_dir.contains(needle)
                    || key.rel_path.contains(needle)
                    || key.source_sha256.starts_with(needle)
            })
        };
        self.session.retain(|key, _| !matches(key));
        let path = self.path.clone().ok_or(TrustStoreError::NoStatePath)?;
        let dir = path
            .parent()
            .ok_or_else(|| TrustStoreError::UnsafePath(path.clone()))?;
        ensure_state_dir(dir)?;
        let owner_only = Mode::RUSR | Mode::WUSR;
        let lock_fd = rustix::fs::open(
            sibling(&path, ".lock"),
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            owner_only,
        )?;
        lock_exclusive_bounded(&lock_fd)?;
        let mut file = read_trust_file(&path).unwrap_or(TrustFile {
            version: TRUST_FILE_VERSION,
            records: Vec::new(),
        });
        let before = file.records.len();
        file.records.retain(|rec| {
            let key = TrustKey::new(
                rec.git_common_dir.clone(),
                rec.rel_path.clone(),
                rec.source_sha256.clone(),
            );
            !matches(&key)
        });
        let removed = before.saturating_sub(file.records.len());
        if removed == 0 {
            drop(lock_fd);
            return Ok(0);
        }
        let mut encoded = serde_json::to_vec_pretty(&file)
            .map_err(|err| TrustStoreError::Encode(err.to_string()))?;
        encoded.push(b'\n');
        let tmp_path = unique_temp_path(&path);
        let tmp_fd = rustix::fs::open(
            &tmp_path,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            owner_only,
        )?;
        let mut tmp = File::from(tmp_fd);
        let written = tmp
            .write_all(&encoded)
            .and_then(|()| tmp.sync_all())
            .and_then(|()| fs::rename(&tmp_path, &path));
        if let Err(err) = written {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        if let Ok(dir_handle) = File::open(dir) {
            let _ = dir_handle.sync_all();
        }
        drop(lock_fd);
        Ok(removed)
    }
}

/// Default trust file: `$XDG_STATE_HOME/zdeck/trusted-plugins.json` or
/// `~/.local/state/zdeck/trusted-plugins.json`.
///
/// A relative `XDG_STATE_HOME` is ignored, as the XDG spec requires.
#[must_use]
pub fn default_trust_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Some(xdg.join("zdeck").join(TRUST_FILE_NAME));
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|home| {
            home.join(".local")
                .join("state")
                .join("zdeck")
                .join(TRUST_FILE_NAME)
        })
}

/// Opens `path` for reading without following a final symlink.
fn open_nofollow_read(path: &Path) -> io::Result<File> {
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    Ok(File::from(fd))
}

fn read_trust_file(path: &Path) -> Option<TrustFile> {
    let euid = rustix::process::geteuid().as_raw();
    let dir = path.parent()?;
    let dir_meta = fs::symlink_metadata(dir).ok()?;
    if dir_meta.file_type().is_symlink()
        || !dir_meta.is_dir()
        || dir_meta.uid() != euid
        || (dir_meta.mode() & 0o022) != 0
    {
        return None;
    }
    let file = open_nofollow_read(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || meta.len() > MAX_TRUST_FILE_BYTES
        || meta.uid() != euid
        || (meta.mode() & 0o022) != 0
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_TRUST_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_TRUST_FILE_BYTES) {
        return None;
    }
    let parsed: TrustFile = serde_json::from_slice(&bytes).ok()?;
    (parsed.version == TRUST_FILE_VERSION).then_some(parsed)
}

/// Acquires an exclusive `flock` with a bounded deadline so a stopped terminal
/// can never wedge another terminal's plugin thread.
fn lock_exclusive_bounded(lock_fd: &rustix::fd::OwnedFd) -> io::Result<()> {
    let deadline = Instant::now().checked_add(LOCK_DEADLINE);
    loop {
        match rustix::fs::flock(lock_fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(rustix::io::Errno::WOULDBLOCK) if deadline.is_some_and(|d| Instant::now() < d) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(io::Error::from(err)),
        }
    }
}

/// Creates the state directory `0700` and verifies it is a real directory.
fn ensure_state_dir(dir: &Path) -> Result<(), TrustStoreError> {
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(TrustStoreError::UnsafePath(dir.to_path_buf()));
            }
            if meta.uid() != rustix::process::geteuid().as_raw() || (meta.mode() & 0o022) != 0 {
                return Err(TrustStoreError::UnsafePath(dir.to_path_buf()));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

fn unique_temp_path(path: &Path) -> PathBuf {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    sibling(
        path,
        &format!(".tmp.{}.{counter}.{nanos}", std::process::id()),
    )
}

/// Read-modify-write of the trust file under an exclusive `flock`.
fn persist_record(path: &Path, record: TrustRecord) -> Result<(), TrustStoreError> {
    let dir = path
        .parent()
        .ok_or_else(|| TrustStoreError::UnsafePath(path.to_path_buf()))?;
    ensure_state_dir(dir)?;
    let owner_only = Mode::RUSR | Mode::WUSR;

    let lock_fd = rustix::fs::open(
        sibling(path, ".lock"),
        OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        owner_only,
    )?;
    lock_exclusive_bounded(&lock_fd)?;

    // Refuse to replace a symlink planted at the destination.
    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(TrustStoreError::UnsafePath(path.to_path_buf()));
    }

    let mut file = read_trust_file(path).unwrap_or(TrustFile {
        version: TRUST_FILE_VERSION,
        records: Vec::new(),
    });
    // Replace exact matching key while keeping recent hashes for other worktrees/branches.
    file.records.retain(|existing| {
        !(existing.git_common_dir == record.git_common_dir
            && existing.rel_path == record.rel_path
            && existing.source_sha256 == record.source_sha256)
    });
    let mut same_path_kept = 0usize;
    file.records.retain(|existing| {
        if existing.git_common_dir == record.git_common_dir && existing.rel_path == record.rel_path
        {
            same_path_kept = same_path_kept.saturating_add(1);
            same_path_kept < MAX_HASHES_PER_PATH
        } else {
            true
        }
    });
    file.records.push(record);
    file.records.sort_by(|a, b| {
        (&a.git_common_dir, &a.rel_path, &a.source_sha256).cmp(&(
            &b.git_common_dir,
            &b.rel_path,
            &b.source_sha256,
        ))
    });
    let mut encoded =
        serde_json::to_vec_pretty(&file).map_err(|err| TrustStoreError::Encode(err.to_string()))?;
    encoded.push(b'\n');

    let tmp_path = unique_temp_path(path);
    let tmp_fd = rustix::fs::open(
        &tmp_path,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        owner_only,
    )?;
    let mut tmp = File::from(tmp_fd);
    let written = tmp
        .write_all(&encoded)
        .and_then(|()| tmp.sync_all())
        .and_then(|()| fs::rename(&tmp_path, path));
    if let Err(err) = written {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    // Best effort: make the rename durable.
    if let Ok(dir_handle) = File::open(dir) {
        let _ = dir_handle.sync_all();
    }
    drop(lock_fd);
    Ok(())
}
