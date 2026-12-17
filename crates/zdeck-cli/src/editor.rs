//! Zero-config editor resolution for `Alt-O` + `Ctrl-E`, `zdeck tour`, setup
//! practice, and `zdeck doctor`.
//!
//! Precedence:
//! 1. `$VISUAL`
//! 2. `$EDITOR`
//! 3. Real installed fallback editors on `PATH` (terminal editors first, then
//!    GUI editors only when a local display is present and not over SSH).
//!
//! Security boundary:
//! - Never executes any editor, wrapper, or shell command.
//! - Never interpolates raw environment text, flags, or relative paths into a
//!   prepared command line.
//! - Resolves exclusively to a verified static canonical basename from
//!   [`zdeck_core::output::SUPPORTED_EDITORS`] whose binary is actually
//!   executable on an absolute directory of `PATH`.

use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use zdeck_core::output::canonical_editor_name;
use zdeck_providers::knowledge::shared_path::PathSnapshot;

/// Maximum bytes read from an Omarchy default editor state file.
const OMARCHY_STATE_READ_LIMIT: usize = 256;

/// Terminal editors tried in order when `$VISUAL` and `$EDITOR` do not yield an
/// installed allowlisted editor.
const TERMINAL_FALLBACK_ORDER: &[&str] = &[
    "nvim", "vim", "hx", "helix", "nano", "micro", "vi", "emacs", "kak",
];

/// GUI editors tried only when no terminal editor is installed and a local
/// desktop display is available (never over SSH).
const GUI_FALLBACK_ORDER: &[&str] = &["code", "cursor", "codium", "zed", "zeditor", "subl"];

/// File-system and `PATH` queries needed by editor resolution, abstracted so
/// unit tests can run deterministically without mutating process state.
pub trait EditorHost {
    /// Whether `path` is an executable regular file (following symlinks).
    fn is_executable(&self, path: &Path) -> bool;

    /// Absolute directories from `PATH`, in search order. Empty and relative
    /// entries are omitted so lookup never resolves against the working dir.
    fn path_dirs(&self) -> Vec<PathBuf>;

    /// Resolves symlinks for `path`, returning its canonical path if available.
    fn canonicalize(&self, path: &Path) -> Option<PathBuf>;

    /// Reads at most `limit` bytes of a regular UTF-8-ish file.
    fn read_small_file(&self, path: &Path, limit: usize) -> Option<String>;
}

/// Real file system with the `PATH` of this process or of the hosted shell.
#[derive(Debug, Clone, Default)]
pub struct SystemEditorHost {
    dirs: Vec<PathBuf>,
}

impl SystemEditorHost {
    /// Captures `PATH` from the process environment.
    #[must_use]
    pub fn from_env() -> Self {
        let path = std::env::var_os("PATH").unwrap_or_default();
        Self::with_dirs(std::env::split_paths(&path))
    }

    /// Uses the `PATH` the hosted shell reported.
    #[must_use]
    pub fn from_snapshot(snapshot: &PathSnapshot) -> Self {
        Self::with_dirs(snapshot.dirs().iter().cloned())
    }

    fn with_dirs(dirs: impl Iterator<Item = PathBuf>) -> Self {
        Self {
            dirs: dirs.filter(|dir| dir.is_absolute()).collect(),
        }
    }
}

