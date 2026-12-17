//! Async Git repository status provider for the `zdeck` status bar.
//!
//! The porcelain v2 parser is pure. Subprocess execution, timeouts, output
//! caps, and process-group reaping are delegated to the pool's bounded runner.

use std::time::Duration;

use zdeck_core::{
    GitStatusInfo, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use crate::knowledge::shared_path::SharedPath;
use crate::pool::BoundedCommand;
use crate::tool_path::ToolLocator;
use crate::{CancelToken, Provider};

/// Default wall-clock budget for one `git status` invocation.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(1500);
/// Maximum stdout bytes accepted from `git status` before failing.
const STDOUT_CAP_BYTES: usize = 1_048_576;
/// Git's stderr fragment when the working directory is outside a work tree.
const NOT_A_REPOSITORY: &str = "not a git repository";

/// Config overrides placed before the subcommand.
///
/// `.git/config` belongs to whoever wrote the repository, so an untrusted
/// checkout could name a program in `core.fsmonitor` or a hook path. These
/// command-line overrides outrank repository config and keep `git status`
/// from executing either.
const SAFE_CONFIG: &[&str] = &[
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
];

/// Provider inspecting Git branch, dirty counts, and upstream ahead/behind counts.
#[derive(Debug, Clone)]
pub struct GitProvider {
    git: ToolLocator,
    timeout: Duration,
}

impl Default for GitProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl GitProvider {
    /// Creates a new Git status provider with the default 1500 ms timeout.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            git: ToolLocator::new("git"),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Returns a provider that gives each `git status` run at most `timeout`.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Runs the first trusted `git` on the live `shared_path`, never one from
    /// the inspected repository, instead of the one on `zdeck`'s own `PATH`.
    #[must_use]
    pub fn with_shared_path(mut self, shared_path: SharedPath) -> Self {
        self.git.attach(shared_path);
        self
    }

    /// Runs `git status` for `cwd` and parses its porcelain v2 output.
    fn status(&self, cwd: &str, cancel: &CancelToken) -> Result<Option<GitStatusInfo>, QueryError> {
        let git = self.git.locate(Some(cwd)).ok_or(QueryError::Unavailable)?;
        let mut args = vec!["-C", cwd];
        args.extend_from_slice(SAFE_CONFIG);
        args.extend_from_slice(&[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
        ]);

        let output = BoundedCommand::new(
            git.program.as_os_str(),
            &args,
            self.timeout,
            STDOUT_CAP_BYTES,
        )
        .path(git.child_path())
        .env(&[("LC_ALL", "C")])
        .output(cancel)?;
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            return Ok(Some(parse_porcelain_v2(&text)));
        }

        let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        if message.to_ascii_lowercase().contains(NOT_A_REPOSITORY) {
            Ok(None)
        } else if message.is_empty() {
            Err(QueryError::Io(format!(
                "git status exited with {}",
                output.status
            )))
        } else {
            Err(QueryError::Io(message))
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
