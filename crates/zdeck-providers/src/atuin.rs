//! Atuin shell history provider for inline ghost text and `Ctrl-R` overlay.
//!
//! The provider shells out to `atuin search` with a fixed, non-interactive
//! format. Output is NUL-separated records of tab-separated fields so that
//! multi-line commands survive the round trip. All parsing lives in pure
//! functions so it can be tested without a real `atuin` installation.

use std::collections::HashSet;
use std::io::{ErrorKind, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use zdeck_core::{
    HistoryEntry, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use crate::{CancelToken, Provider};

/// Wall-clock budget shared by every `atuin` invocation serving one query.
pub const QUERY_TIMEOUT: Duration = Duration::from_millis(300);

/// Maximum stdout bytes accepted from one `atuin` invocation.
pub const OUTPUT_CAP_BYTES: usize = 1_048_576;

/// Number of newest records scanned when searching for ghost text.
pub const GHOST_SCAN_LIMIT: usize = 256;

/// Output format: exit status, duration, directory, command (tab-separated).
///
/// The command is last so that any tab characters inside it stay in one field.
const RECORD_FORMAT: &str = "{exit}\t{duration}\t{directory}\t{command}";

/// Sleep between `try_wait` polls while a child process is running.
const POLL_INTERVAL: Duration = Duration::from_millis(2);

/// Search mode passed to `atuin search --search-mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    /// Match commands that begin with the query (ghost text).
    Prefix,
    /// Match commands containing every whitespace-separated term (overlay).
    Fulltext,
}

impl SearchMode {
    const fn as_flag_value(self) -> &'static str {
        match self {
            Self::Prefix => "prefix",
            Self::Fulltext => "fulltext",
        }
    }
}

/// Provider querying the local `atuin` history database.
#[derive(Debug, Clone)]
pub struct AtuinProvider {
    binary: PathBuf,
    env: Vec<(String, String)>,
}

impl AtuinProvider {
    /// Creates a new Atuin provider that runs `atuin` from `PATH`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            binary: PathBuf::from("atuin"),
            env: Vec::new(),
        }
    }

    /// Overrides the `atuin` executable path.
    #[must_use]
    pub fn with_binary(mut self, path: impl Into<PathBuf>) -> Self {
        self.binary = path.into();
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
        args: &[String],
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, QueryError> {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }

        let mut command = Command::new(&self.binary);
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

        if !cwd.is_empty() {
            let args = build_args(SearchMode::Prefix, prefix, Some(cwd), GHOST_SCAN_LIMIT);
            let local = parse_records(&self.run_atuin(&args, deadline, cancel)?)?;
            if let Some(suggestion) = ghost_suggestion(prefix, &local) {
                return Ok(QueryData::Ghost(Some(suggestion)));
            }
        }

        let args = build_args(SearchMode::Prefix, prefix, None, GHOST_SCAN_LIMIT);
        let global = parse_records(&self.run_atuin(&args, deadline, cancel)?)?;
        Ok(QueryData::Ghost(ghost_suggestion(prefix, &global)))
    }

    /// Runs the `Ctrl-R` overlay search for `query`, newest first, deduplicated.
    fn search(
        &self,
        query: &str,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<QueryData, QueryError> {
        if limit == 0 {
            return Ok(QueryData::History(Vec::new()));
        }
        let args = build_args(SearchMode::Fulltext, query, None, limit);
        let mut entries = parse_records(&self.run_atuin(&args, deadline_from_now(), cancel)?)?;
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
            QueryKind::HistorySearch { query, limit, .. } => self.search(query, *limit, cancel),
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::Atuin,
            outcome,
        }
    }
}

/// Builds the `atuin search` argument vector for a non-interactive query.
///
/// The query follows `--` so a prefix beginning with `-` is never read as a flag.
#[must_use]
pub fn build_args(mode: SearchMode, query: &str, cwd: Option<&str>, limit: usize) -> Vec<String> {
    let mut args = vec![
        "search".to_owned(),
        "--print0".to_owned(),
        "--format".to_owned(),
        RECORD_FORMAT.to_owned(),
        "--search-mode".to_owned(),
        mode.as_flag_value().to_owned(),
        "--limit".to_owned(),
        limit.to_string(),
    ];
    if let Some(dir) = cwd {
        args.push("--cwd".to_owned());
        args.push(dir.to_owned());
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
            age_secs: None,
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