impl EditorHost for SystemEditorHost {
    fn is_executable(&self, path: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            meta.is_file()
        }
    }

    fn path_dirs(&self) -> Vec<PathBuf> {
        self.dirs.clone()
    }

    fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        std::fs::canonicalize(path).ok()
    }

    fn read_small_file(&self, path: &Path, limit: usize) -> Option<String> {
        let file = File::open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        let cap = u64::try_from(limit).unwrap_or(u64::MAX);
        file.take(cap).read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Environment snapshot consulted during editor resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditorEnv {
    /// Raw `$VISUAL` value, if set and non-empty.
    pub visual: Option<String>,
    /// Raw `$EDITOR` value, if set and non-empty.
    pub editor: Option<String>,
    /// `$XDG_STATE_HOME`, if set and non-empty.
    pub xdg_state_home: Option<PathBuf>,
    /// `$HOME`, if set and non-empty.
    pub home: Option<PathBuf>,
    /// Whether a local graphical display is available (`WAYLAND_DISPLAY`,
    /// `DISPLAY`, or macOS desktop).
    pub has_display: bool,
    /// Whether this session is running over SSH.
    pub is_ssh: bool,
}

impl EditorEnv {
    /// Reads the relevant environment variables from the current process.
    #[must_use]
    pub fn from_env() -> Self {
        let non_empty = |name: &str| {
            std::env::var_os(name)
                .filter(|v| !v.is_empty())
                .map(|v| v.to_string_lossy().into_owned())
        };
        let is_ssh = ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
            .into_iter()
            .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()));
        let has_display = !is_ssh
            && (cfg!(target_os = "macos")
                || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
                || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()));
        Self {
            visual: non_empty("VISUAL"),
            editor: non_empty("EDITOR"),
            xdg_state_home: std::env::var_os("XDG_STATE_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            home: std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
            has_display,
            is_ssh,
        }
    }

    /// Replaces both editor variables with the values the hosted shell reported.
    ///
    /// The pair changes as a whole: if the shell unsets both `$VISUAL` and
    /// `$EDITOR`, the startup pair is cleared so resolution falls back to the
    /// live `$PATH` instead of resurrecting stale startup values.
    #[must_use]
    pub fn with_shell_editors(mut self, visual: Option<&str>, editor: Option<&str>) -> Self {
        let reported = |value: Option<&str>| {
            value
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
        };
        self.visual = reported(visual);
        self.editor = reported(editor);
        self
    }
}

/// Where the resolved editor choice came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorSource {
    /// Directly from `$VISUAL`.
    Visual,
    /// Directly from `$EDITOR`.
    Editor,
    /// Unwrapped from `$VISUAL` via a recognized wrapper (such as
    /// `omarchy-launch-editor`, `env`, or a symlink).
    VisualWrapper(&'static str),
    /// Unwrapped from `$EDITOR` via a recognized wrapper.
    EditorWrapper(&'static str),
    /// Selected from the first installed allowlisted editor on `PATH`.
    PathFallback,
}

impl EditorSource {
    /// Short human-readable label used by `zdeck doctor`.
    #[must_use]
    pub fn label(self) -> String {
        match self {
            Self::Visual => "$VISUAL".to_owned(),
            Self::Editor => "$EDITOR".to_owned(),
            Self::VisualWrapper(wrapper) => format!("$VISUAL via {wrapper}"),
            Self::EditorWrapper(wrapper) => format!("$EDITOR via {wrapper}"),
            Self::PathFallback => "PATH".to_owned(),
        }
    }
}

/// One verified, executable allowlisted editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedEditor {
    /// Canonical allowlisted command name safe to pass to `action_command`.
    pub command: &'static str,
    /// Verified executable path on `PATH`.
    pub path: PathBuf,
    /// How this editor was selected.
    pub source: EditorSource,
}

/// Why a configured `$VISUAL` or `$EDITOR` value was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorSkipReason {
    /// Contained shell metacharacters, control chars, or an unsafe/relative path.
    Unsafe,
    /// Named an executable that is not in zdeck's allowlist.
    Unsupported,
    /// Named an executable that is not installed or not executable.
    NotFound,
    /// Named an absolute executable whose canonical basename is not on `PATH`.
    NotOnPath,
}

impl EditorSkipReason {
    /// Concise diagnostic explanation for `zdeck doctor`.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::Unsafe => "ignored (unsafe path or shell syntax)",
            Self::Unsupported => "unsupported editor",
            Self::NotFound => "not found on PATH",
            Self::NotOnPath => "canonical binary not found on PATH",
        }
    }
}

/// Diagnostic note recorded when `$VISUAL` or `$EDITOR` could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorNote {
    /// Environment variable name (`VISUAL` or `EDITOR`).
    pub var: &'static str,
    /// Sanitized single-line representation of the configured value.
    pub raw: String,
    /// Why it was skipped.
    pub reason: EditorSkipReason,
}

impl EditorNote {
    /// Formats a concise one-line note for `zdeck doctor`.
    #[must_use]
    pub fn describe(&self) -> String {
        format!("${}={:?} {}", self.var, self.raw, self.reason.message())
    }
}

/// Complete result of zero-config editor resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorResolution {
    /// The resolved installed editor, or `None` when none is available.
    pub resolved: Option<ResolvedEditor>,
    /// Any skipped `$VISUAL` / `$EDITOR` entries encountered along the way.
    pub notes: Vec<EditorNote>,
}

