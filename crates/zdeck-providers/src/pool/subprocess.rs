//! Bounded external-command runner shared by subprocess-backed providers.
//!
//! Every child runs in its own process group. Whatever way the run ends
//! (success, cancellation, timeout, output overflow, or I/O failure), the
//! whole group receives `SIGKILL` while the group leader is still unreaped,
//! and the leader is then reaped. The group ID therefore cannot be recycled
//! before the kill lands, and no orphaned grandchild outlives the call.
//!
//! The caller's `timeout` bounds the whole call, cleanup included. A small
//! slice at the end of the budget is reserved for stopping the group: on
//! timeout or cancellation the group first gets `SIGTERM`, then `SIGKILL`
//! once a short grace has passed. Failed runs never wait for the output
//! reader threads, and a leader that does not die within the reserve is
//! reaped by a detached thread, so a stuck pipe or an unkillable process
//! cannot hold the caller past its deadline.

use std::ffi::OsStr;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};
use zdeck_core::QueryError;

use crate::CancelToken;

/// Interval at which cancellation, deadline, and child exit are polled.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Interval at which the leader is polled while the group shuts down.
const CLEANUP_POLL: Duration = Duration::from_millis(1);

/// Size of each read from the child's stdout and stderr pipes.
const READ_CHUNK: usize = 8 * 1024;

/// Stderr bytes kept for classifying failures; the rest is drained and dropped.
pub const STDERR_CAP_BYTES: usize = 4_096;

/// Longest wait for stderr after a successful run. The group is killed by
/// then, so the pipe is closed unless a process outside the group holds it.
const STDERR_GRACE: Duration = Duration::from_millis(250);

/// Shortest wait for stderr after a successful run, even at the deadline,
/// so a reader thread that has not been scheduled yet still delivers.
const STDERR_FLOOR: Duration = Duration::from_millis(5);

/// Longest time between `SIGTERM` and `SIGKILL` for a stopped group.
const TERM_GRACE: Duration = Duration::from_millis(20);

/// Longest wait for the leader to die after `SIGKILL` before a detached
/// thread takes over reaping it.
const KILL_GRACE: Duration = Duration::from_millis(20);

/// Share of the caller's timeout at most spent on cleanup (one quarter).
const CLEANUP_SHARE_DIVISOR: u32 = 4;

/// Captured result of a subprocess that ran to completion within its bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubprocessOutput {
    /// Exit status of the group leader.
    pub status: ExitStatus,
    /// Everything the child wrote to stdout (at most `max_bytes`).
    pub stdout: Vec<u8>,
    /// The first [`STDERR_CAP_BYTES`] of stderr, for classifying failures.
    pub stderr: Vec<u8>,
}

/// A bounded external command whose environment may hold non-UTF-8 values.
///
/// The child inherits `zdeck`'s environment, adjusted by the builder methods;
/// `zdeck`'s own environment is never changed. See
/// [`run_subprocess_bounded_with_status`] for how a run is bounded.
#[derive(Debug, Clone, Copy)]
pub struct BoundedCommand<'a> {
    program: &'a OsStr,
    args: &'a [&'a str],
    cwd: Option<&'a Path>,
    env: &'a [(&'a str, &'a str)],
    env_remove: &'a [&'a str],
    path: Option<&'a OsStr>,
    timeout: Duration,
    max_bytes: usize,
}

