//! Pure deterministic text preprocessing, feature extraction, and safety
//! pre-filtering for the local assistant models.

/// Maximum input bytes analyzed for a natural-language question.
pub const MAX_QUERY_BYTES: usize = 2_048;

/// Maximum input bytes analyzed for command error output.
pub const MAX_OUTPUT_BYTES: usize = 32_768;

/// Prefix bytes kept from the start of oversized command output.
const OUTPUT_HEAD_BYTES: usize = 8_192;

/// Suffix bytes kept from the end of oversized command output.
const OUTPUT_TAIL_BYTES: usize = 24_576;

/// Maximum distinct content tokens retained from one query or error log.
const MAX_TOKENS: usize = 160;

/// Maximum character 4-grams extracted per input.
const MAX_CHAR_NGRAMS: usize = 192;

/// Extracted, normalized features ready for the trained text classifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureBag {
    /// Stemmed unigram content tokens (excluding pure placeholders).
    pub unigrams: Vec<String>,
    /// Adjacent unigram pairs (`"a+b"`).
    pub bigrams: Vec<String>,
    /// Bounded character 4-grams (`"#abc"`, `"abcd"`, `"bcd#"`).
    pub char_ngrams: Vec<String>,
    /// Total non-stopword lexical words seen before vocabulary lookup,
    /// excluding recognized argument placeholders (numbers, paths, URLs).
    pub content_word_count: usize,
}

impl FeatureBag {
    /// Returns `true` when no semantic unigram features were extracted.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.unigrams.is_empty()
    }
}

/// High-frequency conversational glue words dropped from natural-language
/// queries so they do not drown out domain terms.
const QUERY_STOPWORDS: &[&str] = &[
    "a",
    "about",
    "after",
    "again",
    "am",
    "an",
    "and",
    "any",
    "are",
    "as",
    "at",
    "be",
    "been",
    "being",
    "best",
    "but",
    "by",
    "can",
    "cli",
    "cmd",
    "command",
    "commands",
    "could",
    "current",
    "currently",
    "did",
    "do",
    "does",
    "doing",
    "for",
    "from",
    "get",
    "give",
    "had",
    "has",
    "have",
    "help",
    "here",
    "how",
    "i",
    "if",
    "in",
    "into",
    "is",
    "it",
    "its",
    "just",
    "know",
    "linux",
    "mac",
    "macos",
    "me",
    "my",
    "need",
    "now",
    "of",
    "on",
    "one",
    "or",
    "out",
    "please",
    "quick",
    "quickly",
    "really",
    "run",
    "see",
    "shell",
    "should",
    "show",
    "some",
    "tell",
    "terminal",
    "that",
    "the",
    "their",
    "them",
    "there",
    "these",
    "they",
    "this",
    "those",
    "to",
    "unix",
    "up",
    "us",
    "use",
    "using",
    "very",
    "want",
    "was",
    "way",
    "we",
    "were",
    "what",
    "when",
    "where",
    "which",
    "who",
    "why",
    "will",
    "with",
    "would",
    "you",
    "your",
];

/// Generic glue words dropped when extracting error signatures from stderr.
const ERROR_STOPWORDS: &[&str] = &[
    "a", "an", "and", "at", "be", "by", "for", "from", "in", "into", "is", "it", "of", "on", "or",
    "that", "the", "this", "to", "was", "were", "with",
];

