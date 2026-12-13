//! Classification of rendered output words into typed, pickable tokens.

use std::collections::BTreeSet;

use super::render::LineRenderer;
use super::{CaptureStatus, MAX_TOKENS, OutputExtraction};
use crate::proto::{OutputToken, OutputTokenKind};

/// Longest token offered, in characters; longer words are skipped.
const MAX_TOKEN_CHARS: usize = 2048;
/// URL schemes recognized as [`OutputTokenKind::Url`].
const URL_SCHEMES: [&str; 5] = ["https://", "http://", "ssh://", "file://", "git://"];
/// Leading characters stripped from a word before classification.
const LEADING_PUNCT: &[char] = &['(', '[', '{', '<', '\'', '"', '*', '`'];
/// Trailing characters always stripped from a word before classification.
const TRAILING_PUNCT: &[char] = &['.', ',', ';', ':', '!', '?', '\'', '"', '*', '`'];

/// Renders raw terminal output and extracts deduplicated tokens in source order.
///
/// Returns [`CaptureStatus::InlineApp`] with no tokens when the output moved
/// the cursor up or to absolute positions.
///
/// ```
/// use zdeck_core::output::{CaptureStatus, scan_output};
/// use zdeck_core::proto::OutputTokenKind;
///
/// let out = scan_output(b"see https://example.com/docs, then src/lib.rs:12:4\n");
/// assert_eq!(out.status, CaptureStatus::Captured);
/// let kinds: Vec<_> = out.tokens.iter().map(|t| t.kind).collect();
/// assert_eq!(kinds, [OutputTokenKind::Url, OutputTokenKind::Location]);
/// ```
#[must_use]
pub fn scan_output(bytes: &[u8]) -> OutputExtraction {
    scan_output_inner(bytes, false)
}

/// Same as [`scan_output`], starting inside PEM-suppression mode because a
/// `-----BEGIN ` marker was observed before ring-buffer eviction dropped it.
#[must_use]
pub(super) fn scan_output_truncated_pem(bytes: &[u8]) -> OutputExtraction {
    scan_output_inner(bytes, true)
}

fn scan_output_inner(bytes: &[u8], start_in_pem: bool) -> OutputExtraction {
    let text = String::from_utf8_lossy(bytes);
    let mut renderer = LineRenderer::new();
    let mut scanner = Scanner {
        in_pem: start_in_pem,
        ..Scanner::default()
    };
    let mut sink = |line: &str| scanner.line(line);
    for ch in text.chars() {
        renderer.feed(ch, &mut sink);
    }
    renderer.finish(&mut sink);

    if renderer.inline_app() {
        return OutputExtraction {
            tokens: Vec::new(),
            status: CaptureStatus::InlineApp,
            capture_truncated: false,
            token_limit_reached: false,
        };
    }
    OutputExtraction {
        tokens: scanner.tokens,
        status: CaptureStatus::Captured,
        capture_truncated: false,
        token_limit_reached: scanner.full,
    }
}

/// Collects tokens line by line, skipping PEM blocks.
#[derive(Debug, Default)]
struct Scanner {
    tokens: Vec<OutputToken>,
    seen: BTreeSet<String>,
    full: bool,
    in_pem: bool,
}

impl Scanner {
    fn line(&mut self, line: &str) {
        if self.full {
            return;
        }
        if self.in_pem {
            self.in_pem = !line.contains("-----END");
            return;
        }
        if line.contains("-----BEGIN ") {
            self.in_pem = !line.contains("-----END");
            return;
        }
        for word in line.split(is_separator) {
            if self.full {
                return;
            }
            self.word(word);
        }
    }

    fn word(&mut self, raw: &str) {
        if raw.is_empty() || raw.chars().nth(MAX_TOKEN_CHARS).is_some() {
            return;
        }
        let word = trim_word(raw);
        if word.is_empty() || contains_secret(word) || has_url_userinfo(word) {
            return;
        }
        if let Some((key, value)) = word.split_once('=') {
            if is_secret_key_name(key) {
                return;
            }
            let rhs = trim_word(value);
            if has_url_userinfo(rhs) {
                return;
            }
        }
        if let Some(url) = find_url(word) {
            if !has_url_userinfo(url) {
                self.emit(OutputTokenKind::Url, url);
            }
            return;
        }
        let word = match word.rsplit_once('=') {
            Some((_, value)) if !value.is_empty() => trim_word(value),
            _ => word,
        };
        if let Some((kind, value)) = classify(word) {
            self.emit(kind, value);
        }
    }

    fn emit(&mut self, kind: OutputTokenKind, value: &str) {
        if self.full || value.is_empty() || self.seen.contains(value) {
            return;
        }
        self.seen.insert(value.to_owned());
        self.tokens.push(OutputToken {
            kind,
            value: value.to_owned(),
        });
        if self.tokens.len() >= MAX_TOKENS {
            self.full = true;
        }
    }
}

