//! System `apropos` / `whatis` command-summary parser and disk cache.
//!
//! Queries the OS man-page summary database (never executing arbitrary user
//! binaries), keeps executable sections (`1`, `1p`, `1posix`, `1m`, `8`, `6`),
//! and caches the compact TSV index under `$XDG_CACHE_HOME/zdeck/whatis-v1.tsv`
//! so subsequent launches load thousands of summaries in roughly 1 ms.

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::CancelToken;
use crate::pool::run_subprocess_bounded;

/// Maximum summary length stored per command, in Unicode scalar values.
const MAX_SUMMARY_CHARS: usize = 140;

/// Maximum bytes accepted from `apropos` stdout or the on-disk TSV cache.
const MAX_DATA_BYTES: usize = 4 * 1024 * 1024;

/// Maximum wall-clock time spent refreshing from `apropos`.
const APROPOS_TIMEOUT: Duration = Duration::from_secs(2);

/// Cache time-to-live before refreshing in the background (24 hours).
const CACHE_TTL_SECS: u64 = 24 * 60 * 60;

/// Cache file version header prefix.
const CACHE_HEADER_PREFIX: &str = "# zdeck-whatis-v1 ";

/// Standard man-database paths whose mtime invalidates the cache.
const MAN_DB_PATHS: &[&str] = &[
    "/var/cache/man/index.db",
    "/var/cache/man/index.bt",
    "/usr/share/man/mandoc.db",
    "/usr/share/man/whatis",
    "/usr/local/share/man/mandoc.db",
    "/opt/homebrew/share/man/mandoc.db",
];

/// Standard system locations for `apropos` so untrusted `$PATH` entries are skipped.
const SYSTEM_APROPOS_PATHS: &[&str] = &["/usr/bin/apropos", "/bin/apropos"];

/// Maps command name to `(section_rank, summary)`. Lower `section_rank` wins.
pub type SummaryMap = BTreeMap<String, String>;

/// Result of attempting to load or refresh the `whatis` index.
#[derive(Debug, Clone, Default)]
pub struct WhatisSnapshot {
    /// Command name to concise one-line summary.
    pub summaries: SummaryMap,
    /// Path to the cache file, if one was read or written.
    pub cache_path: Option<PathBuf>,
    /// Whether the snapshot came from disk cache rather than a fresh `apropos` run.
    pub from_cache: bool,
}

/// Returns the default cache file path (`$XDG_CACHE_HOME/zdeck/whatis-v1.tsv`).
#[must_use]
pub fn default_cache_path() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("XDG_CACHE_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir).join("zdeck").join("whatis-v1.tsv"));
    }
    let home = env::var_os("HOME").filter(|value| !value.is_empty())?;
    Some(
        PathBuf::from(home)
            .join(".cache")
            .join("zdeck")
            .join("whatis-v1.tsv"),
    )
}

/// Returns the resolved system `apropos` binary, if installed.
#[must_use]
pub fn system_apropos_path() -> Option<&'static str> {
    SYSTEM_APROPOS_PATHS
        .iter()
        .copied()
        .find(|path| Path::new(path).is_file())
}

/// Loads summaries from `cache_path` when fresh, otherwise runs system `apropos`
/// and refreshes the cache atomically.
#[must_use]
pub fn load_or_refresh(cache_path: Option<&Path>, cancel: &CancelToken) -> WhatisSnapshot {
    let man_stamp = man_db_stamp();
    if let Some(path) = cache_path
        && let Some(summaries) = read_fresh_cache(path, man_stamp)
    {
        return WhatisSnapshot {
            summaries,
            cache_path: Some(path.to_path_buf()),
            from_cache: true,
        };
    }

    let Some(program) = system_apropos_path() else {
        // If `apropos` is absent, still return a stale cache if one exists.
        if let Some(path) = cache_path
            && let Some(summaries) = read_any_cache(path)
        {
            return WhatisSnapshot {
                summaries,
                cache_path: Some(path.to_path_buf()),
                from_cache: true,
            };
        }
        return WhatisSnapshot::default();
    };

    let Some(output) = run_apropos(program, cancel) else {
        if let Some(path) = cache_path
            && let Some(summaries) = read_any_cache(path)
        {
            return WhatisSnapshot {
                summaries,
                cache_path: Some(path.to_path_buf()),
                from_cache: true,
            };
        }
        return WhatisSnapshot::default();
    };

    let summaries = parse_whatis_lines(&output);
    if !summaries.is_empty()
        && let Some(path) = cache_path
    {
        let _ = write_cache(path, man_stamp, &summaries);
    }
    WhatisSnapshot {
        summaries,
        cache_path: cache_path.map(Path::to_path_buf),
        from_cache: false,
    }
}

