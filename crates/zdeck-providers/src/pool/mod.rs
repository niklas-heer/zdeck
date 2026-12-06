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
//! Subprocess-backed providers should use [`run_subprocess_bounded`] so a
//! cancelled query also kills and reaps its child process group.

mod subprocess;

use std::collections::{HashMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use zdeck_core::{Generation, QueryError, QueryReply, QueryRequest, SourceId};

pub use subprocess::{
    SubprocessOutput, run_subprocess_bounded, run_subprocess_bounded_with_status,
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
    min_generation: Generation,
    next_id: u64,
    shutdown: bool,
}

/// Bookkeeping for a query currently executing on a worker.
struct ActiveQuery {
    id: u64,
    generation: Generation,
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
    /// Queries older than the current cancellation floor are dropped silently.
    /// Queries for a source without a registered provider are answered with
    /// [`QueryError::Unavailable`].
    pub fn submit(&self, request: QueryRequest) {
        let mut state = self.shared.lock();
        if state.shutdown || request.generation < state.min_generation {
            return;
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

    /// Cancels all queued or active queries with `generation < before`.
    ///
    /// The cancellation floor only moves forward. After this returns, no reply
    /// for a generation older than the floor is delivered.
    pub fn cancel_before(&self, before: Generation) {
        let mut state = self.shared.lock();
        state.min_generation = state.min_generation.max(before);
        let floor = state.min_generation;
        state.queue.retain(|request| request.generation >= floor);
        for query in state.active.iter().filter(|query| query.generation < floor) {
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
        let outcome = job.provider.as_ref().map_or_else(
            || {
                Some(QueryReply {
                    generation: job.request.generation,
                    source: job.request.source,
                    outcome: Err(QueryError::Unavailable),
                })
            },
            |provider| {
                // A panicking provider must not take its worker thread down.
                panic::catch_unwind(AssertUnwindSafe(|| provider.run(&job.request, &job.token)))
                    .ok()
            },
        );
        let reply = outcome.unwrap_or_else(|| QueryReply {
            generation: job.request.generation,
            source: job.request.source,
            outcome: Err(QueryError::Io("provider panicked".into())),
        });
        finish(shared, &job, reply);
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
        generation: request.generation,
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

/// Retires `job` and delivers its reply unless it became stale meanwhile.
#[allow(
    clippy::significant_drop_tightening,
    reason = "the staleness check and the send must happen under one lock"
)]
fn finish(shared: &Shared, job: &Job, reply: QueryReply) {
    let mut state = shared.lock();
    state.active.retain(|query| query.id != job.id);
    let current = !state.shutdown
        && job.request.generation >= state.min_generation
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