/// Characters that never belong to a token and split words.
const fn is_separator(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | '<' | '>' | '|' | '\u{FFFD}')
}

/// Strips surrounding punctuation, keeping closing brackets that are balanced.
fn trim_word(word: &str) -> &str {
    let mut word = word.trim_start_matches(LEADING_PUNCT);
    loop {
        let trimmed = word.trim_end_matches(TRAILING_PUNCT);
        let trimmed = strip_unbalanced_close(trimmed);
        if trimmed.len() == word.len() {
            return trimmed;
        }
        word = trimmed;
    }
}

/// Removes one trailing `)`, `]`, `}`, or `>` that has no matching opener.
fn strip_unbalanced_close(word: &str) -> &str {
    let Some(last) = word.chars().next_back() else {
        return word;
    };
    let open = match last {
        ')' => '(',
        ']' => '[',
        '}' => '{',
        '>' => '<',
        _ => return word,
    };
    let opens = word.chars().filter(|&ch| ch == open).count();
    let closes = word.chars().filter(|&ch| ch == last).count();
    if closes > opens {
        word.strip_suffix(last).unwrap_or(word)
    } else {
        word
    }
}

/// Classifies a trimmed non-URL word.
fn classify(word: &str) -> Option<(OutputTokenKind, &str)> {
    if word.is_empty() {
        return None;
    }
    if is_uuid(word) {
        return Some((OutputTokenKind::Uuid, word));
    }
    if let Some(ip) = find_ip(word) {
        return Some((OutputTokenKind::Ip, ip));
    }
    if let Some(location) = location(word) {
        return Some((OutputTokenKind::Location, location));
    }
    if is_hex_id(word) {
        return Some((OutputTokenKind::HexId, word));
    }
    if is_path(word) {
        return Some((OutputTokenKind::Path, word));
    }
    None
}

// ---------------------------------------------------------------------------
// Secrets
// ---------------------------------------------------------------------------

/// Returns `true` when an env/config key left of `=` looks like a secret name.
pub(super) fn is_secret_key_name(key: &str) -> bool {
    const KEYWORDS: &[&str] = &[
        "secret",
        "token",
        "passw",
        "password",
        "passwd",
        "credential",
        "auth",
        "api_key",
        "apikey",
        "private",
    ];
    let lower = key.to_ascii_lowercase();
    KEYWORDS.iter().any(|kw| lower.contains(kw))
}

/// Returns `true` when `text` contains a URL with embedded `user:pass@` credentials.
fn has_url_userinfo(text: &str) -> bool {
    let Some(scheme_pos) = text.find("://") else {
        return false;
    };
    let rest = text.get(scheme_pos.saturating_add(3)..).unwrap_or_default();
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((userinfo, _host)) = authority.split_once('@') else {
        return false;
    };
    userinfo.contains(':')
}

/// Catch JSON, TOML and spaced assignments anywhere in a line, including
/// nested objects. Keep paths like `src/auth.rs:42` and `auth::login` visible.
pub(super) fn sensitive_assignment(line: &str) -> bool {
    let mut start = 0;
    for (pos, sep) in line.match_indices(['=', ':']) {
        let field = line
            .get(start..pos)
            .unwrap_or_default()
            .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '\'' | '"'))
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-'))
            .next()
            .unwrap_or_default();
        start = pos.saturating_add(1);
        if sep == ":" && line.get(start..).is_some_and(|tail| tail.starts_with(':')) {
            continue;
        }
        if !field.is_empty() && credential_field(field) {
            return true;
        }
    }
    false
}

/// Conservative display filter for project scripts and their summaries.
/// Command namespaces such as `auth::login` and `auth:test` aren't credentials.
#[must_use]
pub fn sensitive_script(text: &str) -> bool {
    if text.contains("-----BEGIN ") {
        return true;
    }
    let mut words = text.split_whitespace().peekable();
    while let Some(word) = words.next() {
        let field = word.trim_matches(['\'', '"']);
        if contains_secret(word)
            || field.split_once("://").is_some_and(|(_, rest)| {
                rest.split(['/', '?', '#'])
                    .next()
                    .is_some_and(|authority| authority.contains('@'))
            })
            || field
                .split_once('=')
                .is_some_and(|(key, _)| credential_field(key))
            || field.split_once(':').is_some_and(|(key, _)| {
                matches!(
                    key.to_ascii_lowercase().as_str(),
                    "authorization" | "proxy-authorization" | "x-api-key"
                )
            })
            || words.peek().is_some()
                && (field.eq_ignore_ascii_case("bearer")
                    || field.starts_with("--") && credential_field(field))
        {
            return true;
        }
    }
    false
}

