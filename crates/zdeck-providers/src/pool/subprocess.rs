//! Bounded external-command runner shared by subprocess-backed providers.
//!
//! Every child runs in its own process group. Whatever way the run ends
//! (success, cancellation, timeout, output overflow, or I/O failure), the
//! whole group receives `SIGKILL` while the group leader is still unreaped,
//! and the leader is then reaped with [`Child::wait`]. The group ID therefore
//! cannot be recycled before the kill lands, and no zombie or orphaned
//! grandchild outlives the call.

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

/// Size of each read from the child's stdout and stderr pipes.
const READ_CHUNK: usize = 8 * 1024;

/// Stderr bytes kept for classifying failures; the rest is drained and dropped.
pub const STDERR_CAP_BYTES: usize = 4_096;

/// How long to wait for stderr after the group is killed. The kill closes the
/// pipe, so this only matters when a process outside the group holds it open.
const STDERR_GRACE: Duration = Duration::from_millis(250);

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
    let output =
        run_subprocess_bounded_with_status(program, args, cwd, env, timeout, max_bytes, cancel)?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(QueryError::Io(format!(
            "{program} exited with {}",
            output.status
        )))
    }
}

/// Runs `program` in its own process group with a deadline and an output cap.
///
/// Stdin is connected to `/dev/null`; stderr is captured up to
/// [`STDERR_CAP_BYTES`]. `env` entries are added to the inherited environment.
/// Cancellation and the deadline are checked every few milliseconds.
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
    if cancel.is_cancelled() {
        return Err(QueryError::Cancelled);
    }

    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    for (key, value) in env {
        command.env(key, value);
    }

    let started = Instant::now();
    let mut child = command.spawn().map_err(|err| spawn_error(program, &err))?;
    let group = Pid::from_child(&child);

    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = reap_group(&mut child, group);
        return Err(QueryError::Io(format!("{program}: output pipes missing")));
    };
    let reader = match spawn_reader(stdout, max_bytes) {
        Ok(reader) => reader,
        Err(err) => {
            let _ = reap_group(&mut child, group);
            return Err(QueryError::Io(format!("{program}: {err}")));
        }
    };
    let stderr_reader = match spawn_stderr_reader(stderr) {
        Ok(reader) => reader,
        Err(err) => {
            let _ = reap_group(&mut child, group);
            return Err(QueryError::Io(format!("{program}: {err}")));
        }
    };

    let outcome = supervise(&reader, group, started, timeout, cancel);
    let status = reap_group(&mut child, group);
    let stderr = stderr_reader.recv_timeout(STDERR_GRACE).unwrap_or_default();
    let stdout = outcome?;
    let status = status.map_err(|err| QueryError::Io(format!("{program}: {err}")))?;
    Ok(SubprocessOutput {
        status,
        stdout,
        stderr,
    })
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
/// process group ID stays reserved until [`reap_group`] runs.
fn supervise(
    reader: &Receiver<ReaderEvent>,
    group: Pid,
    started: Instant,
    timeout: Duration,
    cancel: &CancelToken,
) -> Result<Vec<u8>, QueryError> {
    let mut captured: Option<Vec<u8>> = None;
    loop {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        if started.elapsed() >= timeout {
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
fn reap_group(child: &mut Child, group: Pid) -> io::Result<ExitStatus> {
    if rustix::process::kill_process_group(group, Signal::KILL).is_err() {
        // Fall back to the leader alone; failure means it already exited.
        let _ = child.kill();
    }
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
fn spawn_error(program: &str, err: &io::Error) -> QueryError {
    if err.kind() == io::ErrorKind::NotFound {
        QueryError::Unavailable
    } else {
        QueryError::Io(format!("{program}: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
