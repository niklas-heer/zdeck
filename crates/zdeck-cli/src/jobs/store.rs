//! Private, bounded on-disk records for background jobs.
//!
//! Every job lives in its own directory, `$XDG_STATE_HOME/zdeck/jobs/<id>/`
//! (or `~/.local/state/zdeck/jobs/<id>/`), next to the other zdeck state. The
//! safety rules match the history store: directories are `0700`, files are
//! `0600`, nothing follows a symlink, and every path must be owned by the
//! effective user.
//!
//! A job directory holds:
//!
//! - `job.json`: the immutable request (program, arguments, directory, time).
//! - `status.json`: written by the supervisor, replaced atomically.
//! - `output.log` and `output.old.log`: raw combined output in two rotating
//!   segments, so a job never keeps more than [`MAX_LOG_BYTES`] on disk.
//! - `alive.lock`: locked by the supervisor for its whole life. A free lock
//!   with no final status means the supervisor died, so the job is `lost`.
//! - `stop`: a stop request with the grace period in seconds.
//! - `notified`: created once the completion notice was shown.
//!
//! Liveness never depends on a stored PID, so a recycled PID can't make a
//! dead job look alive or let `stop` signal an unrelated process.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustix::fs::{AtFlags, Mode, OFlags};
use serde::{Deserialize, Serialize};
use zdeck_core::output::is_invisible;

use crate::history_store::{open_dir, open_file, remove, rewrite_named};

pub const SPEC: &str = "job.json";
pub const STATUS: &str = "status.json";
pub const LOG: &str = "output.log";
pub const OLD_LOG: &str = "output.old.log";
pub const ALIVE: &str = "alive.lock";
pub const STOP: &str = "stop";
pub const NOTIFIED: &str = "notified";
const SPEC_TMP: &str = "job.json.tmp";
const STATUS_TMP: &str = "status.json.tmp";
const STOP_TMP: &str = "stop.tmp";
const LOCK: &str = "jobs.lock";
const SEQ: &str = "next-id";
const SEQ_TMP: &str = "next-id.tmp";
/// Every file a job directory may hold, removed before the directory.
const JOB_FILES: [&str; 10] = [
    SPEC, SPEC_TMP, STATUS, STATUS_TMP, LOG, OLD_LOG, ALIVE, STOP, STOP_TMP, NOTIFIED,
];

/// Most job records kept, running or finished.
pub const MAX_JOBS: usize = 32;
/// Size of one output segment. Two segments bound a job's output on disk.
pub const LOG_SEGMENT_BYTES: u64 = 512 * 1024;
/// Most output bytes stored per job.
pub const MAX_LOG_BYTES: u64 = 1024 * 1024;
/// Most arguments, including the program.
pub const MAX_ARGS: usize = 256;
/// Most bytes in one argument.
pub const MAX_ARG_BYTES: usize = 4096;
/// Most bytes in all arguments together.
pub const MAX_ARGV_BYTES: usize = 16 * 1024;
const MAX_NAME_CHARS: usize = 32;
const MAX_CWD_BYTES: usize = 4096;
const MAX_ERROR_CHARS: usize = 200;
const MAX_META_BYTES: u64 = 64 * 1024;

/// What the user asked to run. Written once, before the supervisor starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub id: u64,
    #[serde(default)]
    pub name: Option<String>,
    pub argv: Vec<String>,
    pub cwd: String,
    /// Unix seconds.
    pub created: u64,
}

impl Spec {
    pub fn validate(&self) -> Result<(), String> {
        check_argv(&self.argv)?;
        if let Some(name) = &self.name {
            check_name(name)?;
        }
        if !self.cwd.starts_with('/')
            || self.cwd.len() > MAX_CWD_BYTES
            || !self.cwd.chars().all(safe_char)
        {
            return Err("job directory must be an absolute path without control characters".into());
        }
        Ok(())
    }
}

