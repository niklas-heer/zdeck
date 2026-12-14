//! The detached process that runs one job.
//!
//! `zdeck jobs run` starts `zdeck jobs __supervise <id>` with the job's
//! `alive.lock` as standard input, already locked. The supervisor inherits
//! that open file, so the lock is held from before it starts until it exits,
//! even if it is killed. It then:
//!
//! 1. Leaves the terminal's session with `setsid`, so closing the terminal or
//!    pressing Ctrl-C in it doesn't reach the job.
//! 2. Starts the program in its own process group, with standard input from
//!    `/dev/null` and standard output and error sent to one pipe.
//! 3. Copies the pipe into the bounded log on a thread.
//! 4. Polls the program and the `stop` file. On a stop request it sends
//!    `SIGTERM` to the program's process group, and `SIGKILL` after the grace
//!    period. Signals are only sent while the program is not yet reaped, so
//!    its PID and process group can't belong to another process.
//! 5. Writes the final status.

use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal};

use super::logs;
use super::store::{self, Status};

const TICK: Duration = Duration::from_millis(100);
/// How long to wait for output from programs that left children holding the
/// pipe open after they exited.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Runs job `id` to completion. Errors are recorded in the status file when
/// the job directory can be opened at all.
pub fn supervise(id: &str) -> Result<(), String> {
    // Fails only when already a session leader; the job still runs.
    rustix::process::setsid().ok();
    let id: u64 = id.parse().map_err(|_| "invalid job id".to_owned())?;
    let root = store::root()?;
    let job_fd = store::open_job(&root, id)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("no job {id}"))?;
    // A user invoking the private entry point must not replay a saved job.
    let inherited = rustix::fs::fstat(std::io::stdin()).map_err(|e| e.to_string())?;
    let expected = rustix::fs::statat(&job_fd, store::ALIVE, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|e| e.to_string())?;
    if (inherited.st_dev, inherited.st_ino) != (expected.st_dev, expected.st_ino)
        || store::state(&job_fd) != store::State::Starting
    {
        return Err("supervisor requires a new job and its inherited lock".into());
    }
    let spec = store::read_spec(&job_fd).map_err(|err| err.to_string())?;
    let fail = |error: &str| {
        let status = Status::Failed {
            ended: store::now_secs(),
            error: store::clean_error(error),
        };
        store::write_status(&job_fd, &status).map_err(|err| err.to_string())
    };
    let Some((program, args)) = spec.argv.split_first() else {
        return fail("missing program");
    };

    let (reader, writer) = match std::io::pipe() {
        Ok(pipe) => pipe,
        Err(err) => return fail(&format!("cannot create output pipe: {err}")),
    };
    let stderr = match writer.try_clone() {
        Ok(stderr) => stderr,
        Err(err) => return fail(&format!("cannot create output pipe: {err}")),
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null())
        .stdout(writer)
        .stderr(stderr)
        .process_group(0);
    let spawned = command.spawn();
    // Close the supervisor's copies of the write end, so the log reader sees
    // end of file once the program and its children exit.
    drop(command);
    let mut child = match spawned {
        Ok(child) => child,
        Err(err) => return fail(&format!("cannot start {program}: {err}")),
    };
    let started = store::now_secs();
    // A failed write leaves the job "starting" until it finishes; keep going.
    drop(store::write_status(
        &job_fd,
        &Status::Running {
            pid: child.id(),
            started,
        },
    ));

    let (done_tx, done_rx) = mpsc::channel();
    let log_fd = job_fd.try_clone().map_err(|err| err.to_string())?;
    std::thread::spawn(move || {
        logs::pump(reader, &log_fd);
        done_tx.send(()).ok();
    });

    let (outcome, stopped) = wait(&mut child, &job_fd);
    done_rx.recv_timeout(DRAIN_GRACE).ok();
    let status = match outcome {
        Ok(exit) => Status::Finished {
            started,
            ended: store::now_secs(),
            code: exit.code(),
            signal: exit.signal(),
            stopped,
        },
        Err(err) => Status::Failed {
            ended: store::now_secs(),
            error: store::clean_error(&format!("cannot wait for the program: {err}")),
        },
    };
    store::write_status(&job_fd, &status).map_err(|err| err.to_string())
}

/// Waits for the program, handling stop requests. Returns the exit status
/// and whether a stop was requested.
fn wait(child: &mut Child, job_fd: &std::os::fd::OwnedFd) -> (std::io::Result<ExitStatus>, bool) {
    let group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    let mut term_sent: Option<(Instant, Duration)> = None;
    let mut kill_sent = false;
    loop {
        // try_wait reaps the program. Until it returns an exit status the
        // program's PID, and so its process group ID, stay reserved.
        match child.try_wait() {
            Ok(Some(exit)) => return (Ok(exit), term_sent.is_some()),
            Ok(None) => {}
            Err(err) => return (Err(err), term_sent.is_some()),
        }
        if term_sent.is_none()
            && let Some(grace) = store::stop_requested(job_fd)
        {
            if let Some(group) = group {
                rustix::process::kill_process_group(group, Signal::TERM).ok();
            }
            term_sent = Some((Instant::now(), Duration::from_secs(grace)));
        }
        if let Some((at, grace)) = term_sent
            && !kill_sent
            && at.elapsed() >= grace
        {
            if let Some(group) = group {
                rustix::process::kill_process_group(group, Signal::KILL).ok();
            }
            kill_sent = true;
        }
        std::thread::sleep(TICK);
    }
}