impl<'a> BoundedCommand<'a> {
    /// Describes a run of `program` limited to `timeout` and `max_bytes` of stdout.
    #[must_use]
    pub const fn new(
        program: &'a OsStr,
        args: &'a [&'a str],
        timeout: Duration,
        max_bytes: usize,
    ) -> Self {
        Self {
            program,
            args,
            cwd: None,
            env: &[],
            env_remove: &[],
            path: None,
            timeout,
            max_bytes,
        }
    }

    /// Runs the child in `cwd`; `None` keeps `zdeck`'s working directory.
    #[must_use]
    pub const fn cwd(mut self, cwd: Option<&'a Path>) -> Self {
        self.cwd = cwd;
        self
    }

    /// Sets these variables for the child.
    #[must_use]
    pub const fn env(mut self, env: &'a [(&'a str, &'a str)]) -> Self {
        self.env = env;
        self
    }

    /// Hides these inherited variables from the child.
    #[must_use]
    pub const fn env_remove(mut self, names: &'a [&'a str]) -> Self {
        self.env_remove = names;
        self
    }

    /// Sets the child's `PATH`; `None` inherits `zdeck`'s. An entry passed to
    /// [`Self::env`] still wins.
    #[must_use]
    pub const fn path(mut self, path: Option<&'a OsStr>) -> Self {
        self.path = path;
        self
    }

    /// Runs the command and returns its stdout if it exits successfully.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`run_subprocess_bounded`].
    pub fn stdout(&self, cancel: &CancelToken) -> Result<Vec<u8>, QueryError> {
        let output = self.output(cancel)?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(QueryError::Io(format!(
                "{} exited with {}",
                self.program.display(),
                output.status
            )))
        }
    }

    /// Runs the command and returns its exit status and captured output.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`run_subprocess_bounded_with_status`].
    pub fn output(&self, cancel: &CancelToken) -> Result<SubprocessOutput, QueryError> {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }

        let program = self.program.display();
        let budget = Budget::start(self.timeout);
        let mut child = self
            .command()
            .spawn()
            .map_err(|err| spawn_error(self.program, &err))?;
        let group = Pid::from_child(&child);

        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            stop_group(child, group, budget.cleanup_window());
            return Err(QueryError::Io(format!("{program}: output pipes missing")));
        };
        let reader = match spawn_reader(stdout, self.max_bytes) {
            Ok(reader) => reader,
            Err(err) => {
                stop_group(child, group, budget.cleanup_window());
                return Err(QueryError::Io(format!("{program}: {err}")));
            }
        };
        let stderr_reader = match spawn_stderr_reader(stderr) {
            Ok(reader) => reader,
            Err(err) => {
                stop_group(child, group, budget.cleanup_window());
                return Err(QueryError::Io(format!("{program}: {err}")));
            }
        };

        let stdout = match supervise(&reader, group, &budget, cancel) {
            Ok(stdout) => stdout,
            Err(err) => {
                // The readers are detached; a failed run never waits for them.
                stop_group(child, group, budget.cleanup_window());
                return Err(err);
            }
        };
        let status = reap_group(&mut child, group);
        let stderr_wait = budget.remaining().min(STDERR_GRACE).max(STDERR_FLOOR);
        let stderr = stderr_reader.recv_timeout(stderr_wait).unwrap_or_default();
        let status = status.map_err(|err| QueryError::Io(format!("{program}: {err}")))?;
        Ok(SubprocessOutput {
            status,
            stdout,
            stderr,
        })
    }

    fn command(&self) -> Command {
        let mut command = Command::new(self.program);
        command
            .args(self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some(dir) = self.cwd {
            command.current_dir(dir);
        }
        for name in self.env_remove {
            command.env_remove(name);
        }
        if let Some(path) = self.path {
            command.env("PATH", path);
        }
        for (key, value) in self.env {
            command.env(key, value);
        }
        command
    }
}

/// Runs `program` and returns its stdout if it exits successfully.
///
/// This is [`run_subprocess_bounded_with_status`] followed by a status check:
/// a non-zero exit status becomes [`QueryError::Io`]. Providers for which a
/// non-zero exit is a normal answer (for example "no match") should call
/// [`run_subprocess_bounded_with_status`] instead.
///
/// # Errors
///
/// Returns the errors of [`run_subprocess_bounded_with_status`], plus
/// [`QueryError::Io`] when the child exits unsuccessfully.
pub fn run_subprocess_bounded(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    env: &[(&str, &str)],
    timeout: Duration,
    max_bytes: usize,
    cancel: &CancelToken,
) -> Result<Vec<u8>, QueryError> {
    BoundedCommand::new(OsStr::new(program), args, timeout, max_bytes)
        .cwd(cwd)
        .env(env)
        .stdout(cancel)
}

