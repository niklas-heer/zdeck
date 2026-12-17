//! Bounded file and directory walk feeding the `Ctrl-T` overlay.
//!
//! The walk streams [`QueryData::Files`] batches through
//! [`Provider::run_streaming`] so the overlay fills while the walk runs. It
//! has two backends and needs no extra crates:
//!
//! 1. Inside a Git worktree it lists tracked and untracked, non-ignored files
//!    with `git ls-files -co --exclude-standard -z`, so `.gitignore` is
//!    honored. Parent directories are derived from the file paths. A
//!    repository's own `core.fsmonitor` command never runs.
//! 2. Everywhere else, or when `git` is missing or fails, a breadth-first
//!    `read_dir` walk runs. It never follows symlinks to directories and skips
//!    dot-directories and well-known build or dependency directories.
//!
//! Both backends share hard caps on entries, indexed path bytes, and time, and
//! both check the [`CancelToken`] often, so closing the overlay stops the walk
//! promptly. Paths that are not valid UTF-8 are skipped.

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zdeck_core::{FileEntry, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId};

use crate::knowledge::shared_path::SharedPath;
use crate::pool::BoundedCommand;
use crate::tool_path::ToolLocator;
use crate::{CancelToken, Provider};

/// Deepest directory level listed below the root (its children are level 1).
pub const MAX_DEPTH: usize = 12;

/// Upper bound on entries returned by one walk, whatever the requested limit.
pub const MAX_ENTRIES: usize = 20_000;

/// Upper bound on the summed byte length of all returned paths.
pub const MAX_PATH_BYTES: usize = 4 * 1024 * 1024;

/// Wall-clock budget for listing entries once a backend starts producing them.
pub const WALK_BUDGET: Duration = Duration::from_millis(300);

/// Wall-clock budget for the `git ls-files` subprocess.
pub const GIT_TIMEOUT: Duration = Duration::from_secs(1);

/// A partial batch is emitted once it holds this many entries.
pub const BATCH_ENTRIES: usize = 2_000;

/// A non-empty partial batch is emitted once this much time passed since the last one.
pub const BATCH_INTERVAL: Duration = Duration::from_millis(15);

/// Entries processed between cancellation and deadline checks.
const CHECK_EVERY: usize = 64;

/// Directory names the `read_dir` walk never descends into, besides dot-directories.
const NOISY_DIRS: &[&str] = &["node_modules", "target", "__pycache__", "dist", "build"];

/// Provider walking the file tree below a root directory.
#[derive(Debug, Clone)]
pub struct FileWalkProvider {
    git: Option<ToolLocator>,
}

impl FileWalkProvider {
    /// Creates a file walk provider that uses `git` from `PATH` inside worktrees.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            git: Some(ToolLocator::new("git")),
        }
    }

    /// Overrides the `git` executable used inside worktrees.
    #[must_use]
    pub fn with_git_binary(mut self, git: impl Into<String>) -> Self {
        self.git
            .get_or_insert_with(|| ToolLocator::new("git"))
            .inject(git.into());
        self
    }

    /// Runs the first trusted `git` on the live `shared_path`, never one from
    /// the walked worktree, unless [`Self::with_git_binary`] set another.
    #[must_use]
    pub fn with_shared_path(mut self, shared_path: SharedPath) -> Self {
        if let Some(git) = &mut self.git {
            git.attach(shared_path);
        }
        self
    }

    /// Disables the Git backend, so every walk uses `read_dir`.
    #[must_use]
    pub fn without_git(mut self) -> Self {
        self.git = None;
        self
    }

    /// Walks `root`, passing every batch to `sink` as `(entries, done, truncated)`.
    ///
    /// The final batch has `done` set. On error no final batch is emitted.
    fn walk(
        &self,
        root: &str,
        limit: usize,
        cancel: &CancelToken,
        sink: &mut dyn FnMut(Vec<FileEntry>, bool, bool),
    ) -> Result<(), QueryError> {
        if root.is_empty() {
            sink(Vec::new(), true, false);
            return Ok(());
        }
        let root = fs::canonicalize(root).map_err(|err| QueryError::Io(err.to_string()))?;
        if !root.is_dir() {
            return Err(QueryError::Io(format!(
                "{} is not a directory",
                root.display()
            )));
        }
        let cap = if limit == 0 {
            MAX_ENTRIES
        } else {
            limit.min(MAX_ENTRIES)
        };

        if let Some(listing) = self.git_listing(&root, cancel)? {
            let mut batcher = Batcher::new(cap, sink);
            walk_git_listing(&listing, &mut batcher, cancel)?;
            batcher.finish();
            return Ok(());
        }

        let mut batcher = Batcher::new(cap, sink);
        walk_dirs(&root, &mut batcher, cancel)?;
        batcher.finish();
        Ok(())
    }

    /// Runs `git ls-files` when `root` lies in a Git worktree.
    ///
    /// Returns `Ok(None)` when the Git backend does not apply or fails, so the
    /// caller falls back to the `read_dir` walk. Only cancellation is an error.
    fn git_listing(
        &self,
        root: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<Vec<u8>>, QueryError> {
        let Some(locator) = &self.git else {
            return Ok(None);
        };
        if !inside_git_worktree(root) {
            return Ok(None);
        }
        let Some(root_str) = root.to_str() else {
            return Ok(None);
        };
        let Some(git) = locator.locate(Some(root_str)) else {
            return Ok(None);
        };
        let args = [
            "-C",
            root_str,
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "-co",
            "--exclude-standard",
            "-z",
        ];
        let listed =
            BoundedCommand::new(git.program.as_os_str(), &args, GIT_TIMEOUT, MAX_PATH_BYTES)
                .path(git.child_path())
                .output(cancel);
        match listed {
            Ok(output) if output.status.success() => Ok(Some(output.stdout)),
            Err(QueryError::Cancelled) => Err(QueryError::Cancelled),
            Ok(_) | Err(_) => Ok(None),
        }
    }
}

