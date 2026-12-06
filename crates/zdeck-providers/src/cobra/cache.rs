//! Inspection verdict cache keyed by real path, size, and modification time.
//!
//! Scanning a large Go binary takes a while, so verdicts are kept in memory
//! and persisted to `cobra-verdicts.json` in the cache directory. A changed
//! size or modification time invalidates an entry. The file is written with
//! a temporary file and a rename, with mode `0600`; a file that other users
//! could have written is ignored, because a forged "is Cobra" verdict would
//! make the probe run a binary that does not understand `__complete`.
//!
//! The module also holds a tiny short-lived cache of probe responses, so
//! repeated `Tab` presses on the same line answer instantly.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zdeck_core::Candidate;

use super::trust::TrustedBinary;

/// File name of the persisted verdicts inside the cache directory.
pub const VERDICTS_FILE: &str = "cobra-verdicts.json";

/// Most binaries remembered; extra entries are dropped when persisting.
const MAX_VERDICTS: usize = 4_096;

/// Format version written to and expected in the verdicts file.
const FORMAT_VERSION: u32 = 1;

/// How long a probe response is reused.
pub const RESPONSE_TTL: Duration = Duration::from_secs(2);

/// Most probe responses kept at once.
pub const MAX_RESPONSES: usize = 32;

/// Distinguishes temporary files of concurrent writers in one process.
static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);

/// Group and world write permission bits.
const SHARED_WRITE: u32 = 0o022;

/// Returns the default cache directory: `$XDG_CACHE_HOME/zdeck` when that is
/// absolute, otherwise `$HOME/.cache/zdeck`.
#[must_use]
pub fn default_cache_dir() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute());
    let base = xdg.or_else(|| {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .map(|home| home.join(".cache"))
    })?;
    Some(base.join("zdeck"))
}

/// What a cached verdict is about: one file version.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VerdictKey {
    /// Canonical path of the binary.
    pub path: String,
    /// File size in bytes.
    pub size: u64,
    /// Modification time, whole seconds.
    pub mtime_secs: i64,
    /// Modification time, nanosecond part.
    pub mtime_nanos: u32,
}

impl From<&TrustedBinary> for VerdictKey {
    fn from(binary: &TrustedBinary) -> Self {
        Self {
            path: binary.path_str.clone(),
            size: binary.size,
            mtime_secs: binary.mtime_secs,
            mtime_nanos: binary.mtime_nanos,
        }
    }
}

/// One persisted verdict.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    path: String,
    size: u64,
    mtime_secs: i64,
    mtime_nanos: u32,
    cobra: bool,
}

/// On-disk layout of the verdicts file.
#[derive(Debug, Serialize, Deserialize)]
struct Document {
    version: u32,
    entries: Vec<Entry>,
}

/// File version and verdict remembered for one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    size: u64,
    mtime_secs: i64,
    mtime_nanos: u32,
    cobra: bool,
}

/// In-memory verdicts, loaded from disk on first use.
#[derive(Debug, Default)]
struct Verdicts {
    loaded: bool,
    by_path: HashMap<String, Stamp>,
}

/// Remembers which binaries are Cobra CLIs, in memory and optionally on disk.
#[derive(Debug)]
pub struct VerdictCache {
    dir: Option<PathBuf>,
    state: Mutex<Verdicts>,
}

impl VerdictCache {
    /// Creates a cache persisted in `dir`, or kept in memory only when `None`.
    #[must_use]
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            state: Mutex::new(Verdicts::default()),
        }
    }

    /// Path of the verdicts file, if persistence is enabled.
    #[must_use]
    pub fn file(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|dir| dir.join(VERDICTS_FILE))
    }

    /// Returns the cached verdict for exactly this file version.
    #[must_use]
    pub fn get(&self, key: &VerdictKey) -> Option<bool> {
        let stamp = self.lock_loaded().by_path.get(&key.path).copied()?;
        let current = stamp.size == key.size
            && stamp.mtime_secs == key.mtime_secs
            && stamp.mtime_nanos == key.mtime_nanos;
        current.then_some(stamp.cobra)
    }

    /// Records a verdict, replacing any older version of the same path, and
    /// persists the cache. Persistence failures are ignored.
    pub fn insert(&self, key: &VerdictKey, cobra: bool) {
        let mut state = self.lock_loaded();
        state.by_path.insert(
            key.path.clone(),
            Stamp {
                size: key.size,
                mtime_secs: key.mtime_secs,
                mtime_nanos: key.mtime_nanos,
                cobra,
            },
        );
        // Writing under the lock keeps an older snapshot from replacing a newer one.
        if let Some(dir) = &self.dir {
            let _ = persist(dir, snapshot(&state.by_path));
        }
        drop(state);
    }

    fn lock_loaded(&self) -> MutexGuard<'_, Verdicts> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.loaded {
            state.loaded = true;
            if let Some(file) = self.file() {
                state.by_path = load(&file);
            }
        }
        state
    }
}

