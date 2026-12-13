//! Bounded, read-only file and Git inspection data producers.
//!
//! - [`file`] produces a syntax-highlighted preview (first ~40 lines including
//!   a title) for a relative file selected under a trusted root directory,
//!   rejecting traversal, symlinks (in any path component), sensitive files,
//!   FIFOs/devices, binary files, and oversized files while stripping
//!   terminal control/bidirectional characters and redacting secret lines.
//! - [`git`] produces editable, strictly read-only `git diff` / `git log` /
//!   `git show` [`ProjectTask`] entries covering current-branch changes,
//!   per-path bounded sanitized diffs, recent branches, and recent commits,
//!   using hardened Git config overrides and bounded subprocess execution.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use zdeck_core::output::{is_invisible, quote_literal_word, sensitive_script};
use zdeck_core::{ProjectTask, Role, StyledSpan, TaskPreview};
use zdeck_providers::CancelToken;
use zdeck_providers::plugin::fs_safe::{
    Probe, is_denied_component, open_confined_regular, open_dir,
};
use zdeck_providers::pool::run_subprocess_bounded_with_status;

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
/// Maximum changed paths turned into individual diff tasks.
const MAX_CHANGED_PATHS: usize = 20;
/// Maximum recent branches queried via `for-each-ref`.
const MAX_RECENT_BRANCHES: usize = 12;
/// Maximum individual branch inspection tasks emitted.
const MAX_BRANCH_TASKS: usize = 5;
/// Maximum total tasks returned by [`git`].
const MAX_GIT_TASKS: usize = 48;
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

