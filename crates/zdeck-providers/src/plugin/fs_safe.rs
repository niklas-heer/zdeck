//! Hardened, confined project-file reader backing `zdeck.read_project_file`.
//!
//! Plugins never see raw paths. A request names a short relative file (for
//! example `Cargo.toml`), which this module resolves upward from the query's
//! working directory to the enclosing Git repository root (found by `stat`
//! alone, never by spawning `git`). Outside a repository only the working
//! directory itself is searched.
//!
//! Every lookup is TOCTOU- and symlink-escape-proof: each path component is
//! opened with `openat(..., O_NOFOLLOW)` relative to the previous directory
//! descriptor, and the final descriptor is verified with `fstat` to be a
//! regular file before a single byte is read, so FIFOs, sockets, and devices
//! can never hang a completion worker. Secret-bearing names are always denied.

use std::collections::VecDeque;
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, openat, statat};
use rustix::io::Errno;

use crate::CancelToken;

/// Maximum accepted size of a project file read by a plugin (128 KiB).
pub const MAX_PROJECT_FILE_BYTES: u64 = 128 * 1024;

/// Maximum number of path components in a requested project file name.
pub const MAX_PROJECT_FILE_DEPTH: usize = 3;

/// Number of decoded project files kept in the in-memory LRU cache.
pub const PROJECT_FILE_CACHE_CAPACITY: usize = 64;

/// Maximum number of ancestor directories inspected while locating the repository root.
const MAX_ANCESTOR_WALK: usize = 64;

/// Identity of one on-disk file version: `(dev, ino, mtime_secs, mtime_nanos, size)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileKey {
    dev: u64,
    ino: u64,
    mtime_secs: i64,
    mtime_nanos: i64,
    size: u64,
}

impl FileKey {
    fn from_metadata(meta: &std::fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mtime_secs: meta.mtime(),
            mtime_nanos: meta.mtime_nsec(),
            size: meta.size(),
        }
    }
}

/// Bounded least-recently-used cache of decoded project files keyed by file identity.
///
/// Speculative keystroke completions re-request the same manifest many times
/// per second; the cache turns those repeats into a `stat` plus a clone.
#[derive(Debug, Default)]
pub struct ProjectFileCache {
    entries: Mutex<VecDeque<(FileKey, Arc<str>)>>,
}

impl ProjectFileCache {
    /// Creates an empty cache.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
        }
    }

    /// Number of cached file versions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Returns `true` when nothing is cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn get(&self, key: FileKey) -> Option<Arc<str>> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let pos = entries.iter().position(|(k, _)| *k == key)?;
        let entry = entries.remove(pos)?;
        let text = Arc::clone(&entry.1);
        entries.push_back(entry);
        drop(entries);
        Some(text)
    }

    fn insert(&self, key: FileKey, text: Arc<str>) {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pos) = entries.iter().position(|(k, _)| *k == key) {
            let _ = entries.remove(pos);
        }
        while entries.len() >= PROJECT_FILE_CACHE_CAPACITY {
            let _ = entries.pop_front();
        }
        entries.push_back((key, text));
    }
}

/// Splits and validates a plugin-requested relative project file name.
///
/// Rejects empty names, absolute paths, backslashes, NUL bytes, `.`/`..`/empty
/// components, more than [`MAX_PROJECT_FILE_DEPTH`] components, and any
/// component matching the secret denylist ([`is_denied_component`]).
#[must_use]
pub fn validate_project_file_name(name: &str) -> Option<Vec<&str>> {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.contains('\0') {
        return None;
    }
    let components: Vec<&str> = name.split('/').collect();
    if components.len() > MAX_PROJECT_FILE_DEPTH {
        return None;
    }
    for (idx, component) in components.iter().enumerate() {
        let is_intermediate_dotdir =
            idx.saturating_add(1) < components.len() && component.starts_with('.');
        if component.is_empty()
            || *component == "."
            || *component == ".."
            || is_intermediate_dotdir
            || is_denied_component(component)
        {
            return None;
        }
    }
    Some(components)
}