/// Supervisor-reported progress. A missing file means the job is starting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum Status {
    Running {
        pid: u32,
        started: u64,
    },
    /// The program ended on its own or after a stop request.
    Finished {
        started: u64,
        ended: u64,
        #[serde(default)]
        code: Option<i32>,
        #[serde(default)]
        signal: Option<i32>,
        #[serde(default)]
        stopped: bool,
    },
    /// The program could not be started or waited for.
    Failed {
        ended: u64,
        error: String,
    },
}

impl Status {
    fn validated(self) -> Option<Self> {
        match &self {
            Self::Failed { error, .. }
                if error.chars().count() > MAX_ERROR_CHARS || !error.chars().all(safe_char) =>
            {
                None
            }
            _ => Some(self),
        }
    }
}

/// Display state, derived from the status file and the supervisor lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Starting,
    Running {
        started: u64,
    },
    Exited {
        code: i32,
        started: u64,
        ended: u64,
    },
    Signaled {
        signal: i32,
        started: u64,
        ended: u64,
    },
    Stopped {
        started: u64,
        ended: u64,
    },
    Failed {
        error: String,
    },
    /// The supervisor is gone without a final status.
    Lost,
}

impl State {
    /// Whether the job can't change any more.
    #[must_use]
    pub const fn is_final(&self) -> bool {
        !matches!(self, Self::Starting | Self::Running { .. })
    }

    /// Whether a final job ended badly.
    #[must_use]
    pub const fn is_failure(&self) -> bool {
        match self {
            Self::Exited { code, .. } => *code != 0,
            Self::Signaled { .. } | Self::Failed { .. } | Self::Lost => true,
            Self::Starting | Self::Running { .. } | Self::Stopped { .. } => false,
        }
    }
}

/// One loaded job.
#[derive(Debug, Clone)]
pub struct Job {
    pub spec: Spec,
    pub state: State,
}

/// The jobs directory from the environment.
pub fn root() -> Result<PathBuf, String> {
    crate::history_store::state_dir()
        .map(|dir| dir.join("jobs"))
        .ok_or_else(|| "cannot locate job state: set HOME or XDG_STATE_HOME".to_owned())
}

/// Opens (and creates with `create`) the private jobs directory.
pub fn open_root(root: &Path, create: bool) -> io::Result<Option<OwnedFd>> {
    open_dir(root, create)
}

/// Opens one job directory, or `None` when it doesn't exist.
pub fn open_job(root: &Path, id: u64) -> io::Result<Option<OwnedFd>> {
    open_dir(&root.join(id.to_string()), false)
}

/// Exclusive cross-process lock for creating, pruning, and removing jobs.
pub fn lock(root_fd: &OwnedFd) -> io::Result<File> {
    let file = open_file(root_fd, LOCK, OFlags::RDWR | OFlags::CREATE)?
        .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let deadline = Instant::now().checked_add(Duration::from_secs(3));
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(err)) => return Err(err),
        }
        if deadline.is_none_or(|end| Instant::now() >= end) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "job state is busy",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Takes the next job ID. IDs are never reused, so an old reference can't
/// point at a newer job. Requires the jobs lock.
pub fn next_id(root_fd: &OwnedFd) -> io::Result<u64> {
    let current = read_small(root_fd, SEQ)?
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| text.trim().parse::<u64>().ok())
        .unwrap_or(1)
        .max(1);
    let id = existing_ids(root_fd)
        .into_iter()
        .map(|id| id.saturating_add(1))
        .fold(current, u64::max);
    let next = id
        .checked_add(1)
        .ok_or_else(|| io::Error::other("job IDs exhausted"))?;
    rewrite_named(root_fd, &[format!("{next}\n").into_bytes()], SEQ, SEQ_TMP)?;
    Ok(id)
}

/// Creates the directory for a new job and writes its request.
pub fn create(root: &Path, spec: &Spec) -> io::Result<OwnedFd> {
    use std::os::unix::fs::DirBuilderExt;
    let path = root.join(spec.id.to_string());
    std::fs::DirBuilder::new().mode(0o700).create(&path)?;
    let fd = open_dir(&path, false)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    write_json(&fd, spec, SPEC, SPEC_TMP)?;
    Ok(fd)
}

