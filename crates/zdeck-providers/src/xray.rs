//! Bounded glob preview provider for the X-Ray info panel.
//!
//! It never starts a shell. Each pattern is matched in Rust against a single
//! directory listing: `*`, `?`, and `[...]` classes in the last path
//! component only, no recursive `**`, and no symlink following. Every
//! pattern scans at most [`MAX_ENTRIES_PER_PATTERN`] entries, the whole query
//! stops after [`TIME_BUDGET`], and cancellation is checked while scanning.
//! Hitting either cap sets [`GlobPreview::truncated`], so counts are always
//! shown as approximate.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zdeck_core::xray::MAX_GLOBS;
use zdeck_core::{
    GlobPreview, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use crate::{CancelToken, Provider};

/// Directory entries scanned per pattern before giving up.
pub const MAX_ENTRIES_PER_PATTERN: usize = 500;
/// Wall-clock budget for one preview query across all patterns.
pub const TIME_BUDGET: Duration = Duration::from_millis(25);
/// Matched names returned as a sample per pattern.
pub const SAMPLE_SIZE: usize = 4;
/// Entries scanned between cancellation and deadline checks.
const CHECK_EVERY: usize = 32;

/// Provider answering [`QueryKind::Preview`] with bounded glob expansions.
#[derive(Debug, Clone, Copy)]
pub struct XRayProvider {
    max_entries: usize,
    budget: Duration,
}

impl Default for XRayProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl XRayProvider {
    /// Creates a provider with the default caps.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_entries: MAX_ENTRIES_PER_PATTERN,
            budget: TIME_BUDGET,
        }
    }

    /// Returns a provider with custom caps (used by tests).
    #[must_use]
    pub const fn with_limits(mut self, max_entries: usize, budget: Duration) -> Self {
        self.max_entries = max_entries;
        self.budget = budget;
        self
    }

    /// Previews up to [`MAX_GLOBS`] patterns relative to `cwd`.
    ///
    /// # Errors
    /// Returns [`QueryError::Cancelled`] when `cancel` fires.
    pub fn preview(
        &self,
        cwd: &str,
        globs: &[String],
        cancel: &CancelToken,
    ) -> Result<Vec<GlobPreview>, QueryError> {
        let deadline = Instant::now().checked_add(self.budget);
        let mut out = Vec::with_capacity(globs.len().min(MAX_GLOBS));
        for pattern in globs.iter().take(MAX_GLOBS) {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            out.push(self.preview_one(Path::new(cwd), pattern, deadline, cancel)?);
        }
        Ok(out)
    }

    fn preview_one(
        &self,
        cwd: &Path,
        pattern: &str,
        deadline: Option<Instant>,
        cancel: &CancelToken,
    ) -> Result<GlobPreview, QueryError> {
        let mut preview = GlobPreview {
            pattern: pattern.to_owned(),
            sample: Vec::new(),
            total: 0,
            truncated: false,
        };
        let Some(target) = Target::parse(pattern) else {
            preview.truncated = true;
            return Ok(preview);
        };
        let dir = target.directory(cwd);
        if !target.dir.is_empty()
            && fs::symlink_metadata(&dir).is_ok_and(|meta| meta.file_type().is_symlink())
        {
            preview.truncated = true;
            return Ok(preview);
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            return Ok(preview);
        };
        let show_hidden = target.name.starts_with('.');
        let mut matches: Vec<String> = Vec::new();
        for (scanned, entry) in entries.enumerate() {
            if scanned >= self.max_entries {
                preview.truncated = true;
                break;
            }
            if scanned % CHECK_EVERY == 0 {
                if cancel.is_cancelled() {
                    return Err(QueryError::Cancelled);
                }
                if deadline.is_none_or(|deadline| Instant::now() >= deadline) {
                    preview.truncated = true;
                    break;
                }
            }
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') && !show_hidden {
                continue;
            }
            // `file_type` comes from the directory entry and never follows symlinks.
            if target.dirs_only && !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            if glob_match(target.name, &name) {
                matches.push(name);
            }
        }
        matches.sort_unstable();
        preview.total = matches.len();
        preview.sample = matches
            .into_iter()
            .take(SAMPLE_SIZE)
            .map(|name| target.display(&name))
            .collect();
        Ok(preview)
    }
}

impl Provider for XRayProvider {
    fn source_id(&self) -> SourceId {
        SourceId::XRay
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = match &request.kind {
            QueryKind::Preview { cwd, globs } => {
                self.preview(cwd, globs, cancel).map(QueryData::Preview)
            }
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::XRay,
            outcome,
        }
    }
}

