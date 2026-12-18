//! What probes learned, in memory and on disk.
//!
//! A result is keyed on one version of one binary (canonical path, device,
//! inode, size, and modification time in nanoseconds), the name it was run
//! as, and the subcommand chain. Any change to the file makes a new key.
//!
//! The memory cache keeps only the parsed help ([`Learned`]) for every key,
//! failures included, for the life of the process: a failing probe never
//! reruns while `zdeck` runs, and is tried again after a restart.
//!
//! The disk cache keeps only results that produced help, as the raw output of
//! each attempt (`--help`, then `-h`), and parses it again on load. Parser
//! improvements therefore apply to old entries without a format bump. Entries
//! expire after [`DISK_TTL`] (by file modification time), because shims such
//! as rustup proxies or mise, asdf, volta, and pyenv shims keep one file
//! identity while the tool behind them changes.
//!
//! Files live in `<cache_dir>/help-v1/`, a directory of mode `0700` that must
//! be a real directory owned by the user; each entry is a `0600` JSON file,
//! written to a temporary file and renamed into place, and opened with
//! `O_NOFOLLOW`. Anything unexpected (a symlink, a foreign owner, a corrupt
//! or mismatched file) is ignored.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use zdeck_core::info::help::{HelpSpec, MAX_HELP_BYTES, parse_help};

use super::resolve::BinaryIdentity;

/// Subdirectory of the cache directory holding help results.
pub const CACHE_SUBDIR: &str = "help-v1";

/// Most results kept in memory; the oldest is dropped first.
pub const MAX_MEMORY_ENTRIES: usize = 512;

/// How long a disk entry is trusted: seven days.
pub const DISK_TTL: Duration = Duration::from_hours(168);

/// Most files kept on disk before the oldest quarter is pruned.
pub const MAX_DISK_ENTRIES: usize = 4_096;

/// Format version written to and expected in every file.
const FORMAT_VERSION: u32 = 1;

/// Largest cache file read: two attempts of full help text plus framing.
const MAX_FILE_BYTES: u64 = 640 * 1024;

/// Permission bits for group and other access.
const SHARED_ACCESS: u32 = 0o077;

/// Distinguishes temporary files of concurrent writers in one process.
static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);

/// What one probe result is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProbeKey {
    /// The binary version probed.
    pub binary: BinaryIdentity,
    /// The command word it was run as; multi-call binaries answer per name.
    pub name: String,
    /// Subcommands before the help flag.
    pub chain: Vec<String>,
}

/// How one attempt ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptEnd {
    /// The probe exited by itself.
    Exited {
        /// Whether the status was 0.
        success: bool,
        /// Exit code, if it exited normally.
        code: Option<i32>,
    },
    /// Killed at the deadline.
    Timeout,
    /// Killed for writing too much.
    OutputLimit,
    /// Could not be started.
    Failed,
}

/// One run of the binary with one help flag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    /// `--help` or `-h`.
    pub flag: String,
    /// How the run ended.
    pub end: AttemptEnd,
    /// Combined output, lossily decoded and capped at [`MAX_HELP_BYTES`].
    pub text: String,
}

impl Attempt {
    /// Builds an attempt, keeping at most [`MAX_HELP_BYTES`] of `output`.
    #[must_use]
    pub fn new(flag: &str, end: AttemptEnd, output: &[u8]) -> Self {
        let kept = output.get(..MAX_HELP_BYTES).unwrap_or(output);
        Self {
            flag: flag.to_owned(),
            end,
            text: String::from_utf8_lossy(kept).into_owned(),
        }
    }

    /// The parsed help, if this attempt produced acceptable help text.
    ///
    /// Exit status 0 with anything recognisable is accepted. A nonzero status
    /// is accepted only when the text looks like help: it has a usage line,
    /// subcommands, or flags.
    #[must_use]
    pub fn accepted(&self) -> Option<HelpSpec> {
        let AttemptEnd::Exited { success, .. } = self.end else {
            return None;
        };
        let spec = parse_help(&self.text);
        let looks_like_help =
            spec.usage.is_some() || !spec.subcommands.is_empty() || !spec.flags.is_empty();
        let accepted = !spec.is_empty() && (success || looks_like_help);
        accepted.then_some(spec)
    }
}