/// Replaces the job status atomically.
pub fn write_status(job_fd: &OwnedFd, status: &Status) -> io::Result<()> {
    write_json(job_fd, status, STATUS, STATUS_TMP)
}

/// Records a stop request with its grace period.
pub fn request_stop(job_fd: &OwnedFd, grace_secs: u64) -> io::Result<()> {
    rewrite_named(
        job_fd,
        &[format!("{grace_secs}\n").into_bytes()],
        STOP,
        STOP_TMP,
    )
}

/// Returns the requested grace period once a stop was requested.
pub fn stop_requested(job_fd: &OwnedFd) -> Option<u64> {
    let bytes = read_small(job_fd, STOP).ok().flatten()?;
    let text = String::from_utf8(bytes).ok()?;
    Some(
        text.trim()
            .parse::<u64>()
            .unwrap_or(DEFAULT_GRACE_SECS)
            .min(MAX_GRACE_SECS),
    )
}

pub const DEFAULT_GRACE_SECS: u64 = 5;
pub const MAX_GRACE_SECS: u64 = 300;

/// Marks a final job as notified. Returns `true` only for the one caller
/// that created the marker, so a notice is consumed exactly once even with
/// several zdeck sessions.
pub fn claim_notice(job_fd: &OwnedFd) -> bool {
    rustix::fs::openat(
        job_fd,
        NOTIFIED,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )
    .is_ok()
}

/// Whether the notice marker exists.
pub fn is_notified(job_fd: &OwnedFd) -> bool {
    rustix::fs::statat(job_fd, NOTIFIED, AtFlags::SYMLINK_NOFOLLOW).is_ok()
}

/// Reads the request of one job.
pub fn read_spec(job_fd: &OwnedFd) -> io::Result<Spec> {
    let bytes =
        read_small(job_fd, SPEC)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    let spec: Spec = serde_json::from_slice(&bytes)?;
    spec.validate()
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(spec)
}

/// Derives the current state. The supervisor lock is checked before the
/// status file, so a job that finishes in between reads as finished, never
/// as lost.
pub fn state(job_fd: &OwnedFd) -> State {
    let alive = supervisor_alive(job_fd);
    let status = read_small(job_fd, STATUS)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Status>(&bytes).ok())
        .and_then(Status::validated);
    match status {
        Some(Status::Finished {
            started,
            ended,
            code,
            signal,
            stopped,
        }) => {
            if stopped {
                State::Stopped { started, ended }
            } else if let Some(signal) = signal {
                State::Signaled {
                    signal,
                    started,
                    ended,
                }
            } else {
                State::Exited {
                    code: code.unwrap_or(-1),
                    started,
                    ended,
                }
            }
        }
        Some(Status::Failed { error, .. }) => State::Failed { error },
        Some(Status::Running { started, .. }) if alive => State::Running { started },
        None if alive => State::Starting,
        Some(Status::Running { .. }) | None => State::Lost,
    }
}

/// A free supervisor lock means no supervisor holds it any more.
fn supervisor_alive(job_fd: &OwnedFd) -> bool {
    let Ok(Some(file)) = open_file(job_fd, ALIVE, OFlags::RDONLY) else {
        return false;
    };
    matches!(
        file.try_lock_shared(),
        Err(std::fs::TryLockError::WouldBlock)
    )
}

/// Loads one job, or `None` when it is missing or invalid.
pub fn load(root: &Path, id: u64) -> Option<Job> {
    let fd = open_job(root, id).ok().flatten()?;
    let spec = read_spec(&fd).ok().filter(|spec| spec.id == id)?;
    Some(Job {
        state: state(&fd),
        spec,
    })
}

/// Loads every valid job, newest first.
pub fn load_all(root: &Path) -> Vec<Job> {
    let Ok(Some(root_fd)) = open_root(root, false) else {
        return Vec::new();
    };
    let mut ids = existing_ids(&root_fd);
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.into_iter().filter_map(|id| load(root, id)).collect()
}

