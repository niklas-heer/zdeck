//! Bounded worker pool with generation-based cancellation and process-group reaping.
//!
//! [`ProviderPool`] runs provider queries on a fixed set of dedicated OS
//! threads fed by a `Mutex`/`Condvar` queue (no async runtime). Every query
//! carries a [`Generation`]; [`ProviderPool::cancel_before`] drops queued work
//! from older generations and cancels in-flight work through its
//! [`CancelToken`]. Replies are delivered under the pool lock only after a
//! final staleness check, so once `cancel_before(g)` returns, no reply with a
//! generation older than `g` will ever reach the reply channel.
//!
//! Git status queries and `Ctrl-T` file walks are exempt from
//! `cancel_before`: a keystroke must not kill the status bar's Git probe, and
//! typing inside the file overlay only filters the walk's results locally.
//! Each of these sources has its own floor, which only a newer submission for
//! that source raises, so the newest query of each always wins.
//! [`ProviderPool::cancel_source`] stops them explicitly, for example when the
//! file overlay closes.
//!
//! Providers run through [`Provider::run_streaming`], so one query may deliver
//! several replies (the file walk streams batches). Each one passes the same
//! staleness check under the pool lock before it is sent.
//!
//! Subprocess-backed providers should use [`run_subprocess_bounded`], or
//! [`BoundedCommand`] when they set the child's `PATH`, so a cancelled query
//! also kills and reaps its child process group.

mod subprocess;

use std::collections::{HashMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use zdeck_core::{Generation, QueryError, QueryKind, QueryReply, QueryRequest, SourceId};

pub use subprocess::{
    BoundedCommand, SubprocessOutput, run_subprocess_bounded, run_subprocess_bounded_with_status,
};

use crate::{CancelToken, Provider};

/// Runs provider queries off the UI thread and cancels superseded generations.
///
/// Dropping the pool cancels every in-flight query, discards queued ones, and
/// joins the worker threads. Providers must honor their [`CancelToken`]
/// promptly for the drop to return quickly.
pub struct ProviderPool {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

/// State shared between the pool handle and its worker threads.
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    reply_tx: Sender<QueryReply>,
}

/// Mutable pool state guarded by [`Shared::state`].
struct State {
    providers: HashMap<SourceId, Arc<dyn Provider>>,
    queue: VecDeque<QueryRequest>,
    active: Vec<ActiveQuery>,
    /// Cancellation floor for every source without its own floor.
    min_generation: Generation,
    /// Cancellation floor for [`SourceId::Git`], raised only by newer Git queries.
    git_min_generation: Generation,
    /// Cancellation floor for [`SourceId::Files`], raised only by newer walks.
    files_min_generation: Generation,
    next_id: u64,
    shutdown: bool,
}

/// Returns `true` for sources whose floor [`ProviderPool::cancel_before`] leaves alone.
const fn has_own_floor(source: SourceId) -> bool {
    matches!(source, SourceId::Git | SourceId::Files)
}

/// Returns `true` for queries no cancellation floor applies to.
///
/// A [`QueryKind::ResolveCommand`] answer is a fact about the live `PATH`, not
/// about the line being typed, so a newer keystroke must not drop it.
const fn ignores_floor(kind: &QueryKind) -> bool {
    matches!(kind, QueryKind::ResolveCommand { .. })
}

impl State {
    /// Oldest generation of `source` that may still produce a reply.
    const fn floor_for(&self, source: SourceId) -> Generation {
        match source {
            SourceId::Git => self.git_min_generation,
            SourceId::Files => self.files_min_generation,
            _ => self.min_generation,
        }
    }

    /// Records a new query at `generation` for a source with its own floor,
    /// dropping older queued work and cancelling older work in flight for it.
    fn supersede_own(&mut self, source: SourceId, generation: Generation) {
        let floor = match source {
            SourceId::Git => &mut self.git_min_generation,
            SourceId::Files => &mut self.files_min_generation,
            _ => return,
        };
        *floor = (*floor).max(generation);
        let floor = *floor;
        self.queue
            .retain(|queued| queued.source != source || queued.generation >= floor);
        for query in self
            .active
            .iter()
            .filter(|query| query.source == source && query.generation < floor)
        {
            query.token.cancel();
        }
    }
}

/// Bookkeeping for a query currently executing on a worker.
struct ActiveQuery {
    id: u64,
    source: SourceId,
    generation: Generation,
    /// Whether [`ignores_floor`] holds for the query.
    ignores_floor: bool,
    token: CancelToken,
}

/// A dequeued query together with what a worker needs to run it.
struct Job {
    id: u64,
    request: QueryRequest,
    provider: Option<Arc<dyn Provider>>,
    token: CancelToken,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ProviderPool {
    /// Creates a pool of `workers.max(1)` threads forwarding replies to `reply_tx`.
    ///
    /// If the OS refuses to start some threads, the pool runs with the ones it
    /// got. If it gets none, every submitted query is answered immediately with
    /// [`QueryError::Unavailable`].
    #[must_use]
    pub fn new(workers: usize, reply_tx: Sender<QueryReply>) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                providers: HashMap::new(),
                queue: VecDeque::new(),
                active: Vec::new(),
                min_generation: Generation::default(),
                git_min_generation: Generation::default(),
                files_min_generation: Generation::default(),
                next_id: 0,
                shutdown: false,
            }),
            wake: Condvar::new(),
            reply_tx,
        });

        let handles = (0..workers.max(1))
            .filter_map(|index| {
                let shared = Arc::clone(&shared);
                thread::Builder::new()
                    .name(format!("zdeck-provider-{index}"))
                    .spawn(move || worker_loop(&shared))
                    .ok()
            })
            .collect();

        Self {
            shared,
            workers: handles,
        }
    }

    /// Registers a provider implementation for its [`SourceId`].
    ///
    /// A later registration for the same source replaces the earlier one.
    #[allow(clippy::needless_pass_by_value)]
    pub fn register(&mut self, provider: Arc<dyn Provider>) {
        let source = provider.source_id();
        self.shared.lock().providers.insert(source, provider);
    }

    /// Enqueues a provider query for execution.
    ///
    /// Queries older than their source's cancellation floor are dropped
    /// silently. A Git query or file walk also supersedes older queries for
    /// its source, which are dropped if queued or cancelled if running.
    /// Queries for a source without a registered provider are answered with
    /// [`QueryError::Unavailable`].
    pub fn submit(&self, request: QueryRequest) {
        let mut state = self.shared.lock();
        if state.shutdown
            || (!ignores_floor(&request.kind)
                && request.generation < state.floor_for(request.source))
        {
            return;
        }
        if has_own_floor(request.source) {
            state.supersede_own(request.source, request.generation);
        }
        if self.workers.is_empty() {
            let reply = QueryReply {
                generation: request.generation,
                source: request.source,
                outcome: Err(QueryError::Unavailable),
            };
            deliver(&self.shared, &state, reply);
            return;
        }
        state.queue.push_back(request);
        drop(state);
        self.shared.wake.notify_one();
    }

    /// Cancels all queued or active queries with `generation < before`, except
    /// Git status queries and file walks.
    ///
    /// The cancellation floor only moves forward. After this returns, no reply
    /// for an affected generation older than the floor is delivered. Git and
    /// file walk queries are left alone; see the module docs.
    pub fn cancel_before(&self, before: Generation) {
        let mut state = self.shared.lock();
        state.min_generation = state.min_generation.max(before);
        let floor = state.min_generation;
        state.queue.retain(|request| {
            has_own_floor(request.source)
                || ignores_floor(&request.kind)
                || request.generation >= floor
        });
        for query in state.active.iter().filter(|query| {
            !has_own_floor(query.source) && !query.ignores_floor && query.generation < floor
        }) {
            query.token.cancel();
        }
    }
}

