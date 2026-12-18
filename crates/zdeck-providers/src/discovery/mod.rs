//! Learns what an installed command can do from its own `--help` output.
//!
//! When the user types a command `zdeck` has no completion spec for, this
//! provider runs `<command> [subcommand...] --help` (or `-h` if that says
//! nothing), parses the text with [`zdeck_core::info::help::parse_help`], and
//! serves the subcommands, flags, and summary as completion candidates and
//! info panel data. The safeguards, in order:
//!
//! 1. **Trust** ([`resolve`]): the command word must be a plain name the
//!    shell's live `PATH` resolves to a binary that passes the same checks as
//!    every other tool `zdeck` runs ([`crate::tool_path`]: owned by root or
//!    the user, not world-writable, outside the working directory and its
//!    repository); set-ID binaries, privilege and power commands, wrappers,
//!    and `zdeck` itself are skipped.
//! 2. **Arguments** ([`walk`]): a probe receives only subcommand names a
//!    parent's help listed, at most [`walk::MAX_DEPTH`] deep, never `help`,
//!    and never anything the user typed.
//! 3. **Sandbox** ([`sandbox`]): with [`ProbeLauncher::Sandboxed`], the
//!    probe runs in a new session without a controlling terminal, under
//!    Landlock plus a seccomp filter or under `sandbox-exec`: no writes
//!    outside a private temporary directory, no sockets, no terminal input.
//!    Without a sandbox nothing is probed.
//! 4. **Bounds** ([`probe`]): stdin `/dev/null`, a cleared environment,
//!    [`PROBE_TIMEOUT`], 256 KiB of output read against the same deadline,
//!    and a process-group kill.
//! 5. **Once per version** ([`cache`]): help that parsed is cached on disk
//!    per binary version for [`cache::DISK_TTL`]; every result, failures
//!    included, is cached in memory for the session. Concurrent requests
//!    share one probe; at most [`MAX_CONCURRENT_PROBES`] worker threads run
//!    probes from a queue of at most [`MAX_PENDING_PROBES`]. A query waits at
//!    most the probe timeout plus [`QUERY_WAIT_MARGIN`] in total, and a query
//!    that stops waiting (cancelled or out of time) leaves the probe running,
//!    so its result is ready for the next keystroke.

pub mod cache;
pub mod probe;
pub mod resolve;
pub mod sandbox;
pub mod walk;

use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use zdeck_core::{
    CommandInfoData, CursorContext, QueryData, QueryError, QueryKind, QueryReply, QueryRequest,
    SourceId,
};

use crate::knowledge::shared_path::{PathSnapshot, SharedPath};
use crate::tool_path::trusted_child_path;
use crate::{CancelToken, Provider};

use self::cache::{Attempt, AttemptEnd, DiskCache, Learned, MemoryCache, ProbeKey};
use self::probe::RunOutcome;
use self::resolve::BinaryIdentity;

/// Hidden first argument that turns the `zdeck` binary into the sandbox helper.
pub const HELP_PROBE_ARG: &str = "__help-probe";

/// Deadline for one help probe, cleanup included.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Most probes running at the same time, each on its own worker thread.
pub const MAX_CONCURRENT_PROBES: usize = 2;

/// Most probes queued behind the running ones; further keys are refused
/// until the queue drains.
pub const MAX_PENDING_PROBES: usize = 32;

/// How much longer than the probe timeout one query waits in total, across
/// every probe it needs.
pub const QUERY_WAIT_MARGIN: Duration = Duration::from_millis(250);

/// Help flags tried in order; the second only when the first exited without
/// usable help.
pub const HELP_FLAGS: [&str; 2] = ["--help", "-h"];

/// How often a waiting query checks its cancellation token.
const WAIT_POLL: Duration = Duration::from_millis(10);

/// How a help probe process is started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeLauncher {
    /// Run the command directly (tests only; no sandbox).
    Direct,
    /// Run `<helper> __help-probe -- <binary> <args...>`; the helper sandboxes
    /// itself and then executes the binary.
    Sandboxed {
        /// Path of the helper executable (normally the running `zdeck`).
        helper: PathBuf,
    },
}

/// Settings for [`DiscoveryProvider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryConfig {
    /// Whether discovery runs at all; when `false` nothing is probed or served.
    pub enabled: bool,
    /// Directory for the persisted help cache; `None` keeps results in memory only.
    pub cache_dir: Option<PathBuf>,
    /// How probes are started.
    pub launcher: ProbeLauncher,
    /// Deadline for one probe.
    pub timeout: Duration,
}

