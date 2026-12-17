//! Atuin shell history provider for inline ghost text and `Ctrl-R` overlay.
//!
//! The provider shells out to `atuin search` with a fixed, non-interactive
//! format. Output is NUL-separated records of tab-separated fields so that
//! multi-line commands survive the round trip. All parsing lives in pure
//! functions so it can be tested without a real `atuin` installation.
//!
//! Each record starts with an `@`-prefixed age field from Atuin's
//! `{relativetime}` key. Atuin computes that age against its own clock, so no
//! time zone handling is needed here. Atuin versions without that key reject
//! the format; the provider then retries with the age-less legacy format and
//! keeps using it.

use std::collections::HashSet;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use zdeck_core::{
    HistoryEntry, HistoryExit, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use crate::knowledge::shared_path::SharedPath;
use crate::tool_path::{LocatedTool, ToolLocator};
use crate::{CancelToken, Provider};

/// Wall-clock budget shared by every `atuin` invocation serving one query.
pub const QUERY_TIMEOUT: Duration = Duration::from_millis(300);

/// Maximum stdout bytes accepted from one `atuin` invocation.
pub const OUTPUT_CAP_BYTES: usize = 1_048_576;

/// Number of newest records scanned when searching for ghost text.
pub const GHOST_SCAN_LIMIT: usize = 256;

/// Output format: `@`-prefixed age, exit status, duration, directory, and
/// command (tab-separated).
///
/// The command is last so that any tab characters inside it stay in one field.
/// The `@` marks the age field, which a legacy record never starts with.
const RECORD_FORMAT: &str = "@{relativetime}\t{exit}\t{duration}\t{directory}\t{command}";

/// Age-less output format for Atuin versions without the `{relativetime}` key.
const LEGACY_RECORD_FORMAT: &str = "{exit}\t{duration}\t{directory}\t{command}";

/// Sleep between `try_wait` polls while a child process is running.
const POLL_INTERVAL: Duration = Duration::from_millis(2);

/// Atuin-side narrowing of a search: `--cwd` and the exit-status flags.
#[derive(Debug, Clone, Copy)]
struct Narrow<'a> {
    cwd: Option<&'a str>,
    exit: HistoryExit,
}

impl<'a> Narrow<'a> {
    /// Narrows by directory only, keeping every exit status.
    const fn cwd(cwd: Option<&'a str>) -> Self {
        Self {
            cwd,
            exit: HistoryExit::Any,
        }
    }
}

/// One `atuin search`, independent of the record format it prints.
#[derive(Debug, Clone, Copy)]
struct Search<'a> {
    mode: SearchMode,
    query: &'a str,
    narrow: Narrow<'a>,
    limit: usize,
}

impl Search<'_> {
    fn args(&self, format: &str) -> Vec<String> {
        let Narrow { cwd, exit } = self.narrow;
        build_args_with_format(format, self.mode, self.query, cwd, exit, self.limit)
    }
}

/// Search mode passed to `atuin search --search-mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    /// Match commands that begin with the query (ghost text).
    Prefix,
    /// Match commands containing every whitespace-separated term.
    Fulltext,
    /// Match commands fuzzily, keeping loose matches for local re-ranking (overlay).
    Fuzzy,
}

impl SearchMode {
    const fn as_flag_value(self) -> &'static str {
        match self {
            Self::Prefix => "prefix",
            Self::Fulltext => "fulltext",
            Self::Fuzzy => "fuzzy",
        }
    }
}

/// Provider querying the local `atuin` history database.
#[derive(Debug, Clone)]
pub struct AtuinProvider {
    binary: ToolLocator,
    env: Vec<(String, String)>,
    /// Executable that proved unable to print record ages. A live `PATH`
    /// change may switch to a newer Atuin, which gets a fresh try.
    legacy_program: Arc<Mutex<Option<PathBuf>>>,
}