/// What the probes of one key learned: the parsed help only, never the raw
/// text, so the memory cache stays small.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Learned {
    /// Parsed help, or `None` when no attempt was acceptable.
    pub spec: Option<HelpSpec>,
    /// The flag whose output was used.
    pub flag: Option<String>,
}

impl Learned {
    /// Evaluates `attempts` in order; the first acceptable one wins.
    #[must_use]
    pub fn from_attempts(attempts: &[Attempt]) -> Self {
        attempts
            .iter()
            .find_map(|attempt| {
                attempt.accepted().map(|spec| Self {
                    spec: Some(spec),
                    flag: Some(attempt.flag.clone()),
                })
            })
            .unwrap_or_default()
    }
}

/// Bounded in-memory results; the oldest entry is evicted first.
#[derive(Debug, Default)]
pub struct MemoryCache {
    map: HashMap<ProbeKey, Arc<Learned>>,
    order: VecDeque<ProbeKey>,
}

impl MemoryCache {
    /// Returns the result stored for `key`.
    #[must_use]
    pub fn get(&self, key: &ProbeKey) -> Option<Arc<Learned>> {
        self.map.get(key).cloned()
    }

    /// Stores `learned` for `key`, evicting the oldest entries beyond
    /// [`MAX_MEMORY_ENTRIES`].
    pub fn insert(&mut self, key: ProbeKey, learned: Arc<Learned>) {
        if self.map.insert(key.clone(), learned).is_none() {
            self.order.push_back(key);
        }
        while self.map.len() > MAX_MEMORY_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
    }

    /// Number of stored results.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether nothing is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// Serialized form of a [`ProbeKey`], checked on load against hash collisions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KeyDoc {
    path: String,
    dev: u64,
    ino: u64,
    size: u64,
    mtime_secs: i64,
    mtime_nanos: i64,
    name: String,
    chain: Vec<String>,
}

impl From<&ProbeKey> for KeyDoc {
    fn from(key: &ProbeKey) -> Self {
        Self {
            path: key.binary.path.clone(),
            dev: key.binary.dev,
            ino: key.binary.ino,
            size: key.binary.size,
            mtime_secs: key.binary.mtime_secs,
            mtime_nanos: key.binary.mtime_nanos,
            name: key.name.clone(),
            chain: key.chain.clone(),
        }
    }
}

/// On-disk layout of one entry.
#[derive(Debug, Serialize, Deserialize)]
struct Document {
    version: u32,
    key: KeyDoc,
    attempts: Vec<Attempt>,
}

/// Help results persisted below one cache directory.
#[derive(Debug, Clone)]
pub struct DiskCache {
    dir: PathBuf,
}

impl DiskCache {
    /// A cache in `<cache_dir>/help-v1`. Nothing is touched until first use.
    #[must_use]
    pub fn new(cache_dir: &Path) -> Self {
        Self {
            dir: cache_dir.join(CACHE_SUBDIR),
        }
    }

    /// The directory holding the entries.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Path of the file for `key`.
    #[must_use]
    pub fn file_for(&self, key: &ProbeKey) -> PathBuf {
        self.dir.join(file_name(&KeyDoc::from(key)))
    }

    /// Loads the attempts stored for exactly `key`, unless the entry is
    /// older than [`DISK_TTL`]; an expired entry is removed.
    #[must_use]
    pub fn load(&self, key: &ProbeKey) -> Option<Vec<Attempt>> {
        if !is_private_dir(&self.dir) {
            return None;
        }
        let expected = KeyDoc::from(key);
        let path = self.dir.join(file_name(&expected));
        let file = open_private_file(&path)?;
        if is_expired(&file) {
            let _ = fs::remove_file(&path);
            return None;
        }
        let mut text = String::new();
        file.take(MAX_FILE_BYTES).read_to_string(&mut text).ok()?;
        let document = serde_json::from_str::<Document>(&text).ok()?;
        (document.version == FORMAT_VERSION && document.key == expected)
            .then_some(document.attempts)
    }

    /// Stores `attempts` for `key`. Failures are ignored: the cache is an
    /// optimisation.
    pub fn store(&self, key: &ProbeKey, attempts: &[Attempt]) {
        let _ = self.try_store(key, attempts);
    }