impl EditorResolution {
    /// Returns the canonical command basename for `zdeck-core`, or `None` when
    /// no supported editor is installed.
    #[must_use]
    pub fn command_name(&self) -> Option<&'static str> {
        self.resolved.as_ref().map(|ed| ed.command)
    }

    /// Returns `true` when at least one configured env var had a problem worth
    /// flagging in `zdeck doctor`.
    #[must_use]
    pub const fn has_warning(&self) -> bool {
        !self.notes.is_empty()
    }
}

/// Resolves the active editor using the current process environment and `PATH`.
#[must_use]
pub fn resolve_editor() -> EditorResolution {
    resolve_editor_in(&EditorEnv::from_env(), &SystemEditorHost::from_env())
}

/// Resolves the active editor for the hosted shell's live `$VISUAL`, `$EDITOR`,
/// and `$PATH`, with the same allowlist and precedence as [`resolve_editor`].
///
/// See [`EditorEnv::with_shell_editors`] for a shell that reports neither
/// variable. Reads the file system, so call it off the UI thread.
#[must_use]
pub fn resolve_editor_from_shell(
    visual: Option<&str>,
    editor: Option<&str>,
    snapshot: &PathSnapshot,
) -> EditorResolution {
    resolve_editor_in(
        &EditorEnv::from_env().with_shell_editors(visual, editor),
        &SystemEditorHost::from_snapshot(snapshot),
    )
}

/// Resolves the active editor against an explicit [`EditorEnv`] and
/// [`EditorHost`].
#[must_use]
pub fn resolve_editor_in(env: &EditorEnv, host: &impl EditorHost) -> EditorResolution {
    let mut notes = Vec::new();
    for (var, raw) in [
        ("VISUAL", env.visual.as_deref()),
        ("EDITOR", env.editor.as_deref()),
    ] {
        let Some(raw) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
            continue;
        };
        match resolve_env_entry(var, raw, env, host) {
            Ok(resolved) => {
                return EditorResolution {
                    resolved: Some(resolved),
                    notes,
                };
            }
            Err(reason) => {
                notes.push(EditorNote {
                    var,
                    raw: sanitize_display(raw),
                    reason,
                });
            }
        }
    }

    let resolved = fallback_installed(env, host, false).map(|(command, path)| ResolvedEditor {
        command,
        path,
        source: EditorSource::PathFallback,
    });
    EditorResolution { resolved, notes }
}

/// Resolves one non-empty `$VISUAL` or `$EDITOR` string.
fn resolve_env_entry(
    var: &'static str,
    raw: &str,
    env: &EditorEnv,
    host: &impl EditorHost,
) -> Result<ResolvedEditor, EditorSkipReason> {
    if contains_forbidden_chars(raw) {
        return Err(EditorSkipReason::Unsafe);
    }
    let tokens = split_safe_words(raw).ok_or(EditorSkipReason::Unsafe)?;
    let (exec_token, args, env_wrapped) = unwrap_env_prefix(&tokens)?;

    if !is_safe_exec_token(exec_token) {
        return Err(EditorSkipReason::Unsafe);
    }

    // Special case: Omarchy's `omarchy-launch-editor [--inline|--terminal]` wrapper.
    if is_omarchy_launcher(exec_token) {
        return resolve_omarchy_wrapper(var, args, env, host);
    }

    // Direct allowlisted editor name or clean absolute path to one.
    if let Some(canon) = canonical_editor_name(exec_token) {
        if has_dangerous_editor_flags(canon, args) {
            return Err(EditorSkipReason::Unsafe);
        }
        let path = verify_editor_executable(exec_token, canon, host)?;
        let source = if env_wrapped {
            wrapper_source(var, "env")
        } else {
            direct_source(var)
        };
        return Ok(ResolvedEditor {
            command: canon,
            path,
            source,
        });
    }

    // Generic symlink wrapper (e.g., Debian `/usr/bin/editor` -> `/usr/bin/nvim`).
    let found_path = locate_executable(exec_token, host).ok_or(EditorSkipReason::NotFound)?;
    if let Some(target) = host.canonicalize(&found_path)
        && let Some(target_name) = target.file_name().and_then(|name| name.to_str())
        && let Some(canon) = canonical_or_distro_alias(target_name)
    {
        if has_dangerous_editor_flags(canon, args) {
            return Err(EditorSkipReason::Unsafe);
        }
        let path = find_on_path(canon, host).ok_or(EditorSkipReason::NotOnPath)?;
        return Ok(ResolvedEditor {
            command: canon,
            path,
            source: wrapper_source(var, "symlink"),
        });
    }

    Err(EditorSkipReason::Unsupported)
}

