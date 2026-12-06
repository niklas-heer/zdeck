//! Async Git repository status provider for the `zdeck` status bar.
//!
//! The porcelain v2 parser is pure. Subprocess execution, timeouts, output
//! caps, and cancellation live in the provider's I/O path.

use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use zdeck_core::{
    GitStatusInfo, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use crate::{CancelToken, Provider};

/// Default wall-clock budget for one `git status` invocation.
const DEFAULT_TIMEOUT: Duration = Duration::from_millis(300);
/// Maximum stdout bytes accepted from `git status` before failing.
const STDOUT_CAP_BYTES: usize = 1_048_576;
/// Stderr bytes kept for classifying failures; the rest is drained and dropped.
const STDERR_CAP_BYTES: usize = 4_096;
/// Polling interval while waiting on the child process.
const POLL_INTERVAL: Duration = Duration::from_millis(2);
/// Git's stderr fragment when the working directory is outside a work tree.
const NOT_A_REPOSITORY: &str = "not a git repository";

/// Provider inspecting Git branch, dirty counts, and upstream ahead/behind counts.
#[derive(Debug, Clone, Copy)]
pub struct GitProvider {
    timeout: Duration,
}

impl Default for GitProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl GitProvider {
    /// Creates a new Git status provider with the default 300 ms timeout.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Returns a provider that gives each `git status` run at most `timeout`.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Runs `git status` for `cwd` and parses its porcelain v2 output.
    fn status(&self, cwd: &str, cancel: &CancelToken) -> Result<Option<GitStatusInfo>, QueryError> {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }

        let mut child = Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args([
                "--no-optional-locks",
                "status",
                "--porcelain=v2",
                "--branch",
            ])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| {
                if err.kind() == io::ErrorKind::NotFound {
                    QueryError::Unavailable
                } else {
                    QueryError::Io(err.to_string())
                }
            })?;

        let overflow = Arc::new(AtomicBool::new(false));
        let stdout_handle = child
            .stdout
            .take()
            .map(|pipe| spawn_reader(pipe, STDOUT_CAP_BYTES, Arc::clone(&overflow)));
        let stderr_handle = child
            .stderr
            .take()
            .map(|pipe| spawn_reader(pipe, STDERR_CAP_BYTES, Arc::new(AtomicBool::new(false))));

        let status = match self.wait_child(&mut child, cancel, &overflow) {
            Ok(status) => status,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                join_reader(stdout_handle);
                join_reader(stderr_handle);
                return Err(err);
            }
        };

        let stdout = join_reader(stdout_handle);
        let stderr = join_reader(stderr_handle);

        if overflow.load(Ordering::SeqCst) {
            return Err(QueryError::OutputLimit);
        }
        if status.success() {
            let text = String::from_utf8_lossy(&stdout);
            return Ok(Some(parse_porcelain_v2(&text)));
        }

        let message = String::from_utf8_lossy(&stderr).trim().to_owned();
        if message.to_ascii_lowercase().contains(NOT_A_REPOSITORY) {
            Ok(None)
        } else if message.is_empty() {
            Err(QueryError::Io(format!("git status exited with {status}")))
        } else {
            Err(QueryError::Io(message))
        }
    }

    /// Polls `child` until it exits, the timeout elapses, output overflows, or
    /// cancellation is requested. On error, the caller kills and reaps the child.
    fn wait_child(
        &self,
        child: &mut Child,
        cancel: &CancelToken,
        overflow: &AtomicBool,
    ) -> Result<ExitStatus, QueryError> {
        let started = Instant::now();
        loop {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            if overflow.load(Ordering::SeqCst) {
                return Err(QueryError::OutputLimit);
            }
            if started.elapsed() >= self.timeout {
                return Err(QueryError::Timeout);
            }
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) => thread::sleep(POLL_INTERVAL),
                Err(err) => return Err(QueryError::Io(err.to_string())),
            }
        }
    }
}

impl Provider for GitProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Git
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = match &request.kind {
            QueryKind::GitStatus { cwd } => self.status(cwd, cancel).map(QueryData::GitStatus),
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::Git,
            outcome,
        }
    }
}

/// Parses `git status --porcelain=v2 --branch` output into a status snapshot.
///
/// Unknown lines are ignored. Unmerged (`u`) paths count as unstaged so each
/// path contributes at most one count.
#[must_use]
pub fn parse_porcelain_v2(output: &str) -> GitStatusInfo {
    let mut info = GitStatusInfo::default();
    let mut oid: Option<&str> = None;

    for line in output.lines() {
        if let Some(header) = line.strip_prefix("# ") {
            if let Some(head) = header.strip_prefix("branch.head ") {
                if head == "(detached)" {
                    info.detached = true;
                } else {
                    head.clone_into(&mut info.branch);
                }
            } else if let Some(value) = header.strip_prefix("branch.oid ") {
                oid = Some(value);
            } else if let Some(ab) = header.strip_prefix("branch.ab ") {
                let mut parts = ab.split_whitespace();
                info.ahead = parts
                    .next()
                    .and_then(|part| part.strip_prefix('+'))
                    .and_then(|part| part.parse().ok())
                    .unwrap_or(0);
                info.behind = parts
                    .next()
                    .and_then(|part| part.strip_prefix('-'))
                    .and_then(|part| part.parse().ok())
                    .unwrap_or(0);
            }
        } else if let Some(entry) = line.strip_prefix("1 ").or_else(|| line.strip_prefix("2 ")) {
            count_xy(&mut info, entry);
        } else if line.starts_with("u ") {
            info.unstaged = info.unstaged.saturating_add(1);
        } else if line.starts_with("? ") {
            info.untracked = info.untracked.saturating_add(1);
        }
    }

    if info.detached {
        info.branch = oid
            .map(|value| value.get(..7).unwrap_or(value).to_owned())
            .unwrap_or_default();
    }
    info
}

/// Counts an ordinary (`1`) or rename/copy (`2`) entry from its `XY` field.
fn count_xy(info: &mut GitStatusInfo, entry: &str) {
    let mut chars = entry.chars();
    let index_change = chars.next().unwrap_or('.');
    let worktree_change = chars.next().unwrap_or('.');
    if index_change != '.' {
        info.staged = info.staged.saturating_add(1);
    }
    if worktree_change != '.' {
        info.unstaged = info.unstaged.saturating_add(1);
    }
}

/// Drains `reader` on a helper thread, keeping at most `cap` bytes.
///
/// Reading continues to end-of-stream even past the cap so the child never
/// blocks on a full pipe. Exceeding `cap` sets `overflow`.
fn spawn_reader<R: Read + Send + 'static>(
    reader: R,
    cap: usize,
    overflow: Arc<AtomicBool>,
) -> JoinHandle<Vec<u8>> {
    thread::spawn(move || read_capped(reader, cap, &overflow))
}

fn read_capped<R: Read>(mut reader: R, cap: usize, overflow: &AtomicBool) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                let room = cap.saturating_sub(kept.len());
                let take = read.min(room);
                if let Some(bytes) = chunk.get(..take) {
                    kept.extend_from_slice(bytes);
                }
                if take < read {
                    overflow.store(true, Ordering::SeqCst);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    kept
}

fn join_reader(handle: Option<JoinHandle<Vec<u8>>>) -> Vec<u8> {
    handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default()
}
