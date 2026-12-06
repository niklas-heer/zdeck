//! Format-preserving, symlink-safe, atomic edits to the user's `config.toml`.
//!
//! The `F2` theme picker and `zdeck settings` both persist choices through
//! [`save_config_updates`]. Edits go through `toml_edit`, so comments, key order,
//! formatting, and keys zdeck does not know survive. A symlinked config (chezmoi,
//! stow) is written through to its target instead of being replaced by a regular
//! file. The new content lands in a sibling temporary file that is synced and
//! renamed over the target, so a crash never leaves a half-written config.
//!
//! Concurrency is optimistic: the file is read, patched, and, just before the
//! rename, read again. If someone else changed it meanwhile, the patch is
//! re-applied to the newer content. Patches only set keys, so re-applying them
//! is always correct.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

use crate::config::{CobraSetting, FileConfig, UpKeySetting};

/// Attempts before an edit that keeps racing with another writer gives up.
const MAX_ATTEMPTS: u32 = 3;
/// Most symlink hops followed when resolving a dangling link by hand.
const MAX_LINK_HOPS: u32 = 32;
/// Name of the abbreviations table.
const ABBR_TABLE: &str = "abbr";

/// Counter that keeps temporary file names unique within this process.
static TEMP_COUNTER: AtomicU32 = AtomicU32::new(0);

/// Settings to change in `config.toml`. `None` leaves a key untouched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigPatch {
    /// New `theme` value.
    pub theme: Option<String>,
    /// New `shell` value: `zsh`, `bash`, `auto`, or an executable path.
    pub shell: Option<String>,
    /// New `up_key_mode` value.
    pub up_key_mode: Option<UpKeySetting>,
    /// New `icons` value.
    pub icons: Option<bool>,
    /// New `cobra_complete` value.
    pub cobra_complete: Option<CobraSetting>,
    /// New `show_info_panel` value.
    pub show_info_panel: Option<bool>,
    /// New `max_menu_rows` value.
    pub max_menu_rows: Option<u16>,
    /// New `duration_threshold_ms` value.
    pub duration_threshold_ms: Option<u64>,
    /// Complete new `[abbr]` table. Unchanged entries keep their comments; entries
    /// missing from the map are removed.
    pub abbrs: Option<BTreeMap<String, String>>,
}

impl ConfigPatch {
    /// Returns a patch that only sets `theme`.
    #[must_use]
    pub fn theme(name: impl Into<String>) -> Self {
        Self {
            theme: Some(name.into()),
            ..Self::default()
        }
    }
}

/// Reasons a config edit fails. The file on disk is never left half-written.
#[derive(Debug)]
pub enum WriteError {
    /// The existing file is not valid TOML, so zdeck refuses to rewrite it.
    Parse {
        /// File that failed to parse.
        path: PathBuf,
        /// Parser message.
        message: String,
    },
    /// Reading, writing, or renaming failed.
    Io {
        /// File or directory involved.
        path: PathBuf,
        /// Underlying error.
        source: io::Error,
    },
    /// Another writer kept changing the file while zdeck tried to save.
    Conflict {
        /// File that kept changing.
        path: PathBuf,
    },
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse { path, message } => write!(
                f,
                "{} is not valid TOML, so it was left unchanged: {message}",
                path.display()
            ),
            Self::Io { path, source } => write!(f, "cannot write {}: {source}", path.display()),
            Self::Conflict { path } => write!(
                f,
                "{} kept changing while saving; try again",
                path.display()
            ),
        }
    }
}

impl std::error::Error for WriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse { .. } | Self::Conflict { .. } => None,
        }
    }
}

/// Where a successful save wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveOutcome {
    /// The file actually written (the symlink target when `path` is a symlink).
    pub written: PathBuf,
    /// Whether the content changed. An empty or no-op patch writes nothing.
    pub changed: bool,
}