    fn try_store(&self, key: &ProbeKey, attempts: &[Attempt]) -> io::Result<()> {
        self.ensure_dir()?;
        let doc_key = KeyDoc::from(key);
        let name = file_name(&doc_key);
        let document = Document {
            version: FORMAT_VERSION,
            key: doc_key,
            attempts: attempts.to_vec(),
        };
        let json = serde_json::to_vec(&document).map_err(io::Error::other)?;
        let serial = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
        let temp = self
            .dir
            .join(format!(".{name}.{}.{serial}.tmp", std::process::id()));
        // `create_new` refuses an existing file or symlink at the temporary path.
        let written = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .and_then(|mut file| file.write_all(&json))
            .and_then(|()| fs::rename(&temp, self.dir.join(&name)));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        self.prune();
        written
    }

    /// Creates the directory with mode `0700`, or tightens one the user owns.
    fn ensure_dir(&self) -> io::Result<()> {
        if let Some(parent) = self.dir.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        match fs::symlink_metadata(&self.dir) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                DirBuilder::new().mode(0o700).create(&self.dir)?;
            }
            Err(err) => return Err(err),
            Ok(metadata) => {
                let owned_dir = metadata.file_type().is_dir() && metadata.uid() == euid();
                if !owned_dir {
                    return Err(io::Error::other(
                        "help cache path is not the user's directory",
                    ));
                }
                if metadata.permissions().mode() & SHARED_ACCESS != 0 {
                    fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
                }
            }
        }
        if is_private_dir(&self.dir) {
            Ok(())
        } else {
            Err(io::Error::other("help cache directory is not private"))
        }
    }

    /// Deletes the oldest quarter of the entries once there are too many.
    fn prune(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<(SystemTime, PathBuf)> = entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_str().is_some_and(is_entry_name))
            .filter_map(|entry| {
                let modified = entry.metadata().ok()?.modified().ok()?;
                Some((modified, entry.path()))
            })
            .collect();
        if files.len() <= MAX_DISK_ENTRIES {
            return;
        }
        files.sort();
        let excess = files.len().saturating_sub(MAX_DISK_ENTRIES);
        let drop_count = excess.saturating_add(MAX_DISK_ENTRIES / 4);
        for (_, path) in files.iter().take(drop_count) {
            let _ = fs::remove_file(path);
        }
    }
}

/// Whether `file` was written more than [`DISK_TTL`] ago. A modification
/// time in the future (a clock that moved back) counts as expired too.
fn is_expired(file: &File) -> bool {
    file.metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_none_or(|age| age > DISK_TTL)
}

/// Whether `name` is an entry file name written by this module.
fn is_entry_name(name: &str) -> bool {
    name.len() == 21
        && name.get(16..) == Some(".json")
        && name.bytes().take(16).all(|byte| byte.is_ascii_hexdigit())
}

/// File name for a key: a stable 64-bit FNV-1a hash of its JSON form.
fn file_name(key: &KeyDoc) -> String {
    let bytes = serde_json::to_vec(key).unwrap_or_default();
    format!("{:016x}.json", fnv1a(&bytes))
}

/// 64-bit FNV-1a, stable across Rust releases unlike `DefaultHasher`.
fn fnv1a(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    bytes.iter().fold(OFFSET, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(PRIME)
    })
}

fn euid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Whether `dir` is a real directory (not a symlink) owned by the user with
/// no group or other access.
fn is_private_dir(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|metadata| {
        metadata.file_type().is_dir()
            && metadata.uid() == euid()
            && metadata.permissions().mode() & SHARED_ACCESS == 0
    })
}