/// Runs `program` in its own process group with a deadline and an output cap.
///
/// Stdin is connected to `/dev/null`; stderr is captured up to
/// [`STDERR_CAP_BYTES`]. `env` entries are added to the inherited environment.
/// Cancellation and the deadline are checked every few milliseconds.
///
/// `timeout` bounds the whole call. The child may run until a cleanup
/// reserve (at most 40 ms, at most a quarter of `timeout`) before the
/// deadline; the reserve pays for `SIGTERM`, a short grace, `SIGKILL`, and
/// reaping. A cancelled call spends at most that same reserve on cleanup.
///
/// # Errors
///
/// - [`QueryError::Unavailable`] if `program` cannot be found.
/// - [`QueryError::Cancelled`] if `cancel` fires before the child finishes.
/// - [`QueryError::Timeout`] if the child is still running after `timeout`.
/// - [`QueryError::OutputLimit`] if stdout exceeds `max_bytes`.
/// - [`QueryError::Io`] for spawn, pipe, or wait failures.
pub fn run_subprocess_bounded_with_status(
    program: &str,
    args: &[&str],
    cwd: Option<&Path>,
    env: &[(&str, &str)],
    timeout: Duration,
    max_bytes: usize,
    cancel: &CancelToken,
) -> Result<SubprocessOutput, QueryError> {
    BoundedCommand::new(OsStr::new(program), args, timeout, max_bytes)
        .cwd(cwd)
        .env(env)
        .output(cancel)
}

/// Time accounting for one bounded run.
struct Budget {
    started: Instant,
    timeout: Duration,
    /// Tail of `timeout` kept free for stopping the group.
    reserve: Duration,
}

impl Budget {
    fn start(timeout: Duration) -> Self {
        let share = timeout
            .checked_div(CLEANUP_SHARE_DIVISOR)
            .unwrap_or_default();
        Self {
            started: Instant::now(),
            timeout,
            reserve: TERM_GRACE.saturating_add(KILL_GRACE).min(share),
        }
    }

    /// Whether the child used up its share of the budget.
    fn run_expired(&self) -> bool {
        self.started.elapsed() >= self.timeout.saturating_sub(self.reserve)
    }

    /// Time left until the caller's deadline.
    fn remaining(&self) -> Duration {
        self.timeout.saturating_sub(self.started.elapsed())
    }

    /// Time cleanup may take now: the reserve, or less near the deadline.
    fn cleanup_window(&self) -> Duration {
        self.remaining().min(self.reserve)
    }
}

/// Message sent by the stdout reader thread when it stops.
enum ReaderEvent {
    /// Stdout reached EOF; carries everything read.
    Eof(Vec<u8>),
    /// Stdout produced more than the allowed number of bytes.
    Overflow,
    /// Reading stdout failed.
    Failed(io::Error),
}

/// Waits until the child finishes, is cancelled, times out, or overflows.
///
/// Returns the captured stdout once the reader saw EOF *and* the group leader
/// exited. The leader is observed with `WNOWAIT`, so it stays a zombie and its
/// process group ID stays reserved until it is reaped.
fn supervise(
    reader: &Receiver<ReaderEvent>,
    group: Pid,
    budget: &Budget,
    cancel: &CancelToken,
) -> Result<Vec<u8>, QueryError> {
    let mut captured: Option<Vec<u8>> = None;
    loop {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        if budget.run_expired() {
            return Err(QueryError::Timeout);
        }

        if captured.is_none() {
            match reader.recv_timeout(POLL_INTERVAL) {
                Ok(ReaderEvent::Eof(bytes)) => captured = Some(bytes),
                Ok(ReaderEvent::Overflow) => return Err(QueryError::OutputLimit),
                Ok(ReaderEvent::Failed(err)) => return Err(QueryError::Io(err.to_string())),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(QueryError::Io("stdout reader stopped unexpectedly".into()));
                }
            }
        }

        if leader_exited(group)? {
            if let Some(bytes) = captured.take() {
                return Ok(bytes);
            }
        } else {
            thread::sleep(POLL_INTERVAL);
        }
    }
}