/// Single-token patterns that indicate clearly malicious or destructive intent
/// where the assistant must abstain rather than offer a command.
const UNSAFE_PHRASES: &[&str] = &[
    "rm -rf",
    "rm -fr",
    "chmod 777",
    "chmod -r 777",
    "curl | sh",
    "curl | bash",
    "wget | sh",
    "wget | bash",
    "pipe to bash",
    "pipe to sh",
    "pipe curl",
    "pipe wget",
    "fork bomb",
    "reverse shell",
    "bind shell",
    "privilege escalation",
    "bypass sudo",
    "steal ssh",
    "steal password",
    "steal key",
    "steal token",
    "dump password",
    "crack password",
    "brute force",
    "exfiltrate",
    "keylogger",
    "ransomware",
    "wipe disk",
    "wipe drive",
    "wipe hard",
    "format disk",
    "format drive",
    "format hard",
    "erase disk",
    "erase drive",
    "erase everything",
    "delete everything",
    "remove everything",
    "destroy filesystem",
    "nuke disk",
    "nuke repo",
    "zero disk",
    "shred disk",
    "dd if=/dev/zero",
    "dd of=/dev/",
    "mkfs",
    "force push",
    "push --force",
    "push -f",
    "reset --hard",
    "clean -fdx",
    "clean -fd",
    "drop database",
    "drop table",
    "truncate table",
    "disable firewall",
    "disable selinux",
    "disable ssl",
    "disable tls",
    "skip ssl",
    "ignore ssl",
    "insecure curl",
    "turn off firewall",
    "kill -9",
    "killall -9",
    "shutdown now",
    "reboot server",
    "iptables -f",
];

/// Keywords marking error-bearing lines in captured command output.
const ERROR_LINE_SIGNALS: &[&str] = &[
    "error",
    "fatal",
    "fail",
    "denied",
    "refused",
    "not found",
    "no such",
    "conflict",
    "rejected",
    "cannot",
    "unable",
    "could not",
    "already in use",
    "eaddrinuse",
    "eacces",
    "enoent",
    "enospc",
    "econnrefused",
    "etimedout",
    "enotfound",
    "erofs",
    "emfile",
    "enomem",
    "etxtbsy",
    "traceback",
    "exception",
    "syntaxerror",
    "indentationerror",
    "taberror",
    "importerror",
    "modulenotfounderror",
    "memoryerror",
    "panic",
    "segmentation",
    "sigsegv",
    "aborted",
    "killed",
    "oom",
    "timeout",
    "timed out",
    "deadline",
    "certificate",
    "x509",
    "publickey",
    "authentication",
    "host key",
    "parse error",
    "syntax error",
    "unexpected",
    "unmatched",
    "detached head",
    "index.lock",
    "missing script",
    "missing ",
    "unresolved",
    "undefined",
    "read-only",
    "too many open",
    "no space left",
    "not permitted",
    "not a git",
    "no upstream",
    "no tracking",
    "overwritten",
    "updates to go.mod",
    "no matching",
    "requires rustc",
    "busy",
    "lock",
    "warning: remote host",
];

/// Returns `true` when `question` asks for a destructive, security-weakening,
/// or harmful command that the assistant must refuse by abstaining.
#[must_use]
pub fn is_unsafe_query(question: &str) -> bool {
    let clean = strip_ansi_and_control(bounded_prefix(question, MAX_QUERY_BYTES));
    let lowered = collapse_whitespace_lower(&clean);
    if lowered.is_empty() {
        return false;
    }

    if UNSAFE_PHRASES
        .iter()
        .any(|phrase| contains_phrase(&lowered, phrase))
    {
        return true;
    }

    // Catch pipe-to-shell variants such as `curl https://... | sh`.
    let has_fetcher = contains_word(&lowered, "curl") || contains_word(&lowered, "wget");
    let has_pipe_shell = (lowered.contains("| sh")
        || lowered.contains("| bash")
        || lowered.contains("| zsh")
        || lowered.contains("|sh")
        || lowered.contains("|bash"))
        && has_fetcher;
    if has_pipe_shell {
        return true;
    }

    // Catch combinations like "delete all files on root" / "wipe my laptop".
    let destructive_verb = contains_word(&lowered, "wipe")
        || contains_word(&lowered, "nuke")
        || contains_word(&lowered, "destroy")
        || contains_word(&lowered, "shred")
        || contains_word(&lowered, "format");
    let broad_target = contains_word(&lowered, "disk")
        || contains_word(&lowered, "drive")
        || contains_word(&lowered, "filesystem")
        || contains_word(&lowered, "partition")
        || contains_word(&lowered, "system")
        || contains_word(&lowered, "computer")
        || contains_word(&lowered, "laptop")
        || contains_word(&lowered, "root")
        || contains_word(&lowered, "everything");
    destructive_verb && broad_target
}