/// Parses `apropos` / `whatis` output from both Linux `man-db` and macOS `mandoc`.
///
/// Keeps executable command sections (`1`, `1p`, `1posix`, `1m`, `8`, `6`),
/// preferring section `1` over `8` over `6`. Strips terminal control characters,
/// trims trailing periods, and caps summary lengths.
#[must_use]
pub fn parse_whatis_lines(input: &str) -> SummaryMap {
    let mut ranked: BTreeMap<String, (u8, String)> = BTreeMap::new();
    for raw_line in input.lines() {
        let Some((lhs, rhs)) = split_whatis_line(raw_line) else {
            continue;
        };
        let summary = sanitize_summary(rhs);
        if summary.is_empty() {
            continue;
        }
        for (name, rank) in parse_lhs_entries(lhs) {
            let replace = ranked
                .get(&name)
                .is_none_or(|(existing_rank, _)| rank < *existing_rank);
            if replace {
                ranked.insert(name, (rank, summary.clone()));
            }
        }
    }
    ranked
        .into_iter()
        .map(|(name, (_, summary))| (name, summary))
        .collect()
}

/// Splits a `whatis` line into `(left_names_and_section, description)` at `" - "`.
fn split_whatis_line(line: &str) -> Option<(&str, &str)> {
    // Both man-db (`cmd (1)      - desc`) and mandoc (`cmd(1) - desc`) separate
    // the summary with ` - ` (with optional padding spaces before `-`).
    let (lhs, rhs) = line.split_once(" - ")?;
    let lhs = lhs.trim();
    let rhs = rhs.trim();
    if lhs.is_empty() || rhs.is_empty() {
        return None;
    }
    Some((lhs, rhs))
}

/// Extracts `(command_name, section_rank)` pairs from the left side of a `whatis` line.
///
/// Supports both:
/// - Linux `man-db`: `grep, egrep, fgrep (1)`
/// - macOS `mandoc`: `grep(1), egrep(1), fgrep(1)` or `git-commit(1)`
fn parse_lhs_entries(lhs: &str) -> Vec<(String, u8)> {
    let mut entries = Vec::new();
    // Case 1: trailing `(section)` applying to a comma-separated list (`a, b (1)`).
    if let Some((before_paren, section)) = split_trailing_section(lhs) {
        let trailing_rank = section_rank(section);
        let mut pending = Vec::new();
        for part in before_paren.split(',') {
            let token = part.trim();
            if token.is_empty() {
                continue;
            }
            if let Some((name, item_section)) = split_trailing_section(token) {
                if let Some(rank) = section_rank(item_section)
                    && is_valid_command_name(name)
                {
                    entries.push((name.to_owned(), rank));
                }
            } else if is_valid_command_name(token) {
                pending.push(token);
            }
        }
        if let Some(rank) = trailing_rank {
            for name in pending {
                entries.push((name.to_owned(), rank));
            }
        }
        return entries;
    }

    // Case 2: each comma-separated item carries its own `(section)`.
    for part in lhs.split(',') {
        let token = part.trim();
        if let Some((name, item_section)) = split_trailing_section(token)
            && let Some(rank) = section_rank(item_section)
            && is_valid_command_name(name)
        {
            entries.push((name.to_owned(), rank));
        }
    }
    entries
}

/// Splits `"name (1)"` or `"name(1)"` into `("name", "1")`.
fn split_trailing_section(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim();
    let without_close = trimmed.strip_suffix(')')?;
    let (head, section) = without_close.rsplit_once('(')?;
    let name = head.trim();
    let section = section.trim();
    if name.is_empty() || section.is_empty() {
        return None;
    }
    Some((name, section))
}

/// Returns the priority rank for executable manual sections (lower is better),
/// or `None` for non-command sections (libraries, syscalls, file formats).
fn section_rank(section: &str) -> Option<u8> {
    let normalized = section.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "1" => Some(0),
        "1p" | "1posix" | "1m" => Some(1),
        "8" | "8m" => Some(2),
        "6" => Some(3),
        other if other.starts_with('1') && other.len() <= 8 => Some(1),
        other if other.starts_with('8') && other.len() <= 8 => Some(2),
        _ => None,
    }
}

fn is_valid_command_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.contains('/')
        && !name.contains(char::is_whitespace)
        && !name.chars().any(char::is_control)
}

/// Cleans a summary string: removes control characters, collapses whitespace,
/// drops a trailing period, and caps length to [`MAX_SUMMARY_CHARS`].
pub(crate) fn sanitize_summary(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len().min(MAX_SUMMARY_CHARS));
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    let trimmed = cleaned.trim().trim_end_matches('.');
    if trimmed.chars().count() <= MAX_SUMMARY_CHARS {
        return trimmed.to_owned();
    }
    let mut truncated: String = trimmed
        .chars()
        .take(MAX_SUMMARY_CHARS.saturating_sub(1))
        .collect();
    truncated.push('…');
    truncated
}