/// Produces read-only Git inspection tasks for `cwd`.
///
/// Includes current-branch change summaries, per-path bounded sanitized diffs
/// using [`TaskPreview`], recent branches, and recent commit inspection tasks.
/// Every task carries `workspace: None` and an editable, strictly read-only
/// `git diff`, `git log`, or `git show` command. Returns an empty vector when
/// `cwd` is outside a Git worktree or when `git` is unavailable.
#[must_use]
#[allow(clippy::redundant_pub_crate)]
pub(crate) fn git(cwd: &str) -> Vec<ProjectTask> {
    if cwd.is_empty() || cwd.contains('\0') {
        return Vec::new();
    }
    let cancel = CancelToken::new();
    let started = Instant::now();

    let Some(repo) = resolve_repo(cwd, started, &cancel) else {
        return Vec::new();
    };
    let Some(status) = fetch_status(&repo.toplevel, started, &cancel) else {
        return Vec::new();
    };

    let mut tasks = Vec::new();
    let mut seen_commands = BTreeSet::new();

    push_change_summary_tasks(
        &repo,
        &status,
        started,
        &cancel,
        &mut seen_commands,
        &mut tasks,
    );
    push_path_diff_tasks(
        &repo,
        &status,
        started,
        &cancel,
        &mut seen_commands,
        &mut tasks,
    );
    push_branch_tasks(&repo, started, &cancel, &mut seen_commands, &mut tasks);
    push_commit_tasks(
        &repo,
        &status,
        started,
        &cancel,
        &mut seen_commands,
        &mut tasks,
    );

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

/// One changed path reported by `git status`.
struct ChangedPath {
    repo_path: String,
    orig_path: Option<String>,
    kind: ChangeKind,
}

/// One local branch entry from `git for-each-ref`.
struct BranchSummary {
    is_current: bool,
    name: String,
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

fn remaining_budget(started: Instant) -> Option<Duration> {
    let left = GIT_TOTAL_BUDGET.saturating_sub(started.elapsed());
    (!left.is_zero()).then(|| left.min(GIT_CALL_TIMEOUT))
}

fn run_git(
    dir: &str,
    subcommand: &[&str],
    max_bytes: usize,
    started: Instant,
    cancel: &CancelToken,
) -> GitOutput {
    let Some(timeout) = remaining_budget(started) else {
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

    match run_subprocess_bounded_with_status(
        "git", &args, None, GIT_ENV, timeout, max_bytes, cancel,
    ) {
        Ok(out) if out.status.success() => GitOutput::Ok(out.stdout),
        Err(zdeck_core::QueryError::OutputLimit) => GitOutput::Overflow,
        Ok(_) | Err(_) => GitOutput::Failed,
    }
}

fn resolve_repo(cwd: &str, started: Instant, cancel: &CancelToken) -> Option<RepoInfo> {
    let GitOutput::Ok(bytes) = run_git(
        cwd,
        &["rev-parse", "--show-toplevel", "--show-prefix"],
        MAX_GIT_STDOUT_BYTES,
        started,
        cancel,
    ) else {
        return None;
    };
    let text = String::from_utf8(bytes).ok()?;
    let mut lines = text.lines();
    let toplevel = lines.next()?.trim().to_owned();
    if toplevel.is_empty() {
        return None;
    }
    let prefix = lines.next().unwrap_or_default().trim().to_owned();
    Some(RepoInfo { toplevel, prefix })
}

fn fetch_status(toplevel: &str, started: Instant, cancel: &CancelToken) -> Option<RepoStatus> {
    let GitOutput::Ok(bytes) = run_git(
        toplevel,
        &["status", "--porcelain=v2", "--branch", "-z"],
        MAX_GIT_STDOUT_BYTES,
        started,
        cancel,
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
                    kind: ChangeKind::Conflict,
                });
            }
        } else if let Some(path) = record.strip_prefix("? ") {
            status.untracked_count = status.untracked_count.saturating_add(1);
            status.changes.push(ChangedPath {
                repo_path: path.to_owned(),
                orig_path: None,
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

fn push_change_summary_tasks(
    repo: &RepoInfo,
    status: &RepoStatus,
    started: Instant,
    cancel: &CancelToken,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let summary = clip_chars(&format_changes_summary(status), MAX_DESCRIPTION_CHARS);
    if status.unstaged_count > 0 || status.unmerged_count > 0 {
        let overview = build_status_overview(repo, status, started, cancel);
        push_unique_task(
            tasks,
            seen,
            ProjectTask {
                workspace: None,
                command: String::from("git diff"),
                description: Some(summary.clone()),
                preview: Some(TaskPreview {
                    source: String::from("git status"),
                    hidden_risk: None,
                    script: overview,
                }),
            },
        );
    }
    if status.staged_count > 0 {
        let staged_preview = fetch_diff_preview(
            &repo.toplevel,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--staged",
                "--stat",
            ],
            started,
            cancel,
            "staged changes",
        );
        push_unique_task(
            tasks,
            seen,
            ProjectTask {
                workspace: None,
                command: String::from("git diff --staged"),
                description: Some(clip_chars(
                    &format!("Staged changes · {summary}"),
                    MAX_DESCRIPTION_CHARS,
                )),
                preview: Some(TaskPreview {
                    source: String::from("git diff --staged"),
                    hidden_risk: None,
                    script: staged_preview,
                }),
            },
        );
    }
}

fn build_status_overview(
    repo: &RepoInfo,
    status: &RepoStatus,
    started: Instant,
    cancel: &CancelToken,
) -> String {
    let mut lines = Vec::new();
    lines.push(format!("branch: {}", format_changes_summary(status)));
    for change in status.changes.iter().take(MAX_CHANGED_PATHS) {
        let display = sanitize_line(&relative_to_prefix(&repo.prefix, &change.repo_path));
        if !display.is_empty() {
            lines.push(format!("  {:<15} {display}", change.kind.label()));
        }
    }
    if status.changes.len() > MAX_CHANGED_PATHS {
        lines.push(String::from(PREVIEW_LIMIT_REACHED));
    } else if let GitOutput::Ok(bytes) = run_git(
        &repo.toplevel,
        &["diff", "--no-ext-diff", "--no-textconv", "--stat"],
        MAX_DIFF_STDOUT_BYTES,
        started,
        cancel,
    ) {
        let stat = sanitize_bounded_text(&String::from_utf8_lossy(&bytes), 20, 1024);
        if !stat.is_empty() {
            lines.push(String::new());
            lines.push(stat);
        }
    }
    sanitize_bounded_text(&lines.join("\n"), MAX_DIFF_LINES, MAX_DIFF_BYTES)
}

fn push_path_diff_tasks(
    repo: &RepoInfo,
    status: &RepoStatus,
    started: Instant,
    cancel: &CancelToken,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let branch = format_branch_label(status);
    for change in status.changes.iter().take(MAX_CHANGED_PATHS) {
        let cwd_path = relative_to_prefix(&repo.prefix, &change.repo_path);
        let Some(quoted) = quote_literal_word(&cwd_path) else {
            continue;
        };
        let command = match change.kind {
            ChangeKind::StagedAndUnstaged if !status.unborn => {
                format!("git diff HEAD -- {quoted}")
            }
            ChangeKind::StagedOnly | ChangeKind::StagedAndUnstaged => {
                format!("git diff --staged -- {quoted}")
            }
            ChangeKind::UnstagedOnly | ChangeKind::Conflict => format!("git diff -- {quoted}"),
            ChangeKind::Untracked => format!("git diff --no-index -- /dev/null {quoted}"),
        };

        let script = if is_sensitive_path(&change.repo_path) {
            String::from(HIDDEN_DIFF)
        } else {
            match change.kind {
                ChangeKind::StagedAndUnstaged if !status.unborn => fetch_diff_preview(
                    &repo.toplevel,
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "HEAD",
                        "--",
                        &change.repo_path,
                    ],
                    started,
                    cancel,
                    "changed file (no text diff)",
                ),
                ChangeKind::StagedOnly | ChangeKind::StagedAndUnstaged => fetch_diff_preview(
                    &repo.toplevel,
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--staged",
                        "--",
                        &change.repo_path,
                    ],
                    started,
                    cancel,
                    "staged file (no text diff)",
                ),
                ChangeKind::UnstagedOnly | ChangeKind::Conflict => fetch_diff_preview(
                    &repo.toplevel,
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--",
                        &change.repo_path,
                    ],
                    started,
                    cancel,
                    "modified file (no text diff)",
                ),
                ChangeKind::Untracked => build_untracked_preview(&repo.toplevel, &change.repo_path),
            }
        };

        let detail = change.orig_path.as_deref().map_or_else(
            || format!("{} · {branch}", change.kind.label()),
            |orig| {
                format!(
                    "{} (from {}) · {branch}",
                    change.kind.label(),
                    sanitize_line(orig)
                )
            },
        );
        let source = sanitize_line(&cwd_path);

        push_unique_task(
            tasks,
            seen,
            ProjectTask {
                workspace: None,
                command,
                description: Some(clip_chars(&detail, MAX_DESCRIPTION_CHARS)),
                preview: Some(TaskPreview {
                    source,
                    hidden_risk: None,
                    script,
                }),
            },
        );
    }
}