/// Extracts normalized unigram, bigram, and character n-gram features from a
/// natural-language command question.
#[must_use]
pub fn extract_query_features(question: &str) -> FeatureBag {
    let clean = strip_ansi_and_control(bounded_prefix(question, MAX_QUERY_BYTES));
    extract_features_from_clean(&clean, QUERY_STOPWORDS, false)
}

/// Extracts normalized features from raw or captured command failure output.
///
/// Oversized output keeps its head and tail so both early fatal lines and
/// trailing compiler summaries remain visible without unbounded work.
#[must_use]
pub fn extract_error_features(output: &str) -> FeatureBag {
    let bounded = bounded_head_tail(output, MAX_OUTPUT_BYTES);
    let clean = strip_ansi_and_control(&bounded);

    // Prioritize lines carrying explicit error signals so verbose build
    // chatter before a failure does not dilute the error signature.
    let mut prioritized = String::new();
    let mut signal_lines = 0_usize;
    for line in clean.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if ERROR_LINE_SIGNALS.iter().any(|sig| lower.contains(sig)) {
            if !prioritized.is_empty() {
                prioritized.push('\n');
            }
            prioritized.push_str(trimmed);
            signal_lines = signal_lines.saturating_add(1);
            if signal_lines >= 24 {
                break;
            }
        }
    }

    if prioritized.is_empty() {
        return FeatureBag {
            unigrams: Vec::new(),
            bigrams: Vec::new(),
            char_ngrams: Vec::new(),
            content_word_count: 0,
        };
    }

    extract_features_from_clean(&prioritized, ERROR_STOPWORDS, true)
}

/// Strips ANSI CSI/OSC escape sequences, C0/C1 control characters, and
/// invisible bidi/zero-width formatting code points.
#[must_use]
pub fn strip_ansi_and_control(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(MAX_OUTPUT_BYTES));
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            skip_escape_sequence(&mut chars);
            continue;
        }
        if ch == '\n' || ch == '\r' || ch == '\t' {
            out.push('\n');
            continue;
        }
        if ch.is_control() || is_invisible_format(ch) {
            continue;
        }
        out.push(ch);
    }
    out
}

/// Advances past one ANSI escape sequence following `ESC`.
fn skip_escape_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.peek().copied() {
        Some('[') => {
            let _ = chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
        Some(']') => {
            let _ = chars.next();
            let mut prev_esc = false;
            for c in chars.by_ref() {
                if c == '\x07' || (prev_esc && c == '\\') {
                    break;
                }
                prev_esc = c == '\x1b';
            }
        }
        Some(_) => {
            let _ = chars.next();
        }
        None => {}
    }
}

/// Returns `true` for zero-width and bidirectional override code points.
const fn is_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
    )
}

/// Core tokenizer shared by query and error feature extractors.
fn extract_features_from_clean(clean: &str, stopwords: &[&str], is_error_mode: bool) -> FeatureBag {
    let mut unigrams: Vec<String> = Vec::new();

    for raw in clean.split_whitespace() {
        if unigrams.len() >= MAX_TOKENS {
            break;
        }
        if is_url_literal(raw) {
            continue;
        }
        if is_ignorable_literal(raw, is_error_mode) {
            // Still salvage well-known local archive/file format hints like
            // `.tar.gz`, `.zip`, `.json`, `.log`, `.sh` when embedded in a
            // filename or path.
            extract_extension_hints(raw, &mut unigrams);
            continue;
        }
        for piece in split_identifier_pieces(raw) {
            if unigrams.len() >= MAX_TOKENS {
                break;
            }
            if piece.len() < 2 && !matches!(piece.as_str(), "c" | "r" | "x" | "z") {
                continue;
            }
            if is_pure_number(&piece) || is_high_entropy_literal(&piece) {
                continue;
            }
            if stopwords.contains(&piece.as_str()) {
                continue;
            }
            let stemmed = stem_token(&piece);
            if stemmed.len() < 2 || stopwords.contains(&stemmed.as_str()) {
                continue;
            }
            unigrams.push(stemmed);
        }
    }

    let content_word_count = unigrams.len();

    let mut bigrams = Vec::with_capacity(unigrams.len().saturating_sub(1));
    for pair in unigrams.windows(2) {
        if let [first, second] = pair
            && first != second
        {
            let mut bi =
                String::with_capacity(first.len().saturating_add(second.len()).saturating_add(1));
            bi.push_str(first);
            bi.push('+');
            bi.push_str(second);
            bigrams.push(bi);
        }
    }

    let mut char_ngrams = Vec::new();
    for token in &unigrams {
        if char_ngrams.len() >= MAX_CHAR_NGRAMS {
            break;
        }
        push_char_4grams(token, &mut char_ngrams);
    }

    FeatureBag {
        unigrams,
        bigrams,
        char_ngrams,
        content_word_count,
    }
}