impl AtuinProvider {
    /// Creates a new Atuin provider that runs `atuin` from `PATH`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            binary: ToolLocator::new("atuin"),
            env: Vec::new(),
            legacy_program: Arc::new(Mutex::new(None)),
        }
    }

    /// Overrides the `atuin` executable path.
    #[must_use]
    pub fn with_binary(mut self, path: impl Into<PathBuf>) -> Self {
        self.binary.inject(path);
        self
    }

    /// Runs the first trusted `atuin` on the live `shared_path` and hands it
    /// that `PATH`, unless [`Self::with_binary`] set another executable.
    #[must_use]
    pub fn with_shared_path(mut self, shared_path: SharedPath) -> Self {
        self.binary.attach(shared_path);
        self
    }

    /// Adds an environment variable for every `atuin` invocation.
    #[must_use]
    pub fn with_env(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env.push((key.into(), val.into()));
        self
    }

    /// Runs one `atuin` invocation and returns its raw stdout bytes.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Cancelled`] if `cancel` fires, [`QueryError::Timeout`]
    /// if `deadline` passes, [`QueryError::Unavailable`] if the binary is missing,
    /// [`QueryError::OutputLimit`] if stdout exceeds [`OUTPUT_CAP_BYTES`], and
    /// [`QueryError::Io`] for other process failures or a non-zero exit status.
    /// A silent exit 1 is atuin's "no matches" answer and yields empty output.
    fn run_atuin(
        &self,
        tool: &LocatedTool,
        args: &[String],
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, QueryError> {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }

        let mut command = Command::new(&tool.program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Atuin records the `PWD` it inherits as the directory of each command, and
        // a stale value there breaks `--cwd` lookups. Drop it so atuin uses the real
        // working directory; an explicit `with_env("PWD", _)` still wins.
        command.env_remove("PWD");
        // Atuin 18.25+ refuses to run `atuin search` when `$ATUIN_SESSION` is unset,
        // which is the normal state in `zdeck`'s parent process when launched by a
        // terminal emulator before the child Zsh runs `atuin init zsh`.
        if std::env::var_os("ATUIN_SESSION").is_none() {
            command.env("ATUIN_SESSION", "zdeck");
        }
        if let Some(path) = tool.child_path() {
            command.env("PATH", path);
        }
        for (key, val) in &self.env {
            command.env(key, val);
        }

        let mut child = command.spawn().map_err(|err| match err.kind() {
            ErrorKind::NotFound => QueryError::Unavailable,
            _ => QueryError::Io(err.to_string()),
        })?;

        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            stop_child(&mut child);
            return Err(QueryError::Io("atuin output pipes missing".to_owned()));
        };
        // Readers keep draining past the cap so the child never blocks on a full
        // pipe; they only stop retaining bytes.
        let out_reader = thread::spawn(move || read_capped(stdout));
        let err_reader = thread::spawn(move || read_capped(stderr));

        let status = loop {
            if cancel.is_cancelled() {
                stop_child(&mut child);
                return Err(QueryError::Cancelled);
            }
            if Instant::now() >= deadline {
                stop_child(&mut child);
                return Err(QueryError::Timeout);
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => thread::sleep(POLL_INTERVAL),
                Err(err) => {
                    stop_child(&mut child);
                    return Err(QueryError::Io(err.to_string()));
                }
            }
        };

        let (bytes, over_cap) = join_capped(out_reader)?;
        let (stderr_bytes, _) = join_capped(err_reader)?;
        if over_cap {
            return Err(QueryError::OutputLimit);
        }
        if status.success() {
            return Ok(bytes);
        }
        // Atuin exits 1 with no output and no diagnostics when nothing matches.
        if status.code() == Some(1) && bytes.is_empty() && stderr_bytes.is_empty() {
            return Ok(Vec::new());
        }
        Err(QueryError::Io(failure_message(&stderr_bytes, status)))
    }

    /// Runs one `atuin search` and decodes its records.
    ///
    /// When the age-carrying format fails with an I/O error, the search is
    /// retried once in the legacy format. If that succeeds, the installed Atuin
    /// lacks `{relativetime}` and later searches use the legacy format directly.
    fn search_records(
        &self,
        tool: &LocatedTool,
        search: &Search<'_>,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<Vec<HistoryEntry>, QueryError> {
        if !self.is_legacy(&tool.program) {
            let args = search.args(RECORD_FORMAT);
            match self.run_atuin(tool, &args, deadline, cancel) {
                Ok(bytes) => return parse_records(&bytes),
                Err(QueryError::Io(_)) => {}
                Err(err) => return Err(err),
            }
            let args = search.args(LEGACY_RECORD_FORMAT);
            let bytes = self.run_atuin(tool, &args, deadline, cancel)?;
            *self.lock_legacy() = Some(tool.program.clone());
            return parse_records(&bytes);
        }
        let args = search.args(LEGACY_RECORD_FORMAT);
        parse_records(&self.run_atuin(tool, &args, deadline, cancel)?)
    }

    fn is_legacy(&self, program: &Path) -> bool {
        self.lock_legacy().as_deref() == Some(program)
    }

    fn lock_legacy(&self) -> MutexGuard<'_, Option<PathBuf>> {
        self.legacy_program
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Locates `atuin` for a query about `cwd`.
    fn locate(&self, cwd: &str) -> Result<LocatedTool, QueryError> {
        self.binary.locate(Some(cwd)).ok_or(QueryError::Unavailable)
    }

    /// Resolves ghost text for `prefix`, preferring matches recorded in `cwd`.
    fn ghost(
        &self,
        prefix: &str,
        cwd: &str,
        cancel: &CancelToken,
    ) -> Result<QueryData, QueryError> {
        if prefix.is_empty() {
            return Ok(QueryData::Ghost(None));
        }
        let deadline = deadline_from_now();
        let tool = self.locate(cwd)?;
        let search = |cwd| Search {
            mode: SearchMode::Prefix,
            query: prefix,
            narrow: Narrow::cwd(cwd),
            limit: GHOST_SCAN_LIMIT,
        };

        if !cwd.is_empty() {
            let local = self.search_records(&tool, &search(Some(cwd)), deadline, cancel)?;
            if let Some(suggestion) = ghost_suggestion(prefix, &local) {
                return Ok(QueryData::Ghost(Some(suggestion)));
            }
        }

        let global = self.search_records(&tool, &search(None), deadline, cancel)?;
        Ok(QueryData::Ghost(ghost_suggestion(prefix, &global)))
    }

    /// Runs the `Ctrl-R` overlay search for `query`, newest first, deduplicated.
    ///
    /// An empty `query` loads a snapshot of the `limit` most recent distinct
    /// commands, which the overlay then filters locally. A non-empty `query`
    /// uses Atuin's fuzzy mode so loose matches survive for local re-ranking.
    /// `narrow` filters in Atuin itself (`@here`, `@ok`, `@failed`), so
    /// filtered results are not crowded out by the limit. `cwd` is where the
    /// user is, whether or not the search is limited to it.
    fn search(
        &self,
        query: &str,
        cwd: &str,
        narrow: Narrow<'_>,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<QueryData, QueryError> {
        if limit == 0 {
            return Ok(QueryData::History(Vec::new()));
        }
        let deadline = deadline_from_now();
        let tool = self.locate(cwd)?;
        let search = Search {
            mode: overlay_search_mode(query),
            query,
            narrow,
            limit,
        };
        let mut entries = self.search_records(&tool, &search, deadline, cancel)?;
        entries.truncate(limit);
        Ok(QueryData::History(entries))
    }
}