/// Discovery is off by default: whoever turns it on also chooses the launcher,
/// so nobody gets unsandboxed [`ProbeLauncher::Direct`] probes by accident.
impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            cache_dir: None,
            launcher: ProbeLauncher::Direct,
            timeout: PROBE_TIMEOUT,
        }
    }
}

/// Which sandbox the helper can apply on this host, for `zdeck doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxStatus {
    /// Linux Landlock with the given ABI version, plus the seccomp filter
    /// that denies sockets and `TIOCSTI`. Reported only when both layers are
    /// available; without seccomp the status is [`Self::Unavailable`].
    Landlock {
        /// Landlock ABI version the kernel supports.
        abi: u32,
    },
    /// macOS `sandbox-exec`.
    SandboxExec,
    /// No sandbox; probes are refused.
    Unavailable(String),
}

impl fmt::Display for SandboxStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Landlock { abi } => write!(f, "Landlock ABI {abi} + seccomp"),
            Self::SandboxExec => f.write_str("sandbox-exec"),
            Self::Unavailable(reason) => write!(f, "unavailable ({reason})"),
        }
    }
}

/// Reports which sandbox the helper would apply.
#[must_use]
pub fn sandbox_status() -> SandboxStatus {
    sandbox::status()
}

/// Entry point of the sandbox helper: `args` are the arguments after [`HELP_PROBE_ARG`].
///
/// Expects `[--] <absolute binary> <args...>` and the probe's private
/// directory in `TMPDIR`. Applies the sandbox and executes the binary; returns
/// only on failure, with exit status 126 and a message on stderr. It never
/// runs the binary unconfined.
pub fn run_probe_helper(args: &[OsString]) -> ExitCode {
    sandbox::run_helper(args)
}

/// Provider for [`SourceId::Discovery`]: answers `Complete` and `CommandInfo`.
#[derive(Debug)]
pub struct DiscoveryProvider {
    shared: Arc<Shared>,
    shared_path: Option<SharedPath>,
}

/// State shared with the probe workers.
#[derive(Debug)]
struct Shared {
    config: DiscoveryConfig,
    disk: Option<DiskCache>,
    memory: Mutex<MemoryCache>,
    flights: Mutex<HashMap<ProbeKey, Arc<Flight>>>,
    queue: Mutex<Queue>,
    sandbox: OnceLock<SandboxStatus>,
}

/// Probes waiting for a worker, and how many workers run.
#[derive(Debug, Default)]
struct Queue {
    pending: VecDeque<ProbeJob>,
    workers: usize,
}

/// How long one query may still wait for probes.
#[derive(Debug, Clone, Copy)]
struct Budget {
    started: Instant,
    limit: Duration,
}

impl Budget {
    fn new(limit: Duration) -> Self {
        Self {
            started: Instant::now(),
            limit,
        }
    }

    fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.started.elapsed())
    }
}

impl DiscoveryProvider {
    /// Creates a provider with `config`.
    #[must_use]
    pub fn new(config: DiscoveryConfig) -> Self {
        let disk = config.cache_dir.as_deref().map(DiskCache::new);
        Self {
            shared: Arc::new(Shared {
                config,
                disk,
                memory: Mutex::new(MemoryCache::default()),
                flights: Mutex::new(HashMap::new()),
                queue: Mutex::new(Queue::default()),
                sandbox: OnceLock::new(),
            }),
            shared_path: None,
        }
    }

    /// Resolves commands through the shell's live `PATH`.
    #[must_use]
    pub fn with_shared_path(mut self, shared_path: SharedPath) -> Self {
        self.shared_path = Some(shared_path);
        self
    }

    fn complete(
        &self,
        context: &CursorContext,
        cwd: &str,
        cancel: &CancelToken,
        budget: Budget,
    ) -> Result<QueryData, QueryError> {
        if context.word_index == 0 {
            return Err(QueryError::Unavailable);
        }
        let command = context.words.first().ok_or(QueryError::Unavailable)?;
        if context.command.as_deref() != Some(command.as_str()) {
            return Err(QueryError::Unavailable);
        }
        let typed = context.words.get(1..context.word_index).unwrap_or_default();
        let target = self.locate(command, Some(cwd))?;
        let walk = self.walk(&target, typed, cancel, budget)?;
        walk::candidates(&walk, &context.current_word).map(QueryData::Candidates)
    }