/// Runs a bounded `git diff` / `git show` command and sanitizes its output.
fn fetch_diff_preview(
    toplevel: &str,
    subcommand: &[&str],
    started: Instant,
    cancel: &CancelToken,
    empty_fallback: &str,
) -> String {
    match run_git(toplevel, subcommand, MAX_DIFF_STDOUT_BYTES, started, cancel) {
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

fn push_branch_tasks(
    repo: &RepoInfo,
    started: Instant,
    cancel: &CancelToken,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    let branches = fetch_recent_branches(&repo.toplevel, started, cancel);
    if branches.is_empty() {
        return;
    }

    let names: Vec<&str> = branches.iter().take(4).map(|b| b.name.as_str()).collect();
    let more = if branches.len() > 4 { " …" } else { "" };
    let description = clip_chars(
        &format!(
            "Recent branches ({}): {}{more}",
            branches.len(),
            names.join(", ")
        ),
        MAX_DESCRIPTION_CHARS,
    );

    let mut summary_lines = Vec::with_capacity(branches.len());
    for branch in &branches {
        let marker = if branch.is_current { '*' } else { ' ' };
        let subject = safe_commit_subject(&branch.subject);
        summary_lines.push(format!(
            "{marker} {}  {}  ({})  {subject}",
            branch.name, branch.short_hash, branch.rel_date
        ));
    }
    let script = sanitize_bounded_text(&summary_lines.join("\n"), MAX_DIFF_LINES, MAX_DIFF_BYTES);

    push_unique_task(
        tasks,
        seen,
        ProjectTask {
            workspace: None,
            command: String::from("git log --oneline --decorate --graph -n 15 --branches"),
            description: Some(description),
            preview: Some(TaskPreview {
                source: String::from("git branches"),
                hidden_risk: None,
                script,
            }),
        },
    );

    let mut emitted = 0_usize;
    for branch in &branches {
        if emitted >= MAX_BRANCH_TASKS {
            break;
        }
        if branch.is_current || !is_safe_git_ref(&branch.name) {
            continue;
        }
        let Some(quoted) = quote_literal_word(&branch.name) else {
            continue;
        };
        let subject = safe_commit_subject(&branch.subject);
        let desc = clip_chars(
            &format!("Branch {} · {} · {subject}", branch.name, branch.rel_date),
            MAX_DESCRIPTION_CHARS,
        );
        let log_preview = fetch_branch_log_preview(
            &repo.toplevel,
            &branch.name,
            &branch.short_hash,
            &branch.rel_date,
            &subject,
            started,
            cancel,
        );
        let command = format!("git log --oneline -n 10 {quoted}");
        push_unique_task(
            tasks,
            seen,
            ProjectTask {
                workspace: None,
                command,
                description: Some(desc),
                preview: Some(TaskPreview {
                    source: branch.name.clone(),
                    hidden_risk: None,
                    script: log_preview,
                }),
            },
        );
        emitted = emitted.saturating_add(1);
    }
}

fn fetch_recent_branches(
    toplevel: &str,
    started: Instant,
    cancel: &CancelToken,
) -> Vec<BranchSummary> {
    let count_arg = format!("--count={MAX_RECENT_BRANCHES}");
    let GitOutput::Ok(bytes) = run_git(
        toplevel,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            &count_arg,
            "--format=%(HEAD)%1f%(refname:short)%1f%(objectname:short)%1f%(committerdate:relative)%1f%(contents:subject)",
            "refs/heads",
        ],
        MAX_GIT_STDOUT_BYTES,
        started,
        cancel,
    ) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\u{1f}');
        let head = parts.next().unwrap_or_default();
        let name = sanitize_line(parts.next().unwrap_or_default());
        let short_hash = sanitize_line(parts.next().unwrap_or_default());
        let rel_date = sanitize_line(parts.next().unwrap_or_default());
        let subject = sanitize_line(parts.next().unwrap_or_default());
        if name.is_empty() {
            continue;
        }
        out.push(BranchSummary {
            is_current: head.trim() == "*",
            name,
            short_hash,
            rel_date,
            subject,
        });
    }
    out
}

