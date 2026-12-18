//! `PATH` and file-ownership trust checks a binary must pass before any probe.
//!
//! A Cobra probe runs `<binary> __complete <words...>`. On a binary that is not
//! really a Cobra CLI those words become ordinary arguments (`rm __complete x`
//! deletes `x`), and a binary planted in a cloned repository is untrusted code.
//! The checks here therefore refuse anything they cannot positively vouch for:
//!
//! - the command word must be a bare name resolved through absolute `PATH`
//!   entries, never a path such as `./tool` or `/tmp/tool`;
//! - no word before the cursor may contain shell expansion syntax, because the
//!   probe would see the literal text rather than what Zsh would pass;
//! - the `PATH` directory, the canonical binary, and the binary's directory
//!   must be owned by root or the current user and not be world-writable;
//! - the canonical binary must not live inside the working directory or the
//!   Git repository that contains it.

use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use zdeck_core::CursorContext;

/// Characters that make a preceding word's literal text differ from what the
/// shell would pass: expansions, substitutions, globs, and control operators.
const UNSAFE_WORD_CHARS: &[char] = &[
    '$', '`', '*', '?', '[', ']', '~', '(', ')', ';', '|', '&', '>', '<', '{', '}', '!', '\\',
];

/// Permission bit for "writable by others".
const WORLD_WRITABLE: u32 = 0o002;
/// Permission bits for "executable by anyone".
const ANY_EXECUTE: u32 = 0o111;

/// How the Cobra probe decides which commands it may run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum CobraMode {
    /// Never probe any binary.
    Off,
    /// Probe any binary that passes every trust check, on explicit `Tab` only.
    #[default]
    Explicit,
    /// Probe only the listed command names, and only if they pass every
    /// trust check, on explicit `Tab` only.
    Allowlist(Vec<String>),
}

impl CobraMode {
    /// Whether this mode allows probing `command` at all.
    #[must_use]
    pub fn permits(&self, command: &str) -> bool {
        match self {
            Self::Off => false,
            Self::Explicit => true,
            Self::Allowlist(names) => names.iter().any(|name| name == command),
        }
    }
}

/// Why a command was not trusted for a Cobra probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The cursor is on the command word, or there is no command word.
    NoCommand,
    /// The command word is empty.
    EmptyCommand,
    /// The command word contains `/`, so it names a path, not a `PATH` lookup.
    SlashInCommand,
    /// A word before the cursor contains expansion or glob syntax.
    UnsafeWord(String),
    /// The configured [`CobraMode`] does not allow this command.
    NotPermitted,
    /// The working directory is not absolute or cannot be resolved.
    BadWorkingDirectory,
    /// No absolute `PATH` entry contains an executable with this name.
    NotFound,
    /// The resolved binary path is not valid UTF-8.
    NonUtf8Path,
    /// A file or directory on the way is writable by other users.
    WorldWritable(PathBuf),
    /// A file or directory on the way is owned by neither root nor the user.
    UntrustedOwner(PathBuf),
    /// The resolved binary is not an executable regular file.
    NotExecutable(PathBuf),
    /// The resolved binary lives inside the working directory or its repository.
    InsideWorkspace(PathBuf),
    /// Reading file metadata failed.
    Io(String),
}

/// Identity of a binary that passed every trust check.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrustedBinary {
    /// Canonical path of the executable, with symlinks resolved.
    pub path: PathBuf,
    /// The canonical path as UTF-8, ready to hand to the subprocess runner.
    pub path_str: String,
    /// File size in bytes when it was checked.
    pub size: u64,
    /// Modification time, whole seconds since the epoch.
    pub mtime_secs: i64,
    /// Modification time, nanosecond part.
    pub mtime_nanos: u32,
}

impl TrustedBinary {
    /// Builds the identity of `path` from fresh metadata.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::NonUtf8Path`] for non-UTF-8 paths and
    /// [`Refusal::Io`] when the file cannot be inspected.
    pub fn identify(path: &Path) -> Result<Self, Refusal> {
        let metadata = fs::metadata(path).map_err(|err| Refusal::Io(err.to_string()))?;
        Self::from_metadata(path, &metadata)
    }

    fn from_metadata(path: &Path, metadata: &Metadata) -> Result<Self, Refusal> {
        let path_str = path.to_str().ok_or(Refusal::NonUtf8Path)?.to_owned();
        let mtime_nanos = u32::try_from(metadata.mtime_nsec())
            .map_err(|_| Refusal::Io("modification time out of range".into()))?;
        Ok(Self {
            path: path.to_path_buf(),
            path_str,
            size: metadata.len(),
            mtime_secs: metadata.mtime(),
            mtime_nanos,
        })
    }

    /// Whether the file at [`Self::path`] still has the same size and mtime.
    #[must_use]
    pub fn unchanged(&self) -> bool {
        Self::identify(&self.path).is_ok_and(|fresh| fresh == *self)
    }
}

/// Checks the words before the cursor and returns the command word.
///
/// # Errors
///
/// Returns a [`Refusal`] when the cursor is on the command word, the command
/// word is empty or contains `/`, or any word before the cursor (the command
/// word included) contains expansion, glob, or control syntax.
pub fn check_command_words(context: &CursorContext) -> Result<&str, Refusal> {
    if context.word_index == 0 {
        return Err(Refusal::NoCommand);
    }
    let command = context.words.first().ok_or(Refusal::NoCommand)?;
    if command.is_empty() {
        return Err(Refusal::EmptyCommand);
    }
    if command.contains('/') {
        return Err(Refusal::SlashInCommand);
    }
    if context.command.as_deref() != Some(command.as_str()) {
        return Err(Refusal::NoCommand);
    }
    let preceding = context
        .words
        .get(..context.word_index)
        .ok_or(Refusal::NoCommand)?;
    if let Some(word) = preceding.iter().find(|word| !is_literal_word(word)) {
        return Err(Refusal::UnsafeWord(word.clone()));
    }
    Ok(command)
}

