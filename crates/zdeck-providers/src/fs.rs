//! In-process filesystem path and `PATH` executable completion provider.
//!
//! Both providers read directories directly without spawning processes. Entry
//! reads are capped per directory and check cancellation while they run.
//! [`PathDirectoryScanner`] reports when the live `PATH` gained or lost commands.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock, TryLockError};
use std::time::{Duration, Instant};

use zdeck_core::{
    Candidate, CandidateKind, CursorContext, CursorPositionKind, QueryData, QueryError, QueryKind,
    QueryReply, QueryRequest, QuoteState, SourceId, Suffix,
};

use crate::knowledge::CommandKnowledgeIndex;
use crate::knowledge::shared_path::{PathSnapshot, SharedPath};
use crate::{CancelToken, Provider};

/// Safety ceiling on raw directory entries scanned per directory.
///
/// Large system directories like `/usr/bin` routinely hold 3,000-10,000+ entries
/// in arbitrary filesystem hash order, so scanning must not stop at a small
/// raw-entry cap before checking whether entries match the query.
const MAX_SCAN_ENTRIES_PER_DIR: usize = 65_536;

/// Maximum matched filesystem entries returned from one directory in
/// [`FilesystemProvider`].
const MAX_MATCHES_PER_DIR: usize = 2000;

/// Minimum raw entry count in a `PATH` directory before its executable list is
/// cached across keystrokes. Small directories scan in microseconds and stay
/// uncached so rapid writes within one filesystem timestamp tick are always
/// visible immediately.
const PATH_DIR_CACHE_THRESHOLD: usize = 256;

/// Short time-to-live on cached large `PATH` directories so even in-place
/// `chmod +x` or symlink target updates (which do not bump directory `mtime`)
/// become visible promptly.
const PATH_DIR_CACHE_TTL: Duration = Duration::from_secs(2);

/// Maximum number of large `PATH` directories retained in the cache.
const MAX_CACHED_PATH_DIRS: usize = 64;

/// Rescans tried by one refresh while the live `PATH` keeps changing.
const MAX_RESCANS: usize = 3;

/// Identity and modification time of a directory.
///
/// The inode matters for `PATH` entries that are symlinks to immutable
/// directories: a Nix profile switch changes the target, not the timestamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirStamp {
    dev: u64,
    ino: u64,
    mtime: (i64, i64),
}

impl DirStamp {
    /// Stamps `dir`, or returns `None` if it cannot be read.
    fn of(dir: &Path) -> Option<Self> {
        let meta = fs::metadata(dir).ok()?;
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
        })
    }
}

#[derive(Debug, Clone)]
struct CachedPathDir {
    stamp: Option<DirStamp>,
    scanned_at: Instant,
    executables: Arc<[String]>,
}

/// Unquoted shell characters that must be backslash-escaped in candidate values.
const SHELL_SPECIAL: &[char] = &[
    ' ', '\t', '\'', '"', '\\', '$', '`', '!', '&', ';', '|', '<', '>', '(', ')', '*', '?', '[',
    ']', '{', '}', '#',
];

/// Fast in-process filesystem path completion provider.
#[derive(Debug, Default)]
pub struct FilesystemProvider {
    home: Option<PathBuf>,
}

impl FilesystemProvider {
    /// Creates a filesystem provider that expands `~` using `$HOME`.
    #[must_use]
    pub const fn new() -> Self {
        Self { home: None }
    }

    /// Creates a filesystem provider that expands `~` to `home` instead of `$HOME`.
    #[must_use]
    pub fn with_home(home: impl Into<PathBuf>) -> Self {
        Self {
            home: Some(home.into()),
        }
    }

    fn home_dir(&self) -> Option<PathBuf> {
        self.home
            .clone()
            .or_else(|| env::var_os("HOME").map(PathBuf::from))
    }

    fn resolve_base(&self, dir: &str, cwd: &str, quoted: bool) -> Option<PathBuf> {
        if !quoted && let Some(rest) = dir.strip_prefix("~/") {
            return self.home_dir().map(|home| home.join(rest));
        }
        // `Path::join` replaces the base when `dir` is absolute.
        Some(Path::new(cwd).join(dir))
    }

