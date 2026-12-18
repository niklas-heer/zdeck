//! Acceptance tests for the bounded provider pool and subprocess runner.

// `clippy.toml` relaxes these lints inside `#[test]` functions only; the
// helpers and fake providers below are test code too.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::panic,
    reason = "integration-test helpers may fail loudly"
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::Pid;
use zdeck_core::{
    FileEntry, Generation, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};
use zdeck_providers::pool::{
    ProviderPool, run_subprocess_bounded, run_subprocess_bounded_with_status,
};
use zdeck_providers::{CancelToken, Provider};

const LONG: Duration = Duration::from_secs(30);

fn request(generation: u64, source: SourceId) -> QueryRequest {
    QueryRequest {
        generation: Generation(generation),
        source,
        kind: QueryKind::GitStatus { cwd: "/".into() },
    }
}

fn ghost(text: &str) -> QueryData {
    QueryData::Ghost(Some(text.into()))
}

/// Provider that waits for `delay` (cancel-aware) and then echoes the generation.
struct Sleeper {
    source: SourceId,
    delay: Duration,
}

impl Provider for Sleeper {
    fn source_id(&self) -> SourceId {
        self.source
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let deadline = Instant::now() + self.delay;
        let mut outcome = Ok(ghost(&format!("gen-{}", request.generation.0)));
        while Instant::now() < deadline {
            if cancel.is_cancelled() {
                outcome = Err(QueryError::Cancelled);
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        QueryReply {
            generation: request.generation,
            source: self.source,
            outcome,
        }
    }
}

/// Provider whose child writes its PID to `pid_file` and then sleeps for 30 s.
struct SleepChild {
    pid_file: PathBuf,
}

impl Provider for SleepChild {
    fn source_id(&self) -> SourceId {
        SourceId::Carapace
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let script = format!("echo $$ > '{}'; exec sleep 30", self.pid_file.display());
        let outcome = run_subprocess_bounded("sh", &["-c", &script], None, &[], LONG, 1024, cancel)
            .map(|_| QueryData::Ghost(None));
        QueryReply {
            generation: request.generation,
            source: SourceId::Carapace,
            outcome,
        }
    }
}

struct Panicker;

impl Provider for Panicker {
    fn source_id(&self) -> SourceId {
        SourceId::Builtin
    }

    fn run(&self, _request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        panic!("provider bug");
    }
}

fn wait_for_pid(path: &Path) -> Pid {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(text) = fs::read_to_string(path)
            && let Ok(raw) = text.trim().parse::<i32>()
        {
            return Pid::from_raw(raw).expect("positive pid");
        }
        thread::sleep(Duration::from_millis(2));
    }
    panic!("child never wrote its pid");
}

/// `true` once `pid` no longer exists at all, i.e. it is dead *and* reaped.
/// A zombie still answers signal 0, so this cannot pass for an unreaped child.
fn gone(pid: Pid) -> bool {
    rustix::process::test_kill_process(pid).is_err()
}

fn collect(rx: &Receiver<QueryReply>, count: usize, within: Duration) -> Vec<QueryReply> {
    let deadline = Instant::now() + within;
    let mut replies = Vec::new();
    while replies.len() < count {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(reply) => replies.push(reply),
            Err(_) => break,
        }
    }
    replies
}

#[test]
fn cancel_before_kills_and_reaps_child_without_reply() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("child.pid");
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(2, tx);
    pool.register(Arc::new(SleepChild {
        pid_file: pid_file.clone(),
    }));

    pool.submit(request(1, SourceId::Carapace));
    let pid = wait_for_pid(&pid_file);
    assert!(!gone(pid), "child should be running before cancellation");

    let cancelled_at = Instant::now();
    pool.cancel_before(Generation(2));
    while !gone(pid) {
        assert!(
            cancelled_at.elapsed() < Duration::from_millis(100),
            "child {pid:?} still exists 100ms after cancel_before"
        );
        thread::sleep(Duration::from_millis(1));
    }

    assert!(
        rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "cancelled query must not deliver a reply"
    );
}

#[test]
fn subprocess_times_out_promptly() {
    let started = Instant::now();
    let result = run_subprocess_bounded(
        "sleep",
        &["30"],
        None,
        &[],
        Duration::from_millis(50),
        1024,
        &CancelToken::new(),
    );
    assert_eq!(result, Err(QueryError::Timeout));
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "timeout took {:?}",
        started.elapsed()
    );
}

