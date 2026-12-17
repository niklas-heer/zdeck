//! Zoxide directory frecency completion and `Alt-C` overlay provider.

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use zdeck_core::{
    Candidate, CandidateKind, CursorPositionKind, DirectoryEntry, QueryData, QueryError, QueryKind,
    QueryReply, QueryRequest, SourceId, Suffix,
};

use crate::knowledge::shared_path::SharedPath;
use crate::tool_path::ToolLocator;
use crate::{CancelToken, Provider};

/// Default deadline for one `zoxide query` subprocess.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(300);

/// Maximum number of directory candidates offered for `cd`-style completion.
const COMPLETION_LIMIT: usize = 20;

/// Hard cap on bytes read from `zoxide` stdout before the query fails.
const MAX_OUTPUT_BYTES: usize = 1_048_576;

/// Interval between child-exit, cancellation, and deadline checks.
const POLL_INTERVAL: Duration = Duration::from_millis(2);

/// Provider querying the local `zoxide` database.
#[derive(Debug, Clone)]
pub struct ZoxideProvider {
    binary: ToolLocator,
    data_dir: Option<PathBuf>,
    timeout: Duration,
}

impl Default for ZoxideProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl ZoxideProvider {
    /// Creates a provider that runs `zoxide` from `PATH` with the default
    /// data directory and a 300 ms deadline.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            binary: ToolLocator::new("zoxide"),
            data_dir: None,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Uses the `zoxide` executable at `path` instead of the one on `PATH`.
    #[must_use]
    pub fn with_binary(mut self, path: impl Into<PathBuf>) -> Self {
        self.binary.inject(path);
        self
    }

    /// Runs the first trusted `zoxide` on the live `shared_path` and hands it
    /// that `PATH`, unless [`Self::with_binary`] set another executable.
    #[must_use]
    pub fn with_shared_path(mut self, shared_path: SharedPath) -> Self {
        self.binary.attach(shared_path);
        self
    }

    /// Sets `_ZO_DATA_DIR` for every query, isolating the frecency database.
    #[must_use]
    pub fn with_data_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.data_dir = Some(path.into());
        self
    }

    /// Overrides the per-query subprocess deadline.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn execute(&self, kind: &QueryKind, cancel: &CancelToken) -> Result<QueryData, QueryError> {
        match kind {
            QueryKind::Directories { query, limit } => {
                let entries = self.query_directories(query, None, *limit, cancel)?;
                Ok(QueryData::Directories(entries))
            }
            QueryKind::Complete { context, cwd, .. }
                if context.position_kind == CursorPositionKind::DirectoryArg =>
            {
                let entries = self.query_directories(
                    &context.current_word,
                    Some(cwd),
                    COMPLETION_LIMIT,
                    cancel,
                )?;
                Ok(QueryData::Candidates(
                    entries.into_iter().map(candidate_from_entry).collect(),
                ))
            }
            QueryKind::Complete { .. } => Ok(QueryData::Candidates(Vec::new())),
            _ => Err(QueryError::Unavailable),
        }
    }

    fn query_directories(
        &self,
        query: &str,
        cwd: Option<&str>,
        limit: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<DirectoryEntry>, QueryError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let output = self.run_query(query, cwd, cancel)?;
        let mut entries = parse_zoxide_scores(&output);
        entries.truncate(limit);
        Ok(entries)
    }

    fn run_query(
        &self,
        query: &str,
        cwd: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<String, QueryError> {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }

        let tool = self.binary.locate(cwd).ok_or(QueryError::Unavailable)?;
        let mut command = Command::new(&tool.program);
        command
            .args(["query", "--list", "--score", "--"])
            .args(query.split_whitespace())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(path) = tool.child_path() {
            command.env("PATH", path);
        }
        if let Some(dir) = &self.data_dir {
            command.env("_ZO_DATA_DIR", dir);
        }

        let mut child = spawn_retry_etxtbsy(&mut command).map_err(|err| spawn_error(&err))?;
        let Some(stdout) = child.stdout.take() else {
            kill_and_reap(&mut child);
            return Err(QueryError::Io("zoxide stdout pipe missing".to_owned()));
        };
        let reader = thread::spawn(move || read_capped(stdout));

        let waited = wait_for_child(&mut child, self.timeout, cancel);
        if waited.is_err() {
            kill_and_reap(&mut child);
        }
        // Once the child has exited or been killed, the reader sees EOF or
        // the output cap and returns.
        let captured = reader
            .join()
            .map_err(|_| QueryError::Io("zoxide reader thread panicked".to_owned()))?;
        let status = waited?;

        let bytes = captured.map_err(|err| QueryError::Io(err.to_string()))?;
        if bytes.len() > MAX_OUTPUT_BYTES {
            return Err(QueryError::OutputLimit);
        }
        if !status.success() {
            return Err(QueryError::Io(format!("zoxide exited with {status}")));
        }
        String::from_utf8(bytes)
            .map_err(|_| QueryError::InvalidOutput("zoxide output is not UTF-8".to_owned()))
    }
}