/// Numeric job directory names in the jobs directory.
pub fn existing_ids(root_fd: &OwnedFd) -> Vec<u64> {
    let Ok(dir) = rustix::fs::Dir::read_from(root_fd) else {
        return Vec::new();
    };
    dir.filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_str().ok()?;
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_digit()) || name.starts_with('0')
            {
                return None;
            }
            name.parse::<u64>().ok()
        })
        .take(MAX_JOBS.saturating_mul(4))
        .collect()
}

/// Removes a job directory and its known files. Requires the jobs lock.
pub fn remove_job(root_fd: &OwnedFd, root: &Path, id: u64) -> io::Result<()> {
    if let Some(job_fd) = open_job(root, id)? {
        for name in JOB_FILES {
            remove(&job_fd, name)?;
        }
    }
    match rustix::fs::unlinkat(root_fd, id.to_string(), AtFlags::REMOVEDIR) {
        Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// Removes the oldest final jobs until a new one fits. Requires the lock.
pub fn make_room(root_fd: &OwnedFd, root: &Path) -> Result<(), String> {
    let mut ids = existing_ids(root_fd);
    ids.sort_unstable();
    let mut count = ids.len();
    for id in ids {
        if count < MAX_JOBS {
            break;
        }
        let removable = open_job(root, id)
            .ok()
            .flatten()
            .is_none_or(|fd| state(&fd).is_final());
        if removable {
            remove_job(root_fd, root, id).map_err(|err| format!("cannot prune job {id}: {err}"))?;
            count = count.saturating_sub(1);
        }
    }
    if count >= MAX_JOBS {
        return Err(format!(
            "{MAX_JOBS} jobs are still running; stop one before starting another"
        ));
    }
    Ok(())
}

/// Reads a small private file, or `None` when it doesn't exist.
fn read_small(dir_fd: &OwnedFd, name: &str) -> io::Result<Option<Vec<u8>>> {
    let Some(file) = open_file(dir_fd, name, OFlags::RDONLY)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_META_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_META_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "job file is too large",
        ));
    }
    Ok(Some(bytes))
}

fn write_json<T: Serialize>(dir_fd: &OwnedFd, value: &T, name: &str, tmp: &str) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    rewrite_named(dir_fd, &[bytes], name, tmp)
}

/// Checks a job name: ASCII letters, digits, `.`, `_` and `-`, not all digits.
pub fn check_name(name: &str) -> Result<(), String> {
    let valid = !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
        && !name.chars().all(|ch| ch.is_ascii_digit())
        && !name.starts_with('-');
    if valid {
        Ok(())
    } else {
        Err(format!(
            "job names use up to {MAX_NAME_CHARS} letters, digits, '.', '_' or '-' and aren't all digits"
        ))
    }
}

/// Checks the program and arguments before anything is stored.
pub fn check_argv(argv: &[String]) -> Result<(), String> {
    let Some(program) = argv.first() else {
        return Err("missing program: use zdeck jobs run -- PROGRAM [ARGS...]".into());
    };
    if program.is_empty() {
        return Err("program name is empty".into());
    }
    if argv.len() > MAX_ARGS {
        return Err(format!("too many arguments (at most {MAX_ARGS})"));
    }
    let mut total = 0_usize;
    for arg in argv {
        if arg.contains('\0') {
            return Err("arguments can't contain NUL bytes".into());
        }
        if arg.len() > MAX_ARG_BYTES {
            return Err(format!("an argument is longer than {MAX_ARG_BYTES} bytes"));
        }
        total = total.saturating_add(arg.len());
    }
    if total > MAX_ARGV_BYTES {
        return Err(format!("arguments exceed {MAX_ARGV_BYTES} bytes"));
    }
    Ok(())
}

/// Shortens and cleans an error message for the status file.
pub fn clean_error(text: &str) -> String {
    let clean: String = text
        .chars()
        .map(|ch| if safe_char(ch) { ch } else { ' ' })
        .take(MAX_ERROR_CHARS)
        .collect();
    if clean.trim().is_empty() {
        "unknown error".to_owned()
    } else {
        clean
    }
}