/// Returns `true` if a path component names a secret or sensitive file that
/// plugins may never read, regardless of declared `READS`.
///
/// Matching is ASCII case-insensitive so case-insensitive filesystems cannot
/// be used to bypass the denylist.
#[must_use]
pub fn is_denied_component(component: &str) -> bool {
    const EXACT: &[&str] = &[
        ".git",
        ".git-credentials",
        ".env",
        ".envrc",
        ".npmrc",
        ".yarnrc.yml",
        ".netrc",
        ".pypirc",
        ".pgpass",
        ".htpasswd",
        ".vault-token",
        ".dockercfg",
        ".terraformrc",
        "terraform.tfstate",
        ".zsh_history",
        ".bash_history",
        ".history",
        ".ssh",
        ".gnupg",
        ".aws",
        ".kube",
        ".docker",
    ];
    const PREFIXES: &[&str] = &[
        ".env.",
        "id_rsa",
        "id_dsa",
        "id_ed25519",
        "id_ecdsa",
        "credentials",
        "secrets",
    ];
    const SUFFIXES: &[&str] = &[".pem", ".key", ".p12", ".pfx", ".tfvars", ".tfstate"];

    let lower = component.to_ascii_lowercase();
    EXACT.contains(&lower.as_str())
        || PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
        || SUFFIXES.iter().any(|suffix| lower.ends_with(suffix))
}

/// Directories searched for a project file: `host_cwd` upward to the nearest
/// ancestor containing `.git` (inclusive), or only `host_cwd` outside a repository.
fn search_dirs(host_cwd: &Path) -> Vec<&Path> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut dirs = Vec::new();
    for dir in host_cwd.ancestors().take(MAX_ANCESTOR_WALK) {
        if home.as_deref() == Some(dir) && !dirs.is_empty() {
            // Stop before ascending into `$HOME` itself from a subdirectory.
            break;
        }
        dirs.push(dir);
        if std::fs::symlink_metadata(dir.join(".git")).is_ok() {
            return dirs;
        }
        if home.as_deref() == Some(dir) {
            break;
        }
    }
    dirs.truncate(1);
    dirs
}

/// Outcome of probing one search directory for a confined regular file.
pub enum Probe {
    /// Nothing exists at the path; the caller may continue searching upward.
    Missing,
    /// Something exists but is unsafe (symlink, FIFO, device, directory, or
    /// unreadable); the search stops without returning content.
    Rejected,
    /// A verified regular file opened without following any symlink.
    Found(File),
}

/// Opens `components` relative to `base` with `O_NOFOLLOW` on every component
/// and verifies via `fstat` that the result is a regular file.
#[must_use]
pub fn open_confined_regular(base: &OwnedFd, components: &[&str]) -> Probe {
    let Some((last, parents)) = components.split_last() else {
        return Probe::Rejected;
    };
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut owned: Option<OwnedFd> = None;
    for component in parents {
        let parent = owned.as_ref().unwrap_or(base);
        match openat(parent.as_fd(), *component, dir_flags, Mode::empty()) {
            Ok(fd) => owned = Some(fd),
            Err(Errno::NOENT) => return Probe::Missing,
            Err(_) => return Probe::Rejected,
        }
    }
    let parent = owned.as_ref().unwrap_or(base);

    // Cheap pre-check so FIFOs and device nodes are never even opened.
    match statat(parent.as_fd(), *last, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => {}
        Err(Errno::NOENT) => return Probe::Missing,
        Ok(_) | Err(_) => return Probe::Rejected,
    }

    let file_flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
    let fd = match openat(parent.as_fd(), *last, file_flags, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Probe::Missing,
        Err(_) => return Probe::Rejected,
    };
    let file = File::from(fd);
    // Authoritative check on the opened descriptor closes the stat/open race.
    match file.metadata() {
        Ok(meta) if meta.file_type().is_file() => Probe::Found(file),
        Ok(_) | Err(_) => Probe::Rejected,
    }
}

/// Reads at most `max_bytes` from `file`, returning `None` if it is larger,
/// contains a NUL byte, or is not valid UTF-8.
#[must_use]
pub fn read_capped_text(file: &File, max_bytes: u64) -> Option<String> {
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    let len = u64::try_from(buf.len()).ok()?;
    if len > max_bytes || buf.contains(&0) {
        return None;
    }
    String::from_utf8(buf).ok()
}

