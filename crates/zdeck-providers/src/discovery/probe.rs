//! Runs one `<binary> [subcommand...] --help` probe with hard bounds.
//!
//! - stdin is `/dev/null`; stdout and stderr share one pipe, because many
//!   tools print their help on stderr;
//! - output is read without a helper thread, by polling the pipe against the
//!   same deadline as the process, so a descendant that escaped the process
//!   group and holds the pipe open cannot block anything;
//! - output beyond [`MAX_OUTPUT_BYTES`] or a run past the deadline kills the
//!   probe and its whole process group (the leader stays unreaped until the
//!   kill lands, so its ID cannot be recycled in between);
//! - a sandboxed probe starts its own session in the helper, so its group ID
//!   is its process ID; a direct one gets its own process group here;
//! - the working directory is a fresh private empty directory, removed
//!   afterwards, which is also the only place the sandbox lets it write;
//! - the environment is cleared and rebuilt from [`probe_env`].

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fs::OFlags;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};

use super::{HELP_PROBE_ARG, ProbeLauncher};

/// Most bytes of combined output read from one probe.
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;

/// Columns the probe is told its terminal has, for stable wrapping.
const PROBE_COLUMNS: &str = "120";

/// Interval at which output, exit, and the deadline are polled.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Longest wait for the leader to die after `SIGKILL` before a detached
/// thread takes over reaping it.
const KILL_GRACE: Duration = Duration::from_millis(50);

/// How long the pipe may stay open after the leader exited and its group
/// was killed before the output is taken as complete.
const ESCAPE_GRACE: Duration = Duration::from_millis(100);

/// Size of each read from the output pipe.
const READ_CHUNK: usize = 8 * 1024;

/// Distinguishes the temporary directories of one process.
static TEMP_SERIAL: AtomicU64 = AtomicU64::new(0);

/// How one probe run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// The probe exited by itself within its bounds.
    Exited {
        /// Whether it exited with status 0.
        success: bool,
        /// Its exit code, if it exited normally.
        code: Option<i32>,
        /// Combined stdout and stderr.
        output: Vec<u8>,
    },
    /// Still running at the deadline; the group was killed.
    Timeout,
    /// Wrote more than [`MAX_OUTPUT_BYTES`]; the group was killed.
    OutputLimit,
    /// Could not be started or supervised.
    Failed(String),
}

/// Runs `binary args...` through `launcher` within `timeout`.
///
/// `child_path` becomes the probe's `PATH`.
#[must_use]
pub fn run(
    launcher: &ProbeLauncher,
    binary: &Path,
    args: &[&str],
    child_path: &OsStr,
    timeout: Duration,
) -> RunOutcome {
    let temp = match PrivateDir::create() {
        Ok(temp) => temp,
        Err(err) => return RunOutcome::Failed(format!("temporary directory: {err}")),
    };
    let started = Instant::now();
    let (child, pipe) = match spawn(launcher, binary, args, child_path, temp.path()) {
        Ok(spawned) => spawned,
        Err(err) => return RunOutcome::Failed(format!("spawn {}: {err}", binary.display())),
    };
    let outcome = supervise(child, pipe, started, timeout);
    drop(temp);
    outcome
}

/// The environment a probe sees; nothing else is inherited.
///
/// `CI=1`, `NO_UPDATE_NOTIFIER=1` and `DO_NOT_TRACK=1` switch off the
/// interactive prompts, spinners, first-run wizards, and update or telemetry
/// checks many Node and Python CLIs start on launch; none of them change what
/// `--help` prints. Display, D-Bus, SSH agent, runtime-directory, and token
/// variables are deliberately absent.
#[must_use]
pub fn probe_env(child_path: &OsStr, temp: &Path) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = vec![("PATH".into(), child_path.to_owned())];
    for name in ["HOME", "USER"] {
        if let Some(value) = std::env::var_os(name).filter(|value| !value.is_empty()) {
            env.push((name.into(), value));
        }
    }
    env.extend(locale_env());
    let fixed: [(&str, &str); 12] = [
        ("TERM", "dumb"),
        ("NO_COLOR", "1"),
        ("CLICOLOR", "0"),
        ("PAGER", "cat"),
        ("MANPAGER", "cat"),
        ("GIT_PAGER", "cat"),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("COLUMNS", PROBE_COLUMNS),
        ("CI", "1"),
        ("NO_UPDATE_NOTIFIER", "1"),
        ("DO_NOT_TRACK", "1"),
        ("COBRA_ACTIVE_HELP", "0"),
    ];
    env.extend(
        fixed
            .iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value))),
    );
    env.push(("TMPDIR".into(), temp.as_os_str().to_owned()));
    env
}