/// Resolves `omarchy-launch-editor [--inline|--terminal]` without executing it.
///
/// Reads `$XDG_STATE_HOME/omarchy/defaults/editor` (or
/// `$HOME/.local/state/omarchy/defaults/editor`) when present. If that names an
/// installed allowlisted editor compatible with the session, uses it; otherwise
/// falls back to the first installed terminal editor on `PATH`, matching
/// Omarchy's own `nvim` / terminal fallback behavior.
fn resolve_omarchy_wrapper(
    var: &'static str,
    args: &[String],
    env: &EditorEnv,
    host: &impl EditorHost,
) -> Result<ResolvedEditor, EditorSkipReason> {
    let mut terminal_only = !env.has_display || env.is_ssh;
    for arg in args {
        match arg.as_str() {
            "--inline" => {}
            "--terminal" => terminal_only = true,
            _ => return Err(EditorSkipReason::Unsafe),
        }
    }

    if let Some(state_path) = omarchy_default_editor_path(env)
        && let Some(content) = host.read_small_file(&state_path, OMARCHY_STATE_READ_LIMIT)
        && let Some(first_line) = content.lines().next().map(str::trim)
        && !first_line.is_empty()
        && !contains_forbidden_chars(first_line)
        && let Some(canon) = canonical_or_distro_alias(first_line)
        && (!terminal_only || is_terminal_editor(canon))
        && let Some(path) = find_on_path(canon, host)
    {
        return Ok(ResolvedEditor {
            command: canon,
            path,
            source: wrapper_source(var, "omarchy-launch-editor"),
        });
    }

    // Omarchy defaults to `nvim` (or a terminal editor such as `vi`) when the
    // defaults file is absent, selects `plain`, or names an editor that cannot
    // open inline in this session.
    let (command, path) = fallback_installed(env, host, true).ok_or(EditorSkipReason::NotFound)?;
    Ok(ResolvedEditor {
        command,
        path,
        source: wrapper_source(var, "omarchy-launch-editor"),
    })
}

/// Returns the Omarchy default-editor state path when a safe absolute base dir
/// is available.
fn omarchy_default_editor_path(env: &EditorEnv) -> Option<PathBuf> {
    if let Some(state) = env.xdg_state_home.as_deref()
        && state.is_absolute()
    {
        return Some(state.join("omarchy/defaults/editor"));
    }
    let home = env.home.as_deref()?;
    home.is_absolute()
        .then(|| home.join(".local/state/omarchy/defaults/editor"))
}

/// Finds the first installed allowlisted editor on `PATH`.
fn fallback_installed(
    env: &EditorEnv,
    host: &impl EditorHost,
    terminal_only: bool,
) -> Option<(&'static str, PathBuf)> {
    for &name in TERMINAL_FALLBACK_ORDER {
        if let Some(path) = find_on_path(name, host) {
            return Some((name, path));
        }
    }
    if !terminal_only && env.has_display && !env.is_ssh {
        for &name in GUI_FALLBACK_ORDER {
            if let Some(path) = find_on_path(name, host) {
                return Some((name, path));
            }
        }
    }
    None
}

/// Returns `true` when `name` is an inline terminal editor.
#[must_use]
pub fn is_terminal_editor(name: &str) -> bool {
    TERMINAL_FALLBACK_ORDER.contains(&name)
}

/// Verifies that `exec_token` points to a real executable and that its
/// canonical basename `canon` is executable on `PATH` (so the bare command
/// produced by `action_command` will succeed at the shell prompt).
fn verify_editor_executable(
    exec_token: &str,
    canon: &'static str,
    host: &impl EditorHost,
) -> Result<PathBuf, EditorSkipReason> {
    if exec_token.starts_with('/') {
        let explicit = Path::new(exec_token);
        if !host.is_executable(explicit) {
            return Err(EditorSkipReason::NotFound);
        }
        return find_on_path(canon, host).ok_or(EditorSkipReason::NotOnPath);
    }
    find_on_path(canon, host).ok_or(EditorSkipReason::NotFound)
}

