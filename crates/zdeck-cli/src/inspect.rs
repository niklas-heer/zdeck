//! Bounded, read-only file and Git inspection data producers.
//!
//! - [`file`] produces a syntax-highlighted preview (first ~40 lines including
//!   a title) for a relative file selected under a trusted root directory,
//!   rejecting traversal, symlinks (in any path component), sensitive files,
//!   FIFOs/devices, binary files, and oversized files while stripping
//!   terminal control/bidirectional characters and redacting secret lines.
//! - [`git`] runs strictly read-only, hardened Git discovery to produce
//!   editable [`ProjectTask`] entries for F4 covering interactive hunk
//!   staging/unstaging (`git add -p`, `git restore --staged -p`), per-path
//!   stage/unstage/diff actions using literal pathspecs, branch switching and
//!   safe branch management (`git switch`, `git switch -c`, `git branch -m`,
//!   `git branch -vv`, safe `git branch -d` for merged branches), and recent
//!   commit inspection. Every action only stages a command at the prompt for
//!   manual review before submission.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zdeck_core::output::{is_invisible, quote_literal_word, sensitive_script};
use zdeck_core::{ProjectTask, Role, StyledSpan, TaskPreview};
use zdeck_providers::knowledge::shared_path::SharedPath;
use zdeck_providers::plugin::fs_safe::{
    Probe, is_denied_component, open_confined_regular, open_dir,
};
use zdeck_providers::pool::BoundedCommand;
use zdeck_providers::{CancelToken, resolve_trusted_tool, trusted_child_path};

/// Maximum total preview lines returned by [`file`], including the title row.
const MAX_PREVIEW_LINES: usize = 40;
/// Maximum file content lines before emitting a truncation footer.
const MAX_CONTENT_LINES: usize = MAX_PREVIEW_LINES.saturating_sub(1);
/// Maximum characters kept per preview line before appending an ellipsis.
const MAX_LINE_CHARS: usize = 240;
/// Maximum path length accepted for a relative file preview.
const MAX_RELATIVE_PATH_BYTES: usize = 4096;
/// Maximum directory depth accepted for a relative file preview.
const MAX_PATH_DEPTH: usize = 32;
/// Maximum total size of a file eligible for preview (512 KiB).
const MAX_FILE_BYTES: u64 = 512 * 1024;
/// Maximum bytes read from disk for a single file preview (32 KiB).
const MAX_PREVIEW_READ_BYTES: u64 = 32 * 1024;

/// Wall-clock budget for one `git` subprocess invocation.
const GIT_CALL_TIMEOUT: Duration = Duration::from_millis(800);
/// Overall wall-clock budget across all `git` subprocess calls in [`git`].
const GIT_TOTAL_BUDGET: Duration = Duration::from_millis(1800);
/// Maximum stdout accepted from status/log/branch `git` queries.
const MAX_GIT_STDOUT_BYTES: usize = 256 * 1024;
/// Maximum stdout accepted from a single `git diff` / `git show` call.
const MAX_DIFF_STDOUT_BYTES: usize = 64 * 1024;
/// Maximum changed paths turned into per-path staging, unstaging, and diff tasks.
const MAX_CHANGED_PATHS: usize = 12;
/// Maximum recent local branches queried via `for-each-ref`.
const MAX_RECENT_BRANCHES: usize = 12;
/// Maximum recent remote branches queried via `for-each-ref`.
const MAX_REMOTE_BRANCHES: usize = 8;
/// Maximum individual local branch switch/inspection tasks emitted.
const MAX_BRANCH_TASKS: usize = 6;
/// Maximum merged local branches offered for safe `git branch -d`.
const MAX_MERGED_DELETE_TASKS: usize = 5;
/// Maximum untracked remote branches offered for `git switch --track`.
const MAX_REMOTE_TRACK_TASKS: usize = 3;
/// Maximum total tasks returned by [`git`].
const MAX_GIT_TASKS: usize = 96;
/// Maximum sanitized lines kept in a single [`TaskPreview::script`].
const MAX_DIFF_LINES: usize = 60;
/// Maximum sanitized bytes kept in a single [`TaskPreview::script`].
const MAX_DIFF_BYTES: usize = 4096;
/// Maximum characters kept in a [`ProjectTask::description`].
const MAX_DESCRIPTION_CHARS: usize = 160;

/// Placeholder replacing a single line that appears to contain a secret.
const HIDDEN_LINE: &str = "[sensitive line hidden]";
/// Placeholder used when a changed file itself has a sensitive path.
const HIDDEN_DIFF: &str = "[sensitive diff hidden]";
/// Boundary notice recognized by [`TaskPreview::boundary`].
const PREVIEW_LIMIT_REACHED: &str = "[preview limit reached]";

/// Hardened Git config overrides placed before every subcommand.
///
/// Mirrors `zdeck_providers::git` and `SystemPluginHost`, plus pager/color
/// overrides so an untrusted `.git/config` cannot invoke `core.fsmonitor`,
/// hooks, external diff drivers, or interactive pagers.
const SAFE_GIT_CONFIG: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.untrackedCache=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "diff.external=",
    "-c",
    "safe.bareRepository=explicit",
    "-c",
    "core.pager=cat",
    "-c",
    "color.ui=never",
    "-c",
    "core.quotePath=false",
    "-c",
    "diff.mnemonicPrefix=false",
    "-c",
    "log.showSignature=false",
    "-c",
    "status.submoduleSummary=false",
];

/// Environment overrides passed to every bounded `git` subprocess.
const GIT_ENV: &[(&str, &str)] = &[
    ("LC_ALL", "C"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_PAGER", "cat"),
    ("GIT_OPTIONAL_LOCKS", "0"),
];

/// A typed seed such as `src/` can change the walk root. Reconstruct the
/// complete path under the shell directory so the confined reader checks
/// every component, including the seed. Paths outside it remain selectable.
pub fn walk_file(cwd: &str, root: &str, relative: &str) -> Vec<Vec<StyledSpan>> {
    if !Path::new(cwd).is_absolute() || is_sensitive_path(cwd) {
        return Vec::new();
    }
    let Ok(prefix) = Path::new(root).strip_prefix(cwd) else {
        return Vec::new();
    };
    if prefix.as_os_str().is_empty() {
        return file(cwd, relative);
    }
    let path = prefix.join(relative);
    path.to_str().map_or_else(Vec::new, |path| file(cwd, path))
}

/// Produces a bounded, syntax-highlighted preview of `relative` under `root`.
///
/// Returns up to ~40 styled lines, starting with a title row in
/// [`Role::InfoTitle`], using existing [`Role`] values. Returns an empty
/// vector when `relative` is absolute, traverses parent directories, crosses
/// or points to a symlink, names a sensitive file (such as `.env` or key
/// material), is not a regular file (such as a FIFO or directory), exceeds
/// the size cap, or appears to be binary.
#[must_use]
#[allow(clippy::redundant_pub_crate)]
pub(crate) fn file(root: &str, relative: &str) -> Vec<Vec<StyledSpan>> {
    let Some(components) = validate_relative_path(relative) else {
        return Vec::new();
    };
    let Some(snapshot) = read_safe_text_file(root, &components) else {
        return Vec::new();
    };
    let title = sanitize_line(relative);
    if title.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(MAX_PREVIEW_LINES);
    out.push(vec![StyledSpan::new(title, Role::InfoTitle)]);

    if snapshot.text.is_empty() {
        out.push(vec![StyledSpan::new("(empty file)", Role::Dimmed)]);
        return out;
    }

    let lang = detect_language(components.last().copied().unwrap_or_default());
    let mut lines = snapshot.text.lines();
    let mut collected: Vec<Vec<StyledSpan>> = Vec::with_capacity(MAX_CONTENT_LINES);
    let mut in_pem = false;
    let mut has_more = snapshot.truncated;

    for idx in 0..MAX_CONTENT_LINES {
        let Some(raw_line) = lines.next() else {
            break;
        };
        let line_no = idx.saturating_add(1);
        let gutter = StyledSpan::new(format!("{line_no:>2} "), Role::Dimmed);
        let clean = sanitize_line(raw_line);
        let redacted = check_pem_and_secret(raw_line, &clean, &mut in_pem);
        let mut row = Vec::new();
        row.push(gutter);
        if redacted {
            row.push(StyledSpan::new(HIDDEN_LINE, Role::RiskCaution));
        } else {
            let clipped = clip_chars(&clean, MAX_LINE_CHARS);
            highlight_line(&clipped, lang, &mut row);
        }
        collected.push(row);
    }

    if lines.next().is_some() {
        has_more = true;
    }

    if has_more {
        let keep = MAX_CONTENT_LINES.saturating_sub(1);
        collected.truncate(keep);
        out.extend(collected);
        out.push(vec![StyledSpan::new("… (preview truncated)", Role::Dimmed)]);
    } else {
        out.extend(collected);
    }

    out
}

/// Produces Git inspection and action tasks for `cwd` using read-only discovery.
///
/// Includes interactive hunk staging/unstaging (`git add -p`,
/// `git restore --staged -p`), per-path stage/unstage/diff actions using
/// literal pathspecs, branch switching and safe branch management (`git switch`,
/// `git switch -c `, `git branch -m `, `git branch -vv`, `git switch --track`,
/// and safe `git branch -d` for merged non-protected branches), and recent
/// commit inspection tasks. Every task carries `workspace: None` and only
/// stages an editable shell command at the prompt for manual review before
/// submission. Returns an empty vector when `cwd` is outside a Git worktree or
/// when the live `$PATH` in `shared_path` has no trusted `git`.
#[must_use]
#[allow(clippy::redundant_pub_crate)]
pub(crate) fn git(cwd: &str, shared_path: &SharedPath) -> Vec<ProjectTask> {
    if cwd.is_empty() || cwd.contains('\0') {
        return Vec::new();
    }
    let Some(git) = GitRunner::locate(shared_path, Path::new(cwd)) else {
        return Vec::new();
    };
    let Some(repo) = resolve_repo(cwd, &git) else {
        return Vec::new();
    };
    let Some(status) = fetch_status(&repo.toplevel, &git) else {
        return Vec::new();
    };
    let ctx = GitCtx {
        repo: &repo,
        status: &status,
        git: &git,
    };

    let mut tasks = Vec::new();
    let mut seen_commands = BTreeSet::new();

    push_change_summary_tasks(&ctx, &mut seen_commands, &mut tasks);
    push_path_action_tasks(&ctx, &mut seen_commands, &mut tasks);
    push_branch_tasks(&ctx, &mut seen_commands, &mut tasks);
    push_commit_tasks(&ctx, &mut seen_commands, &mut tasks);

    tasks.truncate(MAX_GIT_TASKS);
    tasks
}

// ---------------------------------------------------------------------------
// Safe confined file reading
// ---------------------------------------------------------------------------

/// Decoded UTF-8 snapshot of a confined regular file.
struct FileSnapshot {
    text: String,
    truncated: bool,
}

/// Validates a relative path from `Ctrl-T` or Git status.
///
/// Rejects empty strings, absolute paths, backslashes, NUL bytes, `.` and `..`
/// components, excessive depth, and any sensitive component.
fn validate_relative_path(relative: &str) -> Option<Vec<&str>> {
    if relative.is_empty()
        || relative.len() > MAX_RELATIVE_PATH_BYTES
        || relative.starts_with('/')
        || relative.ends_with('/')
        || relative.contains('\\')
        || relative.contains('\0')
        || Path::new(relative).is_absolute()
    {
        return None;
    }

    let components: Vec<&str> = relative.split('/').collect();
    if components.is_empty() || components.len() > MAX_PATH_DEPTH {
        return None;
    }
    for component in &components {
        if component.is_empty()
            || *component == "."
            || *component == ".."
            || is_sensitive_component(component)
        {
            return None;
        }
    }
    Some(components)
}

/// Returns `true` if any component of `relative` names a sensitive file or directory.
fn is_sensitive_path(relative: &str) -> bool {
    relative
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .any(is_sensitive_component)
}

/// Returns `true` when `component` names a credential, private key, `.env`, or
/// other sensitive file/directory that must never be previewed.
fn is_sensitive_component(component: &str) -> bool {
    const EXTRA_EXACT: &[&str] = &[
        ".my.cnf",
        ".psql_history",
        ".python_history",
        ".node_repl_history",
        ".kubeconfig",
        "kubeconfig",
        "master.key",
        ".vault_pass",
        "shadow",
        "gshadow",
        "id_ed25519_sk",
        "id_ecdsa_sk",
        "auth.json",
        ".token",
        ".secret",
        ".secrets",
    ];
    const EXTRA_PREFIXES: &[&str] = &[".env", "id_xmss"];
    const EXTRA_SUFFIXES: &[&str] = &[
        ".env",
        ".p8",
        ".jks",
        ".keystore",
        ".kdbx",
        ".tfstate.backup",
        ".secret",
        ".secrets",
        ".netrc",
        ".pgpass",
    ];

    if is_denied_component(component) {
        return true;
    }
    let lower = component.to_ascii_lowercase();
    EXTRA_EXACT.contains(&lower.as_str())
        || EXTRA_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix))
        || EXTRA_SUFFIXES.iter().any(|suffix| lower.ends_with(suffix))
}

/// Opens and reads a bounded UTF-8 prefix of a confined regular file.
fn read_safe_text_file(root: &str, components: &[&str]) -> Option<FileSnapshot> {
    if root.is_empty() || root.contains('\0') {
        return None;
    }
    let base = open_dir(Path::new(root))?;
    let Probe::Found(file) = open_confined_regular(&base, components) else {
        return None;
    };
    read_bounded_preview_text(&file)
}

/// Verifies file size, reads up to [`MAX_PREVIEW_READ_BYTES`], and rejects binary data.
fn read_bounded_preview_text(file: &File) -> Option<FileSnapshot> {
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }

    let read_cap = MAX_PREVIEW_READ_BYTES.saturating_add(1);
    let mut buf = Vec::new();
    file.take(read_cap).read_to_end(&mut buf).ok()?;

    let cap_usize = usize::try_from(MAX_PREVIEW_READ_BYTES).ok()?;
    let truncated = buf.len() > cap_usize;
    if truncated {
        buf.truncate(cap_usize);
    }

    // Re-check file size in case the file grew past the huge-file threshold.
    if file
        .metadata()
        .is_ok_and(|after| after.len() > MAX_FILE_BYTES)
    {
        return None;
    }

    if looks_binary(&buf) {
        return None;
    }

    let text = match String::from_utf8(buf) {
        Ok(valid) => valid,
        Err(err) => {
            let utf8_err = err.utf8_error();
            if truncated && utf8_err.error_len().is_none() {
                let valid_up_to = utf8_err.valid_up_to();
                let mut bytes = err.into_bytes();
                bytes.truncate(valid_up_to);
                String::from_utf8(bytes).ok()?
            } else {
                return None;
            }
        }
    };

    Some(FileSnapshot { text, truncated })
}

/// Returns `true` if `bytes` contains NUL or a high fraction of non-text control bytes.
fn looks_binary(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return true;
    }
    if bytes.len() < 16 {
        return false;
    }
    let bad_controls = bytes
        .iter()
        .filter(|&&b| matches!(b, 0x01..=0x08 | 0x0b | 0x0c | 0x0e..=0x1a | 0x1c..=0x1f | 0x7f))
        .count();
    bad_controls.saturating_mul(10) > bytes.len()
}