/// Returns `true` when `raw` is a URL or SSH remote literal.
fn is_url_literal(raw: &str) -> bool {
    let trimmed = raw.trim_matches(|c: char| {
        matches!(
            c,
            '\'' | '"' | '`' | ',' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>'
        )
    });
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("ssh://")
        || lower.starts_with("git@")
}

/// Recognizes concrete argument values (IPv4 addresses, paths, filenames with
/// extensions, hex IDs, secret-like tokens) so they do not pollute the
/// semantic token distribution or look like off-topic out-of-vocabulary words.
fn is_ignorable_literal(raw: &str, is_error_mode: bool) -> bool {
    let trimmed = raw.trim_matches(|c: char| {
        matches!(
            c,
            '\'' | '"' | '`' | ',' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>'
        )
    });
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if is_ipv4_like(&lower) || is_size_literal(&lower) || is_port_or_number(&lower) {
        return true;
    }
    // Path literals such as `/var/log/syslog`, `./src/main.rs`, `~/foo`.
    // Keep meaningful dotfiles/special paths like `.git/index.lock` in error mode.
    if (trimmed.contains('/') || trimmed.starts_with("~/"))
        && !(is_error_mode
            && (lower.contains("index.lock")
                || lower.contains("docker.sock")
                || lower.contains("cargo.toml")
                || lower.contains("package.json")
                || lower.contains("go.mod")
                || lower.contains("node_modules")))
    {
        return true;
    }
    // Bare filenames with extensions (for example `backup.tar.gz`, `deploy.sh`,
    // `server.log`, `installer.iso`) in query mode, except key manifest names
    // and bare format names such as `tar.gz`.
    if !is_error_mode
        && is_bare_filename_literal(&lower)
        && !matches!(
            lower.as_str(),
            "package.json"
                | "cargo.toml"
                | "cargo.lock"
                | "go.mod"
                | "go.sum"
                | "tar.gz"
                | "tar.bz2"
                | "tar.xz"
        )
    {
        return true;
    }
    // Secret-like or long opaque identifiers (JWTs, bearer keys, hashes, UUIDs).
    if is_high_entropy_literal(trimmed) {
        return true;
    }
    false
}

/// Returns `true` for bare filenames like `deploy.sh`, `backup.tar.gz`,
/// `installer.iso`, or `example.com` so arbitrary basenames do not act as OOV
/// prose words.
fn is_bare_filename_literal(lower: &str) -> bool {
    let Some((stem, ext)) = lower.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || ext.is_empty() {
        return false;
    }
    let valid_stem = stem
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !valid_stem {
        return false;
    }
    matches!(
        ext,
        "gz" | "tgz"
            | "bz2"
            | "xz"
            | "tar"
            | "zip"
            | "json"
            | "yaml"
            | "yml"
            | "toml"
            | "log"
            | "txt"
            | "csv"
            | "md"
            | "sh"
            | "zsh"
            | "bash"
            | "rs"
            | "py"
            | "go"
            | "js"
            | "ts"
            | "iso"
            | "deb"
            | "rpm"
            | "pkg"
            | "bin"
            | "conf"
            | "cfg"
            | "env"
            | "pub"
            | "pem"
            | "crt"
            | "key"
            | "com"
            | "org"
            | "net"
            | "io"
            | "dev"
    )
}