/// Locates a safe bare command name or clean absolute path.
fn locate_executable(exec_token: &str, host: &impl EditorHost) -> Option<PathBuf> {
    if exec_token.starts_with('/') {
        let path = PathBuf::from(exec_token);
        host.is_executable(&path).then_some(path)
    } else {
        find_on_path(exec_token, host)
    }
}

/// Looks up bare command `name` across absolute directories in `PATH`.
#[must_use]
pub fn find_on_path(name: &str, host: &impl EditorHost) -> Option<PathBuf> {
    if name.is_empty() || name.contains('/') {
        return None;
    }
    host.path_dirs()
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|candidate| host.is_executable(candidate))
}

/// Maps an allowlisted editor name or known distro binary alias to its
/// canonical basename.
fn canonical_or_distro_alias(raw: &str) -> Option<&'static str> {
    if let Some(canon) = canonical_editor_name(raw) {
        return Some(canon);
    }
    match raw {
        "vim.basic" | "vim.tiny" | "vim.nox" | "vim.gtk3" | "vim.athena" => Some("vim"),
        "nano-tiny" => Some("nano"),
        "sublime_text" => Some("subl"),
        _ => None,
    }
}

/// Strips a leading `env` wrapper (`env`, `/usr/bin/env`, `/bin/env`) along
/// with safe `KEY=VALUE` assignments and `-i`/`-0`/`-u NAME`/`--` flags.
fn unwrap_env_prefix(tokens: &[String]) -> Result<(&str, &[String], bool), EditorSkipReason> {
    let first = tokens.first().ok_or(EditorSkipReason::Unsafe)?;
    let is_env = matches!(first.as_str(), "env" | "/usr/bin/env" | "/bin/env");
    if !is_env {
        let rest = tokens.get(1..).unwrap_or_default();
        return Ok((first.as_str(), rest, false));
    }

    let mut idx = 1usize;
    let mut end_of_opts = false;
    while let Some(tok) = tokens.get(idx) {
        if !end_of_opts {
            if tok == "--" {
                end_of_opts = true;
                idx = idx.saturating_add(1);
                continue;
            }
            if matches!(tok.as_str(), "-i" | "-0") {
                idx = idx.saturating_add(1);
                continue;
            }
            if tok == "-u" {
                idx = idx.saturating_add(1);
                let Some(name) = tokens.get(idx) else {
                    return Err(EditorSkipReason::Unsafe);
                };
                if !is_valid_env_name(name) {
                    return Err(EditorSkipReason::Unsafe);
                }
                idx = idx.saturating_add(1);
                continue;
            }
            if tok.starts_with('-') {
                // Reject `-S` (split-string) and unknown env options.
                return Err(EditorSkipReason::Unsafe);
            }
        }
        if let Some((name, _value)) = tok.split_once('=')
            && is_valid_env_name(name)
        {
            idx = idx.saturating_add(1);
            continue;
        }
        let rest = tokens.get(idx.saturating_add(1)..).unwrap_or_default();
        return Ok((tok.as_str(), rest, true));
    }
    Err(EditorSkipReason::Unsafe)
}

/// Returns `true` when `token` names Omarchy's editor launcher by bare name or
/// clean absolute path.
fn is_omarchy_launcher(token: &str) -> bool {
    token == "omarchy-launch-editor"
        || (token.starts_with('/') && token.rsplit('/').next() == Some("omarchy-launch-editor"))
}

/// Rejects command-execution flags on Vim-family editors (such as `-c`,
/// `--cmd`, `-S`) even without shell metacharacters.
fn has_dangerous_editor_flags(canon: &str, args: &[String]) -> bool {
    if !matches!(canon, "vi" | "vim" | "nvim") {
        return false;
    }
    args.iter().any(|arg| {
        matches!(arg.as_str(), "-c" | "--cmd" | "-S" | "-e" | "-es" | "-s")
            || arg.starts_with("--cmd=")
            || arg.starts_with('+')
    })
}

/// Validates a POSIX environment variable identifier (`[A-Za-z_][A-Za-z0-9_]*`).
fn is_valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Validates that `token` is either a bare ASCII program name or a clean
/// absolute path (no relative `/` paths, no `.` or `..`, no UNC `//`, no
/// leading `-`/`+`, no trailing `/`).
fn is_safe_exec_token(token: &str) -> bool {
    if token.is_empty()
        || token.starts_with(['-', '+'])
        || token.starts_with("//")
        || token.ends_with('/')
        || !token
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-'))
        || token.split('/').any(|seg| seg == ".." || seg == ".")
    {
        return false;
    }
    !token.contains('/') || token.starts_with('/')
}