    fn complete(
        &self,
        context: &CursorContext,
        cwd: &str,
        cancel: &CancelToken,
    ) -> Result<QueryData, QueryError> {
        if matches!(
            context.position_kind,
            CursorPositionKind::FlagName | CursorPositionKind::VariableName
        ) {
            return Ok(QueryData::Candidates(Vec::new()));
        }
        let quoted = !matches!(context.in_quotes, QuoteState::None);
        let parts = PathParts::parse(&context.current_word, quoted);
        let Some(base) = self.resolve_base(&parts.dir_lookup, cwd, quoted) else {
            return Ok(QueryData::Candidates(Vec::new()));
        };
        let show_hidden = parts.name_prefix.starts_with('.');
        let dirs_only = context.position_kind == CursorPositionKind::DirectoryArg;
        let entries = scan_dir(&base, &parts.name_prefix, show_hidden, cancel)?;
        let candidates = entries
            .into_iter()
            .filter(|(_, is_dir)| !dirs_only || *is_dir)
            .map(|(name, is_dir)| fs_candidate(&parts.dir_typed, &name, is_dir, quoted))
            .collect();
        Ok(QueryData::Candidates(candidates))
    }
}

impl Provider for FilesystemProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Filesystem
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = match &request.kind {
            QueryKind::Complete { context, cwd, .. } => self.complete(context, cwd, cancel),
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::Filesystem,
            outcome,
        }
    }
}

/// `PATH` executable completion provider for command-name positions.
#[derive(Debug, Default)]
pub struct PathCommandsProvider {
    dirs: Option<Vec<PathBuf>>,
    shared_path: Option<SharedPath>,
    home: Option<PathBuf>,
    knowledge: Option<Arc<CommandKnowledgeIndex>>,
    dir_cache: OnceLock<RwLock<HashMap<PathBuf, CachedPathDir>>>,
}

impl PathCommandsProvider {
    /// Creates a provider that scans the `PATH` environment variable on each query.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            dirs: None,
            shared_path: None,
            home: None,
            knowledge: None,
            dir_cache: OnceLock::new(),
        }
    }

    /// Creates a provider backed by a live [`SharedPath`] and [`CommandKnowledgeIndex`].
    #[must_use]
    pub const fn with_live_knowledge(
        shared_path: SharedPath,
        home: Option<PathBuf>,
        knowledge: Arc<CommandKnowledgeIndex>,
    ) -> Self {
        Self {
            dirs: None,
            shared_path: Some(shared_path),
            home,
            knowledge: Some(knowledge),
            dir_cache: OnceLock::new(),
        }
    }

    /// Creates a provider that scans exactly `dirs`, ignoring `PATH`.
    #[must_use]
    pub const fn with_dirs(dirs: Vec<PathBuf>) -> Self {
        Self {
            dirs: Some(dirs),
            shared_path: None,
            home: None,
            knowledge: None,
            dir_cache: OnceLock::new(),
        }
    }

    /// Creates a provider that scans `dirs` and classifies directories under `home`
    /// as user commands rather than system commands.
    #[must_use]
    pub fn with_dirs_and_home(dirs: Vec<PathBuf>, home: impl Into<PathBuf>) -> Self {
        Self {
            dirs: Some(dirs),
            shared_path: None,
            home: Some(home.into()),
            knowledge: None,
            dir_cache: OnceLock::new(),
        }
    }

    fn home_dir(&self) -> Option<PathBuf> {
        self.home
            .clone()
            .or_else(|| env::var_os("HOME").map(PathBuf::from))
    }

    fn search_dirs(&self) -> Vec<PathBuf> {
        if let Some(dirs) = &self.dirs {
            return dirs.clone();
        }
        if let Some(shared) = &self.shared_path {
            return shared.dirs();
        }
        env::var_os("PATH").map_or_else(Vec::new, |path| env::split_paths(&path).collect())
    }

    fn complete(
        &self,
        context: &CursorContext,
        cancel: &CancelToken,
    ) -> Result<QueryData, QueryError> {
        let word = &context.current_word;
        if context.position_kind != CursorPositionKind::CommandPosition || word.contains('/') {
            return Ok(QueryData::Candidates(Vec::new()));
        }
        let quoted = !matches!(context.in_quotes, QuoteState::None);
        let query = unescape(word, quoted);
        let home = self.home_dir();
        let mut seen_dirs = HashSet::new();
        let mut entries = BTreeMap::new();
        for dir in self.search_dirs() {
            if !seen_dirs.insert(dir.clone()) {
                continue;
            }
            let kind = classify_command_dir(&dir, home.as_deref());
            self.collect_executables(&dir, &query, kind, cancel, &mut entries)?;
        }
        let candidates = entries
            .into_iter()
            .map(|(name, kind)| {
                let (tag, weight) = match kind {
                    CandidateKind::UserCommand => ("user commands", Some(1)),
                    _ => ("system", None),
                };
                let description = self
                    .knowledge
                    .as_ref()
                    .and_then(|index| index.summary(&name));
                Candidate {
                    value: if quoted {
                        name.clone()
                    } else {
                        escape_unquoted(&name)
                    },
                    display: name,
                    description,
                    tag: Some(tag.to_owned()),
                    kind,
                    source: SourceId::PathCommands,
                    weight,
                    suffix: Suffix::Space,
                }
            })
            .collect();
        Ok(QueryData::Candidates(candidates))
    }

    /// Finds the executable the shell would run for the plain command `name`.
    ///
    /// Searches the absolute directories of the live `PATH` in order and
    /// returns the first executable regular file (symlinks followed) named
    /// exactly `name`. Empty names, `.`, `..`, and names containing `/` or NUL
    /// resolve to nothing. Nothing is executed.
    fn resolve_command(&self, name: &str) -> Option<String> {
        if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\0']) {
            return None;
        }
        self.search_dirs()
            .iter()
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|candidate| is_executable_file(candidate))
            .map(|found| {
                found
                    .into_os_string()
                    .into_string()
                    .unwrap_or_else(|raw| raw.to_string_lossy().into_owned())
            })
    }
}