#[test]
fn subprocess_output_over_cap_is_rejected() {
    let result = run_subprocess_bounded(
        "sh",
        &["-c", "yes zdeck"],
        None,
        &[],
        Duration::from_secs(5),
        4096,
        &CancelToken::new(),
    );
    assert_eq!(result, Err(QueryError::OutputLimit));
}

#[test]
fn subprocess_returns_stdout_with_cwd_and_env() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_subprocess_bounded(
        "sh",
        &[
            "-c",
            "printf '%s:%s' \"$ZDECK_TEST\" \"$(basename \"$PWD\")\"",
        ],
        Some(dir.path()),
        &[("ZDECK_TEST", "hello")],
        Duration::from_secs(5),
        1024,
        &CancelToken::new(),
    )
    .unwrap();
    let name = dir.path().file_name().unwrap().to_string_lossy();
    assert_eq!(String::from_utf8(out).unwrap(), format!("hello:{name}"));
}

#[test]
fn subprocess_exit_status_is_reported() {
    let cancel = CancelToken::new();
    let timeout = Duration::from_secs(5);
    let output = run_subprocess_bounded_with_status(
        "sh",
        &["-c", "echo partial; exit 3"],
        None,
        &[],
        timeout,
        1024,
        &cancel,
    )
    .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(output.stdout, b"partial\n");
    assert!(matches!(
        run_subprocess_bounded("sh", &["-c", "exit 3"], None, &[], timeout, 1024, &cancel),
        Err(QueryError::Io(_))
    ));
}

#[test]
fn subprocess_missing_program_is_unavailable() {
    let result = run_subprocess_bounded(
        "zdeck-definitely-not-installed",
        &[],
        None,
        &[],
        Duration::from_secs(1),
        1024,
        &CancelToken::new(),
    );
    assert_eq!(result, Err(QueryError::Unavailable));
}

#[test]
fn subprocess_kills_background_grandchildren() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("grandchild.pid");
    let script = format!(
        "sleep 30 >/dev/null 2>&1 & echo $! > '{}'; echo done",
        pid_file.display()
    );
    let out = run_subprocess_bounded(
        "sh",
        &["-c", &script],
        None,
        &[],
        Duration::from_secs(5),
        1024,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(out, b"done\n");
    let grandchild = wait_for_pid(&pid_file);
    // The grandchild was re-parented away from us, so its zombie is reaped by
    // init; give that a moment before asserting it no longer exists.
    let deadline = Instant::now() + Duration::from_secs(1);
    while !gone(grandchild) {
        assert!(Instant::now() < deadline, "background grandchild survived");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn parallel_providers_deliver_current_generation_only() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(4, tx);
    let delay = Duration::from_millis(150);
    for source in [SourceId::Git, SourceId::Atuin, SourceId::Zoxide] {
        pool.register(Arc::new(Sleeper { source, delay }));
    }

    // Generation 1 starts on every provider, then is superseded by generation 2.
    for source in [SourceId::Git, SourceId::Atuin, SourceId::Zoxide] {
        pool.submit(request(1, source));
    }
    thread::sleep(Duration::from_millis(20));
    for source in [SourceId::Git, SourceId::Atuin, SourceId::Zoxide] {
        pool.submit(request(2, source));
    }
    pool.cancel_before(Generation(2));
    // Late submissions for a cancelled generation are ignored.
    pool.submit(request(1, SourceId::Git));

    let started = Instant::now();
    let mut replies = collect(&rx, 3, Duration::from_secs(5));
    let elapsed = started.elapsed();
    replies.sort_by_key(|reply| reply.source);

    assert_eq!(replies.len(), 3, "got {replies:?}");
    for reply in &replies {
        assert_eq!(reply.generation, Generation(2));
        assert_eq!(reply.outcome, Ok(ghost("gen-2")));
    }
    let sources: Vec<_> = replies.iter().map(|reply| reply.source).collect();
    assert_eq!(sources, [SourceId::Atuin, SourceId::Zoxide, SourceId::Git]);
    // Three 150ms queries on parallel workers finish well under 3 x 150ms.
    assert!(elapsed < Duration::from_millis(400), "took {elapsed:?}");
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
}

#[test]
fn cancel_source_drops_only_that_source() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(2, tx);
    pool.register(Arc::new(Sleeper {
        source: SourceId::Files,
        delay: Duration::from_millis(200),
    }));
    pool.register(Arc::new(Sleeper {
        source: SourceId::Atuin,
        delay: Duration::from_millis(20),
    }));

    pool.submit(request(1, SourceId::Files));
    pool.submit(request(1, SourceId::Atuin));
    thread::sleep(Duration::from_millis(10));
    pool.cancel_source(SourceId::Files);

    let replies = collect(&rx, 2, Duration::from_millis(600));
    assert_eq!(replies.len(), 1, "got {replies:?}");
    assert_eq!(replies[0].source, SourceId::Atuin);

    // The source keeps working after cancellation.
    pool.submit(request(2, SourceId::Files));
    let replies = collect(&rx, 1, Duration::from_secs(2));
    assert_eq!(replies.len(), 1, "got {replies:?}");
    assert_eq!(replies[0].generation, Generation(2));
}