impl Provider for ZoxideProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Zoxide
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Zoxide,
            outcome: self.execute(&request.kind, cancel),
        }
    }
}

/// Parses `zoxide query --list --score` output into directory entries.
///
/// Each line is `<score> <path>`, where the score is decimal (`123`, `123.4`).
/// The score is converted to thousandths with integer arithmetic only; digits
/// beyond the third fractional place are truncated. Blank lines, lines with
/// control characters, lines with a malformed score, and lines without a path
/// are dropped. The order of the remaining lines is preserved.
#[must_use]
pub fn parse_zoxide_scores(output: &str) -> Vec<DirectoryEntry> {
    output.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<DirectoryEntry> {
    if line.chars().any(is_control) {
        return None;
    }
    let (score_token, rest) = line.trim_start().split_once(char::is_whitespace)?;
    let score_millis = parse_score_millis(score_token)?;
    let path = rest.trim_start();
    if path.is_empty() {
        return None;
    }
    Some(DirectoryEntry {
        path: path.to_owned(),
        score_millis,
    })
}

const fn is_control(c: char) -> bool {
    c < ' ' || c == '\u{7f}'
}

/// Converts `123`, `123.4`, or `.5` into thousandths using checked integer math.
fn parse_score_millis(token: &str) -> Option<u64> {
    let (whole_part, fraction_part) = token.split_once('.').unwrap_or((token, ""));
    if whole_part.is_empty() && fraction_part.is_empty() {
        return None;
    }

    let whole = digits_to_u64(whole_part)?;

    let mut fraction: u64 = 0;
    let mut count = 0_u32;
    for c in fraction_part.chars().take(3) {
        let digit = u64::from(c.to_digit(10)?);
        fraction = fraction.checked_mul(10)?.checked_add(digit)?;
        count = count.checked_add(1)?;
    }
    for _ in count..3 {
        fraction = fraction.checked_mul(10)?;
    }

    whole.checked_mul(1_000)?.checked_add(fraction)
}

fn digits_to_u64(digits: &str) -> Option<u64> {
    digits.chars().try_fold(0_u64, |acc, c| {
        let digit = u64::from(c.to_digit(10)?);
        acc.checked_mul(10)?.checked_add(digit)
    })
}

fn candidate_from_entry(entry: DirectoryEntry) -> Candidate {
    let weight = u32::try_from(entry.score_millis).unwrap_or(u32::MAX);
    Candidate {
        value: shell_quote(&entry.path),
        display: entry.path,
        description: None,
        tag: None,
        kind: CandidateKind::Directory,
        source: SourceId::Zoxide,
        weight: Some(weight),
        suffix: Suffix::Slash,
    }
}

/// Quotes `path` for the shell when it contains characters outside a safe set.
fn shell_quote(path: &str) -> String {
    let safe = path.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(c, '/' | '.' | '_' | '-' | '+' | ',' | '@' | '%' | ':')
    });
    if safe {
        return path.to_owned();
    }
    let mut quoted = String::with_capacity(path.len().saturating_add(2));
    quoted.push('\'');
    for c in path.chars() {
        if c == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(c);
        }
    }
    quoted.push('\'');
    quoted
}

fn spawn_retry_etxtbsy(command: &mut Command) -> io::Result<Child> {
    const MAX_ATTEMPTS: usize = 6;
    for attempt in 0..MAX_ATTEMPTS {
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(err)
                if err.kind() == io::ErrorKind::ExecutableFileBusy
                    && attempt.saturating_add(1) < MAX_ATTEMPTS =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(err),
        }
    }
    command.spawn()
}

fn spawn_error(err: &io::Error) -> QueryError {
    match err.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => QueryError::Unavailable,
        _ => QueryError::Io(err.to_string()),
    }
}

fn wait_for_child(
    child: &mut Child,
    timeout: Duration,
    cancel: &CancelToken,
) -> Result<ExitStatus, QueryError> {
    let started = Instant::now();
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|err| QueryError::Io(err.to_string()))?
        {
            return Ok(status);
        }
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        if started.elapsed() >= timeout {
            return Err(QueryError::Timeout);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn kill_and_reap(child: &mut Child) {
    // The child may already have exited; both calls are best-effort.
    let _ = child.kill();
    let _ = child.wait();
}

/// Reads stdout up to one byte past the cap so overflow can be detected.
/// Dropping the pipe on return makes a still-writing child receive EPIPE.
fn read_capped(stdout: ChildStdout) -> io::Result<Vec<u8>> {
    let limit = u64::try_from(MAX_OUTPUT_BYTES.saturating_add(1)).unwrap_or(u64::MAX);
    let mut buffer = Vec::new();
    stdout.take(limit).read_to_end(&mut buffer)?;
    Ok(buffer)
}