/// Returns `true` when `raw` contains control characters, invisible/bidi
/// formatting characters, or shell metacharacters.
fn contains_forbidden_chars(raw: &str) -> bool {
    raw.chars().any(|ch| {
        ch.is_control()
            || zdeck_core::output::is_invisible(ch)
            || matches!(
                ch,
                '\u{2028}'
                    | '\u{2029}'
                    | ';'
                    | '&'
                    | '|'
                    | '`'
                    | '$'
                    | '('
                    | ')'
                    | '<'
                    | '>'
                    | '!'
                    | '*'
                    | '?'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '\\'
                    | '#'
                    | '~'
            )
    })
}

/// Splits a safe `$VISUAL`/`$EDITOR` value into words, honoring balanced ASCII
/// single or double quotes without shell expansion or escape sequences.
fn split_safe_words(raw: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;

    for ch in raw.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => {
                quote = None;
                in_word = true;
            }
            (None, q @ ('\'' | '"')) => {
                quote = Some(q);
                in_word = true;
            }
            (None, ' ') => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            (_, c) => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if in_word {
        words.push(current);
    }
    (!words.is_empty()).then_some(words)
}

/// Strips control and invisible characters before embedding raw env text into a
/// doctor message.
fn sanitize_display(raw: &str) -> String {
    raw.chars()
        .filter(|ch| {
            !ch.is_control()
                && !zdeck_core::output::is_invisible(*ch)
                && !matches!(ch, '\u{2028}' | '\u{2029}')
        })
        .take(80)
        .collect()
}

const fn direct_source(var: &'static str) -> EditorSource {
    if matches!(var.as_bytes(), b"VISUAL") {
        EditorSource::Visual
    } else {
        EditorSource::Editor
    }
}