#[test]
fn queued_stale_queries_are_dropped() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(1, tx);
    pool.register(Arc::new(Sleeper {
        source: SourceId::Atuin,
        delay: Duration::from_millis(100),
    }));

    pool.submit(request(1, SourceId::Atuin));
    pool.submit(request(2, SourceId::Atuin));
    pool.submit(request(3, SourceId::Atuin));
    pool.submit(request(5, SourceId::Atuin));
    thread::sleep(Duration::from_millis(10));
    pool.cancel_before(Generation(5));
    // The floor never moves backwards.
    pool.cancel_before(Generation(1));

    let replies = collect(&rx, 2, Duration::from_millis(600));
    assert_eq!(replies.len(), 1, "got {replies:?}");
    assert_eq!(replies[0].generation, Generation(5));
}

#[test]
fn cancel_before_leaves_git_queries_running() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(1, tx);
    pool.register(Arc::new(Sleeper {
        source: SourceId::Git,
        delay: Duration::from_millis(100),
    }));

    pool.submit(request(1, SourceId::Git));
    thread::sleep(Duration::from_millis(10));
    // A keystroke bumps the generation while the status probe is in flight.
    pool.cancel_before(Generation(2));

    let replies = collect(&rx, 1, Duration::from_secs(1));
    assert_eq!(replies.len(), 1, "got {replies:?}");
    assert_eq!(replies[0].generation, Generation(1));
    assert_eq!(replies[0].outcome, Ok(ghost("gen-1")));
}

#[test]
fn cancel_before_leaves_command_lookups_running_and_accepts_late_ones() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(2, tx);
    pool.register(Arc::new(Sleeper {
        source: SourceId::PathCommands,
        delay: Duration::from_millis(100),
    }));
    let lookup = |generation: u64| QueryRequest {
        generation: Generation(generation),
        source: SourceId::PathCommands,
        kind: QueryKind::ResolveCommand {
            name: "agent".into(),
        },
    };

    pool.submit(lookup(1));
    thread::sleep(Duration::from_millis(10));
    // A keystroke bumps the generation while the lookup is in flight.
    pool.cancel_before(Generation(2));
    // A lookup asked under an older generation is still answered.
    pool.submit(lookup(1));
    // An ordinary completion query of the same source is still cancelled.
    pool.submit(request(1, SourceId::PathCommands));

    let replies = collect(&rx, 3, Duration::from_millis(600));
    assert_eq!(replies.len(), 2, "got {replies:?}");
    assert!(
        replies
            .iter()
            .all(|reply| reply.outcome == Ok(ghost("gen-1")))
    );
}

#[test]
fn newer_git_query_supersedes_older_git_queries() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(1, tx);
    pool.register(Arc::new(Sleeper {
        source: SourceId::Git,
        delay: Duration::from_millis(100),
    }));

    pool.submit(request(1, SourceId::Git)); // starts running
    pool.submit(request(2, SourceId::Git)); // waits in the queue
    thread::sleep(Duration::from_millis(10));
    pool.submit(request(3, SourceId::Git)); // cancels 1 and drops 2
    // A late submission for an older Git generation is ignored.
    pool.submit(request(2, SourceId::Git));

    let replies = collect(&rx, 1, Duration::from_secs(1));
    assert_eq!(replies.len(), 1, "got {replies:?}");
    assert_eq!(replies[0].generation, Generation(3));
    assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
}