/// Copies the verdicts into persistable entries, at most [`MAX_VERDICTS`].
fn snapshot(by_path: &HashMap<String, Stamp>) -> Vec<Entry> {
    by_path
        .iter()
        .take(MAX_VERDICTS)
        .map(|(path, stamp)| Entry {
            path: path.clone(),
            size: stamp.size,
            mtime_secs: stamp.mtime_secs,
            mtime_nanos: stamp.mtime_nanos,
            cobra: stamp.cobra,
        })
        .collect()
}

/// Reads the verdicts file, returning nothing when it is missing, corrupt,
/// from another format version, or writable by someone other than the user.
fn load(file: &Path) -> HashMap<String, Stamp> {
    let Ok(metadata) = fs::metadata(file) else {
        return HashMap::new();
    };
    let trusted = metadata.is_file()
        && metadata.uid() == super::trust::current_uid()
        && metadata.permissions().mode() & SHARED_WRITE == 0;
    if !trusted {
        return HashMap::new();
    }
    let Ok(text) = fs::read_to_string(file) else {
        return HashMap::new();
    };
    let Ok(document) = serde_json::from_str::<Document>(&text) else {
        return HashMap::new();
    };
    if document.version != FORMAT_VERSION {
        return HashMap::new();
    }
    document
        .entries
        .into_iter()
        .take(MAX_VERDICTS)
        .map(|entry| {
            (
                entry.path,
                Stamp {
                    size: entry.size,
                    mtime_secs: entry.mtime_secs,
                    mtime_nanos: entry.mtime_nanos,
                    cobra: entry.cobra,
                },
            )
        })
        .collect()
}

/// Writes `entries` atomically: a private temporary file, then a rename.
///
/// There is no `fsync`; a crash may leave a truncated file, which [`load`]
/// treats like a missing one.
fn persist(dir: &Path, entries: Vec<Entry>) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let document = Document {
        version: FORMAT_VERSION,
        entries,
    };
    let json = serde_json::to_vec(&document).map_err(std::io::Error::other)?;
    let serial = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
    let temp = dir.join(format!(
        ".{VERDICTS_FILE}.{}.{serial}.tmp",
        std::process::id()
    ));
    // `create_new` refuses an existing file or symlink at the temporary path.
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .and_then(|mut file| file.write_all(&json))
        .and_then(|()| fs::rename(&temp, dir.join(VERDICTS_FILE)));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// What a probe response is about: the binary, its arguments, and the
/// directory it ran in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ResponseKey {
    /// Canonical path of the binary.
    pub path: String,
    /// Arguments after the binary, starting with `__complete`.
    pub argv: Vec<String>,
    /// Working directory of the probe.
    pub cwd: String,
}

/// Probe responses from the last [`RESPONSE_TTL`], at most [`MAX_RESPONSES`].
///
/// Callers pass the current time, so expiry is deterministic in tests.
#[derive(Debug, Default)]
pub struct ResponseCache {
    entries: VecDeque<(ResponseKey, Instant, Vec<Candidate>)>,
}

impl ResponseCache {
    /// Creates an empty response cache.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
        }
    }

    /// Returns the candidates stored for `key` if they are younger than the TTL.
    #[must_use]
    pub fn get(&mut self, key: &ResponseKey, now: Instant) -> Option<Vec<Candidate>> {
        self.entries
            .retain(|(_, stored, _)| now.saturating_duration_since(*stored) < RESPONSE_TTL);
        self.entries
            .iter()
            .find(|(stored_key, _, _)| stored_key == key)
            .map(|(_, _, candidates)| candidates.clone())
    }

    /// Stores `candidates` for `key`, evicting the oldest entry when full.
    pub fn insert(&mut self, key: ResponseKey, candidates: Vec<Candidate>, now: Instant) {
        self.entries.retain(|(stored_key, _, _)| *stored_key != key);
        while self.entries.len() >= MAX_RESPONSES {
            self.entries.pop_front();
        }
        self.entries.push_back((key, now, candidates));
    }

    /// Number of stored responses, expired ones included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no responses are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