// ---------------------------------------------------------------------------
// Sanitization and secret redaction
// ---------------------------------------------------------------------------

/// `vte::Perform` collector that strips escape sequences, control chars, and bidi chars.
#[derive(Default)]
struct LineSanitizer {
    out: String,
}

impl vte::Perform for LineSanitizer {
    fn print(&mut self, c: char) {
        if !is_unsafe_display_char(c) {
            self.out.push(c);
        }
    }

    fn execute(&mut self, byte: u8) {
        if byte == b'\t' {
            self.out.push_str("    ");
        }
    }
}

/// Returns `true` for control, invisible/bidi, and line-separator characters.
const fn is_unsafe_display_char(ch: char) -> bool {
    ch.is_control() || is_invisible(ch) || matches!(ch, '\u{2028}' | '\u{2029}' | '\u{2065}')
}

/// Strips terminal escape sequences, control characters, and bidi/invisible characters.
fn sanitize_line(raw: &str) -> String {
    let mut sanitizer = LineSanitizer::default();
    vte::Parser::new().advance(&mut sanitizer, raw.as_bytes());
    sanitizer.out
}

/// Truncates `text` to at most `max_chars` characters, appending `…` when clipped.
fn clip_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().nth(max_chars).is_none() {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Updates `in_pem` and returns `true` when `raw` or `clean` should be redacted.
fn check_pem_and_secret(raw: &str, clean: &str, in_pem: &mut bool) -> bool {
    if *in_pem {
        if raw.contains("-----END") || clean.contains("-----END") {
            *in_pem = false;
        }
        return true;
    }
    if raw.contains("-----BEGIN ") || clean.contains("-----BEGIN ") {
        if !raw.contains("-----END") && !clean.contains("-----END") {
            *in_pem = true;
        }
        return true;
    }
    is_sensitive_line(raw) || is_sensitive_line(clean)
}

/// Returns `true` when a line appears to carry a credential, token, or secret value.
fn is_sensitive_line(line: &str) -> bool {
    if sensitive_script(line) {
        return true;
    }
    // Strip leading diff markers (`+`/`-`) before inspecting config-style assignments.
    let body = line
        .strip_prefix('+')
        .or_else(|| line.strip_prefix('-'))
        .unwrap_or(line)
        .trim();
    if body.is_empty() || body.starts_with("//") || body.starts_with('#') {
        return false;
    }
    has_secret_assignment(body)
}

/// Detects config-style `key = value` or `key: value` secret assignments with spaces.
fn has_secret_assignment(body: &str) -> bool {
    if let Some((lhs, rhs)) = body.split_once('=') {
        let key = extract_assignment_key(lhs);
        let value = rhs.trim().trim_end_matches([',', ';']);
        if is_secret_field_name(key) && is_nonempty_secret_value(value) {
            return true;
        }
    }
    if let Some((lhs, rhs)) = body.split_once(':')
        && !lhs.contains('(')
        && !rhs.starts_with(':')
    {
        let key = extract_assignment_key(lhs);
        let value = rhs.trim().trim_end_matches([',', ';']);
        if is_secret_field_name(key) && is_nonempty_secret_value(value) {
            return true;
        }
    }
    false
}

/// Extracts the bare identifier on the left-hand side of `=` or `:`.
fn extract_assignment_key(lhs: &str) -> &str {
    let trimmed = lhs.trim();
    let stripped = trimmed
        .strip_prefix("export ")
        .or_else(|| trimmed.strip_prefix("const "))
        .or_else(|| trimmed.strip_prefix("let "))
        .or_else(|| trimmed.strip_prefix("var "))
        .or_else(|| trimmed.strip_prefix("pub "))
        .unwrap_or(trimmed)
        .trim();
    let last = stripped.split_whitespace().next_back().unwrap_or_default();
    last.trim_matches(['"', '\'', '`', '-'])
}

/// Returns `true` for key names commonly holding credentials or secrets.
fn is_secret_field_name(key: &str) -> bool {
    const NAMES: &[&str] = &[
        "token",
        "secret",
        "password",
        "passwd",
        "passphrase",
        "api_key",
        "apikey",
        "private_key",
        "access_key",
        "secret_key",
        "client_secret",
        "auth_token",
        "signing_key",
        "encryption_key",
        "master_key",
        "credential",
        "credentials",
        "authorization",
    ];
    if key.is_empty() {
        return false;
    }
    let normalized = key.to_ascii_lowercase().replace('-', "_");
    NAMES.iter().any(|name| {
        normalized == *name
            || normalized
                .strip_suffix(name)
                .is_some_and(|prefix| prefix.ends_with('_'))
    })
}

/// Returns `true` when `value` looks like an actual secret payload rather than a
/// type annotation, empty literal, or nested block opener.
fn is_nonempty_secret_value(value: &str) -> bool {
    if value.is_empty()
        || matches!(
            value,
            "\"\"" | "''" | "null" | "None" | "true" | "false" | "{" | "[" | "("
        )
    {
        return false;
    }
    // Quoted literal with non-empty interior.
    if (value.starts_with('"') && value.ends_with('"') && value.len() > 2)
        || (value.starts_with('\'') && value.ends_with('\'') && value.len() > 2)
    {
        return true;
    }
    // Skip obvious type annotations in Rust/TypeScript/Python.
    if matches!(
        value,
        "String" | "&str" | "str" | "string" | "bool" | "usize" | "u32" | "u64"
    ) || value.starts_with("Option<")
        || value.starts_with("Vec<")
        || value.starts_with("&'static ")
    {
        return false;
    }
    !value.starts_with(['{', '[', '(', '<'])
}

// ---------------------------------------------------------------------------
// Lightweight syntax highlighting using existing `Role`s
// ---------------------------------------------------------------------------

/// Coarse language family used for syntax highlighting file previews.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    Shell,
    CStyle,
    Python,
    Config,
    Json,
    Markdown,
    Diff,
    Sql,
    Markup,
    Plain,
}

/// Maps a filename to a coarse [`Lang`] family.
fn detect_language(filename: &str) -> Lang {
    let lower = filename.to_ascii_lowercase();
    match lower.as_str() {
        "makefile" | "gnumakefile" | "justfile" | "dockerfile" | "containerfile" => {
            return Lang::Shell;
        }
        "cargo.lock" | ".gitignore" | ".editorconfig" => return Lang::Config,
        _ => {}
    }
    let Some((_, ext)) = lower.rsplit_once('.') else {
        return Lang::Plain;
    };
    match ext {
        "rs" => Lang::Rust,
        "sh" | "bash" | "zsh" | "fish" => Lang::Shell,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "go" | "js" | "jsx" | "mjs" | "cjs" | "ts"
        | "tsx" | "mts" | "cts" | "java" | "kt" | "kts" | "swift" | "cs" | "zig" | "mr" => {
            Lang::CStyle
        }
        "py" | "pyi" | "rb" | "pl" | "r" => Lang::Python,
        "toml" | "yaml" | "yml" | "ini" | "cfg" | "conf" | "properties" => Lang::Config,
        "json" | "jsonc" => Lang::Json,
        "md" | "markdown" | "mdx" | "rst" => Lang::Markdown,
        "diff" | "patch" => Lang::Diff,
        "sql" => Lang::Sql,
        "html" | "htm" | "xml" | "svg" | "css" | "scss" => Lang::Markup,
        _ => Lang::Plain,
    }
}

/// Appends a span, coalescing adjacent spans that share the same [`Role`].
fn push_span(out: &mut Vec<StyledSpan>, text: &str, role: Role) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.role == role
    {
        last.text.push_str(text);
        return;
    }
    out.push(StyledSpan::new(text, role));
}

/// Appends syntax-highlighted spans for one sanitized line into `out`.
fn highlight_line(line: &str, lang: Lang, out: &mut Vec<StyledSpan>) {
    if line.is_empty() {
        return;
    }
    match lang {
        Lang::Plain => push_span(out, line, Role::Default),
        Lang::Diff => highlight_diff_line(line, out),
        Lang::Markdown => highlight_markdown_line(line, out),
        Lang::Config => highlight_config_line(line, out),
        Lang::Json => highlight_json_line(line, out),
        Lang::Markup => highlight_markup_line(line, out),
        Lang::Rust | Lang::Shell | Lang::CStyle | Lang::Python | Lang::Sql => {
            highlight_code_line(line, lang, out);
        }
    }
}

fn highlight_diff_line(line: &str, out: &mut Vec<StyledSpan>) {
    let role = if line.starts_with("diff ")
        || line.starts_with("index ")
        || line.starts_with("--- ")
        || line.starts_with("+++ ")
    {
        Role::InfoTitle
    } else if line.starts_with("@@") {
        Role::SyntaxSubcommand
    } else if line.starts_with('+') {
        Role::SyntaxCommand
    } else if line.starts_with('-') {
        Role::SyntaxOperator
    } else {
        Role::Default
    };
    push_span(out, line, role);
}

fn highlight_markdown_line(line: &str, out: &mut Vec<StyledSpan>) {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        push_span(out, line, Role::InfoTitle);
        return;
    }
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        push_span(out, line, Role::Dimmed);
        return;
    }
    if trimmed.starts_with('>') {
        push_span(out, line, Role::SyntaxComment);
        return;
    }
    let mut rest = line;
    while let Some(open) = rest.find('`') {
        if let Some(before) = rest.get(..open) {
            push_span(out, before, Role::Default);
        }
        let after_open = rest.get(open.saturating_add(1)..).unwrap_or_default();
        if let Some(close) = after_open.find('`') {
            let end = open.saturating_add(close).saturating_add(2);
            if let Some(code) = rest.get(open..end) {
                push_span(out, code, Role::SyntaxString);
            }
            rest = rest.get(end..).unwrap_or_default();
        } else {
            push_span(out, rest.get(open..).unwrap_or_default(), Role::Default);
            return;
        }
    }
    push_span(out, rest, Role::Default);
}

fn highlight_config_line(line: &str, out: &mut Vec<StyledSpan>) {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') || trimmed.starts_with(';') {
        push_span(out, line, Role::SyntaxComment);
        return;
    }
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        push_span(out, line, Role::InfoTitle);
        return;
    }
    if let Some(sep_idx) = find_unquoted_sep(line, &['=', ':']) {
        let key_part = line.get(..sep_idx).unwrap_or_default();
        let sep_char = line
            .get(sep_idx..sep_idx.saturating_add(1))
            .unwrap_or_default();
        let val_part = line.get(sep_idx.saturating_add(1)..).unwrap_or_default();
        push_span(out, key_part, Role::SyntaxFlag);
        push_span(out, sep_char, Role::SyntaxOperator);
        highlight_value_tokens(val_part, '#', out);
        return;
    }
    highlight_value_tokens(line, '#', out);
}

fn highlight_json_line(line: &str, out: &mut Vec<StyledSpan>) {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") {
        push_span(out, line, Role::SyntaxComment);
        return;
    }
    let mut idx = 0_usize;
    while let Some(rest) = line.get(idx..) {
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch == '"' {
            let len = scan_quoted_len(rest, '"');
            let token = rest.get(..len).unwrap_or_default();
            let after = rest.get(len..).unwrap_or_default().trim_start();
            let role = if after.starts_with(':') {
                Role::SyntaxFlag
            } else {
                Role::SyntaxString
            };
            push_span(out, token, role);
            idx = idx.saturating_add(len);
        } else if ch == '/' && rest.starts_with("//") {
            push_span(out, rest, Role::SyntaxComment);
            return;
        } else if ch.is_ascii_digit()
            || (ch == '-'
                && rest
                    .get(1..2)
                    .is_some_and(|s| s.chars().all(|c| c.is_ascii_digit())))
        {
            let len = scan_number_len(rest);
            push_span(
                out,
                rest.get(..len).unwrap_or_default(),
                Role::SyntaxVariable,
            );
            idx = idx.saturating_add(len);
        } else if ch.is_ascii_alphabetic() {
            let len = scan_ident_len(rest);
            let word = rest.get(..len).unwrap_or_default();
            let role = if matches!(word, "true" | "false" | "null") {
                Role::SyntaxVariable
            } else {
                Role::Default
            };
            push_span(out, word, role);
            idx = idx.saturating_add(len);
        } else {
            let len = ch.len_utf8();
            push_span(out, rest.get(..len).unwrap_or_default(), Role::Default);
            idx = idx.saturating_add(len);
        }
    }
}

fn highlight_markup_line(line: &str, out: &mut Vec<StyledSpan>) {
    let trimmed = line.trim_start();
    if trimmed.starts_with("<!--") || trimmed.starts_with("/*") {
        push_span(out, line, Role::SyntaxComment);
        return;
    }
    let mut idx = 0_usize;
    while let Some(rest) = line.get(idx..) {
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch == '"' || ch == '\'' {
            let len = scan_quoted_len(rest, ch);
            push_span(out, rest.get(..len).unwrap_or_default(), Role::SyntaxString);
            idx = idx.saturating_add(len);
        } else if ch == '<' {
            let prefix_len = if rest.get(1..2) == Some("/") {
                2
            } else {
                1_usize
            };
            let name_len = rest.get(prefix_len..).map_or(0, |after| {
                after
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':'))
                    .count()
            });
            let end = prefix_len.saturating_add(name_len);
            push_span(out, rest.get(..end).unwrap_or_default(), Role::SyntaxFlag);
            idx = idx.saturating_add(end);
        } else if ch == '>' {
            push_span(out, ">", Role::SyntaxFlag);
            idx = idx.saturating_add(1);
        } else {
            let len = ch.len_utf8();
            push_span(out, rest.get(..len).unwrap_or_default(), Role::Default);
            idx = idx.saturating_add(len);
        }
    }
}

fn highlight_value_tokens(text: &str, comment_char: char, out: &mut Vec<StyledSpan>) {
    let mut idx = 0_usize;
    while let Some(rest) = text.get(idx..) {
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch == comment_char {
            push_span(out, rest, Role::SyntaxComment);
            return;
        }
        if ch == '"' || ch == '\'' {
            let len = scan_quoted_len(rest, ch);
            push_span(out, rest.get(..len).unwrap_or_default(), Role::SyntaxString);
            idx = idx.saturating_add(len);
        } else if ch.is_ascii_digit() {
            let len = scan_number_len(rest);
            push_span(
                out,
                rest.get(..len).unwrap_or_default(),
                Role::SyntaxVariable,
            );
            idx = idx.saturating_add(len);
        } else if ch.is_ascii_alphabetic() || ch == '_' {
            let len = scan_ident_len(rest);
            let word = rest.get(..len).unwrap_or_default();
            let role = if matches!(word, "true" | "false" | "null" | "yes" | "no") {
                Role::SyntaxVariable
            } else {
                Role::Default
            };
            push_span(out, word, role);
            idx = idx.saturating_add(len);
        } else {
            let len = ch.len_utf8();
            push_span(out, rest.get(..len).unwrap_or_default(), Role::Default);
            idx = idx.saturating_add(len);
        }
    }
}