    fn command_info(
        &self,
        command: &str,
        subcommands: &[String],
        flag: Option<&str>,
        cancel: &CancelToken,
        budget: Budget,
    ) -> Result<Option<CommandInfoData>, QueryError> {
        let target = self.locate(command, None)?;
        let walk = self.walk(&target, subcommands, cancel, budget)?;
        walk::command_info(&walk, flag).map(Some)
    }

    /// Learns the command's help, then follows `typed` through it.
    fn walk(
        &self,
        target: &Target,
        typed: &[String],
        cancel: &CancelToken,
        budget: Budget,
    ) -> Result<walk::Walk, QueryError> {
        let root = self.shared.learn(target, &[], cancel, budget)?;
        if root.spec.is_none() {
            return Err(QueryError::Unavailable);
        }
        walk::walk(root, typed, |chain| {
            self.shared.learn(target, chain, cancel, budget)
        })
    }

    /// Resolves `command` and checks it may be probed.
    fn locate(&self, command: &str, cwd: Option<&str>) -> Result<Target, QueryError> {
        let snapshot = self
            .shared_path
            .as_ref()
            .map_or_else(|| SharedPath::new().snapshot(), SharedPath::snapshot);
        let cwd = cwd
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| snapshot.cwd().map(Path::to_path_buf));
        Target::resolve(command, &snapshot, cwd.as_deref())
    }

    fn execute(&self, kind: &QueryKind, cancel: &CancelToken) -> Result<QueryData, QueryError> {
        if !self.shared.config.enabled {
            return Err(QueryError::Unavailable);
        }
        let budget = Budget::new(self.shared.config.timeout.saturating_add(QUERY_WAIT_MARGIN));
        match kind {
            QueryKind::Complete { context, cwd, .. } => self.complete(context, cwd, cancel, budget),
            QueryKind::CommandInfo {
                command,
                subcommands,
                flag,
            } => self
                .command_info(command, subcommands, flag.as_deref(), cancel, budget)
                .map(QueryData::CommandInfo),
            _ => Err(QueryError::Unavailable),
        }
    }
}

impl Provider for DiscoveryProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Discovery
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        QueryReply {
            generation: request.generation,
            source: SourceId::Discovery,
            outcome: self.execute(&request.kind, cancel),
        }
    }
}

/// A command that passed every trust check, ready to probe.
#[derive(Debug, Clone)]
struct Target {
    /// The command word.
    name: String,
    /// The path the shell would run, as found on `PATH` (symlinks kept, so
    /// tools that dispatch on their own name answer as that name).
    invoked: PathBuf,
    /// The version of the canonical binary.
    identity: BinaryIdentity,
    /// `PATH` for the probe.
    child_path: OsString,
}

impl Target {
    fn resolve(
        name: &str,
        snapshot: &PathSnapshot,
        cwd: Option<&Path>,
    ) -> Result<Self, QueryError> {
        let resolved =
            resolve::resolve(name, snapshot.dirs(), cwd).map_err(|_| QueryError::Unavailable)?;
        Ok(Self {
            name: name.to_owned(),
            invoked: resolved.invoked,
            identity: resolved.identity,
            child_path: trusted_child_path(snapshot, cwd),
        })
    }

    fn key(&self, chain: &[String]) -> ProbeKey {
        ProbeKey {
            binary: self.identity.clone(),
            name: self.name.clone(),
            chain: chain.to_vec(),
        }
    }
}

impl Shared {
    /// Returns what the help of `chain` says, probing at most once per key.
    fn learn(
        self: &Arc<Self>,
        target: &Target,
        chain: &[String],
        cancel: &CancelToken,
        budget: Budget,
    ) -> Result<Arc<Learned>, QueryError> {
        let key = target.key(chain);
        let hit = self.lock_memory().get(&key);
        if let Some(hit) = hit {
            return Ok(hit);
        }
        // Only parsed help reaches the disk; an entry the current parser
        // rejects is probed again.
        let stored = self
            .disk
            .as_ref()
            .and_then(|disk| disk.load(&key))
            .map(|attempts| Learned::from_attempts(&attempts))
            .filter(|learned| learned.spec.is_some());
        if let Some(learned) = stored {
            let learned = Arc::new(learned);
            self.lock_memory().insert(key, Arc::clone(&learned));
            return Ok(learned);
        }
        let flight = self.join_or_start(&key, target)?;
        Self::wait(&flight, cancel, budget)
    }