impl Provider for PathCommandsProvider {
    fn source_id(&self) -> SourceId {
        SourceId::PathCommands
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = match &request.kind {
            QueryKind::Complete { context, .. } => self.complete(context, cancel),
            QueryKind::ResolveCommand { name } => Ok(QueryData::CommandResolved {
                name: name.clone(),
                path: self.resolve_command(name),
            }),
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::PathCommands,
            outcome,
        }
    }
}

/// The directory and name halves of the word being completed.
struct PathParts {
    /// Directory portion exactly as typed, including its trailing `/`.
    dir_typed: String,
    /// Directory portion with escapes removed, used for lookup.
    dir_lookup: String,
    /// Unescaped prefix of the final path component.
    name_prefix: String,
}

impl PathParts {
    fn parse(word: &str, quoted: bool) -> Self {
        let (dir_typed, name_typed) = match word.rsplit_once('/') {
            Some((dir, name)) => (format!("{dir}/"), name),
            None => (String::new(), word),
        };
        Self {
            dir_lookup: unescape(&dir_typed, quoted),
            name_prefix: unescape(name_typed, quoted),
            dir_typed,
        }
    }
}

/// Removes backslash escapes from an unquoted word. Quoted text is returned as-is.
fn unescape(text: &str, quoted: bool) -> String {
    if quoted {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Backslash-escapes shell-special characters so `name` can be inserted unquoted.
fn escape_unquoted(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if SHELL_SPECIAL.contains(&ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn fs_candidate(dir_typed: &str, name: &str, is_dir: bool, quoted: bool) -> Candidate {
    let value_name = if quoted {
        name.to_owned()
    } else {
        escape_unquoted(name)
    };
    let (display, kind, suffix) = if is_dir {
        (format!("{name}/"), CandidateKind::Directory, Suffix::Slash)
    } else {
        (name.to_owned(), CandidateKind::File, Suffix::Space)
    };
    Candidate {
        value: format!("{dir_typed}{value_name}"),
        display,
        description: None,
        tag: None,
        kind,
        source: SourceId::Filesystem,
        weight: None,
        suffix,
    }
}

/// Lists `(name, is_dir)` pairs in `dir` whose names start with `prefix`, sorted by name.
fn scan_dir(
    dir: &Path,
    prefix: &str,
    show_hidden: bool,
    cancel: &CancelToken,
) -> Result<Vec<(String, bool)>, QueryError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if is_absent_or_unreadable(&err) => return Ok(Vec::new()),
        Err(err) => return Err(QueryError::Io(err.to_string())),
    };
    let mut found = Vec::new();
    for entry in entries.take(MAX_SCAN_ENTRIES_PER_DIR) {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        let Ok(entry) = entry else { continue };
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.starts_with(prefix) || (name.starts_with('.') && !show_hidden) {
            continue;
        }
        let is_dir = is_directory(&entry.path());
        found.push((name, is_dir));
        if found.len() >= MAX_MATCHES_PER_DIR {
            break;
        }
    }
    found.sort();
    Ok(found)
}

/// Classifies a `PATH` directory as a user command directory when it lives inside `home`.
fn classify_command_dir(dir: &Path, home: Option<&Path>) -> CandidateKind {
    if let Some(home) = home
        && !home.as_os_str().is_empty()
        && dir.starts_with(home)
    {
        CandidateKind::UserCommand
    } else {
        CandidateKind::Command
    }
}

/// Case-insensitive subsequence check used to pre-filter command names before
/// ranking in `zdeck-core` (`Exact`, `Prefix`, `PrefixIgnoreCase`,
/// `WordBoundary`, and `Fuzzy`).
fn matches_query_ignore_case(name: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if name.is_ascii() && query.is_ascii() {
        let mut hay = name.as_bytes().iter();
        for needle in query.as_bytes() {
            if !hay.any(|byte| byte.eq_ignore_ascii_case(needle)) {
                return false;
            }
        }
        return true;
    }
    let mut hay = name.chars();
    for needle in query.chars() {
        if !hay.any(|ch| ch == needle || ch.to_lowercase().eq(needle.to_lowercase())) {
            return false;
        }
    }
    true
}

impl PathCommandsProvider {
    fn cache(&self) -> &RwLock<HashMap<PathBuf, CachedPathDir>> {
        self.dir_cache.get_or_init(|| RwLock::new(HashMap::new()))
    }

    fn cached_executables(&self, dir: &Path, stamp: Option<DirStamp>) -> Option<Arc<[String]>> {
        self.cache()
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(dir)
            .filter(|entry| entry.stamp == stamp && entry.scanned_at.elapsed() < PATH_DIR_CACHE_TTL)
            .map(|entry| Arc::clone(&entry.executables))
    }

    fn store_cached_executables(
        &self,
        dir: &Path,
        stamp: Option<DirStamp>,
        executables: Vec<String>,
    ) {
        let mut guard = self
            .cache()
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.len() >= MAX_CACHED_PATH_DIRS && !guard.contains_key(dir) {
            guard.clear();
        }
        guard.insert(
            dir.to_path_buf(),
            CachedPathDir {
                stamp,
                scanned_at: Instant::now(),
                executables: executables.into(),
            },
        );
    }

    /// Adds executable command names in `dir` that match `query` to `entries`.
    ///
    /// Existing entries are preserved so the first directory on `PATH`
    /// determines the kind.
    fn collect_executables(
        &self,
        dir: &Path,
        query: &str,
        kind: CandidateKind,
        cancel: &CancelToken,
        entries: &mut BTreeMap<String, CandidateKind>,
    ) -> Result<(), QueryError> {
        let show_hidden = query.starts_with('.');
        let dir_stamp = DirStamp::of(dir);

        if let Some(cached) = self.cached_executables(dir, dir_stamp) {
            for name in cached.iter() {
                if cancel.is_cancelled() {
                    return Err(QueryError::Cancelled);
                }
                if (name.starts_with('.') && !show_hidden)
                    || !matches_query_ignore_case(name, query)
                {
                    continue;
                }
                entries.entry(name.clone()).or_insert(kind);
            }
            return Ok(());
        }

        let Ok(dir_entries) = fs::read_dir(dir) else {
            return Ok(());
        };
        let mut raw_count: usize = 0;
        let mut raw_entries: Vec<(String, PathBuf)> = Vec::new();
        for entry in dir_entries.take(MAX_SCAN_ENTRIES_PER_DIR) {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            let Ok(entry) = entry else { continue };
            raw_count = raw_count.saturating_add(1);
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            raw_entries.push((name, entry.path()));
        }

        if raw_count >= PATH_DIR_CACHE_THRESHOLD {
            let mut all_executables = Vec::new();
            for (name, path) in raw_entries {
                if cancel.is_cancelled() {
                    return Err(QueryError::Cancelled);
                }
                if is_executable_file(&path) {
                    if (show_hidden || !name.starts_with('.'))
                        && matches_query_ignore_case(&name, query)
                    {
                        entries.entry(name.clone()).or_insert(kind);
                    }
                    all_executables.push(name);
                }
            }
            all_executables.sort();
            self.store_cached_executables(dir, dir_stamp, all_executables);
            return Ok(());
        }

        for (name, path) in raw_entries {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            if (name.starts_with('.') && !show_hidden) || !matches_query_ignore_case(&name, query) {
                continue;
            }
            if entries.contains_key(&name) {
                continue;
            }
            if is_executable_file(&path) {
                entries.insert(name, kind);
            }
        }
        Ok(())
    }
}

/// Detects executables added to or removed from the live `PATH`.
///
/// Call [`Self::refresh_if_changed`] off the UI thread, for example at every
/// prompt. It costs one `stat` per directory while nothing changes.
#[derive(Debug)]
pub struct PathDirectoryScanner {
    shared_path: SharedPath,
    knowledge: Arc<CommandKnowledgeIndex>,
    /// What the last completed scan saw. Held while scanning, so concurrent
    /// calls collapse into one scan.
    last: Mutex<Option<ScanStamp>>,
}

/// State of the live `PATH` right before a scan.
#[derive(Debug, PartialEq, Eq)]
struct ScanStamp {
    generation: u64,
    dirs: Vec<Option<DirStamp>>,
}

impl ScanStamp {
    fn of(path: &PathSnapshot) -> Self {
        Self {
            generation: path.generation(),
            dirs: path.dirs().iter().map(|dir| DirStamp::of(dir)).collect(),
        }
    }
}

impl PathDirectoryScanner {
    /// Creates a scanner over `shared_path` that keeps `knowledge` current.
    #[must_use]
    pub const fn new(shared_path: SharedPath, knowledge: Arc<CommandKnowledgeIndex>) -> Self {
        Self {
            shared_path,
            knowledge,
            last: Mutex::new(None),
        }
    }

    /// Returns every command name on the live `PATH`, sorted and without
    /// duplicates, if anything changed since the last scan.
    ///
    /// A change is a new [`SharedPath`] generation or a directory that was
    /// modified, replaced, created, or removed. It also drops the cached
    /// provenance in the [`CommandKnowledgeIndex`]. The first call always scans.
    ///
    /// Returns `None` when nothing changed, when another thread is already
    /// scanning, or when `cancel` fired; a cancelled scan is repeated next time.
    pub fn refresh_if_changed(&self, cancel: &CancelToken) -> Option<Vec<String>> {
        let mut last = match self.last.try_lock() {
            Ok(last) => last,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        for _ in 0..MAX_RESCANS {
            let path = self.shared_path.snapshot();
            // Stamped before reading, so a change during the scan is seen next time.
            let stamp = ScanStamp::of(&path);
            if last.as_ref() == Some(&stamp) {
                return None;
            }
            let commands = scan_commands(path.dirs(), cancel)?;
            // Names of a `PATH` the shell already replaced would be wrong, and
            // the caller that reported the new one may have been turned away.
            if self.shared_path.generation() != stamp.generation {
                continue;
            }
            *last = Some(stamp);
            drop(last);
            self.knowledge.invalidate_path_contents();
            return Some(commands);
        }
        None
    }
}

/// Lists executable file names in the absolute directories of `dirs`.
///
/// Returns `None` if `cancel` fired.
fn scan_commands(dirs: &[PathBuf], cancel: &CancelToken) -> Option<Vec<String>> {
    let mut names = BTreeSet::new();
    for dir in dirs.iter().filter(|dir| dir.is_absolute()) {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.take(MAX_SCAN_ENTRIES_PER_DIR).flatten() {
            if cancel.is_cancelled() {
                return None;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !names.contains(&name) && is_executable_file(&entry.path()) {
                names.insert(name);
            }
        }
    }
    (!cancel.is_cancelled()).then(|| names.into_iter().collect())
}

/// Follows symlinks. A broken symlink has no target metadata and is reported as a file.
fn is_directory(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
}

fn is_absent_or_unreadable(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::PermissionDenied
    )
}
