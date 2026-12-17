//! Non-executing binary path, symlink target, and script-header inspection.
//!
//! Resolves a command across the live `$PATH` without executing it. For custom
//! scripts in user directories (or anywhere without a man page or `tldr` page),
//! shows the shortened resolved path, symlink target, and optional top-of-file
//! doc comment below `#!`.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::shared_path::SharedPath;
use super::whatis::sanitize_summary;

/// Maximum bytes read from the head of a script when looking for a doc comment.
const HEADER_READ_BYTES: usize = 512;

/// Maximum cached provenance lookups retained in memory.
const MAX_CACHE_ENTRIES: usize = 128;

/// Resolved provenance metadata for one executable command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandProvenance {
    /// Display path shortened with `~` (plus `-> target` when symlinked).
    pub display_path: String,
    /// Optional one-line doc comment extracted from the top of a `#!` script.
    pub script_comment: Option<String>,
}

/// Bounded provenance cache dropped when [`SharedPath`] changes or when
/// [`Self::invalidate`] reports new contents in its directories.
#[derive(Debug, Default)]
pub struct ProvenanceCache {
    state: Mutex<CacheState>,
}

/// Lookups, including failed ones, valid for one path and content generation.
#[derive(Debug, Default)]
struct CacheState {
    path_generation: u64,
    content_generation: u64,
    entries: HashMap<String, Option<CommandProvenance>>,
}

impl ProvenanceCache {
    /// Creates an empty provenance cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets every found and missing command, because the contents of the
    /// `$PATH` directories changed (for example after `brew upgrade`).
    ///
    /// A lookup still running keeps its answer but does not cache it.
    pub fn invalidate(&self) {
        let mut state = self.lock();
        state.content_generation = state.content_generation.saturating_add(1);
        state.entries.clear();
    }

    /// Number of times [`Self::invalidate`] was called.
    #[must_use]
    pub fn content_generation(&self) -> u64 {
        self.lock().content_generation
    }

    /// Resolves `command` against `shared_path`, caching the result per path
    /// and content generation.
    #[must_use]
    pub fn lookup(
        &self,
        command: &str,
        shared_path: &SharedPath,
        home: Option<&Path>,
    ) -> Option<CommandProvenance> {
        let path = shared_path.snapshot();
        let content_generation = {
            let mut state = self.lock();
            if path.generation() > state.path_generation {
                state.path_generation = path.generation();
                state.entries.clear();
            }
            if path.generation() == state.path_generation
                && let Some(cached) = state.entries.get(command)
            {
                return cached.clone();
            }
            state.content_generation
        };
        let resolved = inspect_command(command, path.dirs(), home);
        let mut state = self.lock();
        if state.path_generation == path.generation()
            && state.content_generation == content_generation
        {
            if state.entries.len() >= MAX_CACHE_ENTRIES {
                state.entries.clear();
            }
            state.entries.insert(command.to_owned(), resolved.clone());
        }
        drop(state);
        resolved
    }

    fn lock(&self) -> MutexGuard<'_, CacheState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Resolves `command` in `dirs` (or directly if it contains `/`) and inspects
/// its symlink target and optional script doc comment without executing it.
#[must_use]
pub fn inspect_command(
    command: &str,
    dirs: &[PathBuf],
    home: Option<&Path>,
) -> Option<CommandProvenance> {
    if command.is_empty() || command.contains('\0') {
        return None;
    }
    let located = if command.contains('/') {
        let direct = PathBuf::from(command);
        is_executable_file(&direct).then_some(direct)?
    } else {
        dirs.iter()
            .map(|dir| dir.join(command))
            .find(|candidate| is_executable_file(candidate))?
    };

    let display_path = format_display_path(&located, home);
    let script_comment = extract_script_comment(&located);
    Some(CommandProvenance {
        display_path,
        script_comment,
    })
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn format_display_path(path: &Path, home: Option<&Path>) -> String {
    let base = shorten_home(path, home);
    let Ok(link_meta) = fs::symlink_metadata(path) else {
        return base;
    };
    if !link_meta.file_type().is_symlink() {
        return base;
    }
    let target = fs::canonicalize(path)
        .ok()
        .or_else(|| fs::read_link(path).ok());
    match target {
        Some(resolved) if resolved != path => {
            format!("{base} -> {}", shorten_home(&resolved, home))
        }
        _ => base,
    }
}

fn shorten_home(path: &Path, home: Option<&Path>) -> String {
    if let Some(home_dir) = home {
        if let Some(short) = strip_home_prefix(path, home_dir) {
            return short;
        }
        if let Ok(canonical_home) = fs::canonicalize(home_dir)
            && let Some(short) = strip_home_prefix(path, &canonical_home)
        {
            return short;
        }
    }
    path.display().to_string()
}

fn strip_home_prefix(path: &Path, home_dir: &Path) -> Option<String> {
    let rest = path.strip_prefix(home_dir).ok()?;
    if rest.as_os_str().is_empty() {
        Some("~".to_owned())
    } else {
        Some(format!("~/{}", rest.display()))
    }
}

/// Reads the first [`HEADER_READ_BYTES`] of a `#!` text script and extracts a
/// concise doc comment line if one appears immediately below the shebang.
#[must_use]
pub fn extract_script_comment(path: &Path) -> Option<String> {
    let file = OpenOptions::new().read(true).open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let mut buf = Vec::with_capacity(HEADER_READ_BYTES);
    file.take(u64::try_from(HEADER_READ_BYTES).unwrap_or(512))
        .read_to_end(&mut buf)
        .ok()?;
    if !buf.starts_with(b"#!") || buf.contains(&0) {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?;
    extract_comment_from_script_head(text)
}

/// Pure parser for the top lines of a `#!` script.
pub(crate) fn extract_comment_from_script_head(text: &str) -> Option<String> {
    let mut lines = text.lines();
    let first = lines.next()?;
    if !first.starts_with("#!") {
        return None;
    }
    for raw in lines.take(6) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(comment) = trimmed.strip_prefix('#') {
            let body = comment.trim_start_matches('#').trim();
            if is_useful_doc_comment(body) {
                let cleaned = sanitize_summary(body);
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
            continue;
        }
        // Python/Ruby one-line docstring right below shebang (`"""Summary."""`).
        if let Some(inner) = trimmed
            .strip_prefix("\"\"\"")
            .and_then(|s| s.strip_suffix("\"\"\""))
        {
            let body = inner.trim();
            if is_useful_doc_comment(body) {
                let cleaned = sanitize_summary(body);
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
        // Stop once executable code starts.
        break;
    }
    None
}

fn is_useful_doc_comment(body: &str) -> bool {
    if body.len() < 4 {
        return false;
    }
    if body
        .chars()
        .all(|c| matches!(c, '=' | '-' | '*' | '_' | '~' | '#' | ' '))
    {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    let skip_prefixes = [
        "shellcheck",
        "eslint",
        "ruff:",
        "flake8",
        "mypy:",
        "fmt:",
        "vim:",
        "vi:",
        "-*-",
        "coding:",
        "copyright",
        "spdx-",
        "license",
        "generated",
        "do not edit",
        "frozen_string_literal",
    ];
    !skip_prefixes.iter().any(|prefix| lower.starts_with(prefix))
}