fn highlight_code_line(line: &str, lang: Lang, out: &mut Vec<StyledSpan>) {
    let trimmed = line.trim_start();
    if lang == Lang::Rust && (trimmed.starts_with("#[") || trimmed.starts_with("#![")) {
        push_span(out, line, Role::SyntaxFlag);
        return;
    }

    let mut idx = 0_usize;
    while let Some(rest) = line.get(idx..) {
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if starts_line_comment(rest, lang) {
            push_span(out, rest, Role::SyntaxComment);
            return;
        }
        if ch == '/'
            && rest.starts_with("/*")
            && matches!(lang, Lang::Rust | Lang::CStyle | Lang::Sql)
        {
            let len = rest
                .find("*/")
                .map_or(rest.len(), |end| end.saturating_add(2));
            push_span(
                out,
                rest.get(..len).unwrap_or_default(),
                Role::SyntaxComment,
            );
            idx = idx.saturating_add(len);
            continue;
        }
        if ch == '"'
            || (ch == '\'' && !is_rust_lifetime(rest, lang))
            || (ch == '`' && matches!(lang, Lang::CStyle | Lang::Shell))
        {
            let len = scan_quoted_len(rest, ch);
            push_span(out, rest.get(..len).unwrap_or_default(), Role::SyntaxString);
            idx = idx.saturating_add(len);
            continue;
        }
        if lang == Lang::Shell && ch == '$' {
            let len = scan_shell_var_len(rest);
            push_span(
                out,
                rest.get(..len).unwrap_or_default(),
                Role::SyntaxVariable,
            );
            idx = idx.saturating_add(len);
            continue;
        }
        if ch.is_ascii_digit() {
            let len = scan_number_len(rest);
            push_span(out, rest.get(..len).unwrap_or_default(), Role::SyntaxFlag);
            idx = idx.saturating_add(len);
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let len = scan_ident_len(rest);
            let word = rest.get(..len).unwrap_or_default();
            let next_char = rest.get(len..).and_then(|s| s.chars().next());
            let role = classify_code_ident(word, next_char, lang);
            push_span(out, word, role);
            idx = idx.saturating_add(len);
            continue;
        }
        if matches!(
            ch,
            '=' | '+' | '-' | '*' | '/' | '!' | '&' | '|' | '<' | '>'
        ) {
            let len = ch.len_utf8();
            push_span(
                out,
                rest.get(..len).unwrap_or_default(),
                Role::SyntaxOperator,
            );
            idx = idx.saturating_add(len);
            continue;
        }
        let len = ch.len_utf8();
        push_span(out, rest.get(..len).unwrap_or_default(), Role::Default);
        idx = idx.saturating_add(len);
    }
}

fn starts_line_comment(rest: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust | Lang::CStyle => rest.starts_with("//"),
        Lang::Shell | Lang::Python => rest.starts_with('#'),
        Lang::Sql => rest.starts_with("--"),
        _ => false,
    }
}

/// Distinguishes a Rust lifetime (`'a`, `'static`) from a char literal (`'x'`).
fn is_rust_lifetime(rest: &str, lang: Lang) -> bool {
    if lang != Lang::Rust || !rest.starts_with('\'') {
        return false;
    }
    let after = rest.get(1..).unwrap_or_default();
    let mut chars = after.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first == '\\' {
        return false;
    }
    let Some(second) = chars.next() else {
        return first.is_ascii_alphabetic() || first == '_';
    };
    second != '\'' && (first.is_ascii_alphabetic() || first == '_')
}

fn classify_code_ident(word: &str, next: Option<char>, lang: Lang) -> Role {
    if is_keyword(word, lang) {
        return Role::SyntaxVariable;
    }
    if matches!(
        word,
        "true" | "false" | "None" | "Some" | "Ok" | "Err" | "null" | "nil"
    ) {
        return Role::SyntaxFlag;
    }
    if is_builtin_type(word, lang)
        || word
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_uppercase())
            && word.chars().any(|ch| ch.is_ascii_lowercase())
    {
        return Role::SyntaxSubcommand;
    }
    if matches!(next, Some('(' | '!')) {
        return Role::SyntaxCommand;
    }
    Role::Default
}

const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "self", "static", "struct", "super", "trait", "type", "unsafe", "use", "where",
    "while",
];

const SHELL_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until", "case",
    "esac", "function", "local", "export", "return", "readonly", "set", "unset",
];

const PYTHON_KEYWORDS: &[&str] = &[
    "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda",
    "nonlocal", "not", "or", "pass", "raise", "return", "try", "while", "with", "yield", "end",
    "module", "do",
];

const C_STYLE_KEYWORDS: &[&str] = &[
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "enum",
    "export",
    "extends",
    "finally",
    "fn",
    "for",
    "from",
    "func",
    "function",
    "go",
    "if",
    "implements",
    "import",
    "in",
    "interface",
    "let",
    "new",
    "package",
    "private",
    "protected",
    "pub",
    "public",
    "return",
    "static",
    "struct",
    "switch",
    "throw",
    "try",
    "type",
    "typeof",
    "var",
    "void",
    "while",
];

const SQL_KEYWORDS: &[&str] = &[
    "SELECT", "FROM", "WHERE", "JOIN", "LEFT", "RIGHT", "INNER", "ON", "GROUP", "ORDER", "BY",
    "LIMIT", "INSERT", "INTO", "VALUES", "UPDATE", "SET", "DELETE", "CREATE", "TABLE", "INDEX",
    "AS", "AND", "OR", "NOT", "NULL", "PRIMARY", "KEY",
];

fn is_keyword(word: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust => RUST_KEYWORDS.contains(&word),
        Lang::Shell => SHELL_KEYWORDS.contains(&word),
        Lang::Python => PYTHON_KEYWORDS.contains(&word),
        Lang::CStyle => C_STYLE_KEYWORDS.contains(&word),
        Lang::Sql => SQL_KEYWORDS.contains(&word.to_ascii_uppercase().as_str()),
        _ => false,
    }
}

fn is_builtin_type(word: &str, lang: Lang) -> bool {
    match lang {
        Lang::Rust => matches!(
            word,
            "bool"
                | "char"
                | "str"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "f32"
                | "f64"
                | "Self"
        ),
        Lang::CStyle => matches!(
            word,
            "int"
                | "long"
                | "short"
                | "char"
                | "float"
                | "double"
                | "bool"
                | "boolean"
                | "string"
                | "number"
                | "any"
                | "unknown"
                | "never"
                | "error"
                | "byte"
                | "rune"
        ),
        _ => false,
    }
}

fn find_unquoted_sep(line: &str, seps: &[char]) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '#' | ';' => return None,
            _ if seps.contains(&ch) => return Some(idx),
            _ => {}
        }
    }
    None
}

fn scan_quoted_len(rest: &str, quote: char) -> usize {
    let mut escaped = false;
    let mut iter = rest.char_indices();
    let _ = iter.next();
    for (idx, ch) in iter {
        if escaped {
            escaped = false;
        } else if ch == '\\' && quote != '\'' {
            escaped = true;
        } else if ch == quote {
            return idx.saturating_add(ch.len_utf8());
        }
    }
    rest.len()
}

fn scan_number_len(rest: &str) -> usize {
    let mut len = 0_usize;
    for (idx, ch) in rest.char_indices() {
        if idx == 0 && ch == '-' {
            len = 1;
            continue;
        }
        if ch.is_ascii_hexdigit() || matches!(ch, '_' | '.' | 'x' | 'X' | 'b' | 'B' | 'o' | 'O') {
            len = idx.saturating_add(ch.len_utf8());
        } else {
            break;
        }
    }
    len.max(1)
}

fn scan_ident_len(rest: &str) -> usize {
    let mut len = 0_usize;
    for (idx, ch) in rest.char_indices() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            len = idx.saturating_add(ch.len_utf8());
        } else {
            break;
        }
    }
    len.max(1)
}

fn scan_shell_var_len(rest: &str) -> usize {
    let after = rest.get(1..).unwrap_or_default();
    if after.starts_with('{') {
        return after
            .find('}')
            .map_or(rest.len(), |end| end.saturating_add(2));
    }
    let name_len = after
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    name_len.saturating_add(1)
}

// ---------------------------------------------------------------------------
// Bounded, hardened Git inspection
// ---------------------------------------------------------------------------

/// Resolved Git repository root and cwd prefix relative to that root.
struct RepoInfo {
    toplevel: String,
    prefix: String,
}

/// Parsed branch header and changed paths from `git status --porcelain=v2 --branch -z`.
struct RepoStatus {
    branch: String,
    detached: bool,
    unborn: bool,
    ahead: u32,
    behind: u32,
    staged_count: usize,
    unstaged_count: usize,
    untracked_count: usize,
    unmerged_count: usize,
    changes: Vec<ChangedPath>,
}

/// Classification of one changed working-tree or index path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChangeKind {
    StagedOnly,
    UnstagedOnly,
    StagedAndUnstaged,
    Conflict,
    Untracked,
}

impl ChangeKind {
    const fn label(self) -> &'static str {
        match self {
            Self::StagedOnly => "staged",
            Self::UnstagedOnly => "modified",
            Self::StagedAndUnstaged => "staged+modified",
            Self::Conflict => "conflict",
            Self::Untracked => "untracked",
        }
    }
}

/// Shared read-only discovery context for one [`git`] invocation.
struct GitCtx<'a> {
    repo: &'a RepoInfo,
    status: &'a RepoStatus,
    git: &'a GitRunner,
}

/// One changed path reported by `git status`.
struct ChangedPath {
    repo_path: String,
    orig_path: Option<String>,
    is_rename: bool,
    kind: ChangeKind,
}

/// One local branch entry from `git for-each-ref`.
struct BranchSummary {
    is_current: bool,
    in_other_worktree: bool,
    safe_ref: bool,
    name: String,
    display_name: String,
    short_hash: String,
    rel_date: String,
    upstream: String,
    track: String,
    subject: String,
}

/// One remote-tracking branch entry from `git for-each-ref refs/remotes`.
struct RemoteBranchSummary {
    full_name: String,
    short_branch: String,
    short_hash: String,
    rel_date: String,
    subject: String,
}

/// One commit entry from `git log`.
struct CommitSummary {
    short_hash: String,
    date: String,
    subject: String,
}

/// Result of one bounded hardened `git` invocation.
enum GitOutput {
    Ok(Vec<u8>),
    Overflow,
    Failed,
}

/// The `git` used for one discovery, with its environment and time budget.
struct GitRunner {
    program: PathBuf,
    /// Live `$PATH` without entries the repository could control.
    child_path: OsString,
    started: Instant,
    cancel: CancelToken,
}

impl GitRunner {
    /// Finds the first trusted `git` on the live `$PATH` for a query about
    /// `cwd`, never one planted in the repository around it.
    fn locate(shared_path: &SharedPath, cwd: &Path) -> Option<Self> {
        let snapshot = shared_path.snapshot();
        Some(Self {
            program: resolve_trusted_tool("git", &snapshot, Some(cwd))?,
            child_path: trusted_child_path(&snapshot, Some(cwd)),
            started: Instant::now(),
            cancel: CancelToken::new(),
        })
    }
}

fn remaining_budget(started: Instant) -> Option<Duration> {
    let left = GIT_TOTAL_BUDGET.saturating_sub(started.elapsed());
    (!left.is_zero()).then(|| left.min(GIT_CALL_TIMEOUT))
}

fn run_git(dir: &str, subcommand: &[&str], max_bytes: usize, git: &GitRunner) -> GitOutput {
    let Some(timeout) = remaining_budget(git.started) else {
        return GitOutput::Failed;
    };
    let mut args = Vec::with_capacity(
        4_usize
            .saturating_add(SAFE_GIT_CONFIG.len())
            .saturating_add(subcommand.len()),
    );
    args.push("-C");
    args.push(dir);
    args.extend_from_slice(SAFE_GIT_CONFIG);
    args.push("--no-pager");
    args.push("--no-optional-locks");
    args.extend_from_slice(subcommand);

    let output = BoundedCommand::new(git.program.as_os_str(), &args, timeout, max_bytes)
        .env(GIT_ENV)
        .path(Some(&git.child_path))
        .output(&git.cancel);
    match output {
        Ok(out) if out.status.success() => GitOutput::Ok(out.stdout),
        Err(zdeck_core::QueryError::OutputLimit) => GitOutput::Overflow,
        Ok(_) | Err(_) => GitOutput::Failed,
    }
}

fn resolve_repo(cwd: &str, git: &GitRunner) -> Option<RepoInfo> {
    let GitOutput::Ok(bytes) = run_git(
        cwd,
        &["rev-parse", "--show-toplevel", "--show-prefix"],
        MAX_GIT_STDOUT_BYTES,
        git,
    ) else {
        return None;
    };
    let text = String::from_utf8(bytes).ok()?;
    let mut lines = text.lines();
    let toplevel = lines.next()?.trim_end_matches(['\r', '\n']).to_owned();
    if toplevel.is_empty() {
        return None;
    }
    let prefix = lines
        .next()
        .unwrap_or_default()
        .trim_end_matches(['\r', '\n'])
        .to_owned();
    Some(RepoInfo { toplevel, prefix })
}

fn fetch_status(toplevel: &str, git: &GitRunner) -> Option<RepoStatus> {
    let GitOutput::Ok(bytes) = run_git(
        toplevel,
        &["status", "--porcelain=v2", "--branch", "-z"],
        MAX_GIT_STDOUT_BYTES,
        git,
    ) else {
        return None;
    };
    Some(parse_porcelain_v2_z(&bytes))
}

/// Parses `git status --porcelain=v2 --branch -z` NUL-delimited output.
fn parse_porcelain_v2_z(bytes: &[u8]) -> RepoStatus {
    let mut status = RepoStatus {
        branch: String::new(),
        detached: false,
        unborn: false,
        ahead: 0,
        behind: 0,
        staged_count: 0,
        unstaged_count: 0,
        untracked_count: 0,
        unmerged_count: 0,
        changes: Vec::new(),
    };
    let mut oid: Option<String> = None;
    let mut records = bytes.split(|&b| b == 0);

    while let Some(raw) = records.next() {
        if raw.is_empty() {
            continue;
        }
        let Ok(record) = std::str::from_utf8(raw) else {
            // Skip non-UTF-8 path; if this was a rename record (`2 `), also skip its origPath.
            if raw.starts_with(b"2 ") {
                let _ = records.next();
            }
            continue;
        };

        if let Some(header) = record.strip_prefix("# ") {
            parse_branch_header(header, &mut status, &mut oid);
        } else if let Some(rest) = record.strip_prefix("1 ") {
            let mut fields = rest.splitn(8, ' ');
            let xy = fields.next().unwrap_or("..");
            if let Some(path) = fields.nth(6) {
                record_xy_change(&mut status, xy, path, None);
            }
        } else if let Some(rest) = record.strip_prefix("2 ") {
            let orig = records
                .next()
                .and_then(|b| std::str::from_utf8(b).ok())
                .map(str::to_owned);
            let mut fields = rest.splitn(9, ' ');
            let xy = fields.next().unwrap_or("..");
            if let Some(path) = fields.nth(7) {
                record_xy_change(&mut status, xy, path, orig);
            }
        } else if let Some(rest) = record.strip_prefix("u ") {
            let mut fields = rest.splitn(10, ' ');
            if let Some(path) = fields.nth(9) {
                status.unmerged_count = status.unmerged_count.saturating_add(1);
                status.changes.push(ChangedPath {
                    repo_path: path.to_owned(),
                    orig_path: None,
                    is_rename: false,
                    kind: ChangeKind::Conflict,
                });
            }
        } else if let Some(path) = record.strip_prefix("? ") {
            status.untracked_count = status.untracked_count.saturating_add(1);
            status.changes.push(ChangedPath {
                repo_path: path.to_owned(),
                orig_path: None,
                is_rename: false,
                kind: ChangeKind::Untracked,
            });
        }
    }

    if status.detached {
        status.branch = oid.as_deref().map_or_else(
            || String::from("HEAD"),
            |value| value.get(..7).unwrap_or(value).to_owned(),
        );
    } else if status.branch.is_empty() {
        status.branch = String::from("HEAD");
    }

    status
}

