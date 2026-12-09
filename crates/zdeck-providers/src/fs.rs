//! In-process filesystem path and `PATH` executable completion provider.
//!
//! Both providers read directories directly without spawning processes. Entry
//! reads are capped per directory and check cancellation while they run.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use zdeck_core::{
    Candidate, CandidateKind, CursorContext, CursorPositionKind, QueryData, QueryError, QueryKind,
    QueryReply, QueryRequest, QuoteState, SourceId, Suffix,
};

use crate::knowledge::CommandKnowledgeIndex;
use crate::knowledge::shared_path::SharedPath;
use crate::{CancelToken, Provider};

/// Maximum directory entries read from one directory before truncating.
const MAX_ENTRIES_PER_DIR: usize = 2000;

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
        let prefix = unescape(word, quoted);
        let home = self.home_dir();
        let mut entries = BTreeMap::new();
        for dir in self.search_dirs() {
            let kind = classify_command_dir(&dir, home.as_deref());
            collect_executables(&dir, &prefix, kind, cancel, &mut entries)?;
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
}

impl Provider for PathCommandsProvider {
    fn source_id(&self) -> SourceId {
        SourceId::PathCommands
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = match &request.kind {
            QueryKind::Complete { context, .. } => self.complete(context, cancel),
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
    for entry in entries.take(MAX_ENTRIES_PER_DIR) {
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

/// Adds executable command names in `dir` that start with `prefix` to `entries`.
///
/// Existing entries are preserved so the first directory on `PATH` determines the kind.
fn collect_executables(
    dir: &Path,
    prefix: &str,
    kind: CandidateKind,
    cancel: &CancelToken,
    entries: &mut BTreeMap<String, CandidateKind>,
) -> Result<(), QueryError> {
    let Ok(dir_entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    let show_hidden = prefix.starts_with('.');
    for entry in dir_entries.take(MAX_ENTRIES_PER_DIR) {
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
        if entries.contains_key(&name) {
            continue;
        }
        if is_executable_file(&entry.path()) {
            entries.insert(name, kind);
        }
    }
    Ok(())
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