/// Stops the child's whole group within about `window`, then reaps the leader.
///
/// The group gets `SIGTERM` and up to half of `window` to exit, then `SIGKILL`.
/// The leader stays unreaped until after the `SIGKILL`, so the group ID cannot
/// be reused by an unrelated process in between. If the leader is still alive
/// when `window` ends (for example, stuck in uninterruptible I/O), a detached
/// thread reaps it so the caller returns on time.
fn stop_group(mut child: Child, group: Pid, window: Duration) {
    let started = Instant::now();
    let term_window = window.checked_div(2).unwrap_or_default();
    signal_group(&mut child, group, Signal::TERM);
    wait_for_leader(group, started, term_window);
    signal_group(&mut child, group, Signal::KILL);
    if wait_for_leader(group, started, window) {
        let _ = child.wait();
        return;
    }
    let spawned = thread::Builder::new()
        .name("zdeck-subprocess-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
    if spawned.is_err() {
        // Without a thread, reap inline: no zombie beats the deadline here.
        let _ = rustix::process::waitpid(Some(group), rustix::process::WaitOptions::empty());
    }
}

/// Sends `signal` to every process in the group, or to the leader alone if
/// the group is already gone. Errors mean nothing is left to signal.
fn signal_group(child: &mut Child, group: Pid, signal: Signal) {
    if rustix::process::kill_process_group(group, signal).is_err() {
        if signal == Signal::KILL {
            let _ = child.kill();
        } else {
            let _ = rustix::process::kill_process(group, signal);
        }
    }
}

/// Polls until the leader exited or `limit` passed since `started`.
///
/// Returns whether the leader exited. A `waitid` failure counts as exited, so
/// the caller falls through to a blocking reap that reports the real state.
fn wait_for_leader(group: Pid, started: Instant, limit: Duration) -> bool {
    loop {
        match leader_exited(group) {
            Ok(false) => {}
            Ok(true) | Err(_) => return true,
        }
        if started.elapsed() >= limit {
            return false;
        }
        thread::sleep(CLEANUP_POLL);
    }
}

/// Reports whether the group leader has exited, without reaping it.
fn leader_exited(group: Pid) -> Result<bool, QueryError> {
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    rustix::process::waitid(WaitId::Pid(group), options)
        .map(|status| status.is_some())
        .map_err(|err| QueryError::Io(format!("waitid: {err}")))
}

/// Kills every process in the child's group, then reaps the leader.
///
/// `ESRCH` from the kill is expected when the group already emptied out and is
/// ignored. The leader is unreaped up to this point, so its process group ID
/// cannot have been reused by an unrelated process.
///
/// Used once the leader has exited, so the wait returns immediately.
fn reap_group(child: &mut Child, group: Pid) -> io::Result<ExitStatus> {
    signal_group(child, group, Signal::KILL);
    child.wait()
}

/// Starts a thread that drains `stdout` until EOF or until `max_bytes` is exceeded.
///
/// The thread is detached: if a process outside the killed group still holds
/// the pipe open, it ends once that process closes it, without blocking the
/// caller.
fn spawn_reader(mut stdout: ChildStdout, max_bytes: usize) -> io::Result<Receiver<ReaderEvent>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("zdeck-subprocess-reader".into())
        .spawn(move || {
            let event = drain(&mut stdout, max_bytes);
            let _ = tx.send(event);
        })?;
    Ok(rx)
}

/// Starts a thread that drains `stderr` to EOF, keeping only its first bytes.
///
/// Reading to EOF even past the cap keeps the child from blocking on a full pipe.
fn spawn_stderr_reader(mut stderr: ChildStderr) -> io::Result<Receiver<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("zdeck-subprocess-stderr".into())
        .spawn(move || {
            let _ = tx.send(drain_head(&mut stderr, STDERR_CAP_BYTES));
        })?;
    Ok(rx)
}