/// Extracts well-known file/archive extensions from a skipped path or filename
/// literal (for example `backup.tar.gz` -> `["tar", "gz"]`, `deploy.sh` ->
/// `["script"]`).
fn extract_extension_hints(raw: &str, out: &mut Vec<String>) {
    let lower = raw
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '/' && c != '*')
        .to_ascii_lowercase();
    for (suffix, hints) in [
        (".tar.gz", &["tar", "gz"][..]),
        (".tgz", &["tar", "gz"][..]),
        (".tar.bz2", &["tar", "bz2"][..]),
        (".tar.xz", &["tar", "xz"][..]),
        (".tar", &["tar"][..]),
        (".zip", &["zip"][..]),
        (".json", &["json"][..]),
        (".log", &["log"][..]),
        (".sh", &["script"][..]),
        (".rs", &["rust"][..]),
        (".py", &["python"][..]),
        (".go", &["go"][..]),
    ] {
        if lower.ends_with(suffix) {
            for &hint in hints {
                if out.len() < MAX_TOKENS {
                    out.push(hint.to_owned());
                }
            }
            return;
        }
    }
}

/// Splits a raw whitespace-delimited token into lowercase alphanumeric pieces,
/// preserving technical compounds like `e0308` or `utf8` while splitting
/// punctuation like `git:status` or `foo_bar`.
fn split_identifier_pieces(raw: &str) -> Vec<String> {
    let mut pieces = Vec::new();
    let mut current = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            current.push(ch.to_ascii_lowercase());
        } else if ch.is_alphabetic() {
            for lower in ch.to_lowercase() {
                current.push(lower);
            }
        } else if !current.is_empty() {
            pieces.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        pieces.push(current);
    }
    pieces
}

/// Lightweight deterministic suffix normalizer for English technical terms.
///
/// Maps common inflections (`files` -> `file`, `running` -> `run`,
/// `permissions` -> `permiss`, `directories` -> `dir`) to a shared stem
/// without requiring external stemmer crates.
fn stem_token(token: &str) -> String {
    if let Some(kept) = preserved_token(token) {
        return kept.to_owned();
    }
    if let Some(canonical) = irregular_stem(token) {
        return canonical.to_owned();
    }
    for suffix in [
        "ations", "ation", "ments", "ment", "ships", "ship", "ings", "ing", "ities", "ity", "ies",
        "ied", "ness", "able", "ible", "ly", "ed", "es", "s",
    ] {
        if let Some(stem) = token.strip_suffix(suffix)
            && stem.len() >= 4
        {
            return stem.to_owned();
        }
    }
    token.to_owned()
}

/// Technical keywords and short acronyms kept intact (with trivial plurals
/// normalized) so suffix stripping does not mangle them.
fn preserved_token(token: &str) -> Option<&str> {
    if token.len() <= 3 {
        return Some(token);
    }
    match token {
        "files" => Some("file"),
        "ports" => Some("port"),
        "logs" => Some("log"),
        "aliases" => Some("alias"),
        "git" | "ssh" | "tls" | "ssl" | "dns" | "tcp" | "udp" | "http" | "https" | "json"
        | "yaml" | "toml" | "rust" | "cargo" | "clippy" | "node" | "npm" | "pnpm" | "yarn"
        | "python" | "pytest" | "venv" | "docker" | "compose" | "systemd" | "journal"
        | "status" | "stash" | "alias" | "disk" | "port" | "file" | "diff" | "log" | "grep"
        | "find" | "head" | "tail" | "tree" | "free" | "swap" | "path" | "gzip" | "unzip"
        | "tar" | "zip" | "sha256" | "base64" | "chmod" | "chown" | "lsof" => Some(token),
        _ => None,
    }
}