impl ProviderPool {
    /// Cancels every queued or active query for `source`, whatever its generation.
    ///
    /// Queued queries are dropped and running ones are cancelled through their
    /// [`CancelToken`]. A cancelled query never delivers its reply. Later
    /// submissions for `source` run normally.
    pub fn cancel_source(&self, source: SourceId) {
        let mut state = self.shared.lock();
        state.queue.retain(|request| request.source != source);
        for query in state.active.iter().filter(|query| query.source == source) {
            query.token.cancel();
        }
    }
}

impl Drop for ProviderPool {
    fn drop(&mut self) {
        {
            let mut state = self.shared.lock();
            state.shutdown = true;
            state.queue.clear();
            for query in &state.active {
                query.token.cancel();
            }
        }
        self.shared.wake.notify_all();
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

/// Pulls jobs off the queue and runs them until shutdown.
fn worker_loop(shared: &Shared) {
    while let Some(job) = next_job(shared) {
        run_job(shared, &job);
        shared.lock().active.retain(|query| query.id != job.id);
    }
}

/// Runs one job, delivering each reply it produces while the job is current.
fn run_job(shared: &Shared, job: &Job) {
    let mut emit = |reply: QueryReply| deliver_if_current(shared, job, reply);
    let error_reply = |error| QueryReply {
        generation: job.request.generation,
        source: job.request.source,
        outcome: Err(error),
    };
    let Some(provider) = job.provider.as_ref() else {
        emit(error_reply(QueryError::Unavailable));
        return;
    };
    // A panicking provider must not take its worker thread down.
    let finished = panic::catch_unwind(AssertUnwindSafe(|| {
        provider.run_streaming(&job.request, &job.token, &mut emit);
    }));
    if finished.is_err() {
        emit(error_reply(QueryError::Io("provider panicked".into())));
    }
}

/// Blocks until a job is available, or returns `None` on shutdown.
fn next_job(shared: &Shared) -> Option<Job> {
    let mut state = shared
        .wake
        .wait_while(shared.lock(), |state| {
            !state.shutdown && state.queue.is_empty()
        })
        .unwrap_or_else(PoisonError::into_inner);
    if state.shutdown {
        return None;
    }
    let request = state.queue.pop_front()?;
    let id = state.next_id;
    state.next_id = id.wrapping_add(1);
    let token = CancelToken::new();
    state.active.push(ActiveQuery {
        id,
        source: request.source,
        generation: request.generation,
        ignores_floor: ignores_floor(&request.kind),
        token: token.clone(),
    });
    let provider = state.providers.get(&request.source).cloned();
    drop(state);
    Some(Job {
        id,
        request,
        provider,
        token,
    })
}

/// Delivers one reply of `job` unless the job became stale or was cancelled.
#[allow(
    clippy::significant_drop_tightening,
    reason = "the staleness check and the send must happen under one lock"
)]
fn deliver_if_current(shared: &Shared, job: &Job, reply: QueryReply) {
    let state = shared.lock();
    let current = !state.shutdown
        && (ignores_floor(&job.request.kind)
            || job.request.generation >= state.floor_for(job.request.source))
        && !job.token.is_cancelled();
    if current {
        deliver(shared, &state, reply);
    }
}

/// Sends `reply` while the caller holds the state lock.
///
/// Holding the lock orders delivery against [`ProviderPool::cancel_before`]:
/// a reply is either sent before the floor moves or not at all.
fn deliver(shared: &Shared, _state: &MutexGuard<'_, State>, reply: QueryReply) {
    // The receiver may be gone during shutdown; that is not an error here.
    let _ = shared.reply_tx.send(reply);
}