/// Applies `patch` to the TOML `source`, preserving everything it does not touch.
///
/// # Errors
///
/// Returns the parser message when `source` is not valid TOML.
pub fn apply_patch(source: &str, patch: &ConfigPatch) -> Result<String, String> {
    let mut doc: DocumentMut = source
        .parse()
        .map_err(|err: toml_edit::TomlError| err.to_string().trim_end().to_owned())?;
    let root = doc.as_table_mut();
    if let Some(theme) = &patch.theme {
        set_value(root, "theme", Value::from(theme.as_str()));
    }
    if let Some(shell) = &patch.shell {
        set_value(root, "shell", Value::from(shell.as_str()));
    }
    if let Some(mode) = patch.up_key_mode {
        set_value(root, "up_key_mode", Value::from(mode.as_str()));
    }
    if let Some(icons) = patch.icons {
        set_value(root, "icons", Value::from(icons));
    }
    if let Some(cobra) = patch.cobra_complete {
        set_value(root, "cobra_complete", Value::from(cobra.as_str()));
    }
    if let Some(show) = patch.show_info_panel {
        set_value(root, "show_info_panel", Value::from(show));
    }
    if let Some(rows) = patch.max_menu_rows {
        set_value(root, "max_menu_rows", Value::from(i64::from(rows)));
    }
    if let Some(ms) = patch.duration_threshold_ms {
        let ms = i64::try_from(ms).unwrap_or(i64::MAX);
        set_value(root, "duration_threshold_ms", Value::from(ms));
    }
    if let Some(abbrs) = &patch.abbrs {
        set_abbrs(root, abbrs);
    }
    Ok(doc.to_string())
}

/// Sets `key` to `value`, keeping the comments and spacing around an existing value.
///
/// An existing value that already means the same thing (`'nord'` and `"nord"`) is
/// left exactly as written.
fn set_value(table: &mut dyn TableLike, key: &str, mut value: Value) {
    match table.get_mut(key) {
        Some(Item::Value(existing)) => {
            if same_value(existing, &value) {
                return;
            }
            *value.decor_mut() = existing.decor().clone();
            *existing = value;
        }
        _ => {
            table.insert(key, Item::Value(value));
        }
    }
}

/// Returns `true` when two scalar values are equal regardless of their spelling.
fn same_value(a: &Value, b: &Value) -> bool {
    a.type_name() == b.type_name()
        && a.as_str() == b.as_str()
        && a.as_bool() == b.as_bool()
        && a.as_integer() == b.as_integer()
}

/// Rewrites the `[abbr]` table to hold exactly `abbrs`.
fn set_abbrs(root: &mut Table, abbrs: &BTreeMap<String, String>) {
    let has_table = root
        .get(ABBR_TABLE)
        .is_some_and(|item| item.as_table_like().is_some());
    if !has_table {
        if abbrs.is_empty() {
            return;
        }
        root.insert(ABBR_TABLE, Item::Table(Table::new()));
    }
    let Some(table) = root.get_mut(ABBR_TABLE).and_then(Item::as_table_like_mut) else {
        return;
    };
    let stale: Vec<String> = table
        .iter()
        .map(|(key, _)| key.to_owned())
        .filter(|key| !abbrs.contains_key(key))
        .collect();
    for key in stale {
        table.remove(&key);
    }
    for (name, expansion) in abbrs {
        set_value(table, name, Value::from(expansion.as_str()));
    }
}

/// Applies `updates` to the config file at `path` and saves it atomically.
///
/// A missing file (and missing parent directories) is created. A symlink is
/// followed, so its target is updated and the link itself stays. An existing
/// file keeps its permissions.
///
/// # Errors
///
/// Returns [`WriteError::Parse`] when the existing file is not valid TOML,
/// [`WriteError::Io`] when the file cannot be read or written, and
/// [`WriteError::Conflict`] when another writer kept changing it.
pub fn save_config_updates(path: &Path, updates: &ConfigPatch) -> Result<SaveOutcome, WriteError> {
    let target = resolve_target(path);
    let io_err = |source| WriteError::Io {
        path: target.clone(),
        source,
    };
    for _ in 0..MAX_ATTEMPTS {
        let original = read_optional(&target).map_err(io_err)?;
        let source = original.as_deref().unwrap_or_default();
        let rewritten = apply_patch(source, updates).map_err(|message| WriteError::Parse {
            path: target.clone(),
            message,
        })?;
        if rewritten == source {
            return Ok(SaveOutcome {
                written: target,
                changed: false,
            });
        }
        // Never persist something zdeck itself would reject on the next start.
        if let Err(err) = FileConfig::from_toml(&rewritten) {
            return Err(WriteError::Parse {
                path: target,
                message: err.to_string(),
            });
        }
        match write_atomic(&target, &rewritten, original.as_deref())? {
            WriteResult::Written => {
                return Ok(SaveOutcome {
                    written: target,
                    changed: true,
                });
            }
            WriteResult::Raced => {}
        }
    }
    Err(WriteError::Conflict { path: target })
}