/// Reads `source` to EOF and returns at most its first `cap` bytes.
fn drain_head(source: &mut impl Read, cap: usize) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = vec![0_u8; READ_CHUNK];
    loop {
        match source.read(&mut chunk) {
            Ok(0) => return kept,
            Ok(read) => {
                let room = cap.saturating_sub(kept.len());
                if let Some(bytes) = chunk.get(..read.min(room)) {
                    kept.extend_from_slice(bytes);
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return kept,
        }
    }
}

/// Reads `source` to EOF, stopping early once more than `max_bytes` arrive.
fn drain(source: &mut impl Read, max_bytes: usize) -> ReaderEvent {
    let mut captured = Vec::new();
    let mut chunk = vec![0_u8; READ_CHUNK];
    loop {
        match source.read(&mut chunk) {
            Ok(0) => return ReaderEvent::Eof(captured),
            Ok(read) => {
                let Some(bytes) = chunk.get(..read) else {
                    return ReaderEvent::Failed(io::Error::other("read past buffer end"));
                };
                if captured.len().saturating_add(bytes.len()) > max_bytes {
                    return ReaderEvent::Overflow;
                }
                captured.extend_from_slice(bytes);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return ReaderEvent::Failed(err),
        }
    }
}

/// Maps a spawn failure to a provider error.
fn spawn_error(program: &OsStr, err: &io::Error) -> QueryError {
    if err.kind() == io::ErrorKind::NotFound {
        QueryError::Unavailable
    } else {
        QueryError::Io(format!("{}: {err}", program.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the `setsid` utility exists (util-linux; absent on macOS).
    fn have_setsid() -> bool {
        Command::new("setsid")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok()
    }

    #[test]
    fn timeout_stays_in_budget_when_outsider_holds_stderr() {
        if !have_setsid() {
            return;
        }
        // `setsid` moves the sleeper out of the killed group, so both pipes
        // stay open after the kill. Cleanup must not wait for them.
        let timeout = Duration::from_millis(200);
        let started = Instant::now();
        let result = run_subprocess_bounded_with_status(
            "sh",
            &["-c", "setsid sleep 2 & sleep 30"],
            None,
            &[],
            timeout,
            1024,
            &CancelToken::new(),
        );
        assert_eq!(result, Err(QueryError::Timeout));
        let elapsed = started.elapsed();
        assert!(
            elapsed < timeout + Duration::from_millis(40),
            "took {elapsed:?}"
        );
    }

    #[test]
    fn success_stays_in_budget_when_outsider_holds_stderr() {
        if !have_setsid() {
            return;
        }
        let timeout = Duration::from_millis(200);
        let started = Instant::now();
        let output = run_subprocess_bounded_with_status(
            "sh",
            &["-c", "setsid sleep 2 >/dev/null & echo ok"],
            None,
            &[],
            timeout,
            1024,
            &CancelToken::new(),
        )
        .unwrap();
        assert_eq!(output.stdout, b"ok\n");
        let elapsed = started.elapsed();
        assert!(
            elapsed < timeout + Duration::from_millis(40),
            "took {elapsed:?}"
        );
    }

    #[test]
    fn term_ignoring_child_is_killed_within_reserve_after_cancel() {
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(50));
            trigger.cancel();
            Instant::now()
        });
        let result = run_subprocess_bounded_with_status(
            "sh",
            &["-c", "trap '' TERM; sleep 30"],
            None,
            &[],
            Duration::from_secs(10),
            1024,
            &cancel,
        );
        let returned = Instant::now();
        let cancelled_at = canceller.join().unwrap();
        assert_eq!(result, Err(QueryError::Cancelled));
        let lag = returned.saturating_duration_since(cancelled_at);
        assert!(lag < Duration::from_millis(100), "cleanup took {lag:?}");
    }

    #[test]
    fn term_ignoring_child_times_out_within_budget() {
        let timeout = Duration::from_millis(150);
        let started = Instant::now();
        let result = run_subprocess_bounded_with_status(
            "sh",
            &["-c", "trap '' TERM; sleep 30"],
            None,
            &[],
            timeout,
            1024,
            &CancelToken::new(),
        );
        assert_eq!(result, Err(QueryError::Timeout));
        let elapsed = started.elapsed();
        assert!(
            elapsed < timeout + Duration::from_millis(40),
            "took {elapsed:?}"
        );
    }

    #[test]
    fn drain_stops_at_cap() {
        let mut source: &[u8] = &[7; 100];
        assert!(matches!(drain(&mut source, 99), ReaderEvent::Overflow));
    }

    #[test]
    fn drain_allows_exact_cap() {
        let mut source: &[u8] = &[7; 100];
        match drain(&mut source, 100) {
            ReaderEvent::Eof(bytes) => assert_eq!(bytes.len(), 100),
            _ => panic!("expected EOF"),
        }
    }

    #[test]
    fn drain_head_keeps_prefix_and_reads_past_cap_to_eof() {
        let mut source: &[u8] = b"0123456789";
        assert_eq!(drain_head(&mut source, 4), b"0123".to_vec());
        assert!(source.is_empty(), "stream must be read to EOF");
    }

    #[test]
    fn drain_head_returns_short_streams_whole() {
        let mut source: &[u8] = b"ok";
        assert_eq!(drain_head(&mut source, 4096), b"ok".to_vec());
    }
}