/// Whether `word` reaches the program exactly as typed.
pub(crate) fn is_literal_word(word: &str) -> bool {
    !word
        .chars()
        .any(|c| UNSAFE_WORD_CHARS.contains(&c) || c.is_control())
}

/// Resolves `command` through `path_var` and checks that it may be probed.
///
/// Only absolute `PATH` entries are searched. The first entry holding an
/// executable regular file named `command` wins, exactly as in the shell; if
/// that binary fails a check, the command is refused rather than resolved to
/// a later entry.
///
/// # Errors
///
/// Returns a [`Refusal`] naming the first failed check.
pub fn resolve_trusted(
    command: &str,
    path_var: &OsStr,
    cwd: &Path,
    uid: u32,
) -> Result<TrustedBinary, Refusal> {
    let dirs: Vec<PathBuf> = std::env::split_paths(path_var).collect();
    resolve_trusted_in(command, &dirs, cwd, uid)
}

/// Like [`resolve_trusted`], searching already split `PATH` entries.
///
/// # Errors
///
/// Returns a [`Refusal`] naming the first failed check.
pub fn resolve_trusted_in(
    command: &str,
    dirs: &[PathBuf],
    cwd: &Path,
    uid: u32,
) -> Result<TrustedBinary, Refusal> {
    if command.is_empty() {
        return Err(Refusal::EmptyCommand);
    }
    if command.contains('/') {
        return Err(Refusal::SlashInCommand);
    }
    let workspace = Workspace::of(cwd)?;
    let (dir, candidate) = find_on_path(command, dirs).ok_or(Refusal::NotFound)?;

    let canonical_dir = fs::canonicalize(&dir).map_err(|err| Refusal::Io(err.to_string()))?;
    check_directory(&canonical_dir, uid)?;

    let binary = fs::canonicalize(&candidate).map_err(|err| Refusal::Io(err.to_string()))?;
    let parent = binary.parent().ok_or(Refusal::NotFound)?;
    check_directory(parent, uid)?;
    let metadata = fs::metadata(&binary).map_err(|err| Refusal::Io(err.to_string()))?;
    check_binary(&binary, &metadata, uid)?;

    if workspace.contains(&binary) || workspace.contains(&canonical_dir) {
        return Err(Refusal::InsideWorkspace(binary));
    }
    TrustedBinary::from_metadata(&binary, &metadata)
}

/// Returns the first absolute `PATH` directory and file where `command` is an
/// executable regular file.
fn find_on_path(command: &str, dirs: &[PathBuf]) -> Option<(PathBuf, PathBuf)> {
    dirs.iter().filter(|dir| dir.is_absolute()).find_map(|dir| {
        let candidate = dir.join(command);
        let metadata = fs::metadata(&candidate).ok()?;
        let executable = metadata.is_file() && metadata.permissions().mode() & ANY_EXECUTE != 0;
        executable.then(|| (dir.clone(), candidate))
    })
}

/// Checks that `dir` is a directory owned by root or `uid` and not world-writable.
pub(crate) fn check_directory(dir: &Path, uid: u32) -> Result<(), Refusal> {
    let metadata = fs::metadata(dir).map_err(|err| Refusal::Io(err.to_string()))?;
    if !metadata.is_dir() {
        return Err(Refusal::NotFound);
    }
    check_owner_and_mode(dir, &metadata, uid)
}

/// Checks that `binary` is an executable regular file with trusted ownership.
pub(crate) fn check_binary(binary: &Path, metadata: &Metadata, uid: u32) -> Result<(), Refusal> {
    if !metadata.is_file() || metadata.permissions().mode() & ANY_EXECUTE == 0 {
        return Err(Refusal::NotExecutable(binary.to_path_buf()));
    }
    check_owner_and_mode(binary, metadata, uid)
}

fn check_owner_and_mode(path: &Path, metadata: &Metadata, uid: u32) -> Result<(), Refusal> {
    if metadata.permissions().mode() & WORLD_WRITABLE != 0 {
        return Err(Refusal::WorldWritable(path.to_path_buf()));
    }
    let owner = metadata.uid();
    if owner != 0 && owner != uid {
        return Err(Refusal::UntrustedOwner(path.to_path_buf()));
    }
    Ok(())
}

/// The working directory and the repository around it, both canonical.
struct Workspace {
    cwd: PathBuf,
    repo_root: Option<PathBuf>,
}

impl Workspace {
    fn of(cwd: &Path) -> Result<Self, Refusal> {
        if !cwd.is_absolute() {
            return Err(Refusal::BadWorkingDirectory);
        }
        let cwd = fs::canonicalize(cwd).map_err(|_| Refusal::BadWorkingDirectory)?;
        let repo_root = cwd
            .ancestors()
            .find(|dir| dir.join(".git").exists())
            .map(Path::to_path_buf);
        Ok(Self { cwd, repo_root })
    }

    fn contains(&self, path: &Path) -> bool {
        path.starts_with(&self.cwd)
            || self
                .repo_root
                .as_deref()
                .is_some_and(|root| path.starts_with(root))
    }
}

/// The real user ID of this process.
#[must_use]
pub fn current_uid() -> u32 {
    rustix::process::getuid().as_raw()
}