/// A pattern split into its literal directory and its last-component glob.
struct Target<'a> {
    /// Directory part as typed (`""` for the working directory).
    dir: &'a str,
    /// Whether the pattern is rooted at `/`.
    absolute: bool,
    /// Glob for the last path component.
    name: &'a str,
    /// Whether a trailing `/` restricts matches to directories.
    dirs_only: bool,
}

impl<'a> Target<'a> {
    /// Splits `pattern`, refusing recursive or multi-level globs.
    fn parse(pattern: &'a str) -> Option<Self> {
        let dirs_only = pattern.len() > 1 && pattern.ends_with('/');
        let trimmed = if dirs_only {
            pattern.trim_end_matches('/')
        } else {
            pattern
        };
        if trimmed.contains("**") {
            return None;
        }
        let (dir, name, absolute) = match trimmed.rsplit_once('/') {
            Some(("", name)) => ("", name, true),
            Some((dir, name)) => (dir, name, dir.starts_with('/')),
            None => ("", trimmed, false),
        };
        if name.is_empty() || dir.chars().any(|c| matches!(c, '*' | '?' | '[')) {
            return None;
        }
        Some(Self {
            dir,
            absolute,
            name,
            dirs_only,
        })
    }

    fn directory(&self, cwd: &Path) -> PathBuf {
        match (self.absolute, self.dir.is_empty()) {
            (true, true) => PathBuf::from("/"),
            (true, false) => PathBuf::from(self.dir),
            (false, true) => cwd.to_path_buf(),
            (false, false) => cwd.join(self.dir),
        }
    }

    /// Shows `name` the way the pattern would expand it.
    fn display(&self, name: &str) -> String {
        let suffix = if self.dirs_only { "/" } else { "" };
        match (self.absolute, self.dir.is_empty()) {
            (true, true) => format!("/{name}{suffix}"),
            (_, false) => format!("{}/{name}{suffix}", self.dir),
            (false, true) => format!("{name}{suffix}"),
        }
    }
}

/// Matches `name` against a single-component glob with `*`, `?`, and `[...]`.
///
/// Classes support ranges and `!`/`^` negation; an unterminated `[` matches
/// itself literally.
///
/// ```
/// use zdeck_providers::xray::glob_match;
///
/// assert!(glob_match("*.r[sx]", "main.rs"));
/// assert!(glob_match("file?.[!a-c]*", "file1.d.txt"));
/// assert!(!glob_match("*.rs", "main.rsx"));
/// ```
#[must_use]
pub fn glob_match(pattern: &str, name: &str) -> bool {
    // Most workspace patterns consist of literal components and a final *.
    if pattern == "*" {
        return true;
    }
    if !pattern.contains(['*', '?', '[']) {
        return pattern == name;
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let mut p = 0_usize;
    let mut n = 0_usize;
    let mut backtrack: Option<(usize, usize)> = None;
    while let Some(&ch) = name.get(n) {
        let step = match pattern.get(p) {
            Some('*') => {
                backtrack = Some((p, n));
                p = p.saturating_add(1);
                continue;
            }
            Some('?') => Some(p.saturating_add(1)),
            Some('[') => match match_class(&pattern, p, ch) {
                Some((true, next)) => Some(next),
                Some((false, _)) => None,
                None => (ch == '[').then(|| p.saturating_add(1)),
            },
            Some(&literal) => (literal == ch).then(|| p.saturating_add(1)),
            None => None,
        };
        if let Some(next) = step {
            p = next;
            n = n.saturating_add(1);
        } else if let Some((star, from)) = backtrack {
            let from = from.saturating_add(1);
            backtrack = Some((star, from));
            p = star.saturating_add(1);
            n = from;
        } else {
            return false;
        }
    }
    while pattern.get(p) == Some(&'*') {
        p = p.saturating_add(1);
    }
    p == pattern.len()
}

/// Matches `ch` against the class opening at `pattern[start]`.
///
/// Returns whether it matched and the index after the closing `]`, or
/// `None` when the class never closes.
fn match_class(pattern: &[char], start: usize, ch: char) -> Option<(bool, usize)> {
    let mut i = start.saturating_add(1);
    let negate = matches!(pattern.get(i), Some('!' | '^'));
    if negate {
        i = i.saturating_add(1);
    }
    let first = i;
    let mut matched = false;
    loop {
        let &c = pattern.get(i)?;
        if c == ']' && i > first {
            return Some((matched != negate, i.saturating_add(1)));
        }
        let range_end = pattern
            .get(i.saturating_add(1))
            .filter(|dash| **dash == '-')
            .and_then(|_| pattern.get(i.saturating_add(2)))
            .filter(|end| **end != ']');
        if let Some(&end) = range_end {
            matched |= c <= ch && ch <= end;
            i = i.saturating_add(3);
        } else {
            matched |= c == ch;
            i = i.saturating_add(1);
        }
    }
}