fn parse_branch_header(header: &str, status: &mut RepoStatus, oid: &mut Option<String>) {
    if let Some(head) = header.strip_prefix("branch.head ") {
        if head == "(detached)" {
            status.detached = true;
        } else {
            status.branch = sanitize_line(head);
        }
    } else if let Some(value) = header.strip_prefix("branch.oid ") {
        if value == "(initial)" {
            status.unborn = true;
        } else {
            *oid = Some(sanitize_line(value));
        }
    } else if let Some(ab) = header.strip_prefix("branch.ab ") {
        let mut parts = ab.split_whitespace();
        status.ahead = parts
            .next()
            .and_then(|part| part.strip_prefix('+'))
            .and_then(|part| part.parse().ok())
            .unwrap_or(0);
        status.behind = parts
            .next()
            .and_then(|part| part.strip_prefix('-'))
            .and_then(|part| part.parse().ok())
            .unwrap_or(0);
    }
}

fn record_xy_change(status: &mut RepoStatus, xy: &str, path: &str, orig_path: Option<String>) {
    let mut chars = xy.chars();
    let index = chars.next().unwrap_or('.');
    let worktree = chars.next().unwrap_or('.');
    let staged = index != '.';
    let unstaged = worktree != '.';
    if staged {
        status.staged_count = status.staged_count.saturating_add(1);
    }
    if unstaged {
        status.unstaged_count = status.unstaged_count.saturating_add(1);
    }
    let kind = match (staged, unstaged) {
        (true, true) => ChangeKind::StagedAndUnstaged,
        (true, false) => ChangeKind::StagedOnly,
        (false, _) => ChangeKind::UnstagedOnly,
    };
    status.changes.push(ChangedPath {
        repo_path: path.to_owned(),
        orig_path,
        is_rename: index == 'R',
        kind,
    });
}

fn format_branch_label(status: &RepoStatus) -> String {
    let mut label = if status.detached {
        format!("detached@{}", status.branch)
    } else {
        status.branch.clone()
    };
    if status.ahead > 0 || status.behind > 0 {
        let _ = write!(label, " (+{} -{})", status.ahead, status.behind);
    }
    label
}

fn format_changes_summary(status: &RepoStatus) -> String {
    let branch = format_branch_label(status);
    let mut parts = Vec::new();
    if status.staged_count > 0 {
        parts.push(format!("{} staged", status.staged_count));
    }
    if status.unstaged_count > 0 {
        parts.push(format!("{} modified", status.unstaged_count));
    }
    if status.unmerged_count > 0 {
        parts.push(format!("{} conflict", status.unmerged_count));
    }
    if status.untracked_count > 0 {
        parts.push(format!("{} untracked", status.untracked_count));
    }
    if parts.is_empty() {
        format!("{branch} · clean")
    } else {
        format!("{branch} · {}", parts.join(", "))
    }
}

fn push_unique_task(tasks: &mut Vec<ProjectTask>, seen: &mut BTreeSet<String>, task: ProjectTask) {
    if tasks.len() < MAX_GIT_TASKS && seen.insert(task.command.clone()) {
        tasks.push(task);
    }
}

fn make_git_task(
    command: String,
    description: &str,
    source: String,
    script: String,
) -> ProjectTask {
    ProjectTask {
        workspace: None,
        command,
        description: Some(clip_chars(description, MAX_DESCRIPTION_CHARS)),
        preview: Some(TaskPreview {
            source,
            hidden_risk: None,
            script,
        }),
    }
}

fn push_change_summary_tasks(
    ctx: &GitCtx<'_>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let summary = format_changes_summary(ctx.status);
    let overview = (ctx.status.unstaged_count > 0 || ctx.status.unmerged_count > 0)
        .then(|| build_status_overview(ctx));
    let staged_preview = (ctx.status.staged_count > 0).then(|| {
        fetch_diff_preview(
            &ctx.repo.toplevel,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--staged",
                "--stat",
            ],
            ctx.git,
            "staged changes",
        )
    });

    if ctx.status.unstaged_count > 0
        && let Some(ref script) = overview
    {
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                String::from("git add -p"),
                &format!("Stage hunks interactively · {summary}"),
                String::from("git add -p"),
                script.clone(),
            ),
        );
    }
    if ctx.status.staged_count > 0
        && !ctx.status.unborn
        && let Some(ref script) = staged_preview
    {
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                String::from("git restore --staged -p"),
                &format!("Unstage hunks interactively · {summary}"),
                String::from("git restore --staged -p"),
                script.clone(),
            ),
        );
    }
    if let Some(script) = overview {
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                String::from("git diff"),
                &summary,
                String::from("git status"),
                script,
            ),
        );
    }
    if let Some(script) = staged_preview {
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                String::from("git diff --staged"),
                &format!("Staged changes · {summary}"),
                String::from("git diff --staged"),
                script,
            ),
        );
    }
}

fn build_status_overview(ctx: &GitCtx<'_>) -> String {
    let mut lines = Vec::new();
    lines.push(format!("branch: {}", format_changes_summary(ctx.status)));
    for change in ctx.status.changes.iter().take(MAX_CHANGED_PATHS) {
        let display = sanitize_line(&relative_to_prefix(&ctx.repo.prefix, &change.repo_path));
        if !display.is_empty() {
            lines.push(format!("  {:<15} {display}", change.kind.label()));
        }
    }
    if ctx.status.changes.len() > MAX_CHANGED_PATHS {
        lines.push(String::from(PREVIEW_LIMIT_REACHED));
    } else if let GitOutput::Ok(bytes) = run_git(
        &ctx.repo.toplevel,
        &["diff", "--no-ext-diff", "--no-textconv", "--stat"],
        MAX_DIFF_STDOUT_BYTES,
        ctx.git,
    ) {
        let stat = sanitize_bounded_text(&String::from_utf8_lossy(&bytes), 20, 1024);
        if !stat.is_empty() {
            lines.push(String::new());
            lines.push(stat);
        }
    }
    sanitize_bounded_text(&lines.join("\n"), MAX_DIFF_LINES, MAX_DIFF_BYTES)
}

/// Resolved path strings and sensitivity flag for one changed path.
struct PathActionContext<'a> {
    change: &'a ChangedPath,
    cwd_path: String,
    pathspec: String,
    display_path: String,
    repo_pathspec: String,
    branch: &'a str,
    sensitive: bool,
}

fn push_path_action_tasks(
    ctx: &GitCtx<'_>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let branch = format_branch_label(ctx.status);
    for change in ctx.status.changes.iter().take(MAX_CHANGED_PATHS) {
        let cwd_path = relative_to_prefix(&ctx.repo.prefix, &change.repo_path);
        let Some(pathspec) = quote_literal_pathspec(&cwd_path) else {
            continue;
        };
        let display_path = sanitize_line(&cwd_path);
        let sensitive = is_sensitive_path(&change.repo_path)
            || change.orig_path.as_deref().is_some_and(is_sensitive_path);
        let path_ctx = PathActionContext {
            change,
            cwd_path,
            pathspec,
            display_path,
            repo_pathspec: format!(":(literal){}", change.repo_path),
            branch: &branch,
            sensitive,
        };

        match change.kind {
            ChangeKind::UnstagedOnly => push_unstaged_path_tasks(ctx, &path_ctx, seen, tasks),
            ChangeKind::StagedOnly => push_staged_path_tasks(ctx, &path_ctx, seen, tasks),
            ChangeKind::StagedAndUnstaged => {
                push_staged_and_unstaged_path_tasks(ctx, &path_ctx, seen, tasks);
            }
            ChangeKind::Untracked => push_untracked_path_tasks(ctx, &path_ctx, seen, tasks),
            ChangeKind::Conflict => push_conflict_path_tasks(ctx, &path_ctx, seen, tasks),
        }
    }
}

fn path_diff_detail(change: &ChangedPath, branch: &str) -> String {
    change.orig_path.as_deref().map_or_else(
        || format!("{} · {branch}", change.kind.label()),
        |orig| {
            format!(
                "{} (from {}) · {branch}",
                change.kind.label(),
                sanitize_line(orig)
            )
        },
    )
}

fn unstage_path_command(ctx: &GitCtx<'_>, path_ctx: &PathActionContext<'_>) -> String {
    if ctx.status.unborn {
        return format!("git rm --cached -- {}", path_ctx.pathspec);
    }
    if path_ctx.change.is_rename
        && let Some(orig) = path_ctx.change.orig_path.as_deref()
        && let Some(orig_spec) = quote_literal_pathspec(&relative_to_prefix(&ctx.repo.prefix, orig))
    {
        return format!("git restore --staged -- {orig_spec} {}", path_ctx.pathspec);
    }
    format!("git restore --staged -- {}", path_ctx.pathspec)
}

fn unstage_description(path_ctx: &PathActionContext<'_>) -> String {
    if path_ctx.change.is_rename
        && let Some(orig) = path_ctx.change.orig_path.as_deref()
    {
        return format!(
            "Unstage rename (from {}) · {} · {}",
            sanitize_line(orig),
            path_ctx.display_path,
            path_ctx.branch
        );
    }
    format!(
        "Unstage file · {} · {}",
        path_ctx.display_path, path_ctx.branch
    )
}

fn fetch_path_diff_or_hidden(
    ctx: &GitCtx<'_>,
    path_ctx: &PathActionContext<'_>,
    scope_arg: Option<&str>,
    fallback: &str,
) -> String {
    if path_ctx.sensitive {
        return String::from(HIDDEN_DIFF);
    }
    let mut args = vec!["diff", "--no-ext-diff", "--no-textconv"];
    if let Some(scope) = scope_arg {
        args.push(scope);
    }
    args.push("--");
    args.push(&path_ctx.repo_pathspec);
    fetch_diff_preview(&ctx.repo.toplevel, &args, ctx.git, fallback)
}

fn push_unstaged_path_tasks(
    ctx: &GitCtx<'_>,
    path_ctx: &PathActionContext<'_>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let preview = fetch_path_diff_or_hidden(ctx, path_ctx, None, "modified file (no text diff)");
    if !path_ctx.sensitive {
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git add -p -- {}", path_ctx.pathspec),
                &format!(
                    "Stage hunks · {} · {}",
                    path_ctx.display_path, path_ctx.branch
                ),
                format!("git add -p · {}", path_ctx.display_path),
                preview.clone(),
            ),
        );
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git add -- {}", path_ctx.pathspec),
                &format!(
                    "Stage file · {} · {}",
                    path_ctx.display_path, path_ctx.branch
                ),
                format!("git add · {}", path_ctx.display_path),
                preview.clone(),
            ),
        );
    }
    push_unique_task(
        tasks,
        seen,
        make_git_task(
            format!("git diff -- {}", path_ctx.pathspec),
            &path_diff_detail(path_ctx.change, path_ctx.branch),
            path_ctx.display_path.clone(),
            preview,
        ),
    );
}

fn push_staged_path_tasks(
    ctx: &GitCtx<'_>,
    path_ctx: &PathActionContext<'_>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let preview = fetch_path_diff_or_hidden(
        ctx,
        path_ctx,
        Some("--staged"),
        "staged file (no text diff)",
    );
    push_unique_task(
        tasks,
        seen,
        make_git_task(
            unstage_path_command(ctx, path_ctx),
            &unstage_description(path_ctx),
            format!("unstage · {}", path_ctx.display_path),
            preview.clone(),
        ),
    );
    push_unique_task(
        tasks,
        seen,
        make_git_task(
            format!("git diff --staged -- {}", path_ctx.pathspec),
            &path_diff_detail(path_ctx.change, path_ctx.branch),
            path_ctx.display_path.clone(),
            preview,
        ),
    );
}

fn push_staged_and_unstaged_path_tasks(
    ctx: &GitCtx<'_>,
    path_ctx: &PathActionContext<'_>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let unstaged_preview =
        fetch_path_diff_or_hidden(ctx, path_ctx, None, "modified file (no text diff)");
    let staged_preview = fetch_path_diff_or_hidden(
        ctx,
        path_ctx,
        Some("--staged"),
        "staged file (no text diff)",
    );
    let head_preview = if ctx.status.unborn {
        staged_preview.clone()
    } else {
        fetch_path_diff_or_hidden(ctx, path_ctx, Some("HEAD"), "changed file (no text diff)")
    };

    if !path_ctx.sensitive {
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git add -p -- {}", path_ctx.pathspec),
                &format!(
                    "Stage hunks · {} · {}",
                    path_ctx.display_path, path_ctx.branch
                ),
                format!("git add -p · {}", path_ctx.display_path),
                unstaged_preview.clone(),
            ),
        );
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git add -- {}", path_ctx.pathspec),
                &format!(
                    "Stage file · {} · {}",
                    path_ctx.display_path, path_ctx.branch
                ),
                format!("git add · {}", path_ctx.display_path),
                unstaged_preview,
            ),
        );
    }
    push_unique_task(
        tasks,
        seen,
        make_git_task(
            unstage_path_command(ctx, path_ctx),
            &unstage_description(path_ctx),
            format!("unstage · {}", path_ctx.display_path),
            staged_preview,
        ),
    );
    let diff_cmd = if ctx.status.unborn {
        format!("git diff --staged -- {}", path_ctx.pathspec)
    } else {
        format!("git diff HEAD -- {}", path_ctx.pathspec)
    };
    push_unique_task(
        tasks,
        seen,
        make_git_task(
            diff_cmd,
            &path_diff_detail(path_ctx.change, path_ctx.branch),
            path_ctx.display_path.clone(),
            head_preview,
        ),
    );
}

fn push_untracked_path_tasks(
    ctx: &GitCtx<'_>,
    path_ctx: &PathActionContext<'_>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let preview = if path_ctx.sensitive {
        String::from(HIDDEN_DIFF)
    } else {
        build_untracked_preview(&ctx.repo.toplevel, &path_ctx.change.repo_path)
    };
    if !path_ctx.sensitive {
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git add -- {}", path_ctx.pathspec),
                &format!(
                    "Stage untracked · {} · {}",
                    path_ctx.display_path, path_ctx.branch
                ),
                format!("git add · {}", path_ctx.display_path),
                preview.clone(),
            ),
        );
    }
    if let Some(plain_quoted) = quote_literal_word(&path_ctx.cwd_path) {
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git diff --no-index -- /dev/null {plain_quoted}"),
                &path_diff_detail(path_ctx.change, path_ctx.branch),
                path_ctx.display_path.clone(),
                preview,
            ),
        );
    }
}

fn push_conflict_path_tasks(
    ctx: &GitCtx<'_>,
    path_ctx: &PathActionContext<'_>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let preview = fetch_path_diff_or_hidden(ctx, path_ctx, None, "conflict file (no text diff)");
    push_unique_task(
        tasks,
        seen,
        make_git_task(
            format!("git diff -- {}", path_ctx.pathspec),
            &path_diff_detail(path_ctx.change, path_ctx.branch),
            path_ctx.display_path.clone(),
            preview.clone(),
        ),
    );
    if !path_ctx.sensitive {
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git add -- {}", path_ctx.pathspec),
                &format!(
                    "Mark conflict resolved (stage) · {} · {}",
                    path_ctx.display_path, path_ctx.branch
                ),
                format!("git add · {}", path_ctx.display_path),
                preview,
            ),
        );
    }
}