fn credential_field(key: &str) -> bool {
    let key = key
        .trim_start_matches('-')
        .to_ascii_lowercase()
        .replace('-', "_");
    [
        "token",
        "secret",
        "password",
        "passwd",
        "auth",
        "authorization",
        "api_key",
        "apikey",
        "credential",
        "credentials",
        "private_key",
        "access_key",
        "secret_key",
    ]
    .iter()
    .any(|name| {
        key == *name
            || key
                .strip_suffix(name)
                .is_some_and(|prefix| prefix.ends_with('_'))
    })
}

/// Returns whether any credential-shaped token starts at a word boundary in `word`.
fn contains_secret(word: &str) -> bool {
    let mut prev: Option<char> = None;
    for (index, ch) in word.char_indices() {
        let boundary = prev.is_none_or(|p| !p.is_ascii_alphanumeric());
        prev = Some(ch);
        if boundary && word.get(index..).is_some_and(starts_with_secret) {
            return true;
        }
    }
    false
}

fn starts_with_secret(rest: &str) -> bool {
    let run = |s: &str, min: usize, allowed: fn(char) -> bool| {
        s.chars().take(min).filter(|&ch| allowed(ch)).count() == min
    };
    let upper_digit = |ch: char| ch.is_ascii_uppercase() || ch.is_ascii_digit();
    let alnum = |ch: char| ch.is_ascii_alphanumeric();
    let alnum_underscore = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
    let alnum_dash = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_');

    for prefix in ["AKIA", "ASIA"] {
        if let Some(tail) = rest.strip_prefix(prefix)
            && run(tail, 16, upper_digit)
        {
            return true;
        }
    }
    for prefix in ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"] {
        if let Some(tail) = rest.strip_prefix(prefix)
            && run(tail, 20, alnum)
        {
            return true;
        }
    }
    if let Some(tail) = rest.strip_prefix("github_pat_")
        && run(tail, 20, alnum_underscore)
    {
        return true;
    }
    for prefix in ["sk-", "glpat-"] {
        if let Some(tail) = rest.strip_prefix(prefix)
            && run(tail, 20, alnum_dash)
        {
            return true;
        }
    }
    for prefix in ["xoxa-", "xoxb-", "xoxp-", "xoxr-", "xoxs-"] {
        if let Some(tail) = rest.strip_prefix(prefix)
            && run(tail, 10, alnum_dash)
        {
            return true;
        }
    }
    is_jwt_prefix(rest)
}

/// Matches `eyJ<base64url>.eyJ`, the header and payload of a JSON Web Token.
fn is_jwt_prefix(rest: &str) -> bool {
    let Some(tail) = rest.strip_prefix("eyJ") else {
        return false;
    };
    let base64url = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_');
    let header_len = tail.chars().take_while(|&ch| base64url(ch)).count();
    tail.get(header_len..)
        .is_some_and(|after| after.starts_with(".eyJ"))
}

// ---------------------------------------------------------------------------
// URLs, UUIDs, IPs
// ---------------------------------------------------------------------------

/// Returns the URL starting at the earliest recognized scheme in `word`.
fn find_url(word: &str) -> Option<&str> {
    let start = URL_SCHEMES
        .iter()
        .filter_map(|scheme| {
            let index = word.find(scheme)?;
            let boundary = word
                .get(..index)
                .and_then(|before| before.chars().next_back())
                .is_none_or(|p| !p.is_ascii_alphanumeric());
            let rest = word.get(index.checked_add(scheme.len())?..)?;
            (boundary && rest.chars().any(|ch| ch.is_alphanumeric() || ch == '/')).then_some(index)
        })
        .min()?;
    let url = trim_word(word.get(start..)?);
    (!url.is_empty()).then_some(url)
}

/// Matches the canonical `8-4-4-4-12` hexadecimal UUID form.
fn is_uuid(word: &str) -> bool {
    word.len() == 36
        && word.char_indices().all(|(index, ch)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                ch == '-'
            } else {
                ch.is_ascii_hexdigit()
            }
        })
}

/// Finds an IPv4 address (optionally with `:port` or `/prefix`) or an IPv6 address.
fn find_ip(word: &str) -> Option<&str> {
    if is_ipv4(word) || is_ipv6(word) {
        return Some(word);
    }
    if let Some((host, prefix)) = word.split_once('/')
        && is_ipv4(host)
        && is_decimal_at_most(prefix, 32)
    {
        return Some(word);
    }
    if let Some((host, port)) = word.split_once(':')
        && is_ipv4(host)
        && is_decimal_at_most(port, 65_535)
    {
        return Some(host);
    }
    // `[::1]:8080` loses its `[` during trimming.
    if let Some((host, rest)) = word.split_once(']')
        && is_ipv6(host)
        && (rest.is_empty()
            || rest
                .strip_prefix(':')
                .is_some_and(|p| is_decimal_at_most(p, 65_535)))
    {
        return Some(host);
    }
    None
}