    /// Joins the probe already queued or running for `key`, or queues one.
    fn join_or_start(
        self: &Arc<Self>,
        key: &ProbeKey,
        target: &Target,
    ) -> Result<Arc<Flight>, QueryError> {
        let mut flights = self.lock_flights();
        if let Some(flight) = flights.get(key) {
            return Ok(Arc::clone(flight));
        }
        // A probe that finished after the first look stored its result
        // before leaving the flight table.
        let hit = self.lock_memory().get(key);
        if let Some(hit) = hit {
            let flight = Arc::new(Flight::default());
            flight.finish(hit);
            return Ok(flight);
        }
        if !self.may_probe() {
            return Err(QueryError::Unavailable);
        }
        let flight = Arc::new(Flight::default());
        self.enqueue(ProbeJob {
            key: key.clone(),
            invoked: target.invoked.clone(),
            child_path: target.child_path.clone(),
            flight: Arc::clone(&flight),
        })?;
        flights.insert(key.clone(), Arc::clone(&flight));
        drop(flights);
        Ok(flight)
    }

    /// Queues `job`, starting a worker when fewer than
    /// [`MAX_CONCURRENT_PROBES`] run. Refuses when the queue is full.
    fn enqueue(self: &Arc<Self>, job: ProbeJob) -> Result<(), QueryError> {
        let mut queue = self.lock_queue();
        if queue.pending.len() >= MAX_PENDING_PROBES {
            return Err(QueryError::Unavailable);
        }
        queue.pending.push_back(job);
        let started = if queue.workers >= MAX_CONCURRENT_PROBES {
            Ok(())
        } else {
            match self.spawn_worker() {
                Ok(()) => {
                    queue.workers = queue.workers.saturating_add(1);
                    Ok(())
                }
                // A running worker will reach the job.
                Err(_) if queue.workers > 0 => Ok(()),
                Err(err) => {
                    queue.pending.pop_back();
                    Err(QueryError::Io(format!("help probe thread: {err}")))
                }
            }
        };
        drop(queue);
        started
    }

    fn spawn_worker(self: &Arc<Self>) -> std::io::Result<()> {
        let shared = Arc::clone(self);
        thread::Builder::new()
            .name("zdeck-help-probe".into())
            .spawn(move || shared.work())
            .map(drop)
    }

    /// Worker loop: runs queued probes until the queue is empty, then exits.
    ///
    /// The worker counts itself out under the same lock that found the queue
    /// empty, so a job queued in between always sees a free worker slot.
    fn work(self: Arc<Self>) {
        let mut exit = WorkerExit {
            shared: Arc::clone(&self),
            counted: true,
        };
        loop {
            let job = {
                let mut queue = self.lock_queue();
                let job = queue.pending.pop_front();
                if job.is_none() {
                    queue.workers = queue.workers.saturating_sub(1);
                    exit.counted = false;
                }
                drop(queue);
                job
            };
            let Some(job) = job else {
                return;
            };
            self.run_job(&job);
        }
    }

    /// Probes `job`, stores the result, and releases its waiters.
    fn run_job(&self, job: &ProbeJob) {
        let mut landing = Landing {
            shared: self,
            key: &job.key,
            flight: &job.flight,
            landed: false,
        };
        let (learned, attempts) = self.probe(&job.key, &job.invoked, &job.child_path);
        if learned.spec.is_some()
            && let Some(disk) = &self.disk
        {
            disk.store(&job.key, &attempts);
        }
        drop(attempts);
        landing.land(Arc::new(learned));
    }

    /// Whether probes may start: always for [`ProbeLauncher::Direct`], and
    /// only with a working sandbox otherwise.
    fn may_probe(&self) -> bool {
        match &self.config.launcher {
            ProbeLauncher::Direct => true,
            ProbeLauncher::Sandboxed { .. } => !matches!(
                self.sandbox.get_or_init(sandbox_status),
                SandboxStatus::Unavailable(_)
            ),
        }
    }

    /// Waits for `flight` until it lands, `cancel` fires, or `budget` runs
    /// out. Stopping only ends the wait; the probe finishes and fills the
    /// cache.
    fn wait(
        flight: &Flight,
        cancel: &CancelToken,
        budget: Budget,
    ) -> Result<Arc<Learned>, QueryError> {
        loop {
            let remaining = budget.remaining();
            if let Some(learned) = flight.wait(remaining.min(WAIT_POLL)) {
                return Ok(learned);
            }
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            if remaining.is_zero() {
                return Err(QueryError::Timeout);
            }
        }
    }