/// Opens a directory (following symlinks in the trusted host-supplied path).
#[must_use]
pub fn open_dir(path: &Path) -> Option<OwnedFd> {
    openat(
        CWD,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()
}

/// Finds the nearest confined regular file `name` for a query rooted at `host_cwd`.
///
/// Returns how many directory levels above `host_cwd` the file lives
/// (`0` is `host_cwd` itself) and the opened, verified descriptor. Oversized
/// files and unsafe entries (symlinks, FIFOs, devices) end the search with
/// `None`, exactly as [`read_project_file`] would.
fn find_project_file(
    host_cwd: &str,
    name: &str,
    cancel: &CancelToken,
) -> Option<(usize, File, FileKey)> {
    let components = validate_project_file_name(name)?;
    let cwd = Path::new(host_cwd);
    if !cwd.is_absolute() {
        return None;
    }
    find_in_dirs(search_dirs(cwd), &components, cancel)
}

fn find_in_dirs<'a>(
    dirs: impl IntoIterator<Item = &'a Path>,
    components: &[&str],
    cancel: &CancelToken,
) -> Option<(usize, File, FileKey)> {
    for (depth, dir) in dirs.into_iter().enumerate() {
        if cancel.is_cancelled() {
            return None;
        }
        let Some(base) = open_dir(dir) else {
            continue;
        };
        match open_confined_regular(&base, components) {
            Probe::Missing => {}
            Probe::Rejected => return None,
            Probe::Found(file) => {
                let meta = file.metadata().ok()?;
                return (meta.size() <= MAX_PROJECT_FILE_BYTES)
                    .then(|| (depth, file, FileKey::from_metadata(&meta)));
            }
        }
    }
    None
}

/// Number of ancestor directories above `host_cwd` that project file lookups
/// search: up to the enclosing repository root, or `0` outside a repository
/// (and for relative paths).
#[must_use]
pub fn project_root_depth(host_cwd: &str) -> usize {
    let cwd = Path::new(host_cwd);
    if !cwd.is_absolute() {
        return 0;
    }
    search_dirs(cwd).len().saturating_sub(1)
}

/// Locates the confined project file `name` that [`read_project_file`] would
/// read, without reading it.
///
/// Returns how many directory levels above `host_cwd` the file lives (`0` is
/// `host_cwd` itself), or `None` when it is absent, unsafe, or oversized.
#[must_use]
pub fn locate_project_file(host_cwd: &str, name: &str, cancel: &CancelToken) -> Option<usize> {
    find_project_file(host_cwd, name, cancel).map(|(depth, _, _)| depth)
}

/// Reads a confined UTF-8 project file `name` for a plugin query rooted at `host_cwd`.
///
/// See the module documentation for the full confinement rules.
#[must_use]
pub fn read_project_file(
    cache: &ProjectFileCache,
    host_cwd: &str,
    name: &str,
    cancel: &CancelToken,
) -> Option<String> {
    let (_, file, key) = find_project_file(host_cwd, name, cancel)?;
    read_cached(cache, &file, key)
}

/// A task runner will use this directory. If its manifest disappeared after
/// discovery, never silently substitute a different one from an ancestor.
pub(super) fn read_local_manifest(
    cache: &ProjectFileCache,
    dir: &str,
    name: &str,
    cancel: &CancelToken,
) -> Option<String> {
    // Workspace discovery already chose a directory. Avoid looking for a
    // repository root and opening ancestor manifests we would discard.
    let dir = Path::new(dir);
    if !dir.is_absolute() {
        return None;
    }
    let components = validate_project_file_name(name)?;
    let (_, file, key) = find_in_dirs([dir], &components, cancel)?;
    read_cached(cache, &file, key)
}

fn read_cached(cache: &ProjectFileCache, file: &File, key: FileKey) -> Option<String> {
    if let Some(text) = cache.get(key) {
        return Some(text.to_string());
    }
    let text = read_capped_text(file, MAX_PROJECT_FILE_BYTES)?;
    cache.insert(key, Arc::from(text.as_str()));
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_validation_rejects_traversal_and_secrets() {
        assert!(validate_project_file_name("Cargo.toml").is_some());
        assert!(validate_project_file_name("a/b/c").is_some());
        for bad in [
            "",
            "/etc/passwd",
            "../x",
            "a/../b",
            "./x",
            "a//b",
            "a\\b",
            "a\0b",
            "a/b/c/d",
            ".git/config",
            ".env",
            ".ENV.local",
            "keys/server.pem",
            "id_ed25519.pub",
            "credentials.json",
            "secrets.yaml",
            ".npmrc",
        ] {
            assert!(validate_project_file_name(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn cache_is_bounded_lru() {
        let cache = ProjectFileCache::new();
        for ino in 0..100_u64 {
            let key = FileKey {
                dev: 1,
                ino,
                mtime_secs: 0,
                mtime_nanos: 0,
                size: 1,
            };
            cache.insert(key, Arc::from("x"));
        }
        assert_eq!(cache.len(), PROJECT_FILE_CACHE_CAPACITY);
        let oldest = FileKey {
            dev: 1,
            ino: 0,
            mtime_secs: 0,
            mtime_nanos: 0,
            size: 1,
        };
        assert!(cache.get(oldest).is_none());
    }
}