impl Default for FileWalkProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl Provider for FileWalkProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Files
    }

    /// Collects every streamed batch into one reply for synchronous callers.
    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let mut entries = Vec::new();
        let mut outcome = None;
        self.run_streaming(request, cancel, &mut |reply| match reply.outcome {
            Ok(QueryData::Files {
                entries: batch,
                done,
                truncated,
            }) => {
                entries.extend(batch);
                if done {
                    outcome = Some(Ok(truncated));
                }
            }
            Ok(_) => {}
            Err(err) => outcome = Some(Err(err)),
        });
        let outcome = match outcome {
            Some(Ok(truncated)) => Ok(QueryData::Files {
                entries,
                done: true,
                truncated,
            }),
            Some(Err(err)) => Err(err),
            None => Err(QueryError::Cancelled),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::Files,
            outcome,
        }
    }

    fn run_streaming(
        &self,
        request: &QueryRequest,
        cancel: &CancelToken,
        emit: &mut dyn FnMut(QueryReply),
    ) {
        let generation = request.generation;
        let mut reply = |outcome| {
            emit(QueryReply {
                generation,
                source: SourceId::Files,
                outcome,
            });
        };
        let QueryKind::FileWalk { root, limit } = &request.kind else {
            reply(Err(QueryError::Unavailable));
            return;
        };
        let walked = self.walk(root, *limit, cancel, &mut |entries, done, truncated| {
            reply(Ok(QueryData::Files {
                entries,
                done,
                truncated,
            }));
        });
        if let Err(err) = walked {
            reply(Err(err));
        }
    }
}

/// Whether the walk may keep adding entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Continue,
    Full,
}

/// Collects entries, enforces the entry and byte caps, and emits batches.
struct Batcher<'a> {
    sink: &'a mut dyn FnMut(Vec<FileEntry>, bool, bool),
    pending: Vec<FileEntry>,
    cap: usize,
    count: usize,
    bytes: usize,
    started: Instant,
    last_emit: Instant,
    truncated: bool,
}

impl<'a> Batcher<'a> {
    fn new(cap: usize, sink: &'a mut dyn FnMut(Vec<FileEntry>, bool, bool)) -> Self {
        let now = Instant::now();
        Self {
            sink,
            pending: Vec::new(),
            cap,
            count: 0,
            bytes: 0,
            started: now,
            last_emit: now,
            truncated: false,
        }
    }

    /// Adds one entry, flushing a partial batch when it is due.
    fn push(&mut self, path: String, is_dir: bool) -> Flow {
        if self.count >= self.cap {
            self.truncated = true;
            return Flow::Full;
        }
        let bytes = self.bytes.saturating_add(path.len());
        if bytes > MAX_PATH_BYTES {
            self.truncated = true;
            return Flow::Full;
        }
        self.bytes = bytes;
        self.count = self.count.saturating_add(1);
        self.pending.push(FileEntry { path, is_dir });
        if self.pending.len() >= BATCH_ENTRIES || self.last_emit.elapsed() >= BATCH_INTERVAL {
            self.flush();
        }
        Flow::Continue
    }

    /// Emits the pending entries as a partial batch, if there are any.
    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        (self.sink)(std::mem::take(&mut self.pending), false, false);
        self.last_emit = Instant::now();
    }

    /// Checks cancellation and the time budget.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Cancelled`] if `cancel` fired. Running out of time
    /// is not an error: it marks the walk truncated and returns [`Flow::Full`].
    fn check(&mut self, cancel: &CancelToken) -> Result<Flow, QueryError> {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        if self.started.elapsed() >= WALK_BUDGET {
            self.truncated = true;
            return Ok(Flow::Full);
        }
        Ok(Flow::Continue)
    }

    /// Emits the remaining entries as the final batch.
    fn finish(self) {
        (self.sink)(self.pending, true, self.truncated);
    }
}