fn fetch_branch_log_preview(
    toplevel: &str,
    branch: &str,
    short_hash: &str,
    rel_date: &str,
    subject: &str,
    started: Instant,
    cancel: &CancelToken,
) -> String {
    let fallback = format!("{short_hash} ({rel_date}) {subject}");
    let ref_name = format!("refs/heads/{branch}");
    match run_git(
        toplevel,
        &["log", "-n", "8", "--format=%h %cs %s", &ref_name],
        MAX_DIFF_STDOUT_BYTES,
        started,
        cancel,
    ) {
        GitOutput::Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let sanitized = sanitize_bounded_text(&text, MAX_DIFF_LINES, MAX_DIFF_BYTES);
            if sanitized.is_empty() {
                fallback
            } else {
                sanitized
            }
        }
        GitOutput::Overflow => format!("{fallback}\n{PREVIEW_LIMIT_REACHED}"),
        GitOutput::Failed => fallback,
    }
}

fn push_commit_tasks(
    repo: &RepoInfo,
    status: &RepoStatus,
    started: Instant,
    cancel: &CancelToken,
    seen: &mut BTreeSet<String>,
    tasks: &mut Vec<ProjectTask>,
) {
    if status.unborn {
        return;
    }
    let commits = fetch_recent_commits(&repo.toplevel, started, cancel);
    if commits.is_empty() {
        return;
    }

    let branch_summary = format_changes_summary(status);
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
        ProjectTask {
            workspace: None,
            command: String::from("git log -n 10 --oneline --decorate"),
            description: Some(clip_chars(
                &format!("Recent commits · {branch_summary}"),
                MAX_DESCRIPTION_CHARS,
            )),
            preview: Some(TaskPreview {
                source: String::from("git log"),
                hidden_risk: None,
                script: log_script,
            }),
        },
    );

    if let Some(head) = commits.first() {
        let head_subject = safe_commit_subject(&head.subject);
        let show_preview = fetch_diff_preview(
            &repo.toplevel,
            &[
                "show",
                "--stat",
                "--no-ext-diff",
                "--no-textconv",
                "--format=medium",
                "HEAD",
            ],
            started,
            cancel,
            &format!("{} {head_subject}", head.short_hash),
        );
        push_unique_task(
            tasks,
            seen,
            ProjectTask {
                workspace: None,
                command: String::from("git show --stat HEAD"),
                description: Some(clip_chars(
                    &format!("Latest commit {}: {head_subject}", head.short_hash),
                    MAX_DESCRIPTION_CHARS,
                )),
                preview: Some(TaskPreview {
                    source: String::from("HEAD"),
                    hidden_risk: None,
                    script: show_preview,
                }),
            },
        );
    }
}