impl Default for AtuinProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl Provider for AtuinProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Atuin
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = match &request.kind {
            QueryKind::HistoryPrefix { prefix, cwd, .. } => self.ghost(prefix, cwd, cancel),
            QueryKind::HistorySearch {
                query,
                cwd,
                cwd_only,
                exit,
                limit,
            } => {
                let narrow = Narrow {
                    cwd: Some(cwd.as_str()).filter(|cwd| *cwd_only && !cwd.is_empty()),
                    exit: *exit,
                };
                self.search(query, cwd, narrow, *limit, cancel)
            }
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::Atuin,
            outcome,
        }
    }
}

/// Search mode for a `Ctrl-R` overlay query.
///
/// An empty query matches every command in every mode; full-text mode is used
/// then because it applies no fuzzy scoring and keeps Atuin's recency order.
#[must_use]
pub fn overlay_search_mode(query: &str) -> SearchMode {
    if query.trim().is_empty() {
        SearchMode::Fulltext
    } else {
        SearchMode::Fuzzy
    }
}

/// Builds the `atuin search` argument vector for a non-interactive query.
///
/// The query follows `--` so a prefix beginning with `-` is never read as a flag.
#[must_use]
pub fn build_args(mode: SearchMode, query: &str, cwd: Option<&str>, limit: usize) -> Vec<String> {
    build_args_with_format(RECORD_FORMAT, mode, query, cwd, HistoryExit::Any, limit)
}