/// Reads `path`, mapping a missing file to `None`.
fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Returns the file a write to `path` must replace: the final symlink target.
///
/// Uses [`fs::canonicalize`] when the target exists. A dangling link is followed
/// by hand so the save creates its target instead of replacing the link.
#[must_use]
pub fn resolve_target(path: &Path) -> PathBuf {
    if let Ok(resolved) = fs::canonicalize(path) {
        return resolved;
    }
    let mut current = path.to_path_buf();
    for _ in 0..MAX_LINK_HOPS {
        let is_link =
            fs::symlink_metadata(&current).is_ok_and(|meta| meta.file_type().is_symlink());
        if !is_link {
            break;
        }
        let Ok(link) = fs::read_link(&current) else {
            break;
        };
        current = match current.parent() {
            Some(parent) if link.is_relative() => parent.join(link),
            _ => link,
        };
    }
    current
}

/// Result of one write attempt.
enum WriteResult {
    /// The new content replaced the file.
    Written,
    /// The file changed after it was read; nothing was replaced.
    Raced,
}

/// Writes `content` to a synced sibling temporary file and renames it over `target`,
/// unless `target` no longer holds `expected`.
fn write_atomic(
    target: &Path,
    content: &str,
    expected: Option<&str>,
) -> Result<WriteResult, WriteError> {
    let dir = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let io_at = |path: &Path| {
        let path = path.to_path_buf();
        move |source| WriteError::Io { path, source }
    };
    fs::create_dir_all(&dir).map_err(io_at(&dir))?;
    let permissions = fs::metadata(target).ok().map(|meta| meta.permissions());
    let temp = temp_path(&dir, target);
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(content.as_bytes())?;
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()
    })();
    if let Err(source) = result {
        let _ = fs::remove_file(&temp);
        return Err(WriteError::Io { path: temp, source });
    }
    // Optimistic concurrency: only replace what was read.
    let current = read_optional(target).map_err(io_at(target))?;
    if current.as_deref() != expected {
        let _ = fs::remove_file(&temp);
        return Ok(WriteResult::Raced);
    }
    if let Err(source) = fs::rename(&temp, target) {
        let _ = fs::remove_file(&temp);
        return Err(WriteError::Io {
            path: target.to_path_buf(),
            source,
        });
    }
    // Persist the rename itself. Best effort: not every platform syncs directories.
    if let Ok(handle) = File::open(&dir) {
        let _ = handle.sync_all();
    }
    Ok(WriteResult::Written)
}