pub const fn safe_char(ch: char) -> bool {
    !ch.is_control() && !is_invisible(ch) && !matches!(ch, '\u{2028}' | '\u{2029}')
}

/// Current Unix time in seconds.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(id: u64) -> Spec {
        Spec {
            id,
            name: None,
            argv: vec!["true".into()],
            cwd: "/".into(),
            created: 1,
        }
    }

    #[test]
    fn argv_limits() {
        assert!(check_argv(&[]).is_err());
        assert!(check_argv(&[String::new()]).is_err());
        assert!(check_argv(&["a\0b".into()]).is_err());
        assert!(check_argv(&["x".repeat(MAX_ARG_BYTES + 1)]).is_err());
        assert!(check_argv(&vec!["x".into(); MAX_ARGS + 1]).is_err());
        assert!(check_argv(&["sleep".into(), "1".into()]).is_ok());
    }

    #[test]
    fn names() {
        assert!(check_name("dev-server").is_ok());
        assert!(check_name("123").is_err());
        assert!(check_name("-x").is_err());
        assert!(check_name("a b").is_err());
        assert!(check_name(&"a".repeat(33)).is_err());
    }

    #[test]
    fn ids_are_never_reused_and_lifecycle_states_derive() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("jobs");
        let root_fd = open_root(&root, true).unwrap().unwrap();
        let _guard = lock(&root_fd).unwrap();
        let first = next_id(&root_fd).unwrap();
        let fd = create(&root, &spec(first)).unwrap();
        assert_eq!(state(&fd), State::Lost, "no supervisor, no status");

        // A held supervisor lock means the job is still starting.
        let alive = open_file(&fd, ALIVE, OFlags::RDWR | OFlags::CREATE)
            .unwrap()
            .unwrap();
        alive.try_lock().unwrap();
        assert_eq!(state(&fd), State::Starting);
        write_status(&fd, &Status::Running { pid: 1, started: 5 }).unwrap();
        assert_eq!(state(&fd), State::Running { started: 5 });
        alive.unlock().unwrap();
        assert_eq!(state(&fd), State::Lost, "a stale PID never counts as alive");
        write_status(
            &fd,
            &Status::Finished {
                started: 5,
                ended: 9,
                code: Some(3),
                signal: None,
                stopped: false,
            },
        )
        .unwrap();
        assert!(state(&fd).is_failure());

        assert!(!is_notified(&fd));
        assert!(claim_notice(&fd));
        assert!(!claim_notice(&fd), "a notice is consumed once");

        remove_job(&root_fd, &root, first).unwrap();
        let second = next_id(&root_fd).unwrap();
        assert!(second > first);
        assert!(load_all(&root).is_empty());
    }

    #[test]
    fn foreign_status_text_is_rejected() {
        let bad = Status::Failed {
            ended: 1,
            error: "\u{1b}]52;c;x\u{7}".into(),
        };
        assert!(bad.validated().is_none());
        assert_eq!(clean_error("a\u{1b}b"), "a b");
    }

    #[test]
    fn make_room_keeps_running_jobs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("jobs");
        let root_fd = open_root(&root, true).unwrap().unwrap();
        let mut locks = Vec::new();
        for _ in 0..MAX_JOBS {
            let id = next_id(&root_fd).unwrap();
            let fd = create(&root, &spec(id)).unwrap();
            let alive = open_file(&fd, ALIVE, OFlags::RDWR | OFlags::CREATE)
                .unwrap()
                .unwrap();
            alive.try_lock().unwrap();
            locks.push(alive);
        }
        assert!(make_room(&root_fd, &root).is_err());
        // Parallel tests may fork and briefly inherit descriptors until exec.
        locks.remove(0).unlock().unwrap();
        make_room(&root_fd, &root).unwrap();
        assert_eq!(locks.len(), MAX_JOBS - 1);
        assert_eq!(existing_ids(&root_fd).len(), MAX_JOBS - 1);
    }
}