/// Builds the `atuin search` arguments for a filtered `Ctrl-R` search.
///
/// [`HistoryExit::Success`] adds `--exit 0` and [`HistoryExit::Failure`]
/// adds `--exclude-exit 0`. The query still follows `--`.
#[must_use]
pub fn build_search_args(
    mode: SearchMode,
    query: &str,
    cwd: Option<&str>,
    exit: HistoryExit,
    limit: usize,
) -> Vec<String> {
    build_args_with_format(RECORD_FORMAT, mode, query, cwd, exit, limit)
}

fn build_args_with_format(
    format: &str,
    mode: SearchMode,
    query: &str,
    cwd: Option<&str>,
    exit: HistoryExit,
    limit: usize,
) -> Vec<String> {
    let mut args = vec![
        "search".to_owned(),
        "--print0".to_owned(),
        "--format".to_owned(),
        format.to_owned(),
        "--search-mode".to_owned(),
        mode.as_flag_value().to_owned(),
        "--limit".to_owned(),
        limit.to_string(),
    ];
    if let Some(dir) = cwd {
        args.push("--cwd".to_owned());
        args.push(dir.to_owned());
    }
    match exit {
        HistoryExit::Any => {}
        HistoryExit::Success => args.extend(["--exit".to_owned(), "0".to_owned()]),
        HistoryExit::Failure => args.extend(["--exclude-exit".to_owned(), "0".to_owned()]),
    }
    args.push("--".to_owned());
    args.push(query.to_owned());
    args
}

/// Decodes NUL-separated `atuin` records into deduplicated history entries.
///
/// Input is in atuin's default order: the newest records, printed oldest first.
/// Output is newest first. When a command appears more than once, only its most
/// recent occurrence is kept. Records with fewer than four fields or an empty
/// command are skipped. Unparseable exit codes or durations become `None`.
///
/// A record may start with an `@`-prefixed age field (see [`parse_age_secs`]);
/// legacy records without it get `age_secs: None`.
///
/// # Errors
///
/// Returns [`QueryError::InvalidOutput`] if `output` is not valid UTF-8.
pub fn parse_records(output: &[u8]) -> Result<Vec<HistoryEntry>, QueryError> {
    let text =
        std::str::from_utf8(output).map_err(|err| QueryError::InvalidOutput(err.to_string()))?;

    let mut seen: HashSet<&str> = HashSet::new();
    let mut entries = Vec::new();
    // Walk backwards so the first time a command is seen is its most recent run.
    for record in text.split('\0').rev() {
        let (age_secs, record) = split_age(record);
        let fields: Vec<&str> = record.splitn(4, '\t').collect();
        let [exit, duration, directory, command] = fields.as_slice() else {
            continue;
        };
        if command.is_empty() || !seen.insert(*command) {
            continue;
        }
        entries.push(HistoryEntry {
            command: (*command).to_owned(),
            cwd: non_empty(directory),
            exit_code: exit.parse::<i32>().ok(),
            duration_ms: parse_duration_ms(duration),
            age_secs,
        });
    }
    Ok(entries)
}