    /// Runs `--help`, then `-h` if the first exited without usable help.
    /// Returns what was learned and the raw attempts behind it.
    fn probe(&self, key: &ProbeKey, invoked: &Path, child_path: &OsStr) -> (Learned, Vec<Attempt>) {
        if !key.binary.unchanged() {
            return (Learned::default(), Vec::new());
        }
        let mut attempts = Vec::new();
        for flag in HELP_FLAGS {
            let args: Vec<&str> = key
                .chain
                .iter()
                .map(String::as_str)
                .chain(std::iter::once(flag))
                .collect();
            let outcome = probe::run(
                &self.config.launcher,
                invoked,
                &args,
                child_path,
                self.config.timeout,
            );
            let attempt = attempt_from(flag, outcome);
            let accepted = attempt.accepted().is_some();
            let exited = matches!(attempt.end, AttemptEnd::Exited { .. });
            attempts.push(attempt);
            if accepted || !exited {
                break;
            }
        }
        (Learned::from_attempts(&attempts), attempts)
    }

    fn lock_memory(&self) -> MutexGuard<'_, MemoryCache> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_flights(&self) -> MutexGuard<'_, HashMap<ProbeKey, Arc<Flight>>> {
        self.flights.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn attempt_from(flag: &str, outcome: RunOutcome) -> Attempt {
    match outcome {
        RunOutcome::Exited {
            success,
            code,
            output,
        } => Attempt::new(flag, AttemptEnd::Exited { success, code }, &output),
        RunOutcome::Timeout => Attempt::new(flag, AttemptEnd::Timeout, &[]),
        RunOutcome::OutputLimit => Attempt::new(flag, AttemptEnd::OutputLimit, &[]),
        RunOutcome::Failed(message) => Attempt::new(flag, AttemptEnd::Failed, message.as_bytes()),
    }
}

/// One queued probe.
#[derive(Debug)]
struct ProbeJob {
    key: ProbeKey,
    invoked: PathBuf,
    child_path: OsString,
    flight: Arc<Flight>,
}

/// Counts a worker out if it ends by panic, so the next enqueue starts a
/// replacement.
struct WorkerExit {
    shared: Arc<Shared>,
    /// Whether the worker still counts in [`Queue::workers`].
    counted: bool,
}

impl Drop for WorkerExit {
    fn drop(&mut self) {
        if self.counted {
            let mut queue = self.shared.lock_queue();
            queue.workers = queue.workers.saturating_sub(1);
        }
    }
}

/// Publishes a probe's result: memory cache, waiters, flight table. If the
/// probe panics, dropping it lands an empty result instead, so waiters and
/// later queries for the key are not stuck.
struct Landing<'a> {
    shared: &'a Shared,
    key: &'a ProbeKey,
    flight: &'a Flight,
    landed: bool,
}

impl Landing<'_> {
    fn land(&mut self, learned: Arc<Learned>) {
        self.shared
            .lock_memory()
            .insert(self.key.clone(), Arc::clone(&learned));
        self.flight.finish(learned);
        self.shared.lock_flights().remove(self.key);
        self.landed = true;
    }
}

impl Drop for Landing<'_> {
    fn drop(&mut self) {
        if !self.landed {
            self.flight.finish(Arc::new(Learned::default()));
            self.shared.lock_flights().remove(self.key);
        }
    }
}

/// The shared result of one queued or running probe.
#[derive(Debug, Default)]
struct Flight {
    result: Mutex<Option<Arc<Learned>>>,
    landed: Condvar,
}

impl Flight {
    fn finish(&self, learned: Arc<Learned>) {
        let mut result = self.result.lock().unwrap_or_else(PoisonError::into_inner);
        *result = Some(learned);
        drop(result);
        self.landed.notify_all();
    }

    /// Waits up to `timeout` for the result.
    fn wait(&self, timeout: Duration) -> Option<Arc<Learned>> {
        let (result, _) = self
            .landed
            .wait_timeout_while(
                self.result.lock().unwrap_or_else(PoisonError::into_inner),
                timeout,
                |result| result.is_none(),
            )
            .unwrap_or_else(PoisonError::into_inner);
        let learned = result.as_ref().map(Arc::clone);
        drop(result);
        learned
    }
}