/// Runs a bounded `git diff` / `git show` command and sanitizes its output.
fn fetch_diff_preview(
    toplevel: &str,
    subcommand: &[&str],
    git: &GitRunner,
    empty_fallback: &str,
) -> String {
    match run_git(toplevel, subcommand, MAX_DIFF_STDOUT_BYTES, git) {
        GitOutput::Ok(bytes) => {
            if looks_binary(&bytes) {
                return String::from("[binary diff omitted]");
            }
            let raw = String::from_utf8_lossy(&bytes);
            let sanitized = sanitize_bounded_text(&raw, MAX_DIFF_LINES, MAX_DIFF_BYTES);
            if sanitized.is_empty() {
                empty_fallback.to_owned()
            } else {
                sanitized
            }
        }
        GitOutput::Overflow => format!("[diff too large to preview]\n{PREVIEW_LIMIT_REACHED}"),
        GitOutput::Failed => empty_fallback.to_owned(),
    }
}

/// Builds a bounded `+`-prefixed diff preview for an untracked file without
/// invoking `git diff --no-index` (which would follow symlinks or block on FIFOs).
fn build_untracked_preview(toplevel: &str, repo_path: &str) -> String {
    if repo_path.ends_with('/') {
        return String::from("[untracked directory]");
    }
    let Some(components) = validate_relative_path(repo_path) else {
        return String::from("[untracked file preview unavailable]");
    };
    let Some(snapshot) = read_safe_text_file(toplevel, &components) else {
        return String::from("[binary, symlink, or oversized untracked file]");
    };
    if snapshot.text.is_empty() {
        return String::from("+++ (empty untracked file)");
    }
    let mut lines = Vec::new();
    lines.push(format!("+++ {}", sanitize_line(repo_path)));
    let mut in_pem = false;
    let mut bytes_used = lines.first().map_or(0, String::len);
    let mut truncated = snapshot.truncated;

    for raw in snapshot.text.lines() {
        if lines.len().saturating_add(1) >= MAX_DIFF_LINES {
            truncated = true;
            break;
        }
        let clean = sanitize_line(raw);
        let formatted = if check_pem_and_secret(raw, &clean, &mut in_pem) {
            format!("+{HIDDEN_LINE}")
        } else {
            format!("+{}", clip_chars(&clean, MAX_LINE_CHARS))
        };
        let next_bytes = bytes_used.saturating_add(formatted.len()).saturating_add(1);
        if next_bytes > MAX_DIFF_BYTES {
            truncated = true;
            break;
        }
        bytes_used = next_bytes;
        lines.push(formatted);
    }

    if truncated {
        lines.push(String::from(PREVIEW_LIMIT_REACHED));
    }
    lines.join("\n")
}

fn push_branch_tasks(ctx: &GitCtx<'_>, seen: &mut BTreeSet<String>, tasks: &mut Vec<ProjectTask>) {
    let branches = fetch_recent_branches(&ctx.repo.toplevel, ctx.git);
    let merged = if ctx.status.unborn {
        BTreeSet::new()
    } else {
        fetch_merged_branches(&ctx.repo.toplevel, ctx.git)
    };
    let previous = if ctx.status.unborn {
        None
    } else {
        fetch_previous_branch(ctx, &branches)
    };
    let remotes = fetch_untracked_remote_branches(ctx, &branches);

    let overview = format_branch_overview(&branches, &merged);
    if !branches.is_empty() {
        let names: Vec<&str> = branches
            .iter()
            .take(4)
            .map(|b| b.display_name.as_str())
            .collect();
        let more = if branches.len() > 4 { " …" } else { "" };
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                String::from("git log --oneline --decorate --graph -n 15 --branches"),
                &format!(
                    "Recent branches ({}): {}{more}",
                    branches.len(),
                    names.join(", ")
                ),
                String::from("git branches"),
                overview.clone(),
            ),
        );
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                String::from("git branch -vv"),
                &format!("List local branches with upstreams ({})", branches.len()),
                String::from("git branch -vv"),
                overview.clone(),
            ),
        );
    }

    let mut log_cache: BTreeMap<String, String> = BTreeMap::new();
    push_previous_branch_task(
        ctx,
        previous.as_deref(),
        &branches,
        &mut log_cache,
        seen,
        tasks,
    );
    push_local_branch_tasks(ctx, &branches, &merged, &mut log_cache, seen, tasks);
    push_branch_create_rename_tasks(ctx, &overview, seen, tasks);
    push_remote_track_tasks(ctx, &remotes, seen, tasks);
    push_merged_delete_tasks(ctx, &branches, &merged, &mut log_cache, seen, tasks);
}

fn format_branch_overview(branches: &[BranchSummary], merged: &BTreeSet<String>) -> String {
    let mut lines = Vec::with_capacity(branches.len());
    for branch in branches {
        let marker = if branch.is_current {
            '*'
        } else if branch.in_other_worktree {
            '+'
        } else {
            ' '
        };
        let mut meta = String::new();
        if !branch.upstream.is_empty() {
            if branch.track.is_empty() {
                let _ = write!(meta, " [{}]", branch.upstream);
            } else {
                let _ = write!(meta, " [{}: {}]", branch.upstream, branch.track);
            }
        }
        if !branch.is_current && merged.contains(&branch.name) {
            meta.push_str(" [merged]");
        }
        if branch.in_other_worktree {
            meta.push_str(" [worktree]");
        }
        let subject = safe_commit_subject(&branch.subject);
        lines.push(format!(
            "{marker} {}  {}  ({}){meta}  {subject}",
            branch.display_name, branch.short_hash, branch.rel_date
        ));
    }
    sanitize_bounded_text(&lines.join("\n"), MAX_DIFF_LINES, MAX_DIFF_BYTES)
}

const fn has_dirty_worktree(status: &RepoStatus) -> bool {
    status.staged_count > 0 || status.unstaged_count > 0 || status.unmerged_count > 0
}

fn build_switch_preview(ctx: &GitCtx<'_>, header: &str, log_preview: &str) -> String {
    let mut parts = Vec::new();
    if !header.is_empty() {
        parts.push(header.to_owned());
    }
    if has_dirty_worktree(ctx.status) {
        parts.push(String::from(
            "Note: working tree has uncommitted changes (git switch refuses on conflict).",
        ));
    }
    if !parts.is_empty() {
        parts.push(String::new());
    }
    parts.push(log_preview.to_owned());
    sanitize_bounded_text(&parts.join("\n"), MAX_DIFF_LINES, MAX_DIFF_BYTES)
}

fn cached_local_branch_log(
    ctx: &GitCtx<'_>,
    branch: &BranchSummary,
    cache: &mut BTreeMap<String, String>,
) -> String {
    if let Some(existing) = cache.get(&branch.name) {
        return existing.clone();
    }
    let subject = safe_commit_subject(&branch.subject);
    let fallback = format!("{} ({}) {subject}", branch.short_hash, branch.rel_date);
    let full_ref = format!("refs/heads/{}", branch.name);
    let log = fetch_ref_log_preview(&ctx.repo.toplevel, &full_ref, &fallback, ctx.git);
    cache.insert(branch.name.clone(), log.clone());
    log
}

fn push_previous_branch_task(
    ctx: &GitCtx<'_>,
    previous: Option<&str>,
    branches: &[BranchSummary],
    log_cache: &mut BTreeMap<String, String>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let Some(prev_name) = previous else {
        return;
    };
    let log_preview = branches.iter().find(|b| b.name == prev_name).map_or_else(
        || {
            let full_ref = format!("refs/heads/{prev_name}");
            fetch_ref_log_preview(&ctx.repo.toplevel, &full_ref, prev_name, ctx.git)
        },
        |branch| cached_local_branch_log(ctx, branch, log_cache),
    );
    let preview = build_switch_preview(ctx, &format!("Previous branch: {prev_name}"), &log_preview);
    push_unique_task(
        tasks,
        seen,
        make_git_task(
            String::from("git switch -"),
            &format!("Switch to previous branch ({prev_name})"),
            format!("git switch - ({prev_name})"),
            preview,
        ),
    );
}

fn push_local_branch_tasks(
    ctx: &GitCtx<'_>,
    branches: &[BranchSummary],
    merged: &BTreeSet<String>,
    log_cache: &mut BTreeMap<String, String>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let mut emitted = 0_usize;
    for branch in branches {
        if emitted >= MAX_BRANCH_TASKS {
            break;
        }
        if branch.is_current || !branch.safe_ref {
            continue;
        }
        let Some(quoted) = quote_literal_word(&branch.name) else {
            continue;
        };
        let subject = safe_commit_subject(&branch.subject);
        let log_preview = cached_local_branch_log(ctx, branch, log_cache);

        if !branch.in_other_worktree {
            let mut header_bits = Vec::new();
            if !branch.upstream.is_empty() {
                if branch.track.is_empty() {
                    header_bits.push(format!("tracks {}", branch.upstream));
                } else {
                    header_bits.push(format!("tracks {} ({})", branch.upstream, branch.track));
                }
            }
            if merged.contains(&branch.name) {
                header_bits.push(String::from("merged into HEAD"));
            }
            let switch_preview = build_switch_preview(ctx, &header_bits.join(" · "), &log_preview);
            let track_note = if branch.track.is_empty() {
                String::new()
            } else {
                format!(" · {}", branch.track)
            };
            push_unique_task(
                tasks,
                seen,
                make_git_task(
                    format!("git switch -- {quoted}"),
                    &format!(
                        "Switch to {} · {}{track_note} · {subject}",
                        branch.display_name, branch.rel_date
                    ),
                    format!("git switch {}", branch.display_name),
                    switch_preview,
                ),
            );
        }

        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git log --oneline -n 10 {quoted} --"),
                &format!(
                    "Branch {} · {} · {subject}",
                    branch.display_name, branch.rel_date
                ),
                branch.display_name.clone(),
                log_preview,
            ),
        );
        emitted = emitted.saturating_add(1);
    }
}

fn push_branch_create_rename_tasks(
    ctx: &GitCtx<'_>,
    overview: &str,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let current_label = format_branch_label(ctx.status);

    // Create a new branch from HEAD (trailing space so Enter places cursor ready to type).
    let mut create_lines = vec![
        format!("Base: {current_label}"),
        String::from("Type a new branch name after `git switch -c ` and press Enter."),
        String::from("Submitting without a name exits safely without creating a branch."),
    ];
    if !overview.is_empty() {
        create_lines.push(String::new());
        create_lines.push(overview.to_owned());
    }
    push_unique_task(
        tasks,
        seen,
        make_git_task(
            String::from("git switch -c "),
            &format!("Create branch from {current_label} · type new name"),
            String::from("git switch -c"),
            sanitize_bounded_text(&create_lines.join("\n"), MAX_DIFF_LINES, MAX_DIFF_BYTES),
        ),
    );

    // Rename the current branch when on a named branch (not detached HEAD).
    if !ctx.status.detached && !ctx.status.branch.is_empty() {
        let rename_script = format!(
            "Current branch: {}\nType the new branch name after `git branch -m ` and press Enter.\nSubmitting without a name exits safely without renaming.",
            ctx.status.branch
        );
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                String::from("git branch -m "),
                &format!("Rename branch {} · type new name", ctx.status.branch),
                String::from("git branch -m"),
                rename_script,
            ),
        );
    }
}

fn push_remote_track_tasks(
    ctx: &GitCtx<'_>,
    remotes: &[RemoteBranchSummary],
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    for remote in remotes.iter().take(MAX_REMOTE_TRACK_TASKS) {
        let Some(quoted) = quote_literal_word(&remote.full_name) else {
            continue;
        };
        let subject = safe_commit_subject(&remote.subject);
        let fallback = format!("{} ({}) {subject}", remote.short_hash, remote.rel_date);
        let full_ref = format!("refs/remotes/{}", remote.full_name);
        let log_preview = fetch_ref_log_preview(&ctx.repo.toplevel, &full_ref, &fallback, ctx.git);
        let preview = build_switch_preview(
            ctx,
            &format!(
                "Creates local branch {} tracking {}",
                remote.short_branch, remote.full_name
            ),
            &log_preview,
        );
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git switch --track -- {quoted}"),
                &format!(
                    "Track remote {} · {} · {subject}",
                    remote.full_name, remote.rel_date
                ),
                format!("git switch --track {}", remote.full_name),
                preview,
            ),
        );
    }
}

fn push_merged_delete_tasks(
    ctx: &GitCtx<'_>,
    branches: &[BranchSummary],
    merged: &BTreeSet<String>,
    log_cache: &mut BTreeMap<String, String>,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let current_label = format_branch_label(ctx.status);
    let mut deleted_offered = 0_usize;
    for branch in branches {
        if deleted_offered >= MAX_MERGED_DELETE_TASKS {
            break;
        }
        if branch.is_current
            || branch.in_other_worktree
            || !branch.safe_ref
            || is_protected_branch(&branch.name)
            || !merged.contains(&branch.name)
        {
            continue;
        }
        let Some(quoted) = quote_literal_word(&branch.name) else {
            continue;
        };
        let log_preview = cached_local_branch_log(ctx, branch, log_cache);
        let script = sanitize_bounded_text(
            &format!(
                "Safe delete (-d): {} is already merged into {current_label}.\n\n{log_preview}",
                branch.display_name
            ),
            MAX_DIFF_LINES,
            MAX_DIFF_BYTES,
        );
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                format!("git branch -d -- {quoted}"),
                &format!(
                    "Delete merged branch {} · merged into {current_label}",
                    branch.display_name
                ),
                format!("git branch -d {}", branch.display_name),
                script,
            ),
        );
        deleted_offered = deleted_offered.saturating_add(1);
    }
}

fn fetch_recent_branches(toplevel: &str, git: &GitRunner) -> Vec<BranchSummary> {
    let count_arg = format!("--count={MAX_RECENT_BRANCHES}");
    let GitOutput::Ok(bytes) = run_git(
        toplevel,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            &count_arg,
            "--format=%(HEAD)%1f%(refname:short)%1f%(objectname:short)%1f%(committerdate:relative)%1f%(upstream:short)%1f%(upstream:track,nobracket)%1f%(worktreepath)%1f%(contents:subject)",
            "refs/heads",
        ],
        MAX_GIT_STDOUT_BYTES,
        git,
    ) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\u{1f}');
        let head = parts.next().unwrap_or_default();
        let raw_name = parts.next().unwrap_or_default();
        let short_hash = sanitize_line(parts.next().unwrap_or_default());
        let rel_date = sanitize_line(parts.next().unwrap_or_default());
        let upstream = sanitize_line(parts.next().unwrap_or_default());
        let track = sanitize_line(parts.next().unwrap_or_default());
        let worktree = parts.next().unwrap_or_default().trim();
        let subject = sanitize_line(parts.next().unwrap_or_default());
        let display_name = sanitize_line(raw_name);
        if display_name.is_empty() {
            continue;
        }
        let is_current = head.trim() == "*";
        out.push(BranchSummary {
            is_current,
            in_other_worktree: !is_current && !worktree.is_empty(),
            safe_ref: is_safe_git_ref(raw_name),
            name: raw_name.to_owned(),
            display_name,
            short_hash,
            rel_date,
            upstream,
            track,
            subject,
        });
    }
    out
}