/// Returns a unique hidden temporary path next to `target`.
fn temp_path(dir: &Path, target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .map_or_else(|| "config.toml".into(), |name| name.to_string_lossy());
    let count = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".{name}.zdeck-{}-{count}.tmp", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell_patch(value: &str) -> ConfigPatch {
        ConfigPatch {
            shell: Some(value.to_owned()),
            ..ConfigPatch::default()
        }
    }

    #[test]
    fn patch_sets_keys_and_keeps_comments_and_unknown_keys() {
        let source = "# my zdeck\ntheme = \"dracula\" # favourite\nfuture_key = 1\n\n[abbr]\n# git\ngs = \"git status\"\n";
        let patch = ConfigPatch {
            theme: Some("nord".into()),
            icons: Some(true),
            ..ConfigPatch::default()
        };
        let out = apply_patch(source, &patch).expect("patch");
        assert!(out.starts_with("# my zdeck\n"), "{out}");
        assert!(out.contains("theme = \"nord\" # favourite"), "{out}");
        assert!(out.contains("future_key = 1"), "{out}");
        assert!(out.contains("# git\ngs = \"git status\""), "{out}");
        assert!(out.contains("icons = true"), "{out}");
        // New root keys stay above the first table, where TOML requires them.
        let icons = out.find("icons").expect("icons");
        let table = out.find("[abbr]").expect("table");
        assert!(icons < table, "{out}");
    }

    #[test]
    fn abbr_patch_adds_updates_and_removes_entries() {
        let source = "[abbr]\ngs = \"git status\" # keep me\ngc = \"git commit\"\n";
        let abbrs = BTreeMap::from([
            ("gs".to_owned(), "git status".to_owned()),
            ("gp".to_owned(), "git push".to_owned()),
        ]);
        let patch = ConfigPatch {
            abbrs: Some(abbrs),
            ..ConfigPatch::default()
        };
        let out = apply_patch(source, &patch).expect("patch");
        assert!(out.contains("gs = \"git status\" # keep me"), "{out}");
        assert!(out.contains("gp = \"git push\""), "{out}");
        assert!(!out.contains("gc"), "{out}");
    }

    #[test]
    fn empty_abbrs_do_not_create_a_table() {
        let patch = ConfigPatch {
            abbrs: Some(BTreeMap::new()),
            ..ConfigPatch::default()
        };
        assert_eq!(apply_patch("", &patch).expect("patch"), "");
    }

    #[test]
    fn unchanged_values_produce_identical_text() {
        let source = "theme = 'nord'   # spaced\nmax_menu_rows = 8\n";
        let patch = ConfigPatch {
            theme: Some("nord".into()),
            max_menu_rows: Some(8),
            ..ConfigPatch::default()
        };
        assert_eq!(apply_patch(source, &patch).expect("patch"), source);
    }

    #[test]
    fn shell_patch_updates_in_place_and_keeps_comments() {
        let source = "# zdeck\nshell = \"zsh\" # login shell\ntheme = \"nord\"\n";
        for value in ["bash", "auto", "/opt/homebrew/bin/bash"] {
            let out = apply_patch(source, &shell_patch(value)).expect("patch");
            assert!(out.starts_with("# zdeck\n"), "{out}");
            assert!(
                out.contains(&format!("shell = \"{value}\" # login shell")),
                "{out}"
            );
            assert!(out.contains("theme = \"nord\""), "{out}");
            let config = FileConfig::from_toml(&out).expect("valid config");
            assert_eq!(config.shell.as_deref(), Some(value));
        }
        let added = apply_patch("theme = \"nord\"\n", &shell_patch("bash")).expect("patch");
        assert_eq!(added, "theme = \"nord\"\nshell = \"bash\"\n");
        assert_eq!(
            apply_patch(source, &shell_patch("zsh")).expect("patch"),
            source,
            "an unchanged shell leaves the text alone"
        );
    }

    #[test]
    fn invalid_toml_is_refused() {
        assert!(apply_patch("theme = [", &ConfigPatch::theme("nord")).is_err());
    }

    #[test]
    fn every_field_round_trips_through_the_loader() {
        let patch = ConfigPatch {
            theme: Some("tokyo-night".into()),
            shell: Some("bash".into()),
            up_key_mode: Some(UpKeySetting::Cycle),
            icons: Some(true),
            cobra_complete: Some(CobraSetting::Off),
            show_info_panel: Some(false),
            max_menu_rows: Some(12),
            duration_threshold_ms: Some(5_000),
            abbrs: Some(BTreeMap::from([("gs".into(), "git status -sb".into())])),
        };
        let out = apply_patch("", &patch).expect("patch");
        let config = FileConfig::from_toml(&out).expect("valid config");
        assert_eq!(config.theme.as_deref(), Some("tokyo-night"));
        assert_eq!(config.shell.as_deref(), Some("bash"));
        assert_eq!(config.up_key_mode, Some(UpKeySetting::Cycle));
        assert_eq!(config.icons, Some(true));
        assert_eq!(config.cobra_complete, Some(CobraSetting::Off));
        assert_eq!(config.show_info_panel, Some(false));
        assert_eq!(config.max_menu_rows, Some(12));
        assert_eq!(config.duration_threshold_ms, Some(5_000));
        assert_eq!(
            config.abbr.get("gs").map(String::as_str),
            Some("git status -sb")
        );
    }
}