#[test]
fn subprocess_captures_stderr_prefix_without_blocking() {
    // 100 KB of stderr would fill an undrained pipe and hang the child.
    let out = run_subprocess_bounded_with_status(
        "sh",
        &["-c", "head -c 100000 /dev/zero >&2; echo ok"],
        None,
        &[],
        Duration::from_secs(5),
        1024,
        &CancelToken::new(),
    )
    .unwrap();

    assert!(out.status.success());
    assert_eq!(out.stdout, b"ok\n");
    assert_eq!(out.stderr.len(), 4096);
}

#[test]
fn subprocess_reports_stderr_of_failing_child() {
    let out = run_subprocess_bounded_with_status(
        "sh",
        &["-c", "echo 'fatal: nope' >&2; exit 3"],
        None,
        &[],
        Duration::from_secs(5),
        1024,
        &CancelToken::new(),
    )
    .unwrap();

    assert!(!out.status.success());
    assert_eq!(out.stderr, b"fatal: nope\n");
}

#[test]
fn unregistered_source_and_panics_get_error_replies() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(0, tx);
    pool.register(Arc::new(Panicker));

    pool.submit(request(1, SourceId::Zsh));
    let reply = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(reply.source, SourceId::Zsh);
    assert_eq!(reply.outcome, Err(QueryError::Unavailable));

    pool.submit(request(1, SourceId::Builtin));
    let reply = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(reply.outcome, Err(QueryError::Io(_))));

    // The single worker survived the panic and keeps serving.
    pool.submit(request(2, SourceId::Zsh));
    assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
}

#[test]
fn drop_cancels_in_flight_work_and_joins() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("child.pid");
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(2, tx);
    pool.register(Arc::new(SleepChild {
        pid_file: pid_file.clone(),
    }));
    pool.submit(request(1, SourceId::Carapace));
    let pid = wait_for_pid(&pid_file);

    let started = Instant::now();
    drop(pool);
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "drop took {:?}",
        started.elapsed()
    );
    assert!(gone(pid), "child survived pool drop");
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
}

/// Streaming file walk stand-in: emits `batches` one-entry batches, `gap` apart.
struct Streamer {
    batches: usize,
    gap: Duration,
}

impl Streamer {
    /// Sleeps for `gap`, returning `false` as soon as `cancel` fires.
    fn pause(&self, cancel: &CancelToken) -> bool {
        let deadline = Instant::now() + self.gap;
        while Instant::now() < deadline {
            if cancel.is_cancelled() {
                return false;
            }
            thread::sleep(Duration::from_millis(1));
        }
        !cancel.is_cancelled()
    }
}

impl Provider for Streamer {
    fn source_id(&self) -> SourceId {
        SourceId::Files
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Files,
            outcome: Err(QueryError::Unavailable),
        }
    }

    fn run_streaming(
        &self,
        request: &QueryRequest,
        cancel: &CancelToken,
        emit: &mut dyn FnMut(QueryReply),
    ) {
        for index in 0..self.batches {
            if !self.pause(cancel) {
                emit(QueryReply {
                    generation: request.generation,
                    source: SourceId::Files,
                    outcome: Err(QueryError::Cancelled),
                });
                return;
            }
            emit(QueryReply {
                generation: request.generation,
                source: SourceId::Files,
                outcome: Ok(QueryData::Files {
                    entries: vec![FileEntry {
                        path: format!("f{index}"),
                        is_dir: false,
                    }],
                    done: index + 1 == self.batches,
                    truncated: false,
                }),
            });
        }
    }
}

fn walk(generation: u64) -> QueryRequest {
    QueryRequest {
        generation: Generation(generation),
        source: SourceId::Files,
        kind: QueryKind::FileWalk {
            root: "/".into(),
            limit: 100,
        },
    }
}

const fn is_done(reply: &QueryReply) -> bool {
    matches!(reply.outcome, Ok(QueryData::Files { done: true, .. }))
}

#[test]
fn streaming_provider_delivers_every_batch() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(1, tx);
    pool.register(Arc::new(Streamer {
        batches: 3,
        gap: Duration::from_millis(5),
    }));

    pool.submit(walk(1));
    let replies = collect(&rx, 3, Duration::from_secs(2));
    assert_eq!(replies.len(), 3, "got {replies:?}");
    let done: Vec<bool> = replies.iter().map(is_done).collect();
    assert_eq!(done, vec![false, false, true]);
    assert!(replies.iter().all(|r| r.generation == Generation(1)));
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
}