fn fetch_merged_branches(toplevel: &str, git: &GitRunner) -> BTreeSet<String> {
    let GitOutput::Ok(bytes) = run_git(
        toplevel,
        &[
            "for-each-ref",
            "--merged",
            "HEAD",
            "--format=%(refname:short)",
            "refs/heads",
        ],
        MAX_GIT_STDOUT_BYTES,
        git,
    ) else {
        return BTreeSet::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    text.lines()
        .map(|line| line.trim_end_matches(['\r', '\n']))
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

fn fetch_previous_branch(ctx: &GitCtx<'_>, branches: &[BranchSummary]) -> Option<String> {
    let GitOutput::Ok(bytes) = run_git(
        &ctx.repo.toplevel,
        &[
            "rev-parse",
            "--verify",
            "-q",
            "--symbolic-full-name",
            "@{-1}",
        ],
        MAX_GIT_STDOUT_BYTES,
        ctx.git,
    ) else {
        return None;
    };
    let text = String::from_utf8(bytes).ok()?;
    let full = text.trim_end_matches(['\r', '\n']);
    let name = full.strip_prefix("refs/heads/")?;
    if !is_safe_git_ref(name) {
        return None;
    }
    if !ctx.status.detached && name == ctx.status.branch {
        return None;
    }
    if branches
        .iter()
        .any(|b| b.name == name && b.in_other_worktree)
    {
        return None;
    }
    Some(name.to_owned())
}

fn fetch_untracked_remote_branches(
    ctx: &GitCtx<'_>,
    local_branches: &[BranchSummary],
) -> Vec<RemoteBranchSummary> {
    let local_names: BTreeSet<&str> = local_branches.iter().map(|b| b.name.as_str()).collect();
    let count_arg = format!("--count={MAX_REMOTE_BRANCHES}");
    let GitOutput::Ok(bytes) = run_git(
        &ctx.repo.toplevel,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            &count_arg,
            "--format=%(refname:short)%1f%(refname:lstrip=3)%1f%(objectname:short)%1f%(committerdate:relative)%1f%(symref)%1f%(contents:subject)",
            "refs/remotes",
        ],
        MAX_GIT_STDOUT_BYTES,
        ctx.git,
    ) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\u{1f}');
        let full_name = parts.next().unwrap_or_default();
        let short_branch = parts.next().unwrap_or_default();
        let short_hash = sanitize_line(parts.next().unwrap_or_default());
        let rel_date = sanitize_line(parts.next().unwrap_or_default());
        let symref = parts.next().unwrap_or_default();
        let subject = sanitize_line(parts.next().unwrap_or_default());
        if !symref.trim().is_empty()
            || !full_name.contains('/')
            || short_branch.is_empty()
            || local_names.contains(short_branch)
            || !is_safe_git_ref(full_name)
            || !is_safe_git_ref(short_branch)
        {
            continue;
        }
        out.push(RemoteBranchSummary {
            full_name: full_name.to_owned(),
            short_branch: short_branch.to_owned(),
            short_hash,
            rel_date,
            subject,
        });
    }
    out
}

fn fetch_ref_log_preview(
    toplevel: &str,
    full_ref: &str,
    fallback: &str,
    git: &GitRunner,
) -> String {
    match run_git(
        toplevel,
        &["log", "-n", "8", "--format=%h %cs %s", full_ref, "--"],
        MAX_DIFF_STDOUT_BYTES,
        git,
    ) {
        GitOutput::Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let sanitized = sanitize_bounded_text(&text, MAX_DIFF_LINES, MAX_DIFF_BYTES);
            if sanitized.is_empty() {
                fallback.to_owned()
            } else {
                sanitized
            }
        }
        GitOutput::Overflow => format!("{fallback}\n{PREVIEW_LIMIT_REACHED}"),
        GitOutput::Failed => fallback.to_owned(),
    }
}

fn push_commit_tasks(ctx: &GitCtx<'_>, seen: &mut BTreeSet<String>, tasks: &mut Vec<ProjectTask>) {
    if ctx.status.unborn {
        return;
    }
    let commits = fetch_recent_commits(&ctx.repo.toplevel, ctx.git);
    if commits.is_empty() {
        return;
    }

    let branch_summary = format_changes_summary(ctx.status);
    let log_lines: Vec<String> = commits
        .iter()
        .map(|c| {
            format!(
                "{}  {}  {}",
                c.short_hash,
                c.date,
                safe_commit_subject(&c.subject)
            )
        })
        .collect();
    let log_script = sanitize_bounded_text(&log_lines.join("\n"), MAX_DIFF_LINES, MAX_DIFF_BYTES);

    push_unique_task(
        tasks,
        seen,
        make_git_task(
            String::from("git log -n 10 --oneline --decorate"),
            &format!("Recent commits · {branch_summary}"),
            String::from("git log"),
            log_script,
        ),
    );

    if let Some(head) = commits.first() {
        let head_subject = safe_commit_subject(&head.subject);
        let show_preview = fetch_diff_preview(
            &ctx.repo.toplevel,
            &[
                "show",
                "--stat",
                "--no-ext-diff",
                "--no-textconv",
                "--format=medium",
                "HEAD",
            ],
            ctx.git,
            &format!("{} {head_subject}", head.short_hash),
        );
        push_unique_task(
            tasks,
            seen,
            make_git_task(
                String::from("git show --stat HEAD"),
                &format!("Latest commit {}: {head_subject}", head.short_hash),
                String::from("HEAD"),
                show_preview,
            ),
        );
    }
}

fn fetch_recent_commits(toplevel: &str, git: &GitRunner) -> Vec<CommitSummary> {
    let GitOutput::Ok(bytes) = run_git(
        toplevel,
        &["log", "-n", "10", "--format=%h%x1f%cs%x1f%s"],
        MAX_GIT_STDOUT_BYTES,
        git,
    ) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\u{1f}');
        let short_hash = sanitize_line(parts.next().unwrap_or_default());
        let date = sanitize_line(parts.next().unwrap_or_default());
        let subject = sanitize_line(parts.next().unwrap_or_default());
        if !short_hash.is_empty() {
            out.push(CommitSummary {
                short_hash,
                date,
                subject,
            });
        }
    }
    out
}

/// Sanitizes multi-line Git output, redacting secret/PEM lines and bounding lines & bytes.
fn sanitize_bounded_text(raw: &str, max_lines: usize, max_bytes: usize) -> String {
    let mut lines = Vec::new();
    let mut bytes_used = 0_usize;
    let mut in_pem = false;
    let mut truncated = false;

    for raw_line in raw.lines() {
        if lines.len().saturating_add(1) >= max_lines {
            truncated = true;
            break;
        }
        let clean = sanitize_line(raw_line);
        let entry = if check_pem_and_secret(raw_line, &clean, &mut in_pem) {
            String::from(HIDDEN_LINE)
        } else {
            clip_chars(&clean, MAX_LINE_CHARS)
        };
        let next_bytes = bytes_used.saturating_add(entry.len()).saturating_add(1);
        if next_bytes > max_bytes {
            truncated = true;
            break;
        }
        bytes_used = next_bytes;
        lines.push(entry);
    }

    if truncated {
        lines.push(String::from(PREVIEW_LIMIT_REACHED));
    }
    lines.join("\n")
}

/// Returns a display-safe commit subject, redacting it if it looks like a credential.
fn safe_commit_subject(subject: &str) -> String {
    let clean = sanitize_line(subject);
    if is_sensitive_line(subject) || is_sensitive_line(&clean) {
        String::from(HIDDEN_LINE)
    } else {
        clean
    }
}

/// Quotes `path` as a Git literal pathspec (`:(literal)<path>`), disabling
/// globbing and pathspec magic while keeping the word shell-literal.
fn quote_literal_pathspec(path: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    quote_literal_word(&format!(":(literal){path}"))
}

/// Returns `true` for long-lived default branches that F4 should not offer to delete.
fn is_protected_branch(branch: &str) -> bool {
    matches!(
        branch,
        "main" | "master" | "trunk" | "develop" | "dev" | "production" | "prod" | "release"
    )
}

/// Returns `true` when `ref_name` is safe to pass as a Git branch/ref argument.
///
/// Enforces conservative `git check-ref-format` rules and rejects leading
/// dashes, revision operators, control/invisible characters, and ambiguous
/// symbolic names (`@`, `HEAD`).
fn is_safe_git_ref(ref_name: &str) -> bool {
    const MAX_REF_BYTES: usize = 255;
    if ref_name.is_empty()
        || ref_name.len() > MAX_REF_BYTES
        || ref_name.starts_with('-')
        || ref_name.starts_with('/')
        || ref_name.ends_with('/')
        || ref_name.starts_with('.')
        || ref_name.ends_with('.')
        || matches!(ref_name, "@" | "HEAD")
        || ref_name.contains("..")
        || ref_name.contains("@{")
        || ref_name.contains("//")
    {
        return false;
    }
    if ref_name.chars().any(|ch| {
        ch.is_whitespace()
            || is_unsafe_display_char(ch)
            || matches!(ch, ':' | '\\' | '~' | '^' | '?' | '*' | '[')
    }) {
        return false;
    }
    for component in ref_name.split('/') {
        let has_lock_ext = Path::new(component)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lock"));
        if component.is_empty() || component.starts_with('.') || has_lock_ext {
            return false;
        }
    }
    quote_literal_word(ref_name).is_some()
}