/// Opens `path` without following a symlink and checks it is a regular file
/// the user owns that nobody else can write.
fn open_private_file(path: &Path) -> Option<File> {
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .ok()?;
    let file = File::from(fd);
    let metadata = file.metadata().ok()?;
    let trusted = metadata.is_file()
        && metadata.uid() == euid()
        && metadata.permissions().mode() & 0o022 == 0
        && metadata.len() <= MAX_FILE_BYTES;
    trusted.then_some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(chain: &[&str]) -> ProbeKey {
        ProbeKey {
            binary: BinaryIdentity {
                path: "/usr/bin/tool".to_owned(),
                dev: 1,
                ino: 2,
                size: 3,
                mtime_secs: 4,
                mtime_nanos: 5,
            },
            name: "tool".to_owned(),
            chain: chain.iter().map(|part| (*part).to_owned()).collect(),
        }
    }

    #[test]
    fn fnv_is_stable() {
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn entry_names_round_trip() {
        let name = file_name(&KeyDoc::from(&key(&[])));
        assert!(is_entry_name(&name), "{name}");
        assert_ne!(name, file_name(&KeyDoc::from(&key(&["mcp"]))));
    }

    #[test]
    fn memory_cache_evicts_oldest() {
        let mut cache = MemoryCache::default();
        for index in 0..=MAX_MEMORY_ENTRIES {
            let mut entry = key(&[]);
            entry.chain = vec![index.to_string()];
            cache.insert(entry, Arc::new(Learned::default()));
        }
        assert_eq!(cache.len(), MAX_MEMORY_ENTRIES);
        let mut first = key(&[]);
        first.chain = vec!["0".to_owned()];
        assert!(cache.get(&first).is_none());
    }

    #[test]
    fn disk_round_trip_and_corruption() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(tmp.path());
        let attempts = vec![Attempt::new(
            "--help",
            AttemptEnd::Exited {
                success: true,
                code: Some(0),
            },
            b"Usage: tool [OPTIONS]\n",
        )];
        cache.store(&key(&[]), &attempts);
        assert_eq!(cache.load(&key(&[])), Some(attempts));
        assert_eq!(cache.load(&key(&["other"])), None);
        let mode = fs::metadata(cache.dir()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let file = cache.file_for(&key(&[]));
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(&file, "{not json").unwrap();
        assert_eq!(cache.load(&key(&[])), None);
    }

    #[test]
    fn disk_cache_refuses_symlinked_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let base = tmp.path().join("cache");
        fs::create_dir(&base).unwrap();
        std::os::unix::fs::symlink(&elsewhere, base.join(CACHE_SUBDIR)).unwrap();
        let cache = DiskCache::new(&base);
        cache.store(&key(&[]), &[]);
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert_eq!(cache.load(&key(&[])), None);
    }

    #[test]
    fn learned_keeps_only_the_parsed_help() {
        let refused = Learned::from_attempts(&[Attempt::new(
            "--help",
            AttemptEnd::Exited {
                success: false,
                code: Some(126),
            },
            b"zdeck __help-probe: refused\n",
        )]);
        assert_eq!(refused, Learned::default());
        let timeout = Learned::from_attempts(&[Attempt::new("--help", AttemptEnd::Timeout, b"")]);
        assert_eq!(timeout, Learned::default());
        let fallback = Learned::from_attempts(&[
            Attempt::new(
                "--help",
                AttemptEnd::Exited {
                    success: false,
                    code: Some(1),
                },
                b"unknown option\n",
            ),
            Attempt::new(
                "-h",
                AttemptEnd::Exited {
                    success: true,
                    code: Some(0),
                },
                b"Usage: tool [OPTIONS]\n\nOptions:\n  -v, --verbose  Print more\n",
            ),
        ]);
        assert_eq!(fallback.flag.as_deref(), Some("-h"));
        assert!(fallback.spec.is_some());
    }

    #[test]
    fn disk_entries_expire() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = DiskCache::new(tmp.path());
        let attempts = vec![Attempt::new(
            "--help",
            AttemptEnd::Exited {
                success: true,
                code: Some(0),
            },
            b"Usage: tool [OPTIONS]\n",
        )];
        cache.store(&key(&[]), &attempts);
        let file = cache.file_for(&key(&[]));
        let aged = |age: Duration| {
            let when = SystemTime::now().checked_sub(age).unwrap();
            File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(when)
                .unwrap();
        };
        aged(DISK_TTL.checked_sub(Duration::from_secs(60)).unwrap());
        assert_eq!(cache.load(&key(&[])), Some(attempts));
        aged(DISK_TTL + Duration::from_secs(60));
        assert_eq!(cache.load(&key(&[])), None);
        assert!(!file.exists(), "expired entry removed");
    }
}