const fn wrapper_source(var: &'static str, wrapper: &'static str) -> EditorSource {
    if matches!(var.as_bytes(), b"VISUAL") {
        EditorSource::VisualWrapper(wrapper)
    } else {
        EditorSource::EditorWrapper(wrapper)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;

    struct FakeHost {
        executables: BTreeSet<PathBuf>,
        path: Vec<PathBuf>,
        symlinks: BTreeMap<PathBuf, PathBuf>,
        files: BTreeMap<PathBuf, String>,
    }

    impl FakeHost {
        fn new(executables: &[&str], path: &[&str]) -> Self {
            Self {
                executables: executables.iter().map(PathBuf::from).collect(),
                path: path.iter().map(PathBuf::from).collect(),
                symlinks: BTreeMap::new(),
                files: BTreeMap::new(),
            }
        }

        fn with_symlink(mut self, link: &str, target: &str) -> Self {
            self.symlinks
                .insert(PathBuf::from(link), PathBuf::from(target));
            self
        }

        fn with_file(mut self, path: &str, content: &str) -> Self {
            self.files.insert(PathBuf::from(path), content.to_owned());
            self
        }
    }

    impl EditorHost for FakeHost {
        fn is_executable(&self, path: &Path) -> bool {
            self.executables.contains(path)
        }

        fn path_dirs(&self) -> Vec<PathBuf> {
            self.path.clone()
        }

        fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
            self.symlinks.get(path).cloned()
        }

        fn read_small_file(&self, path: &Path, limit: usize) -> Option<String> {
            self.files
                .get(path)
                .map(|s| s.chars().take(limit).collect())
        }
    }

    const STD_PATH: &[&str] = &["/usr/local/bin", "/usr/bin", "/bin"];

    fn desktop_env() -> EditorEnv {
        EditorEnv {
            visual: None,
            editor: None,
            xdg_state_home: Some(PathBuf::from("/home/u/.local/state")),
            home: Some(PathBuf::from("/home/u")),
            has_display: true,
            is_ssh: false,
        }
    }

    #[test]
    fn omarchy_launch_editor_without_vim_resolves_installed_nvim() {
        let host = FakeHost::new(
            &[
                "/usr/bin/nvim",
                "/usr/bin/vi",
                "/usr/share/omarchy/bin/omarchy-launch-editor",
            ],
            &["/usr/share/omarchy/bin", "/usr/bin", "/bin"],
        );
        let env = EditorEnv {
            editor: Some("omarchy-launch-editor --inline".to_owned()),
            ..desktop_env()
        };
        let res = resolve_editor_in(&env, &host);
        assert_eq!(res.command_name(), Some("nvim"));
        assert!(!res.has_warning());
        let resolved = res.resolved.unwrap();
        assert_eq!(resolved.path, PathBuf::from("/usr/bin/nvim"));
        assert_eq!(
            resolved.source,
            EditorSource::EditorWrapper("omarchy-launch-editor")
        );
    }

    #[test]
    fn omarchy_default_file_honors_selected_allowlisted_editor() {
        let host = FakeHost::new(&["/usr/bin/nvim", "/usr/bin/hx", "/usr/bin/subl"], STD_PATH)
            .with_file("/home/u/.local/state/omarchy/defaults/editor", "hx\n");
        let env = EditorEnv {
            editor: Some("omarchy-launch-editor --inline".to_owned()),
            ..desktop_env()
        };
        let res = resolve_editor_in(&env, &host);
        assert_eq!(res.command_name(), Some("hx"));
        assert!(!res.has_warning());

        let subl_host = FakeHost::new(&["/usr/bin/nvim", "/usr/bin/subl"], STD_PATH).with_file(
            "/home/u/.local/state/omarchy/defaults/editor",
            "sublime_text\n",
        );
        let res = resolve_editor_in(&env, &subl_host);
        assert_eq!(res.command_name(), Some("subl"));

        // `--terminal` or SSH forces a terminal editor instead of GUI `subl`.
        let term_env = EditorEnv {
            editor: Some("omarchy-launch-editor --terminal".to_owned()),
            ..desktop_env()
        };
        assert_eq!(
            resolve_editor_in(&term_env, &subl_host).command_name(),
            Some("nvim")
        );
        let ssh_env = EditorEnv {
            is_ssh: true,
            has_display: false,
            ..env
        };
        assert_eq!(
            resolve_editor_in(&ssh_env, &subl_host).command_name(),
            Some("nvim")
        );
    }

    #[test]
    fn visual_beats_editor_and_strips_safe_flags_and_env_wrappers() {
        let host = FakeHost::new(
            &["/usr/bin/code", "/usr/bin/nvim", "/usr/bin/emacsclient"],
            STD_PATH,
        );
        let env = EditorEnv {
            visual: Some("code --wait --reuse-window".to_owned()),
            editor: Some("nvim".to_owned()),
            ..desktop_env()
        };
        let res = resolve_editor_in(&env, &host);
        assert_eq!(res.command_name(), Some("code"));
        assert_eq!(res.resolved.unwrap().source, EditorSource::Visual);

        let wrapped = EditorEnv {
            editor: Some("/usr/bin/env FOO=bar -u BAZ -- nvim --clean".to_owned()),
            ..desktop_env()
        };
        let res = resolve_editor_in(&wrapped, &host);
        assert_eq!(res.command_name(), Some("nvim"));
        assert_eq!(
            res.resolved.unwrap().source,
            EditorSource::EditorWrapper("env")
        );

        let emacs = EditorEnv {
            editor: Some("emacsclient -t -a ''".to_owned()),
            ..desktop_env()
        };
        assert_eq!(
            resolve_editor_in(&emacs, &host).command_name(),
            Some("emacsclient")
        );
    }

    #[test]
    fn debian_update_alternatives_symlink_resolves_safely() {
        let host = FakeHost::new(&["/usr/bin/editor", "/usr/bin/vim"], STD_PATH)
            .with_symlink("/usr/bin/editor", "/usr/bin/vim.basic");
        let env = EditorEnv {
            editor: Some("/usr/bin/editor".to_owned()),
            ..desktop_env()
        };
        let res = resolve_editor_in(&env, &host);
        assert_eq!(res.command_name(), Some("vim"));
        assert_eq!(
            res.resolved.unwrap().source,
            EditorSource::EditorWrapper("symlink")
        );
    }

    #[test]
    fn rejects_unsafe_paths_and_shell_injection_and_falls_back_to_installed() {
        let host = FakeHost::new(&["/usr/bin/nvim"], STD_PATH);
        let hostile = [
            "vim; rm -rf ~",
            "nvim && id",
            "$(id)/nvim",
            "`id`/nvim",
            "nvim\nid",
            "nvim\u{202E}",
            "./nvim",
            "../bin/nvim",
            "bin/nvim",
            "//server/bin/nvim",
            "file:///usr/bin/nvim",
            "/usr/bin/nvim -c '!id'",
            "/usr/bin/nvim -c q",
            "env -S 'nvim -c q'",
            "'/usr/bin/nvim",
            "-nvim",
            "+nvim",
        ];
        for bad in hostile {
            let env = EditorEnv {
                editor: Some(bad.to_owned()),
                ..desktop_env()
            };
            let res = resolve_editor_in(&env, &host);
            assert_eq!(res.command_name(), Some("nvim"), "bad={bad:?}");
            assert_eq!(
                res.resolved.as_ref().unwrap().source,
                EditorSource::PathFallback,
                "bad={bad:?}"
            );
            assert_eq!(res.notes.len(), 1, "bad={bad:?}");
            assert_eq!(res.notes[0].reason, EditorSkipReason::Unsafe, "bad={bad:?}");
        }
    }

    #[test]
    fn missing_editor_in_env_warns_and_falls_back_to_installed() {
        let host = FakeHost::new(&["/usr/bin/nano"], STD_PATH);
        let env = EditorEnv {
            editor: Some("vim".to_owned()),
            ..desktop_env()
        };
        let res = resolve_editor_in(&env, &host);
        assert_eq!(res.command_name(), Some("nano"));
        assert_eq!(res.resolved.unwrap().source, EditorSource::PathFallback);
        assert_eq!(res.notes.len(), 1);
        assert_eq!(res.notes[0].reason, EditorSkipReason::NotFound);
    }

    #[test]
    fn returns_none_when_no_supported_editor_is_installed() {
        let host = FakeHost::new(&["/usr/bin/sh"], STD_PATH);
        let env = EditorEnv {
            editor: Some("vim".to_owned()),
            ..desktop_env()
        };
        let res = resolve_editor_in(&env, &host);
        assert_eq!(res.resolved, None);
        assert_eq!(res.command_name(), None);
        assert_eq!(res.notes.len(), 1);
    }

    #[test]
    fn gui_fallback_only_runs_with_local_display_and_no_terminal_editors() {
        let host = FakeHost::new(&["/usr/bin/code"], STD_PATH);
        assert_eq!(
            resolve_editor_in(&desktop_env(), &host).command_name(),
            Some("code")
        );
        let ssh_env = EditorEnv {
            is_ssh: true,
            has_display: false,
            ..desktop_env()
        };
        assert_eq!(resolve_editor_in(&ssh_env, &host).command_name(), None);
    }

    #[test]
    fn shell_editors_replace_the_startup_pair_as_a_whole() {
        let startup = EditorEnv {
            visual: Some("code".to_owned()),
            editor: Some("nano".to_owned()),
            ..desktop_env()
        };
        let pair = |visual, editor| {
            let env = startup.clone().with_shell_editors(visual, editor);
            (env.visual, env.editor)
        };
        let some = |value: &str| Some(value.to_owned());
        assert_eq!(pair(Some("hx"), Some("vim")), (some("hx"), some("vim")));
        assert_eq!(pair(None, Some("vim")), (None, some("vim")));
        assert_eq!(pair(Some("hx"), Some(" ")), (some("hx"), None));
        assert_eq!(pair(None, None), (None, None));
    }

    #[test]
    fn shell_editor_uses_only_absolute_live_path_entries() {
        use std::os::unix::fs::PermissionsExt as _;

        use zdeck_providers::knowledge::shared_path::SharedPath;

        let dir = tempfile::tempdir().unwrap();
        let shared = SharedPath::with_dirs(vec![dir.path().to_path_buf()]);
        let resolve = |visual, editor| {
            resolve_editor_from_shell(visual, editor, &shared.snapshot()).command_name()
        };
        assert_eq!(resolve(None, Some("hx")), None);

        for name in ["hx", "nano"] {
            let path = dir.path().join(name);
            std::fs::write(&path, "").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(resolve(None, Some("nano")), Some("nano"));
        assert_eq!(resolve(Some("hx"), Some("nano")), Some("hx"));
        assert_eq!(resolve(Some("rm -rf ~"), Some("nano")), Some("nano"));

        shared.update_from_shell("bin:.", None);
        assert_eq!(resolve(Some("hx"), Some("nano")), None);
    }
}