/// `C.UTF-8` on Linux, where it always exists; elsewhere the user's own
/// locale, because macOS has no `C.UTF-8`.
fn locale_env() -> Vec<(OsString, OsString)> {
    if cfg!(target_os = "linux") {
        return vec![
            ("LANG".into(), "C.UTF-8".into()),
            ("LC_ALL".into(), "C.UTF-8".into()),
        ];
    }
    ["LANG", "LC_ALL"]
        .into_iter()
        .filter_map(|name| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(|value| (OsString::from(name), value))
        })
        .collect()
}

fn spawn(
    launcher: &ProbeLauncher,
    binary: &Path,
    args: &[&str],
    child_path: &OsStr,
    temp: &Path,
) -> io::Result<(Child, OwnedFd)> {
    let (reader, writer) = io::pipe()?;
    let writer_err = writer.try_clone()?;
    let child = {
        let mut command = match launcher {
            ProbeLauncher::Direct => {
                let mut command = Command::new(binary);
                command.process_group(0);
                command
            }
            // The helper calls `setsid` itself, which fails for a group
            // leader, so it starts in this process group and leaves it.
            ProbeLauncher::Sandboxed { helper } => {
                let mut command = Command::new(helper);
                command.arg(HELP_PROBE_ARG).arg("--").arg(binary);
                command
            }
        };
        command
            .args(args)
            .env_clear()
            .envs(probe_env(child_path, temp))
            .current_dir(temp)
            .stdin(Stdio::null())
            .stdout(writer)
            .stderr(writer_err);
        // Dropping `command` closes this process's copies of the write end,
        // so the reader sees EOF once the probe's group is gone.
        command.spawn()?
    };
    let reader = OwnedFd::from(reader);
    let nonblocking = rustix::fs::fcntl_getfl(&reader)
        .and_then(|flags| rustix::fs::fcntl_setfl(&reader, flags | OFlags::NONBLOCK));
    match nonblocking {
        Ok(()) => Ok((child, reader)),
        Err(err) => {
            let pid = Pid::from_child(&child);
            stop(child, pid);
            Err(err.into())
        }
    }
}

/// What one read pass over the output pipe found.
enum Pump {
    /// The pipe is still open.
    Open,
    /// Every writer closed the pipe.
    Eof,
    /// More than [`MAX_OUTPUT_BYTES`] arrived.
    Overflow,
}