fn is_decimal_at_most(text: &str, max: u32) -> bool {
    !text.is_empty()
        && text.len() <= 5
        && text.chars().all(|ch| ch.is_ascii_digit())
        && text.parse::<u32>().is_ok_and(|value| value <= max)
}

fn is_ipv4(text: &str) -> bool {
    let mut parts = 0_usize;
    for part in text.split('.') {
        parts = parts.saturating_add(1);
        if part.is_empty() || part.len() > 3 || !is_decimal_at_most(part, 255) {
            return false;
        }
    }
    parts == 4
}

fn is_ipv6(text: &str) -> bool {
    if text.len() < 3
        || text.len() > 45
        || !text.contains(':')
        || !text
            .chars()
            .all(|ch| ch.is_ascii_hexdigit() || matches!(ch, ':' | '.'))
    {
        return false;
    }
    // An embedded IPv4 tail counts as two groups; `::1.2.3.4` keeps its `::`.
    let (head, v4_groups) = if text.contains('.') {
        match text.rsplit_once(':') {
            Some((head, tail)) if is_ipv4(tail) => {
                let head = if head.ends_with(':') {
                    format!("{head}:")
                } else {
                    head.to_owned()
                };
                (head, 2_usize)
            }
            _ => return false,
        }
    } else {
        (text.to_owned(), 0)
    };
    let groups = |side: &str| -> Option<usize> {
        if side.is_empty() {
            return Some(0);
        }
        let mut count = 0_usize;
        for group in side.split(':') {
            if group.is_empty() || group.len() > 4 {
                return None;
            }
            count = count.saturating_add(1);
        }
        Some(count)
    };
    match head.split_once("::") {
        Some((left, right)) => {
            let (Some(left), Some(right)) = (groups(left), groups(right)) else {
                return false;
            };
            let total = left.saturating_add(right).saturating_add(v4_groups);
            (1..8).contains(&total)
        }
        None => groups(&head).is_some_and(|count| count.saturating_add(v4_groups) == 8),
    }
}

// ---------------------------------------------------------------------------
// Locations, hex IDs, paths
// ---------------------------------------------------------------------------

/// Matches `path/to/file.ext:LINE` or `path/to/file.ext:LINE:COL`, ignoring any
/// `:text` that follows (as in `grep -n` output).
fn location(word: &str) -> Option<&str> {
    let (path, rest) = word.split_once(':')?;
    if !looks_like_file(path) {
        return None;
    }
    let line_len = digit_run(rest);
    if line_len == 0 {
        return None;
    }
    let after_line = rest.get(line_len..)?;
    let col_len = after_line.strip_prefix(':').map_or(0, digit_run);
    let after_col = if col_len > 0 {
        after_line.get(col_len.checked_add(1)?..)?
    } else {
        after_line
    };
    if !after_col.is_empty() && !after_col.starts_with(':') {
        return None;
    }
    let len = word.len().checked_sub(after_col.len())?;
    word.get(..len)
}

fn digit_run(text: &str) -> usize {
    text.chars().take_while(char::is_ascii_digit).count()
}

/// A path that names a file: it has a directory part or a file extension.
fn looks_like_file(path: &str) -> bool {
    if path.is_empty() || !path.chars().all(is_path_char) || !has_letter(path) {
        return false;
    }
    if path.contains('/') {
        return true;
    }
    path.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty()
            && !ext.is_empty()
            && ext.chars().all(|ch| ch.is_ascii_alphanumeric())
            && ext.chars().any(|ch| ch.is_ascii_alphabetic())
    })
}

/// Matches 7–64 lowercase hex characters mixing digits and letters, or a
/// lowercase hex run of 12 or more (git SHAs, container IDs, digests).
///
/// All-digit words are numbers (sizes, timestamps), not identifiers.
fn is_hex_id(word: &str) -> bool {
    let len = word.len();
    if !(7..=64).contains(&len)
        || !word
            .chars()
            .all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch))
    {
        return false;
    }
    let has_digit = word.chars().any(|ch| ch.is_ascii_digit());
    let has_letter = word.chars().any(|ch| ch.is_ascii_alphabetic());
    has_letter && (has_digit || len >= 12)
}

/// A path-like word: it contains `/` and at least one letter.
fn is_path(word: &str) -> bool {
    word.contains('/') && has_letter(word) && word.chars().all(is_path_char)
}

fn has_letter(word: &str) -> bool {
    word.chars().any(char::is_alphabetic)
}

fn is_path_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric()
        || matches!(
            ch,
            '/' | '.' | '_' | '-' | '~' | '+' | '@' | '%' | ',' | ':' | '#' | '(' | ')' | '[' | ']'
        )
        || (!ch.is_ascii() && ch.is_alphanumeric())
}