/// Returns `true` if `root` or one of its ancestors holds a `.git` entry.
fn inside_git_worktree(root: &Path) -> bool {
    root.ancestors().any(|dir| dir.join(".git").exists())
}

/// Feeds a NUL-separated `git ls-files -z` listing into `batcher`.
///
/// Each file is preceded by its not-yet-listed parent directories, so the
/// overlay can offer directories too. Paths inside a `.git` directory and
/// paths that are not valid UTF-8 are skipped.
fn walk_git_listing(
    listing: &[u8],
    batcher: &mut Batcher<'_>,
    cancel: &CancelToken,
) -> Result<(), QueryError> {
    let mut seen_dirs: HashSet<&str> = HashSet::new();
    for (index, raw) in listing.split(|byte| *byte == 0).enumerate() {
        if index.is_multiple_of(CHECK_EVERY) && batcher.check(cancel)? == Flow::Full {
            return Ok(());
        }
        let Ok(path) = std::str::from_utf8(raw) else {
            continue;
        };
        let path = path.trim_end_matches('/');
        if path.is_empty() || path.split('/').any(|part| part == ".git") {
            continue;
        }
        for (split, _) in path.match_indices('/') {
            let Some(dir) = path.get(..split) else {
                continue;
            };
            if seen_dirs.insert(dir) && batcher.push(dir.to_owned(), true) == Flow::Full {
                return Ok(());
            }
        }
        if batcher.push(path.to_owned(), false) == Flow::Full {
            return Ok(());
        }
    }
    Ok(())
}

/// Returns `true` for directories the `read_dir` walk never descends into.
fn is_noisy_dir(name: &str) -> bool {
    name.starts_with('.') || NOISY_DIRS.contains(&name)
}

/// One directory waiting in the breadth-first queue.
struct PendingDir {
    path: PathBuf,
    relative: String,
    depth: usize,
}

/// Breadth-first `read_dir` walk below `root`.
///
/// Symlinks to directories (including dangling or circular ones) are skipped,
/// so the walk can never loop. Unreadable subdirectories are skipped silently.
fn walk_dirs(
    root: &Path,
    batcher: &mut Batcher<'_>,
    cancel: &CancelToken,
) -> Result<(), QueryError> {
    let mut queue = VecDeque::from([PendingDir {
        path: root.to_path_buf(),
        relative: String::new(),
        depth: 0,
    }]);
    let mut processed = 0_usize;
    while let Some(dir) = queue.pop_front() {
        if batcher.check(cancel)? == Flow::Full {
            return Ok(());
        }
        let Ok(read) = fs::read_dir(&dir.path) else {
            continue;
        };
        let depth = dir.depth.saturating_add(1);
        for entry in read.flatten() {
            processed = processed.wrapping_add(1);
            if processed.is_multiple_of(CHECK_EVERY) && batcher.check(cancel)? == Flow::Full {
                return Ok(());
            }
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let is_dir = if file_type.is_symlink() {
                // Follow only to learn the target kind; never descend.
                match fs::metadata(entry.path()) {
                    Ok(meta) if !meta.is_dir() => false,
                    _ => continue,
                }
            } else {
                file_type.is_dir()
            };
            if is_dir && is_noisy_dir(name) {
                continue;
            }
            let relative = if dir.relative.is_empty() {
                name.to_owned()
            } else {
                format!("{}/{name}", dir.relative)
            };
            if is_dir && depth < MAX_DEPTH {
                queue.push_back(PendingDir {
                    path: entry.path(),
                    relative: relative.clone(),
                    depth,
                });
            }
            if batcher.push(relative, is_dir) == Flow::Full {
                return Ok(());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use super::*;

    #[test]
    fn git_listing_never_runs_the_repository_fsmonitor() {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let git = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
                .is_ok_and(|output| output.status.success())
        };
        if !git(&["init", "-q"]) {
            return;
        }
        fs::write(root.join("tracked"), "x").unwrap();
        assert!(git(&["add", "tracked"]));
        let marker = root.join("marker");
        let hook = root.join("hook.sh");
        fs::write(
            &hook,
            format!("#!/bin/sh\ntouch '{}'\nprintf '/\\0'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(git(&["config", "core.fsmonitor", hook.to_str().unwrap()]));
        // Without the override this listing does run the hook.
        assert!(git(&["ls-files", "-co", "--exclude-standard"]));
        assert!(marker.exists(), "the hook must be live for this test");
        fs::remove_file(&marker).unwrap();

        let listing = FileWalkProvider::new()
            .git_listing(&root, &CancelToken::new())
            .unwrap()
            .unwrap();
        assert!(listing.starts_with(b"hook.sh\0"), "{listing:?}");
        assert!(!marker.exists(), "core.fsmonitor ran during the walk");
    }
}