fn run_apropos(program: &str, cancel: &CancelToken) -> Option<String> {
    let env = [("LC_ALL", "C"), ("MANWIDTH", "240"), ("PAGER", "cat")];
    // Linux `man-db` supports `-l -s 1,8 .` (fast ~20 ms, untruncated);
    // macOS `mandoc` rejects `-l` / comma-separated `-s`, so fall back to `.`.
    let attempts: &[&[&str]] = &[&["-l", "-s", "1,8", "."], &["."]];
    for args in attempts {
        if cancel.is_cancelled() {
            return None;
        }
        if let Ok(bytes) = run_subprocess_bounded(
            program,
            args,
            None,
            &env,
            APROPOS_TIMEOUT,
            MAX_DATA_BYTES,
            cancel,
        ) && !bytes.is_empty()
        {
            return Some(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
    None
}

/// Fingerprint of installed man-page databases (sum of mtime seconds across existing DBs).
fn man_db_stamp() -> u64 {
    MAN_DB_PATHS.iter().fold(0_u64, |acc, path| {
        let secs = fs::metadata(path)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |dur| dur.as_secs());
        acc.wrapping_add(secs)
    })
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |dur| dur.as_secs())
}

fn read_fresh_cache(path: &Path, expected_man_stamp: u64) -> Option<SummaryMap> {
    let content = read_bounded_regular_file(path, MAX_DATA_BYTES)?;
    let (header, body) = content.split_once('\n')?;
    let meta = header.strip_prefix(CACHE_HEADER_PREFIX)?;
    let mut saved_at = None;
    let mut saved_stamp = None;
    for part in meta.split_whitespace() {
        if let Some(val) = part.strip_prefix("ts=") {
            saved_at = val.parse::<u64>().ok();
        } else if let Some(val) = part.strip_prefix("man=") {
            saved_stamp = val.parse::<u64>().ok();
        }
    }
    let saved_at = saved_at?;
    let saved_stamp = saved_stamp?;
    if saved_stamp != expected_man_stamp {
        return None;
    }
    let age = now_unix_secs().saturating_sub(saved_at);
    if age > CACHE_TTL_SECS {
        return None;
    }
    Some(parse_cache_tsv(body))
}

fn read_any_cache(path: &Path) -> Option<SummaryMap> {
    let content = read_bounded_regular_file(path, MAX_DATA_BYTES)?;
    let (header, body) = content.split_once('\n')?;
    if !header.starts_with(CACHE_HEADER_PREFIX) {
        return None;
    }
    Some(parse_cache_tsv(body))
}

fn read_bounded_regular_file(path: &Path, max_bytes: usize) -> Option<String> {
    let mut opts = OpenOptions::new();
    opts.read(true).custom_flags(libc_o_nofollow());
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > u64::try_from(max_bytes).unwrap_or(u64::MAX) {
        return None;
    }
    let mut out = String::new();
    file.take(u64::try_from(max_bytes).unwrap_or(u64::MAX))
        .read_to_string(&mut out)
        .ok()?;
    Some(out)
}

const fn libc_o_nofollow() -> i32 {
    #[cfg(target_os = "linux")]
    {
        0x20000
    }
    #[cfg(target_os = "macos")]
    {
        0x0100
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        0
    }
}

fn parse_cache_tsv(body: &str) -> SummaryMap {
    let mut map = SummaryMap::new();
    for line in body.lines() {
        let Some((name, summary)) = line.split_once('\t') else {
            continue;
        };
        if !name.is_empty() && !summary.is_empty() {
            map.insert(name.to_owned(), summary.to_owned());
        }
    }
    map
}

fn write_cache(path: &Path, man_stamp: u64, summaries: &SummaryMap) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    fs::create_dir_all(parent)?;
    let tmp_name = format!(".whatis-v1.tmp.{}.{}", std::process::id(), now_unix_secs());
    let tmp_path = parent.join(tmp_name);
    let mut file: File = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp_path)?;
    let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    let mut buf = String::with_capacity(summaries.len().saturating_mul(48));
    let _ = writeln!(
        buf,
        "{CACHE_HEADER_PREFIX}ts={} man={man_stamp}",
        now_unix_secs()
    );
    for (name, summary) in summaries {
        if !name.contains('\t')
            && !name.contains('\n')
            && !summary.contains('\t')
            && !summary.contains('\n')
        {
            let _ = writeln!(buf, "{name}\t{summary}");
        }
    }
    if let Err(err) = file.write_all(buf.as_bytes()).and_then(|()| file.flush()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Counts cached entries on disk without running `apropos` (used by `zdeck doctor`).
#[must_use]
pub fn cached_entry_count(cache_path: Option<&Path>) -> Option<usize> {
    let path = cache_path?;
    read_any_cache(path).map(|map| map.len())
}