/// Waits up to `wait` for output, then reads everything available without
/// blocking.
fn pump(
    pipe: &OwnedFd,
    chunk: &mut [u8],
    output: &mut Vec<u8>,
    wait: Duration,
) -> io::Result<Pump> {
    let timeout = Timespec::try_from(wait).unwrap_or(Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    });
    let mut fds = [PollFd::new(pipe, PollFlags::IN)];
    match rustix::event::poll(&mut fds, Some(&timeout)) {
        Ok(0) | Err(Errno::INTR) => return Ok(Pump::Open),
        Ok(_) => {}
        Err(err) => return Err(err.into()),
    }
    loop {
        match rustix::io::read(pipe, &mut *chunk) {
            Ok(0) => return Ok(Pump::Eof),
            Ok(read) => {
                let bytes = chunk
                    .get(..read)
                    .ok_or_else(|| io::Error::other("read past buffer end"))?;
                if output.len().saturating_add(bytes.len()) > MAX_OUTPUT_BYTES {
                    return Ok(Pump::Overflow);
                }
                output.extend_from_slice(bytes);
            }
            Err(Errno::AGAIN) => return Ok(Pump::Open),
            Err(Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
    }
}

/// Reads output until EOF and the leader's exit, the deadline, or an
/// overflow. Reading shares the deadline: a descendant that escaped the
/// process group and holds the pipe open is abandoned with the pipe, never
/// waited on by a blocked thread.
fn supervise(mut child: Child, pipe: OwnedFd, started: Instant, timeout: Duration) -> RunOutcome {
    let pid = Pid::from_child(&child);
    let run_limit = timeout.saturating_sub(KILL_GRACE);
    let mut output = Vec::new();
    let mut chunk = vec![0_u8; READ_CHUNK];
    let mut eof = false;
    // When the leader exited and its group was killed, but the pipe stayed open.
    let mut swept_at: Option<Instant> = None;
    loop {
        let elapsed = started.elapsed();
        if elapsed >= run_limit {
            stop(child, pid);
            return RunOutcome::Timeout;
        }
        if eof {
            thread::sleep(POLL_INTERVAL);
        } else {
            let wait = run_limit.saturating_sub(elapsed).min(POLL_INTERVAL);
            match pump(&pipe, &mut chunk, &mut output, wait) {
                Ok(Pump::Open) => {}
                Ok(Pump::Eof) => eof = true,
                Ok(Pump::Overflow) => {
                    stop(child, pid);
                    return RunOutcome::OutputLimit;
                }
                Err(err) => {
                    stop(child, pid);
                    return RunOutcome::Failed(err.to_string());
                }
            }
        }
        if !leader_exited(pid) {
            continue;
        }
        if eof {
            break;
        }
        match swept_at {
            // A background child left holding the pipe would keep EOF away.
            None => {
                let _ = rustix::process::kill_process_group(pid, Signal::KILL);
                swept_at = Some(Instant::now());
            }
            // Something outside the group still holds the pipe: keep what
            // the leader printed and let the pipe go.
            Some(swept) if swept.elapsed() >= ESCAPE_GRACE => break,
            Some(_) => {}
        }
    }
    drop(pipe);
    // The leader exited but stays unreaped: kill any helper it left behind.
    let _ = rustix::process::kill_process_group(pid, Signal::KILL);
    match child.wait() {
        Ok(status) => exited(status, output),
        Err(err) => RunOutcome::Failed(err.to_string()),
    }
}

fn exited(status: ExitStatus, output: Vec<u8>) -> RunOutcome {
    RunOutcome::Exited {
        success: status.success(),
        code: status.code(),
        output,
    }
}

/// Kills the probe, then reaps it, handing a leader that will not die to a
/// detached thread so the caller is not held up.
///
/// The leader `pid` is killed first and then its process group, which has the
/// same ID: a sandboxed probe leaves this process group for its own (via
/// `setsid`) only after it started, so until then the group does not exist
/// and the direct kill is what stops it. Once `SIGKILL` is pending it can
/// start no more children, so the group kill catches every one it made.
/// The leader stays unreaped until both kills landed, so neither ID can be
/// recycled in between.
fn stop(mut child: Child, pid: Pid) {
    let leader = rustix::process::kill_process(pid, Signal::KILL);
    let group = rustix::process::kill_process_group(pid, Signal::KILL);
    if leader.is_err() && group.is_err() {
        let _ = child.kill();
    }
    let started = Instant::now();
    while !leader_exited(pid) {
        if started.elapsed() >= KILL_GRACE {
            let spawned = thread::Builder::new()
                .name("zdeck-help-probe-reaper".into())
                .spawn(move || {
                    let _ = child.wait();
                });
            if spawned.is_err() {
                let _ = rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::empty());
            }
            return;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let _ = child.wait();
}

/// Whether the leader has exited, without reaping it. Errors count as exited
/// so callers fall through to a reap that reports the real state.
fn leader_exited(pid: Pid) -> bool {
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    rustix::process::waitid(WaitId::Pid(pid), options).map_or(true, |status| status.is_some())
}

/// A fresh empty directory only this user can enter, removed on drop.
#[derive(Debug)]
pub struct PrivateDir {
    path: PathBuf,
}

impl PrivateDir {
    /// Creates `zdeck-help-<pid>-<serial>` in the system temporary directory.
    ///
    /// Creation fails rather than reuse anything already at that path, so a
    /// planted directory or symlink is never written through.
    ///
    /// # Errors
    ///
    /// Returns the I/O error of the last attempt.
    pub fn create() -> io::Result<Self> {
        let base = std::env::temp_dir();
        let mut last = io::Error::other("no attempt");
        for _ in 0..8 {
            let serial = TEMP_SERIAL.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("zdeck-help-{}-{serial}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    // Sandboxes match canonical paths (macOS `/var` → `/private/var`).
                    return match fs::canonicalize(&path) {
                        Ok(path) => Ok(Self { path }),
                        Err(err) => {
                            let _ = fs::remove_dir(&path);
                            Err(err)
                        }
                    };
                }
                Err(err) => last = err,
            }
        }
        Err(last)
    }

    /// The directory's canonical path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_is_a_whitelist() {
        let env = probe_env(OsStr::new("/usr/bin"), Path::new("/tmp/x"));
        let names: Vec<_> = env.iter().map(|(name, _)| name.to_str().unwrap()).collect();
        for forbidden in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "DBUS_SESSION_BUS_ADDRESS",
            "SSH_AUTH_SOCK",
            "XDG_RUNTIME_DIR",
            "GITHUB_TOKEN",
        ] {
            assert!(!names.contains(&forbidden), "{forbidden}");
        }
        for required in ["PATH", "TERM", "NO_COLOR", "PAGER", "COLUMNS", "TMPDIR"] {
            assert!(names.contains(&required), "{required}");
        }
        let tmpdir = env.iter().find(|(name, _)| name == "TMPDIR").unwrap();
        assert_eq!(tmpdir.1, "/tmp/x");
    }

    #[test]
    fn private_dir_is_removed() {
        let dir = PrivateDir::create().unwrap();
        let path = dir.path().to_path_buf();
        fs::write(path.join("f"), "x").unwrap();
        assert!(path.is_dir());
        drop(dir);
        assert!(!path.exists());
    }
}