/// Converts a repo-root-relative path into a path relative to `prefix` (the cwd within the repo).
fn relative_to_prefix(prefix: &str, repo_path: &str) -> String {
    let trimmed_prefix = prefix.trim_matches('/');
    if trimmed_prefix.is_empty() {
        return repo_path.to_owned();
    }
    let prefix_parts: Vec<&str> = trimmed_prefix
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let path_parts: Vec<&str> = repo_path
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let common = prefix_parts
        .iter()
        .zip(&path_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = vec![".."; prefix_parts.len().saturating_sub(common)];
    if let Some(rest) = path_parts.get(common..) {
        out.extend_from_slice(rest);
    }
    if out.is_empty() {
        String::from(".")
    } else {
        out.join("/")
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::process::Command;

    use std::os::unix::fs::PermissionsExt as _;

    use tempfile::TempDir;

    use super::*;

    fn line_text(spans: &[StyledSpan]) -> String {
        spans.iter().map(|s| s.text.as_str()).collect()
    }

    fn all_text(lines: &[Vec<StyledSpan>]) -> String {
        lines
            .iter()
            .map(|row| line_text(row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn run_git_ok(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test User")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test User")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .env("LC_ALL", "C")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Runs the discovery with the `PATH` the tests were started with.
    fn git_tasks(cwd: &str) -> Vec<ProjectTask> {
        git(cwd, &SharedPath::new())
    }

    fn init_repo() -> TempDir {
        let dir = TempDir::new().expect("tempdir");
        run_git_ok(dir.path(), &["init", "-b", "main"]);
        fs::write(dir.path().join("README.md"), "# Hello\n\ninitial line\n").expect("write");
        fs::write(
            dir.path().join("lib.rs"),
            "pub fn answer() -> u32 {\n    42\n}\n",
        )
        .expect("write");
        run_git_ok(dir.path(), &["add", "."]);
        run_git_ok(dir.path(), &["commit", "-m", "initial commit"]);
        dir
    }

    #[test]
    fn file_previews_rust_with_title_highlighting_and_line_cap() {
        let dir = TempDir::new().expect("tempdir");
        let mut src =
            String::from("// sample module\npub fn greet() -> &'static str {\n    \"hello\"\n}\n");
        for idx in 0..80 {
            let _ = writeln!(src, "let x_{idx} = {idx};");
        }
        fs::create_dir_all(dir.path().join("src")).expect("mkdir");
        fs::write(dir.path().join("src/main.rs"), &src).expect("write");

        let preview = file(dir.path().to_str().expect("utf8"), "src/main.rs");
        assert_eq!(preview.len(), MAX_PREVIEW_LINES);
        assert_eq!(
            preview[0],
            vec![StyledSpan::new("src/main.rs", Role::InfoTitle)]
        );

        // Line 1 is a comment, line 2 has keywords (`pub`, `fn`), line 3 has a string.
        assert!(
            preview[1]
                .iter()
                .any(|s| s.role == Role::SyntaxComment && s.text.contains("sample module")),
            "expected comment role in {:?}",
            preview[1]
        );
        assert!(
            preview[2]
                .iter()
                .any(|s| s.role == Role::SyntaxVariable && s.text.contains("pub")),
            "expected keyword role in {:?}",
            preview[2]
        );
        assert!(
            preview[3]
                .iter()
                .any(|s| s.role == Role::SyntaxString && s.text.contains("\"hello\"")),
            "expected string role in {:?}",
            preview[3]
        );
        assert_eq!(
            preview.last().expect("footer"),
            &vec![StyledSpan::new("… (preview truncated)", Role::Dimmed)]
        );
    }

    #[test]
    fn file_rejects_traversal_absolute_symlinks_and_sensitive_files() {
        let dir = TempDir::new().expect("tempdir");
        let outside = TempDir::new().expect("outside");
        fs::write(outside.path().join("secret.txt"), "top secret").expect("write outside");
        fs::write(dir.path().join("ok.txt"), "hello\n").expect("write ok");
        fs::write(dir.path().join(".env"), "DB_URL=postgres://u:p@host/db\n").expect("write env");
        fs::write(dir.path().join(".env.local"), "SECRET=1\n").expect("write env local");
        fs::write(dir.path().join("prod.env"), "SECRET=2\n").expect("write prod env");
        fs::write(
            dir.path().join("server.pem"),
            "-----BEGIN PRIVATE KEY-----\n",
        )
        .expect("write pem");
        fs::create_dir_all(dir.path().join("sub")).expect("mkdir");
        fs::write(dir.path().join("sub/plain.txt"), "safe\n").expect("write sub");
        symlink(
            outside.path().join("secret.txt"),
            dir.path().join("link.txt"),
        )
        .expect("symlink file");
        symlink(outside.path(), dir.path().join("linkdir")).expect("symlink dir");

        let root = dir.path().to_str().expect("utf8");
        assert_eq!(
            walk_file(root, &format!("{root}/linkdir"), "secret.txt"),
            Vec::<Vec<StyledSpan>>::new()
        );
        assert_eq!(
            walk_file(root, outside.path().to_str().unwrap(), "secret.txt"),
            Vec::<Vec<StyledSpan>>::new()
        );
        assert_eq!(
            walk_file(root, &format!("{root}/sub"), "plain.txt"),
            file(root, "sub/plain.txt")
        );
        assert_ne!(file(root, "ok.txt"), Vec::<Vec<StyledSpan>>::new());
        assert_ne!(file(root, "sub/plain.txt"), Vec::<Vec<StyledSpan>>::new());

        for bad in [
            "",
            "/etc/passwd",
            "../secret.txt",
            "sub/../ok.txt",
            "./ok.txt",
            "sub//plain.txt",
            "sub\\plain.txt",
            "ok.txt\0extra",
            "link.txt",
            "linkdir/secret.txt",
            ".env",
            ".env.local",
            "prod.env",
            "server.pem",
            "sub",
            "missing.txt",
        ] {
            assert!(file(root, bad).is_empty(), "expected rejection for {bad:?}");
        }
    }

    #[test]
    fn file_rejects_binary_huge_and_fifo() {
        let dir = TempDir::new().expect("tempdir");
        let root = dir.path().to_str().expect("utf8");

        // Binary with NUL byte.
        fs::write(dir.path().join("bin.dat"), b"\x7fELF\x00\x01\x02").expect("write bin");
        assert_eq!(file(root, "bin.dat"), Vec::<Vec<StyledSpan>>::new());

        // Invalid UTF-8 bytes without NUL.
        fs::write(dir.path().join("badutf8.dat"), b"hello \xff\xfe world").expect("write badutf8");
        assert_eq!(file(root, "badutf8.dat"), Vec::<Vec<StyledSpan>>::new());

        // Huge file (> MAX_FILE_BYTES).
        let huge_len = usize::try_from(MAX_FILE_BYTES)
            .expect("usize")
            .saturating_add(1024);
        fs::write(dir.path().join("huge.txt"), vec![b'a'; huge_len]).expect("write huge");
        assert_eq!(file(root, "huge.txt"), Vec::<Vec<StyledSpan>>::new());

        // FIFO must be rejected immediately without blocking.
        let fifo_path = dir.path().join("pipe.fifo");
        nix::unistd::mkfifo(&fifo_path, nix::sys::stat::Mode::S_IRWXU).expect("mkfifo");
        assert_eq!(file(root, "pipe.fifo"), Vec::<Vec<StyledSpan>>::new());
    }

    #[test]
    fn file_strips_control_ansi_bidi_and_hides_secrets() {
        let dir = TempDir::new().expect("tempdir");
        let content = concat!(
            "normal \x1b[31mred\x1b[0m \x1b]8;;https://evil\x07link\x1b]8;;\x1b\\ \u{202e}bidi\u{200b}\x07\n",
            "API_KEY=ghp_1234567890abcdefghij123456\n",
            "api_key = \"super-secret-value\"\n",
            "-----BEGIN RSA PRIVATE KEY-----\n",
            "MIIEowIBAAKCAQEAsecretbody\n",
            "-----END RSA PRIVATE KEY-----\n",
            "safe_after_pem = true\n",
        );
        fs::write(dir.path().join("notes.toml"), content).expect("write");

        let preview = file(dir.path().to_str().expect("utf8"), "notes.toml");
        let rendered = all_text(&preview);

        assert!(rendered.contains("normal red link bidi"), "{rendered}");
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains('\x07'));
        assert!(!rendered.contains('\u{202e}'));
        assert!(!rendered.contains('\u{200b}'));

        assert!(!rendered.contains("ghp_1234567890"));
        assert!(!rendered.contains("super-secret-value"));
        assert!(!rendered.contains("MIIEowIBAAKCAQEAsecretbody"));
        assert!(rendered.contains(HIDDEN_LINE), "{rendered}");
        assert!(rendered.contains("safe_after_pem"), "{rendered}");
    }

    #[test]
    fn git_returns_empty_outside_repository() {
        let dir = TempDir::new().expect("tempdir");
        assert_eq!(
            git_tasks(dir.path().to_str().expect("utf8")),
            Vec::<ProjectTask>::new()
        );
        assert_eq!(git_tasks(""), Vec::<ProjectTask>::new());
    }

    fn run_git_stdout(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("LC_ALL", "C")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn assert_safe_staged_command(command: &str) {
        let allowed_prefixes = [
            "git add -p",
            "git add -- ",
            "git restore --staged -p",
            "git restore --staged -- ",
            "git rm --cached -- ",
            "git diff",
            "git switch -",
            "git switch -c ",
            "git switch -- ",
            "git switch --track -- ",
            "git branch -vv",
            "git branch -m ",
            "git branch -d -- ",
            "git log",
            "git show",
        ];
        assert!(
            allowed_prefixes
                .iter()
                .any(|prefix| command.starts_with(prefix)),
            "unexpected Git command: {command}"
        );
        // Never offer destructive defaults or force flags.
        for forbidden in [
            " -D ",
            " -f ",
            " --force",
            " --hard",
            " --discard-changes",
            "git clean",
            "git reset",
            "git push",
            "git checkout",
        ] {
            assert!(
                !command.contains(forbidden),
                "destructive flag {forbidden:?} in command: {command}"
            );
        }
    }

    fn init_mixed_changes_repo() -> TempDir {
        let dir = init_repo();
        let root = dir.path();
        run_git_ok(root, &["checkout", "-b", "feature/inspect"]);
        fs::write(root.join("feature.txt"), "branch work\n").expect("write");
        run_git_ok(root, &["add", "feature.txt"]);
        run_git_ok(root, &["commit", "-m", "add feature note"]);
        run_git_ok(root, &["checkout", "main"]);

        fs::write(root.join("lib.rs"), "pub fn answer() -> u32 {\n    43\n}\n").expect("modify");
        fs::write(root.join("staged.rs"), "pub const VERSION: u32 = 1;\n").expect("write staged");
        run_git_ok(root, &["add", "staged.rs"]);
        fs::write(root.join("README.md"), "# Hello\n\nstaged line\n").expect("stage readme");
        run_git_ok(root, &["add", "README.md"]);
        fs::write(
            root.join("README.md"),
            "# Hello\n\nstaged line\nunstaged line\n",
        )
        .expect("modify readme");
        fs::write(
            root.join("new file.txt"),
            "hello \x1b[31mworld\x1b[0m\nTOKEN=ghp_1234567890abcdefghij123456\n",
        )
        .expect("write untracked");
        fs::write(root.join(".env"), "SECRET_KEY=must_never_leak\n").expect("write env");
        dir
    }

    #[test]
    fn git_discovery_is_read_only_and_sanitizes_all_actions() {
        let dir = init_mixed_changes_repo();
        let root = dir.path();

        let status_before = run_git_stdout(root, &["status", "--porcelain=v2", "--branch"]);
        let head_before = run_git_stdout(root, &["rev-parse", "HEAD"]);
        let branches_before = run_git_stdout(root, &["branch", "--list"]);

        let tasks = git_tasks(root.to_str().expect("utf8"));
        assert_ne!(tasks, Vec::<ProjectTask>::new());

        assert_eq!(
            status_before,
            run_git_stdout(root, &["status", "--porcelain=v2", "--branch"])
        );
        assert_eq!(head_before, run_git_stdout(root, &["rev-parse", "HEAD"]));
        assert_eq!(branches_before, run_git_stdout(root, &["branch", "--list"]));

        for task in &tasks {
            assert_eq!(task.workspace, None, "workspace must be None: {task:?}");
            assert!(
                task.description.as_deref().is_some_and(|d| !d.is_empty()),
                "expected description on {task:?}"
            );
            assert_safe_staged_command(&task.command);
            let preview_text = task.preview.as_ref().map_or_default(|p| p.script.as_str());
            assert!(!preview_text.contains("must_never_leak"));
            assert!(!preview_text.contains("ghp_1234567890"));
            assert!(!preview_text.contains('\x1b'));
        }

        // Sensitive .env diff is hidden and never offered for staging.
        assert!(
            !tasks
                .iter()
                .any(|t| t.command.starts_with("git add") && t.command.contains(".env"))
        );
        let env_task = tasks
            .iter()
            .find(|t| t.command.contains(".env"))
            .expect(".env task");
        assert_eq!(
            env_task.preview.as_ref().expect("env preview").script,
            HIDDEN_DIFF
        );
    }

    #[test]
    fn git_emits_hunk_staging_per_path_and_branch_switch_rows() {
        let dir = init_mixed_changes_repo();
        let tasks = git_tasks(dir.path().to_str().expect("utf8"));

        // Repo-wide interactive hunk staging and unstaging.
        assert!(tasks.iter().any(|t| t.command == "git add -p"));
        assert!(tasks.iter().any(|t| t.command == "git restore --staged -p"));

        // Modified lib.rs: patch stage, full stage, and diff with hunk preview.
        let lib_patch = tasks
            .iter()
            .find(|t| t.command == "git add -p -- ':(literal)lib.rs'")
            .expect("lib.rs add -p task");
        assert!(
            lib_patch
                .preview
                .as_ref()
                .expect("preview")
                .script
                .contains("+    43")
        );
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git add -- ':(literal)lib.rs'")
        );
        let lib_diff = tasks
            .iter()
            .find(|t| t.command == "git diff -- ':(literal)lib.rs'")
            .expect("lib.rs diff task");
        let lib_preview = lib_diff.preview.as_ref().expect("lib preview");
        assert_eq!(lib_preview.source, "lib.rs");
        assert!(lib_preview.script.contains("-    42"));
        assert!(lib_preview.script.contains("+    43"));

        // Staged file and staged+modified file rows.
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git restore --staged -- ':(literal)staged.rs'")
        );
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git diff --staged -- ':(literal)staged.rs'")
        );
        for cmd in [
            "git add -p -- ':(literal)README.md'",
            "git add -- ':(literal)README.md'",
            "git restore --staged -- ':(literal)README.md'",
            "git diff HEAD -- ':(literal)README.md'",
        ] {
            assert!(tasks.iter().any(|t| t.command == cmd), "missing {cmd}");
        }

        // Untracked file with space gets literal add + sanitized no-index diff, never add -p.
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git add -- ':(literal)new file.txt'")
        );
        assert!(
            !tasks
                .iter()
                .any(|t| t.command == "git add -p -- ':(literal)new file.txt'")
        );
        let untracked = tasks
            .iter()
            .find(|t| t.command == "git diff --no-index -- /dev/null 'new file.txt'")
            .expect("untracked task");
        let untracked_script = &untracked.preview.as_ref().expect("preview").script;
        assert!(untracked_script.contains("+hello world"));
        assert!(untracked_script.contains(HIDDEN_LINE));

        // Branch overview, switch actions, create/rename, and inspection.
        assert!(tasks.iter().any(|t| {
            t.preview
                .as_ref()
                .is_some_and(|p| p.source == "git branches" && p.script.contains("feature/inspect"))
        }));
        for cmd in [
            "git branch -vv",
            "git switch -",
            "git switch -- feature/inspect",
            "git log --oneline -n 10 feature/inspect --",
            "git switch -c ",
            "git branch -m ",
        ] {
            assert!(tasks.iter().any(|t| t.command == cmd), "missing {cmd}");
        }
        let switch_feature = tasks
            .iter()
            .find(|t| t.command == "git switch -- feature/inspect")
            .expect("switch feature/inspect");
        assert!(
            switch_feature
                .preview
                .as_ref()
                .expect("preview")
                .script
                .contains("uncommitted changes")
        );
        assert!(
            !tasks
                .iter()
                .any(|t| t.command == "git branch -d -- feature/inspect")
        );
    }

    #[test]
    fn git_ignores_untrusted_fsmonitor_hooks_external_diff_textconv_and_gpg() {
        let dir = init_repo();
        let root = dir.path();
        let marker = root.join("pwned.txt");
        let cmd = format!("sh -c 'echo pwned > {}'", marker.display());

        run_git_ok(root, &["config", "core.fsmonitor", &cmd]);
        run_git_ok(root, &["config", "diff.external", &cmd]);
        run_git_ok(root, &["config", "diff.evil.textconv", &cmd]);
        run_git_ok(root, &["config", "log.showSignature", "true"]);
        run_git_ok(root, &["config", "gpg.program", &cmd]);
        fs::write(root.join(".gitattributes"), "*.rs diff=evil\n").expect("write attrs");
        fs::write(root.join("lib.rs"), "pub fn answer() -> u32 {\n    99\n}\n").expect("modify");

        let tasks = git_tasks(root.to_str().expect("utf8"));
        assert_ne!(tasks, Vec::<ProjectTask>::new());
        assert!(!marker.exists(), "untrusted git config executed!");
    }

    /// Installs a `git` in `dir` that only writes its `PATH` to `log`.
    fn install_fake_git(dir: &Path, log: &Path) {
        fs::create_dir_all(dir).expect("create bin");
        let path = dir.join("git");
        let script = format!("#!/bin/sh\nprintf '%s' \"$PATH\" > '{}'\n", log.display());
        fs::write(&path, script).expect("write git");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    #[test]
    fn git_follows_the_live_path_but_never_into_the_repository() {
        let repo = init_repo();
        let cwd = repo.path().to_str().expect("utf8");
        let planted = repo.path().join("bin");
        let planted_log = repo.path().join("planted");
        install_fake_git(&planted, &planted_log);
        let mut dirs = vec![planted.clone()];
        dirs.extend(SharedPath::new().dirs());
        let shared = SharedPath::with_dirs(dirs);
        assert_ne!(git(cwd, &shared), Vec::<ProjectTask>::new());

        // The shell's new `PATH` applies without a restart.
        let tools = TempDir::new().expect("tempdir");
        let tools_bin = tools.path().join("bin");
        let log = tools.path().join("log");
        install_fake_git(&tools_bin, &log);
        let live = format!("{}:relative:{}", planted.display(), tools_bin.display());
        shared.update_from_shell(&live, None);
        assert_eq!(git(cwd, &shared), Vec::<ProjectTask>::new());
        assert_eq!(
            fs::read_to_string(&log).expect("live git ran"),
            tools_bin.display().to_string(),
            "the child must not search the repository"
        );
        assert!(!planted_log.exists(), "ran git from the repository");

        shared.update_from_shell("/nonexistent", None);
        assert_eq!(git(cwd, &shared), Vec::<ProjectTask>::new());
    }

    #[test]
    fn file_handles_empty_and_multiple_languages() {
        let dir = TempDir::new().expect("tempdir");
        let root = dir.path().to_str().expect("utf8");

        fs::write(dir.path().join("empty.txt"), "").expect("write empty");
        let empty = file(root, "empty.txt");
        assert_eq!(empty.len(), 2);
        assert_eq!(
            empty[0],
            vec![StyledSpan::new("empty.txt", Role::InfoTitle)]
        );
        assert_eq!(
            empty[1],
            vec![StyledSpan::new("(empty file)", Role::Dimmed)]
        );

        fs::write(
            dir.path().join("data.json"),
            "{\n  \"name\": \"zdeck\",\n  \"count\": 42\n}\n",
        )
        .expect("write json");
        let json = file(root, "data.json");
        assert!(
            json[2]
                .iter()
                .any(|s| s.role == Role::SyntaxFlag && s.text == "\"name\"")
        );
        assert!(
            json[2]
                .iter()
                .any(|s| s.role == Role::SyntaxString && s.text == "\"zdeck\"")
        );
        assert!(
            json[3]
                .iter()
                .any(|s| s.role == Role::SyntaxVariable && s.text == "42")
        );

        fs::write(dir.path().join("README.md"), "# Title\nUse `zdeck` now\n").expect("write md");
        let md = file(root, "README.md");
        assert!(
            md[1]
                .iter()
                .any(|s| s.role == Role::InfoTitle && s.text.contains("# Title"))
        );
        assert!(
            md[2]
                .iter()
                .any(|s| s.role == Role::SyntaxString && s.text == "`zdeck`")
        );
    }

    #[test]
    fn git_bounds_large_diffs_and_blocks_untracked_symlinks_and_fifos() {
        let dir = init_repo();
        let root = dir.path();
        let outside = TempDir::new().expect("outside");
        fs::write(outside.path().join("leak.txt"), "OUTSIDE_LEAK").expect("write outside");

        // Large diff exceeds MAX_DIFF_LINES and sets the TaskPreview boundary notice.
        let mut big = String::new();
        for idx in 0..200 {
            let _ = writeln!(big, "line {idx}: some diff content for bounding test");
        }
        fs::write(root.join("README.md"), &big).expect("write big");

        // Untracked symlink and FIFO must not leak or hang.
        symlink(outside.path().join("leak.txt"), root.join("sneaky.txt")).expect("symlink");
        nix::unistd::mkfifo(&root.join("hang.fifo"), nix::sys::stat::Mode::S_IRWXU).expect("fifo");

        // Renamed file record (`2 R... new\0old\0`).
        run_git_ok(root, &["mv", "lib.rs", "renamed.rs"]);

        let tasks = git_tasks(root.to_str().expect("utf8"));
        let readme = tasks
            .iter()
            .find(|t| t.command == "git diff -- ':(literal)README.md'")
            .expect("README diff task");
        let preview = readme.preview.as_ref().expect("README preview");
        assert_eq!(preview.boundary(), Some("preview limit reached"));
        assert!(preview.script.len() <= MAX_DIFF_BYTES.saturating_add(64));

        for task in &tasks {
            let text = task.preview.as_ref().map_or_default(|p| p.script.as_str());
            assert!(
                !text.contains("OUTSIDE_LEAK"),
                "leaked symlink target: {task:?}"
            );
        }

        let renamed = tasks
            .iter()
            .find(|t| t.command == "git diff --staged -- ':(literal)renamed.rs'")
            .expect("renamed task");
        assert!(
            renamed
                .description
                .as_deref()
                .is_some_and(|d| d.contains("from lib.rs")),
            "expected rename provenance in {:?}",
            renamed.description
        );
        // Unstaging a rename restores both old and new literal pathspecs.
        assert!(
            tasks.iter().any(|t| {
                t.command == "git restore --staged -- ':(literal)lib.rs' ':(literal)renamed.rs'"
            }),
            "expected rename unstage command covering both paths in {tasks:?}"
        );
    }

    #[test]
    fn git_works_on_clean_and_unborn_repositories() {
        let clean = init_repo();
        let clean_tasks = git_tasks(clean.path().to_str().expect("utf8"));
        assert_ne!(clean_tasks, Vec::<ProjectTask>::new());
        assert!(clean_tasks.iter().all(|t| t.workspace.is_none()));
        assert!(clean_tasks.iter().any(|t| t.command == "git switch -c "));
        assert!(clean_tasks.iter().any(|t| t.command == "git branch -m "));
        assert!(
            clean_tasks
                .iter()
                .any(|t| t.command == "git log -n 10 --oneline --decorate")
        );
        assert!(
            clean_tasks
                .iter()
                .any(|t| t.command == "git show --stat HEAD")
        );

        let unborn = TempDir::new().expect("tempdir");
        run_git_ok(unborn.path(), &["init", "-b", "main"]);
        fs::write(unborn.path().join("first.rs"), "fn main() {}\n").expect("write");
        run_git_ok(unborn.path(), &["add", "first.rs"]);
        let unborn_tasks = git_tasks(unborn.path().to_str().expect("utf8"));
        assert!(
            unborn_tasks
                .iter()
                .any(|t| t.command == "git diff --staged -- ':(literal)first.rs'"),
            "expected staged diff on unborn repo in {unborn_tasks:?}"
        );
        // Unborn repo uses `git rm --cached` instead of `git restore --staged`.
        assert!(
            unborn_tasks
                .iter()
                .any(|t| t.command == "git rm --cached -- ':(literal)first.rs'"),
            "expected git rm --cached on unborn repo in {unborn_tasks:?}"
        );
        assert!(
            !unborn_tasks
                .iter()
                .any(|t| t.command.starts_with("git restore --staged")),
            "must not emit git restore --staged on unborn repo"
        );
        assert!(unborn_tasks.iter().any(|t| t.command == "git switch -c "));
    }

    #[test]
    fn git_handles_subdirectory_paths_relative_to_cwd() {
        let dir = init_repo();
        let root = dir.path();
        let sub = root.join("sub");
        fs::create_dir_all(&sub).expect("mkdir");
        fs::write(sub.join("inside.rs"), "pub const X: u8 = 1;\n").expect("write");
        run_git_ok(root, &["add", "sub/inside.rs"]);
        run_git_ok(root, &["commit", "-m", "add sub"]);
        fs::write(sub.join("inside.rs"), "pub const X: u8 = 2;\n").expect("modify inside");
        fs::write(root.join("lib.rs"), "pub fn answer() -> u32 {\n    7\n}\n")
            .expect("modify root");

        let tasks = git_tasks(sub.to_str().expect("utf8"));
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git diff -- ':(literal)inside.rs'"),
            "expected cwd-relative literal inside.rs in {tasks:?}"
        );
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git add -p -- ':(literal)../lib.rs'"),
            "expected cwd-relative literal add -p ../lib.rs in {tasks:?}"
        );
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git diff -- ':(literal)../lib.rs'"),
            "expected cwd-relative literal ../lib.rs in {tasks:?}"
        );
    }

    #[test]
    fn git_literal_pathspecs_stage_and_unstage_tricky_filenames_in_temp_repo() {
        let dir = init_repo();
        let root = dir.path();
        let sub = root.join("sub");
        fs::create_dir_all(&sub).expect("mkdir");

        for tricky in [
            "src_[id].txt",
            "star*.txt",
            ":(exclude)magic.txt",
            "-dash.txt",
            "it's.txt",
        ] {
            fs::write(root.join(tricky), "v1\n").expect("write tricky");
        }
        run_git_ok(root, &["add", "--all"]);
        run_git_ok(root, &["commit", "-m", "add tricky files"]);

        // Modify all tricky files, then inspect from `sub/`.
        for tricky in [
            "src_[id].txt",
            "star*.txt",
            ":(exclude)magic.txt",
            "-dash.txt",
            "it's.txt",
        ] {
            fs::write(root.join(tricky), "v1\nv2\n").expect("modify tricky");
        }

        let tasks = git_tasks(sub.to_str().expect("utf8"));
        let expected_add_cmds = [
            "git add -- ':(literal)../src_[id].txt'",
            "git add -- ':(literal)../star*.txt'",
            "git add -- ':(literal)../:(exclude)magic.txt'",
            "git add -- ':(literal)../-dash.txt'",
            "git add -- ':(literal)../it'\\''s.txt'",
        ];
        for cmd in expected_add_cmds {
            let task = tasks.iter().find(|t| t.command == cmd).unwrap_or_else(|| {
                panic!("missing expected literal add command {cmd} in {tasks:?}")
            });
            assert!(
                task.preview
                    .as_ref()
                    .expect("preview")
                    .script
                    .contains("+v2"),
                "expected diff preview for {cmd}: {:?}",
                task.preview
            );
            // Execute the staged command in the temp repo's `sub/` directory via `sh -c`.
            let out = Command::new("sh")
                .arg("-c")
                .arg(&task.command)
                .current_dir(&sub)
                .env("LC_ALL", "C")
                .output()
                .expect("run staged add command");
            assert!(
                out.status.success(),
                "command `{}` failed: {}",
                task.command,
                String::from_utf8_lossy(&out.stderr)
            );
        }

        // Now all tricky files are staged; inspect again and verify unstage commands execute cleanly.
        let staged_tasks = git_tasks(sub.to_str().expect("utf8"));
        for cmd in [
            "git restore --staged -- ':(literal)../src_[id].txt'",
            "git restore --staged -- ':(literal)../:(exclude)magic.txt'",
            "git restore --staged -- ':(literal)../-dash.txt'",
        ] {
            assert!(
                staged_tasks.iter().any(|t| t.command == cmd),
                "missing expected literal unstage command {cmd}"
            );
            let out = Command::new("sh")
                .arg("-c")
                .arg(cmd)
                .current_dir(&sub)
                .env("LC_ALL", "C")
                .output()
                .expect("run staged restore command");
            assert!(
                out.status.success(),
                "command `{cmd}` failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn git_branch_management_handles_merged_worktrees_and_remotes() {
        let dir = init_repo();
        let root = dir.path();

        let remote_dir = TempDir::new().expect("remote tempdir");
        run_git_ok(remote_dir.path(), &["init", "--bare"]);
        run_git_ok(
            root,
            &[
                "remote",
                "add",
                "origin",
                remote_dir.path().to_str().expect("utf8"),
            ],
        );
        run_git_ok(root, &["push", "-u", "origin", "main"]);
        run_git_ok(root, &["switch", "-c", "remote/only"]);
        fs::write(root.join("remote.txt"), "from remote\n").expect("write");
        run_git_ok(root, &["add", "remote.txt"]);
        run_git_ok(root, &["commit", "-m", "remote commit"]);
        run_git_ok(root, &["push", "origin", "remote/only"]);
        run_git_ok(root, &["switch", "main"]);
        run_git_ok(root, &["branch", "-D", "remote/only"]);

        run_git_ok(root, &["branch", "done/cleanup"]);
        run_git_ok(root, &["switch", "-c", "wip/unmerged"]);
        fs::write(root.join("wip.txt"), "unmerged\n").expect("write");
        run_git_ok(root, &["add", "wip.txt"]);
        run_git_ok(root, &["commit", "-m", "wip commit"]);
        run_git_ok(root, &["switch", "main"]);

        let wt_dir = TempDir::new().expect("worktree tempdir");
        let wt_path = wt_dir.path().join("linked");
        run_git_ok(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "wt/active",
                wt_path.to_str().expect("utf8"),
            ],
        );

        let tasks = git_tasks(root.to_str().expect("utf8"));
        for task in &tasks {
            assert_safe_staged_command(&task.command);
        }

        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git branch -d -- done/cleanup")
        );
        assert!(
            !tasks
                .iter()
                .any(|t| t.command == "git branch -d -- wip/unmerged")
        );
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git log --oneline -n 10 wt/active --")
        );
        assert!(!tasks.iter().any(|t| t.command == "git switch -- wt/active"));
        assert!(
            !tasks
                .iter()
                .any(|t| t.command == "git branch -d -- wt/active")
        );
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git switch --track -- origin/remote/only")
        );
        assert!(
            !tasks
                .iter()
                .any(|t| t.command == "git switch --track -- origin/main")
        );
    }

    #[test]
    fn git_branch_management_protects_defaults_detached_and_incomplete_commands() {
        let dir = init_repo();
        let root = dir.path();

        run_git_ok(root, &["switch", "-c", "wip/unmerged"]);
        fs::write(root.join("wip.txt"), "unmerged\n").expect("write");
        run_git_ok(root, &["add", "wip.txt"]);
        run_git_ok(root, &["commit", "-m", "wip commit"]);

        // Protected `main` is merged into `wip/unmerged`, yet must never be offered for `-d`.
        let wip_tasks = git_tasks(root.to_str().expect("utf8"));
        assert!(
            !wip_tasks
                .iter()
                .any(|t| t.command == "git branch -d -- main")
        );
        assert!(wip_tasks.iter().any(|t| t.command == "git switch -"));

        // Unedited `git switch -c ` and `git branch -m ` fail safely without mutating branches.
        let branches_before = run_git_stdout(root, &["branch", "--list"]);
        for incomplete in ["git switch -c ", "git branch -m "] {
            let out = Command::new("sh")
                .arg("-c")
                .arg(incomplete)
                .current_dir(root)
                .env("LC_ALL", "C")
                .output()
                .expect("run incomplete command");
            assert!(!out.status.success());
        }
        assert_eq!(branches_before, run_git_stdout(root, &["branch", "--list"]));

        // Detached HEAD hides `git branch -m ` while keeping `git switch -c ` and `git switch -- main`.
        run_git_ok(root, &["switch", "--detach", "HEAD"]);
        let detached_tasks = git_tasks(root.to_str().expect("utf8"));
        assert!(!detached_tasks.iter().any(|t| t.command == "git branch -m "));
        assert!(detached_tasks.iter().any(|t| t.command == "git switch -c "));
        assert!(
            detached_tasks
                .iter()
                .any(|t| t.command == "git switch -- main")
        );
    }

    #[test]
    fn git_allows_unstaging_accidentally_staged_sensitive_file_without_leaking() {
        let dir = init_repo();
        let root = dir.path();
        fs::write(root.join(".env"), "API_TOKEN=super_secret_token_value\n").expect("write env");
        run_git_ok(root, &["add", ".env"]);

        let tasks = git_tasks(root.to_str().expect("utf8"));
        let unstage_env = tasks
            .iter()
            .find(|t| t.command == "git restore --staged -- ':(literal).env'")
            .expect("unstage .env task");
        assert_eq!(
            unstage_env.preview.as_ref().expect("preview").script,
            HIDDEN_DIFF
        );
        for task in &tasks {
            let preview_text = task.preview.as_ref().map_or_default(|p| p.script.as_str());
            assert!(!preview_text.contains("super_secret_token_value"));
        }
    }

    #[test]
    fn git_conflict_offers_diff_and_stage_resolved_without_destructive_defaults() {
        let dir = init_repo();
        let root = dir.path();

        run_git_ok(root, &["switch", "-c", "side"]);
        fs::write(
            root.join("lib.rs"),
            "pub fn answer() -> u32 {\n    100\n}\n",
        )
        .expect("side");
        run_git_ok(root, &["add", "lib.rs"]);
        run_git_ok(root, &["commit", "-m", "side change"]);

        run_git_ok(root, &["switch", "main"]);
        fs::write(
            root.join("lib.rs"),
            "pub fn answer() -> u32 {\n    200\n}\n",
        )
        .expect("main");
        run_git_ok(root, &["add", "lib.rs"]);
        run_git_ok(root, &["commit", "-m", "main change"]);

        let merge = Command::new("git")
            .arg("-C")
            .arg(root)
            .args([
                "-c",
                "user.name=Test User",
                "-c",
                "user.email=test@example.com",
                "merge",
                "side",
            ])
            .env("LC_ALL", "C")
            .output()
            .expect("merge");
        assert!(
            !merge.status.success() && String::from_utf8_lossy(&merge.stdout).contains("CONFLICT"),
            "expected a real merge conflict: {merge:?}"
        );

        let tasks = git_tasks(root.to_str().expect("utf8"));
        for task in &tasks {
            assert_safe_staged_command(&task.command);
        }
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git diff -- ':(literal)lib.rs'")
        );
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git add -- ':(literal)lib.rs'")
        );
    }

    #[test]
    fn safe_git_ref_rejects_flags_operators_and_control_chars() {
        for good in [
            "main",
            "feature/inspect",
            "fix/issue-123",
            "release/v1.2.3",
            "origin/feature/sub",
            "feat/it's-ok",
        ] {
            assert!(is_safe_git_ref(good), "expected safe ref: {good:?}");
        }
        for bad in [
            "",
            "-",
            "-f",
            "--force",
            "@",
            "HEAD",
            "/leading",
            "trailing/",
            ".leading",
            "trailing.",
            "a..b",
            "a@{1}",
            "a//b",
            "foo/.hidden",
            "branch.lock",
            "a:b",
            "a b",
            "a\\b",
            "a~1",
            "a^2",
            "a?b",
            "a*b",
            "a[0]",
            "bad\nline",
            "bad\x1b[31m",
            "bad\u{202e}bidi",
        ] {
            assert!(!is_safe_git_ref(bad), "expected unsafe ref: {bad:?}");
        }
    }
}