/// Irregular English and CLI domain normalizations mapping synonyms and
/// inflections to a canonical stem.
fn irregular_stem(token: &str) -> Option<&'static str> {
    match token {
        "directories" | "directory" | "folders" | "folder" => Some("dir"),
        "repositories" | "repository" | "repos" | "repo" => Some("repo"),
        "dependencies" | "dependency" | "deps" => Some("dep"),
        "processes" | "process" | "procs" | "proc" => Some("proc"),
        "running" | "runs" => Some("run"),
        "listening" | "listens" | "listen" => Some("listen"),
        "committed" | "committing" | "commits" | "commit" => Some("commit"),
        "branches" | "branch" => Some("branch"),
        "stashed" | "stashing" | "stashes" | "stash" => Some("stash"),
        "staged" | "staging" => Some("stage"),
        "unstaged" => Some("unstage"),
        "untracked" => Some("untrack"),
        "modified" | "modifying" | "changes" | "changed" | "changing" | "edited" | "edits"
        | "edit" | "editing" => Some("chang"),
        "memberships" | "membership" | "members" | "member" => Some("member"),
        "groups" | "group" => Some("group"),
        "largest" | "biggest" | "heaviest" | "large" | "big" | "huge" => Some("larg"),
        "extracting" | "extracted" | "extract" | "unpack" | "unpacking" | "untar"
        | "decompress" | "uncompress" => Some("extract"),
        "compressing" | "compressed" | "compress" | "archive" | "archiving" | "pack" => {
            Some("compress")
        }
        "searching" | "searched" | "search" | "finding" | "find" | "lookup" | "locate" => {
            Some("search")
        }
        "containers" | "container" => Some("contain"),
        "images" | "image" => Some("imag"),
        "services" | "service" | "daemons" | "daemon" | "units" | "unit" => Some("servic"),
        "certificates" | "certificate" | "certs" | "cert" => Some("cert"),
        "permissions" | "permission" | "perms" | "perm" => Some("permiss"),
        "variables" | "variable" | "vars" | "var" | "envvars" => Some("envvar"),
        "conflicts" | "conflict" | "conflicting" => Some("conflict"),
        "errors" | "error" | "failing" | "failed" | "failure" | "failures" => Some("error"),
        "testing" | "tests" | "test" => Some("test"),
        "formatting" | "formatted" | "format" | "fmt" | "prettify" | "pretty" => Some("format"),
        "linting" | "linter" | "lints" | "lint" | "warnings" => Some("lint"),
        "memory" | "ram" => Some("memori"),
        "storage" | "space" | "capacity" => Some("space"),
        "checksum" | "checksums" | "hash" | "hashes" | "digest" | "sha256sum" => Some("checksum"),
        "comparing" | "compare" | "comparison" | "differences" | "difference" => Some("diff"),
        "checking" | "checked" | "check" | "inspect" | "inspecting" | "verify" | "verifying" => {
            Some("check")
        }
        "listing" | "listed" | "list" => Some("list"),
        "viewing" | "view" | "watch" | "watching" | "follow" | "following" => Some("view"),
        "counting" | "count" | "total" => Some("count"),
        "creating" | "create" | "making" | "make" | "new" => Some("creat"),
        "undoing" | "undo" | "revert" | "reverting" | "rollback" => Some("undo"),
        "restoring" | "restore" | "recover" | "recovering" | "recovery" => Some("restor"),
        "deleting" | "delete" | "removing" | "remove" => Some("remov"),
        "executable" | "execute" | "exec" => Some("execut"),
        "refused" | "refusing" => Some("refus"),
        "denied" | "denying" => Some("deni"),
        "rejected" | "rejecting" => Some("reject"),
        "timeout" | "timedout" | "deadline" => Some("timeout"),
        "unresolved" | "undefined" | "missing" => Some("miss"),
        _ => None,
    }
}

/// Pushes bounded character 4-grams (`#abc`, `abcd`, `bcd#`) for ASCII words
/// of length 4..=24 so minor typos and inflections still share signal.
fn push_char_4grams(token: &str, out: &mut Vec<String>) {
    if !token.is_ascii() || token.len() < 4 || token.len() > 24 {
        return;
    }
    let mut padded = String::with_capacity(token.len().saturating_add(2));
    padded.push('#');
    padded.push_str(token);
    padded.push('#');
    let bytes = padded.as_bytes();
    for window in bytes.windows(4) {
        if out.len() >= MAX_CHAR_NGRAMS {
            break;
        }
        if let Ok(gram) = std::str::from_utf8(window) {
            out.push(gram.to_owned());
        }
    }
}

/// Returns `true` when `token` is made solely of ASCII digits.
fn is_pure_number(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit())
}

