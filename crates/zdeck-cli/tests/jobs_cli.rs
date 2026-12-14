//! End-to-end tests for `zdeck jobs` with an isolated state directory.

#![allow(clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn zdeck(state: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(args)
        .current_dir(state)
        .env("XDG_STATE_HOME", state)
        .env("XDG_CONFIG_HOME", state.join("config"))
        .env("HOME", state)
        .stdin(Stdio::null())
        .output()
        .expect("run zdeck binary")
}

fn ok(output: &Output) -> String {
    assert!(
        output.status.success(),
        "zdeck failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn job_dir(state: &Path, id: u32) -> PathBuf {
    state.join("zdeck").join("jobs").join(id.to_string())
}

/// Waits until `check` holds, failing after ten seconds.
fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(10))
        .expect("deadline");
    while !check() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn status(state: &Path, id: u32) -> serde_json::Value {
    std::fs::read(job_dir(state, id).join("status.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(serde_json::Value::Null)
}

fn program_pid(state: &Path, id: u32) -> i32 {
    let mut pid = None;
    eventually("program pid", || {
        pid = status(state, id)
            .get("pid")
            .and_then(serde_json::Value::as_i64);
        pid.is_some()
    });
    i32::try_from(pid.expect("pid")).expect("pid fits")
}

fn alive(pid: i32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn run_logs_stop_and_clear() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    let script = r"printf '\033[31mred\033[0m \033]52;c;ZXZpbA==\007ok\n'; echo err >&2; trap 'echo got term; exit 7' TERM; while :; do sleep 0.1; done";
    let started = ok(&zdeck(
        state,
        &["jobs", "run", "--name", "srv", "--", "sh", "-c", script],
    ));
    assert!(started.contains("started job 1"), "{started}");
    let pid = program_pid(state, 1);

    let listed = ok(&zdeck(state, &["jobs"]));
    assert!(
        listed.contains("running") && listed.contains("[srv]"),
        "{listed}"
    );

    eventually("output", || {
        ok(&zdeck(state, &["jobs", "logs", "srv"])).contains("err")
    });
    let logs = ok(&zdeck(state, &["jobs", "logs", "1"]));
    assert_eq!(logs, "red ok\nerr\n", "escape sequences are stripped");

    let clear_running = zdeck(state, &["jobs", "clear", "1"]);
    assert!(
        !clear_running.status.success(),
        "a running job isn't cleared"
    );

    let stopped = ok(&zdeck(state, &["jobs", "stop", "1"]));
    assert!(stopped.contains("stopped job 1"), "{stopped}");
    assert!(!alive(pid), "the program's process group got SIGTERM");
    assert!(ok(&zdeck(state, &["jobs", "logs", "1"])).contains("got term"));
    assert!(ok(&zdeck(state, &["jobs"])).contains("stopped"));
    let again = ok(&zdeck(state, &["jobs", "stop", "1"]));
    assert!(again.contains("already ended"), "{again}");

    let jobs = state.join("zdeck").join("jobs");
    assert_eq!(mode(&jobs), 0o700);
    assert_eq!(mode(&job_dir(state, 1)), 0o700);
    for file in ["job.json", "status.json", "output.log", "alive.lock"] {
        assert_eq!(mode(&job_dir(state, 1).join(file)), 0o600, "{file}");
    }

    assert!(ok(&zdeck(state, &["jobs", "clear"])).contains("removed 1 job"));
    assert!(!job_dir(state, 1).exists());
    assert!(ok(&zdeck(state, &["jobs"])).contains("no jobs"));
}

#[test]
fn follow_streams_until_the_job_ends() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    ok(&zdeck(
        state,
        &[
            "jobs",
            "run",
            "--",
            "sh",
            "-c",
            "echo one; sleep 1; printf 'two\\r'; echo three; exit 3",
        ],
    ));
    let followed = ok(&zdeck(state, &["jobs", "logs", "--follow", "1"]));
    assert_eq!(followed, "one\nthree\n");
    let listed = ok(&zdeck(state, &["jobs"]));
    assert!(listed.contains("exit 3"), "{listed}");
}

#[test]
fn jobs_get_no_terminal_input_and_ids_are_not_reused() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    ok(&zdeck(state, &["jobs", "run", "--", "cat"]));
    eventually("cat to see end of input", || {
        status(state, 1)["state"] == "finished"
    });
    assert_eq!(status(state, 1)["code"], 0);
    ok(&zdeck(state, &["jobs", "clear"]));
    let next = ok(&zdeck(state, &["jobs", "run", "--", "true"]));
    assert!(next.contains("started job 2"), "{next}");
}

#[test]
fn start_failures_are_reported() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    let missing = zdeck(state, &["jobs", "run", "--", "zdeck-no-such-program"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("failed to start"));
    assert!(ok(&zdeck(state, &["jobs"])).contains("failed"));

    for args in [
        &["jobs", "run"][..],
        &["jobs", "run", "--"],
        &["jobs", "run", "--bogus", "x"],
        &["jobs", "run", "--name", "1", "--", "true"],
        &["jobs", "nope"],
        &["jobs", "logs"],
        &["jobs", "logs", "99"],
        &["jobs", "stop", "--grace", "9999", "1"],
    ] {
        assert!(!zdeck(state, args).status.success(), "{args:?} should fail");
    }
}

#[test]
fn a_lost_supervisor_is_detected_and_never_signals_a_stale_pid() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    ok(&zdeck(state, &["jobs", "run", "--", "sleep", "30"]));
    let pid = program_pid(state, 1);
    let parent = Command::new("ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    let supervisor = String::from_utf8_lossy(&parent.stdout).trim().to_owned();
    assert!(supervisor.parse::<i32>().is_ok(), "{supervisor}");
    let killed = Command::new("kill")
        .args(["-9", &supervisor])
        .status()
        .expect("kill");
    assert!(killed.success());

    eventually("lost state", || {
        ok(&zdeck(state, &["jobs"])).contains("lost")
    });
    let stop = zdeck(state, &["jobs", "stop", "1"]);
    assert!(!stop.status.success());
    assert!(String::from_utf8_lossy(&stop.stderr).contains("won't signal"));
    assert!(alive(pid), "zdeck doesn't signal a PID it no longer tracks");
    Command::new("kill")
        .arg(pid.to_string())
        .status()
        .expect("clean up");
    assert!(ok(&zdeck(state, &["jobs", "clear"])).contains("removed 1 job"));
}

#[test]
fn jobs_run_in_their_own_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    ok(&zdeck(state, &["jobs", "run", "--", "sleep", "30"]));
    let pid = program_pid(state, 1);
    let child = rustix::process::Pid::from_raw(pid).expect("positive pid");
    assert_ne!(
        rustix::process::getsid(Some(child)).expect("child session"),
        rustix::process::getsid(None).expect("parent session")
    );
    assert_eq!(rustix::process::getpgid(Some(child)).expect("group"), child);
    assert!(!zdeck(state, &["jobs", "__supervise", "1"]).status.success());
    ok(&zdeck(state, &["jobs", "stop", "--grace", "0", "1"]));
    assert!(!alive(pid));
}