/// Returns the first (most recent) single-line command that strictly extends `prefix`.
///
/// A command equal to `prefix` yields no suggestion, and multi-line commands are
/// skipped because ghost text is drawn on one line.
#[must_use]
pub fn ghost_suggestion(prefix: &str, entries: &[HistoryEntry]) -> Option<String> {
    entries
        .iter()
        .map(|entry| entry.command.as_str())
        .find(|cmd| cmd.len() > prefix.len() && cmd.starts_with(prefix) && !cmd.contains('\n'))
        .map(str::to_owned)
}

/// Parses an Atuin duration such as `23ms`, `2s`, `750us`, or `40ns` into whole milliseconds.
///
/// Sub-millisecond values round down to zero. Unknown units return `None`.
#[must_use]
pub fn parse_duration_ms(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    let split = raw.find(|c: char| !c.is_ascii_digit())?;
    let amount = raw.get(..split)?.parse::<u64>().ok()?;
    match raw.get(split..)? {
        "ms" => Some(amount),
        "s" => amount.checked_mul(1_000),
        "us" | "µs" => Some(amount / 1_000),
        "ns" => Some(amount / 1_000_000),
        _ => None,
    }
}

/// Parses an Atuin relative time such as `42s`, `3h`, `2mo`, or `1y` into whole seconds.
///
/// Atuin prints only the largest non-zero unit, so the result is a lower bound.
/// Sub-second values become zero. Unknown units and overflow return `None`.
#[must_use]
pub fn parse_age_secs(raw: &str) -> Option<u64> {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 3_600;
    const DAY: u64 = 86_400;
    const WEEK: u64 = 604_800;
    // Atuin's own month and year lengths (30.44 and 365.25 days).
    const MONTH: u64 = 2_630_016;
    const YEAR: u64 = 31_557_600;

    let raw = raw.trim();
    let split = raw.find(|c: char| !c.is_ascii_digit())?;
    let amount = raw.get(..split)?.parse::<u64>().ok()?;
    let unit = match raw.get(split..)? {
        "ns" | "us" | "µs" | "ms" => return Some(0),
        "s" => 1,
        "m" => MINUTE,
        "h" => HOUR,
        "d" => DAY,
        "w" => WEEK,
        "mo" => MONTH,
        "y" => YEAR,
        _ => return None,
    };
    amount.checked_mul(unit)
}

/// Splits a leading `@age` field off `record`, if present.
fn split_age(record: &str) -> (Option<u64>, &str) {
    let Some(rest) = record.strip_prefix('@') else {
        return (None, record);
    };
    match rest.split_once('\t') {
        Some((age, fields)) => (parse_age_secs(age), fields),
        None => (None, rest),
    }
}

fn non_empty(raw: &str) -> Option<String> {
    if raw.is_empty() {
        None
    } else {
        Some(raw.to_owned())
    }
}

fn deadline_from_now() -> Instant {
    Instant::now()
        .checked_add(QUERY_TIMEOUT)
        .unwrap_or_else(Instant::now)
}