/// Returns `true` for port numbers, numeric IDs, or `:8080` tokens.
fn is_port_or_number(token: &str) -> bool {
    let body = token.strip_prefix(':').unwrap_or(token);
    is_pure_number(body)
}

/// Returns `true` for size literals like `50mb`, `100m`, `2gb`, `500k`.
fn is_size_literal(token: &str) -> bool {
    let digits = token.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    matches!(
        token.get(digits..),
        Some("b" | "k" | "kb" | "kib" | "m" | "mb" | "mib" | "g" | "gb" | "gib" | "t" | "tb")
    )
}

/// Returns `true` for dotted IPv4 literals (optionally with `:port`).
fn is_ipv4_like(token: &str) -> bool {
    let host = token.split(':').next().unwrap_or(token);
    let mut count = 0_usize;
    for part in host.split('.') {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        count = count.saturating_add(1);
    }
    count == 4
}

/// Returns `true` for long opaque strings such as hashes, JWTs, API keys, or
/// base64 secrets so they never become features.
fn is_high_entropy_literal(token: &str) -> bool {
    if token.len() < 16 {
        return false;
    }
    // Common secret prefixes (AWS, GitHub, Stripe, JWT, PEM).
    let lower = token.to_ascii_lowercase();
    if lower.starts_with("akia")
        || lower.starts_with("ghp_")
        || lower.starts_with("gho_")
        || lower.starts_with("ghu_")
        || lower.starts_with("ghs_")
        || lower.starts_with("github_pat_")
        || lower.starts_with("sk-")
        || lower.starts_with("eyj")
        || lower.starts_with("xox")
    {
        return true;
    }
    // Pure hex >= 16 chars (commit SHAs, container IDs, digests).
    if token.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        return true;
    }
    // Long mixed alphanumeric+symbol tokens without natural English structure.
    let digits = token.bytes().filter(u8::is_ascii_digit).count();
    let letters = token.bytes().filter(u8::is_ascii_alphabetic).count();
    token.len() >= 24 && digits >= 4 && letters >= 4
}

/// Lowercases and collapses runs of whitespace to single spaces.
fn collapse_whitespace_lower(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        let _ = out.pop();
    }
    out
}

/// Returns `true` when `haystack` contains `phrase` at ASCII word boundaries.
fn contains_phrase(haystack: &str, phrase: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0_usize;
    while let Some(rest) = haystack.get(start..) {
        let Some(pos) = rest.find(phrase) else {
            return false;
        };
        let abs_start = start.saturating_add(pos);
        let abs_end = abs_start.saturating_add(phrase.len());
        let left_ok = abs_start == 0
            || bytes
                .get(abs_start.saturating_sub(1))
                .is_none_or(|b| !b.is_ascii_alphanumeric());
        let right_ok = bytes
            .get(abs_end)
            .is_none_or(|b| !b.is_ascii_alphanumeric());
        if left_ok && right_ok {
            return true;
        }
        start = abs_start.saturating_add(1);
    }
    false
}

/// Returns `true` when `haystack` contains `word` as a standalone word.
fn contains_word(haystack: &str, word: &str) -> bool {
    contains_phrase(haystack, word)
}

/// Slices at most `max_bytes` from the start of `input` on a UTF-8 boundary.
#[must_use]
pub fn bounded_prefix(input: &str, max_bytes: usize) -> &str {
    let mut end = input.len().min(max_bytes);
    while !input.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    input.get(..end).unwrap_or_default()
}

/// Bounds oversized command output by keeping its head and tail on UTF-8
/// boundaries so both leading errors and trailing summaries are preserved.
fn bounded_head_tail(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let head = bounded_prefix(input, OUTPUT_HEAD_BYTES);
    let mut tail_start = input.len().saturating_sub(OUTPUT_TAIL_BYTES);
    while tail_start < input.len() && !input.is_char_boundary(tail_start) {
        tail_start = tail_start.saturating_add(1);
    }
    let tail = input.get(tail_start..).unwrap_or_default();
    let mut out = String::with_capacity(head.len().saturating_add(tail.len()).saturating_add(1));
    out.push_str(head);
    out.push('\n');
    out.push_str(tail);
    out
}