#[test]
fn cancel_before_leaves_file_walks_running() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(1, tx);
    pool.register(Arc::new(Streamer {
        batches: 3,
        gap: Duration::from_millis(30),
    }));

    pool.submit(walk(1));
    thread::sleep(Duration::from_millis(10));
    // Typing inside the `Ctrl-T` overlay bumps the generation mid-walk.
    pool.cancel_before(Generation(2));
    pool.cancel_before(Generation(3));

    let replies = collect(&rx, 3, Duration::from_secs(2));
    assert_eq!(replies.len(), 3, "got {replies:?}");
    assert!(replies.last().is_some_and(is_done));
}

#[test]
fn cancel_source_stops_an_in_flight_file_walk() {
    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(1, tx);
    pool.register(Arc::new(Streamer {
        batches: 10,
        gap: Duration::from_millis(20),
    }));

    pool.submit(walk(1));
    let first = collect(&rx, 1, Duration::from_secs(1));
    assert_eq!(first.len(), 1, "the walk should start streaming");
    // The overlay closes.
    pool.cancel_source(SourceId::Files);

    let rest = collect(&rx, 10, Duration::from_millis(300));
    assert!(rest.is_empty(), "no batch after cancel_source: {rest:?}");
}

/// Channel-gated file walk: generation 1 reports that it started, then blocks
/// until the test releases it, so the test controls exactly when its (stale)
/// batches are emitted. Every other generation streams `batches` batches at once.
struct GatedWalk {
    batches: usize,
    started_tx: Mutex<mpsc::Sender<()>>,
    release_rx: Mutex<Receiver<()>>,
    finished_tx: Mutex<mpsc::Sender<()>>,
}

impl GatedWalk {
    fn batch(request: &QueryRequest, index: usize, batches: usize) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Files,
            outcome: Ok(QueryData::Files {
                entries: vec![FileEntry {
                    path: format!("f{index}"),
                    is_dir: false,
                }],
                done: index + 1 == batches,
                truncated: false,
            }),
        }
    }
}

impl Provider for GatedWalk {
    fn source_id(&self) -> SourceId {
        SourceId::Files
    }

    fn run(&self, request: &QueryRequest, _cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Files,
            outcome: Err(QueryError::Unavailable),
        }
    }

    fn run_streaming(
        &self,
        request: &QueryRequest,
        _cancel: &CancelToken,
        emit: &mut dyn FnMut(QueryReply),
    ) {
        let gated = request.generation == Generation(1);
        if gated {
            self.started_tx
                .lock()
                .expect("started lock")
                .send(())
                .expect("test waits for start");
            self.release_rx
                .lock()
                .expect("release lock")
                .recv_timeout(DEADLOCK)
                .expect("test releases generation 1");
        }
        // Deliberately ignores `cancel`: the pool itself must drop stale batches.
        for index in 0..self.batches {
            emit(Self::batch(request, index, self.batches));
        }
        if gated {
            let _ = self.finished_tx.lock().expect("finished lock").send(());
        }
    }
}

/// Upper bound for a gated step; only reached if the pool deadlocks.
const DEADLOCK: Duration = Duration::from_secs(10);

#[test]
fn newer_file_walk_supersedes_older_walk() {
    let (tx, rx) = mpsc::channel();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (finished_tx, finished_rx) = mpsc::channel();
    let mut pool = ProviderPool::new(2, tx);
    pool.register(Arc::new(GatedWalk {
        batches: 3,
        started_tx: Mutex::new(started_tx),
        release_rx: Mutex::new(release_rx),
        finished_tx: Mutex::new(finished_tx),
    }));

    pool.submit(walk(1));
    started_rx
        .recv_timeout(DEADLOCK)
        .expect("generation 1 starts running");
    // The overlay is reopened while the first walk is still running.
    pool.submit(walk(4));
    // A late submission for an older walk is ignored.
    pool.submit(walk(2));

    // Generation 4 streams all of its batches while generation 1 is held.
    let replies = collect(&rx, 3, DEADLOCK);
    assert_eq!(replies.len(), 3, "got {replies:?}");
    assert!(replies.iter().all(|r| r.generation == Generation(4)));
    assert!(replies.last().is_some_and(is_done));

    // Only now let generation 1 try to emit its stale batches.
    release_tx.send(()).expect("generation 1 waits for release");
    finished_rx
        .recv_timeout(DEADLOCK)
        .expect("generation 1 finishes its late emission");
    let late: Vec<QueryReply> = rx.try_iter().collect();
    assert!(late.is_empty(), "stale batches leaked: {late:?}");
}