fn stop_child(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn join_capped(
    reader: thread::JoinHandle<std::io::Result<(Vec<u8>, bool)>>,
) -> Result<(Vec<u8>, bool), QueryError> {
    reader
        .join()
        .map_err(|_| QueryError::Io("atuin reader thread panicked".to_owned()))?
        .map_err(|err| QueryError::Io(err.to_string()))
}

/// Summarizes a failed `atuin` run from its first diagnostic line, if any.
fn failure_message(stderr: &[u8], status: std::process::ExitStatus) -> String {
    let text = String::from_utf8_lossy(stderr);
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map_or_else(
            || format!("atuin failed ({status})"),
            |line| format!("atuin failed ({status}): {line}"),
        )
}

/// Reads `stdout` to EOF, retaining at most [`OUTPUT_CAP_BYTES`].
///
/// Returns the retained bytes and whether the stream exceeded the cap.
fn read_capped(mut stdout: impl Read) -> std::io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    let mut over_cap = false;
    let mut chunk = [0_u8; 8192];
    loop {
        let read = stdout.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        let Some(part) = chunk.get(..read) else {
            break;
        };
        let room = OUTPUT_CAP_BYTES.saturating_sub(buf.len());
        let keep = read.min(room);
        if let Some(kept) = part.get(..keep) {
            buf.extend_from_slice(kept);
        }
        if keep < read {
            over_cap = true;
        }
    }
    Ok((buf, over_cap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_age_secs_understands_relative_time_units() {
        assert_eq!(parse_age_secs("42s"), Some(42));
        assert_eq!(parse_age_secs("5m"), Some(300));
        assert_eq!(parse_age_secs("3h"), Some(10_800));
        assert_eq!(parse_age_secs("2d"), Some(172_800));
        assert_eq!(parse_age_secs("1w"), Some(604_800));
        assert_eq!(parse_age_secs("1mo"), Some(2_630_016));
        assert_eq!(parse_age_secs("1y"), Some(31_557_600));
        assert_eq!(parse_age_secs("92ms"), Some(0));
        assert_eq!(parse_age_secs("10ns"), Some(0));
        assert_eq!(parse_age_secs(""), None);
        assert_eq!(parse_age_secs("soon"), None);
        assert_eq!(parse_age_secs("3x"), None);
        assert_eq!(parse_age_secs("99999999999999999y"), None);
    }

    #[test]
    fn parse_records_reads_the_age_field() {
        let out = b"@3h\t0\t1ms\t/a\tolder\0@2s\t1\t5ms\t/b\tprintf\tx\0";
        let entries = parse_records(out).expect("valid utf-8");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].command, "printf\tx");
        assert_eq!(entries[0].age_secs, Some(2));
        assert_eq!(entries[0].exit_code, Some(1));
        assert_eq!(entries[1].command, "older");
        assert_eq!(entries[1].age_secs, Some(10_800));
        assert_eq!(entries[1].cwd.as_deref(), Some("/a"));
    }

    #[test]
    fn overlay_search_uses_fuzzy_mode_only_for_real_queries() {
        assert_eq!(overlay_search_mode(""), SearchMode::Fulltext);
        assert_eq!(overlay_search_mode("  "), SearchMode::Fulltext);
        assert_eq!(overlay_search_mode("gst"), SearchMode::Fuzzy);
        let args = build_args(SearchMode::Fuzzy, "gst", None, 5);
        assert!(args.contains(&"fuzzy".to_owned()));
        assert!(args.contains(&RECORD_FORMAT.to_owned()));
    }

    #[cfg(unix)]
    #[test]
    fn falls_back_to_legacy_format_when_relativetime_is_rejected() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let script = dir.path().join("atuin");
        std::fs::write(
            &script,
            r#"#!/bin/sh
case "$*" in
  *relativetime*) echo "error: format string caused a formatting error" >&2; exit 1 ;;
  *) printf '0\t1ms\t/a\techo legacy\000' ;;
esac
"#,
        )
        .expect("write script");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let provider = AtuinProvider::new().with_binary(&script);
        let request = QueryRequest {
            generation: zdeck_core::Generation(1),
            source: SourceId::Atuin,
            kind: QueryKind::HistorySearch {
                query: String::new(),
                cwd: String::new(),
                cwd_only: false,
                exit: HistoryExit::Any,
                limit: 5,
            },
        };
        for _ in 0..2 {
            let reply = provider.run(&request, &CancelToken::new());
            let Ok(QueryData::History(entries)) = reply.outcome else {
                panic!("expected history, got {:?}", reply.outcome);
            };
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].command, "echo legacy");
            assert_eq!(entries[0].age_secs, None);
        }
        assert!(provider.is_legacy(&script));
    }
}