fn fetch_recent_commits(
    toplevel: &str,
    started: Instant,
    cancel: &CancelToken,
) -> Vec<CommitSummary> {
    let GitOutput::Ok(bytes) = run_git(
        toplevel,
        &["log", "-n", "10", "--format=%h%x1f%cs%x1f%s"],
        MAX_GIT_STDOUT_BYTES,
        started,
        cancel,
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

/// Returns `true` when `branch` is safe to pass as a positional Git ref argument.
fn is_safe_git_ref(branch: &str) -> bool {
    !branch.is_empty()
        && !branch.starts_with('-')
        && !branch.contains("..")
        && !branch.contains(':')
        && !branch.chars().any(is_unsafe_display_char)
        && quote_literal_word(branch).is_some()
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
            git(dir.path().to_str().expect("utf8")),
            Vec::<ProjectTask>::new()
        );
        assert_eq!(git(""), Vec::<ProjectTask>::new());
    }

    #[test]
    fn git_produces_safe_read_only_tasks_diffs_and_branches() {
        let dir = init_repo();
        let root = dir.path();

        // Create a second branch with a commit, then switch back to main.
        run_git_ok(root, &["checkout", "-b", "feature/inspect"]);
        fs::write(root.join("feature.txt"), "branch work\n").expect("write");
        run_git_ok(root, &["add", "feature.txt"]);
        run_git_ok(root, &["commit", "-m", "add feature note"]);
        run_git_ok(root, &["checkout", "main"]);

        // Create unstaged, staged, untracked, and sensitive changes.
        fs::write(root.join("lib.rs"), "pub fn answer() -> u32 {\n    43\n}\n").expect("modify");
        fs::write(root.join("staged.rs"), "pub const VERSION: u32 = 1;\n").expect("write staged");
        run_git_ok(root, &["add", "staged.rs"]);
        fs::write(
            root.join("new file.txt"),
            "hello \x1b[31mworld\x1b[0m\nTOKEN=ghp_1234567890abcdefghij123456\n",
        )
        .expect("write untracked");
        fs::write(root.join(".env"), "SECRET_KEY=must_never_leak\n").expect("write env");

        let tasks = git(root.to_str().expect("utf8"));
        assert_ne!(tasks, Vec::<ProjectTask>::new());

        for task in &tasks {
            assert_eq!(task.workspace, None, "workspace must be None: {task:?}");
            assert!(
                task.description.as_deref().is_some_and(|d| !d.is_empty()),
                "expected description on {task:?}"
            );
            assert!(
                task.command.starts_with("git diff")
                    || task.command.starts_with("git log")
                    || task.command.starts_with("git show"),
                "non-inspection command: {}",
                task.command
            );
            let preview_text = task.preview.as_ref().map_or_default(|p| p.script.as_str());
            assert!(
                !preview_text.contains("must_never_leak"),
                "leaked .env in {task:?}"
            );
            assert!(
                !preview_text.contains("ghp_1234567890"),
                "leaked token in {task:?}"
            );
            assert!(!preview_text.contains('\x1b'), "leaked ANSI in {task:?}");
        }

        // Per-path diff for modified lib.rs.
        let lib_task = tasks
            .iter()
            .find(|t| t.command == "git diff -- lib.rs")
            .expect("lib.rs diff task");
        let lib_preview = lib_task.preview.as_ref().expect("lib preview");
        assert_eq!(lib_preview.source, "lib.rs");
        assert!(
            lib_preview.script.contains("-    42"),
            "{}",
            lib_preview.script
        );
        assert!(
            lib_preview.script.contains("+    43"),
            "{}",
            lib_preview.script
        );

        // Per-path diff for staged file.
        let staged_task = tasks
            .iter()
            .find(|t| t.command == "git diff --staged -- staged.rs")
            .expect("staged.rs diff task");
        assert!(
            staged_task
                .preview
                .as_ref()
                .expect("staged preview")
                .script
                .contains("VERSION")
        );

        // Untracked file with space is shell-quoted and sanitized.
        let untracked_task = tasks
            .iter()
            .find(|t| t.command == "git diff --no-index -- /dev/null 'new file.txt'")
            .expect("untracked task");
        let untracked_script = &untracked_task.preview.as_ref().expect("preview").script;
        assert!(
            untracked_script.contains("+hello world"),
            "{untracked_script}"
        );
        assert!(untracked_script.contains(HIDDEN_LINE), "{untracked_script}");

        // Sensitive .env diff is hidden.
        let env_task = tasks
            .iter()
            .find(|t| t.command.contains(".env"))
            .expect(".env task");
        assert_eq!(
            env_task.preview.as_ref().expect("env preview").script,
            HIDDEN_DIFF
        );

        // Recent branches summary and feature branch inspection exist.
        assert!(
            tasks.iter().any(|t| t.preview.as_ref().is_some_and(
                |p| p.source == "git branches" && p.script.contains("feature/inspect")
            )),
            "expected recent branches summary in {tasks:?}"
        );
        assert!(
            tasks
                .iter()
                .any(|t| t.command == "git log --oneline -n 10 feature/inspect"),
            "expected branch inspection command in {tasks:?}"
        );
    }

    #[test]
    fn git_ignores_untrusted_fsmonitor_hooks_external_diff_and_textconv() {
        let dir = init_repo();
        let root = dir.path();
        let marker = root.join("pwned.txt");
        let cmd = format!("sh -c 'echo pwned > {}'", marker.display());

        run_git_ok(root, &["config", "core.fsmonitor", &cmd]);
        run_git_ok(root, &["config", "diff.external", &cmd]);
        run_git_ok(root, &["config", "diff.evil.textconv", &cmd]);
        fs::write(root.join(".gitattributes"), "*.rs diff=evil\n").expect("write attrs");
        fs::write(root.join("lib.rs"), "pub fn answer() -> u32 {\n    99\n}\n").expect("modify");

        let tasks = git(root.to_str().expect("utf8"));
        assert_ne!(tasks, Vec::<ProjectTask>::new());
        assert!(!marker.exists(), "untrusted git config executed!");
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

        let tasks = git(root.to_str().expect("utf8"));
        let readme = tasks
            .iter()
            .find(|t| t.command == "git diff -- README.md")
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
            .find(|t| t.command == "git diff --staged -- renamed.rs")
            .expect("renamed task");
        assert!(
            renamed
                .description
                .as_deref()
                .is_some_and(|d| d.contains("from lib.rs")),
            "expected rename provenance in {:?}",
            renamed.description
        );
    }

    #[test]
    fn git_works_on_clean_and_unborn_repositories() {
        let clean = init_repo();
        let clean_tasks = git(clean.path().to_str().expect("utf8"));
        assert_ne!(clean_tasks, Vec::<ProjectTask>::new());
        assert!(clean_tasks.iter().all(|t| t.workspace.is_none()));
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
        let unborn_tasks = git(unborn.path().to_str().expect("utf8"));
        assert!(
            unborn_tasks
                .iter()
                .any(|t| t.command == "git diff --staged -- first.rs"),
            "expected staged diff on unborn repo in {unborn_tasks:?}"
        );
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

        let tasks = git(sub.to_str().expect("utf8"));
        assert!(
            tasks.iter().any(|t| t.command == "git diff -- inside.rs"),
            "expected cwd-relative inside.rs in {tasks:?}"
        );
        assert!(
            tasks.iter().any(|t| t.command == "git diff -- ../lib.rs"),
            "expected cwd-relative ../lib.rs in {tasks:?}"
        );
    }
}
