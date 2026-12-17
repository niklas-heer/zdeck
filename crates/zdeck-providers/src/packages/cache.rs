//! Catalog cache with coalesced background loads.
//!
//! Loading a catalog can take seconds on a cold disk, while the next
//! keystroke arrives within milliseconds and cancels the query before it. So
//! a load never belongs to a query: it runs on its own thread, at most one per
//! catalog, and queries only wait for it. A cancelled query stops waiting and
//! the next one finds the load in flight or already done.

use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use zdeck_core::QueryError;

use super::backends::{CatalogKey, LoadContext, Loaded};
use super::env::PackagesEnv;
use super::files::Fingerprint;
use super::index::PackageCatalog;
use crate::CancelToken;
use crate::knowledge::shared_path::SharedPath;

/// How often a waiting query looks at its cancellation token.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Longest wait for a refresh before the previous catalog is served again.
const REFRESH_GRACE: Duration = Duration::from_millis(300);

/// Longest wait for a first load. The load itself carries on.
const COLD_WAIT: Duration = Duration::from_secs(10);

/// Pause before a failed load is tried again with unchanged sources.
const RETRY_INTERVAL: Duration = Duration::from_secs(30);

/// Who is asking for a catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Caller {
    /// A keystroke: a recently checked or slightly old catalog is fine.
    Query,
    /// Another load that builds on this catalog. It records newer file
    /// versions as its own, so it needs an equally new answer.
    Load,
}

/// Catalogs shared by all package managers that read the same database.
#[derive(Debug)]
pub(super) struct CatalogCache {
    pub env: PackagesEnv,
    shared_path: SharedPath,
    slots: Mutex<HashMap<CatalogKey, Arc<Slot>>>,
    /// Stops running loads once the provider is gone.
    pub shutdown: CancelToken,
}

#[derive(Debug, Default)]
struct Slot {
    state: Mutex<SlotState>,
    loaded: Condvar,
}

#[derive(Debug, Default)]
struct SlotState {
    catalog: Option<Arc<PackageCatalog>>,
    /// Sources of `catalog`, or of the load in flight.
    fingerprint: Option<Fingerprint>,
    checked: Option<Checked>,
    failure: Option<Failure>,
    /// Whether the loaded catalog was cut short by a static scan cap.
    truncated: bool,
    loading: bool,
}

/// When the sources were last compared, and for which live `$PATH`.
#[derive(Debug, Clone, Copy)]
struct Checked {
    at: Instant,
    generation: u64,
}

#[derive(Debug)]
struct Failure {
    error: QueryError,
    at: Instant,
    generation: u64,
}

impl Slot {
    fn lock(&self) -> MutexGuard<'_, SlotState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn finish(&self, loaded: Loaded, generation: u64) {
        let Loaded {
            catalog,
            problem,
            truncated,
        } = loaded;
        let mut state = self.lock();
        state.loading = false;
        // A failed refresh does not take away what was known before.
        if problem.is_none() || !catalog.is_empty() || state.catalog.is_none() {
            state.catalog = Some(Arc::new(catalog));
            state.truncated = truncated;
        }
        state.failure = problem.map(|error| Failure {
            error,
            at: Instant::now(),
            generation,
        });
        drop(state);
        self.loaded.notify_all();
    }
}

impl SlotState {
    fn is_due(&self, generation: u64, interval: Duration) -> bool {
        self.checked.is_none_or(|checked| {
            checked.generation != generation || checked.at.elapsed() >= interval
        })
    }

    /// Records a check of the sources and returns whether to load them.
    fn needs_load(&mut self, current: Fingerprint, generation: u64) -> bool {
        let changed = self.fingerprint.as_ref() != Some(&current);
        let retry = self.failure.as_ref().is_some_and(|failure| {
            failure.generation != generation || failure.at.elapsed() >= RETRY_INTERVAL
        });
        if self
            .fingerprint
            .as_ref()
            .is_some_and(|known| known.prefix != current.prefix)
        {
            self.catalog = None;
            self.failure = None;
            self.truncated = false;
        }
        self.checked = Some(Checked {
            at: Instant::now(),
            generation,
        });
        self.fingerprint = Some(current);
        changed || retry
    }

    fn settled(&self, stale: bool) -> Settled {
        Settled {
            catalog: self.catalog.clone().unwrap_or_default(),
            problem: self.failure.as_ref().map(|failure| failure.error.clone()),
            truncated: self.truncated,
            stale,
        }
    }
}

/// What is known about a catalog once no load is running (or when serving the
/// previous catalog while a refresh finishes in the background).
#[derive(Debug)]
pub(super) struct Settled {
    pub catalog: Arc<PackageCatalog>,
    /// Why the last load was incomplete, if it was.
    pub problem: Option<QueryError>,
    /// Whether a bounded scan omitted entries from this catalog.
    pub truncated: bool,
    /// Whether a newer load is still running while this earlier catalog is served.
    pub stale: bool,
}

impl Settled {
    /// The catalog to search for a keystroke, plus whether the catalog itself is
    /// incomplete (bounded scan cap, partial load failure, or stale refresh) so
    /// callers must treat the returned matches as truncated for Tab safety.
    ///
    /// A missing tool or an empty cache means there are no packages to offer.
    /// Only a load that was cut short with nothing cached is reported as an error.
    pub(super) fn for_query(self) -> Result<(Arc<PackageCatalog>, bool), QueryError> {
        let incomplete = self.stale || self.truncated || self.problem.is_some();
        match self.problem {
            Some(error @ (QueryError::Timeout | QueryError::OutputLimit))
                if self.catalog.is_empty() =>
            {
                Err(error)
            }
            _ => Ok((self.catalog, incomplete)),
        }
    }
}

impl CatalogCache {
    pub(super) fn new(env: PackagesEnv, shared_path: SharedPath) -> Self {
        Self {
            env,
            shared_path,
            slots: Mutex::default(),
            shutdown: CancelToken::new(),
        }
    }

    /// Returns the catalog for `key`, loading or refreshing it if needed.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Cancelled`] as soon as `cancel` fires, and
    /// [`QueryError::Timeout`] when a first load takes too long. Neither stops
    /// the load.
    pub(super) fn get(
        self: &Arc<Self>,
        key: CatalogKey,
        caller: Caller,
        cancel: &CancelToken,
    ) -> Result<Settled, QueryError> {
        let slot = self.slot(key);
        let started = Instant::now();
        let interval = match caller {
            Caller::Query => self.env.recheck_interval,
            Caller::Load => Duration::ZERO,
        };
        let mut checked_here = false;
        let mut state = slot.lock();
        loop {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            let generation = self.shared_path.generation();
            if !state.loading {
                if state.is_due(
                    generation,
                    if checked_here {
                        Duration::MAX
                    } else {
                        interval
                    },
                ) {
                    checked_here = true;
                    self.check(key, &slot, &mut state)?;
                }
                if !state.loading {
                    return Ok(state.settled(false));
                }
            }
            let waited = started.elapsed();
            if caller == Caller::Query
                && waited >= REFRESH_GRACE
                && state.catalog.is_some()
                && state.checked.is_some_and(|it| it.generation == generation)
            {
                return Ok(state.settled(true));
            }
            if waited >= COLD_WAIT {
                return Err(QueryError::Timeout);
            }
            state = slot
                .loaded
                .wait_timeout(state, POLL_INTERVAL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn slot(&self, key: CatalogKey) -> Arc<Slot> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(slots.entry(key).or_default())
    }

    /// Compares the sources of `key` and starts a load if they changed.
    fn check(
        self: &Arc<Self>,
        key: CatalogKey,
        slot: &Arc<Slot>,
        state: &mut SlotState,
    ) -> Result<(), QueryError> {
        let snapshot = self.shared_path.snapshot();
        let generation = snapshot.generation();
        let fingerprint = key.fingerprint(&self.env, &snapshot);
        let prefix = fingerprint.prefix.clone();
        if !state.needs_load(fingerprint, generation) {
            return Ok(());
        }
        let cache = Arc::clone(self);
        let loading_slot = Arc::clone(slot);
        let spawned = thread::Builder::new()
            .name("zdeck-packages-load".into())
            .spawn(move || {
                let context = LoadContext {
                    cache: &cache,
                    snapshot: &snapshot,
                    prefix: prefix.as_deref(),
                };
                // Waiting queries must hear back even if a parser panics.
                let loaded = panic::catch_unwind(AssertUnwindSafe(|| key.load(&context)))
                    .unwrap_or_else(|_| {
                        Loaded::failed(QueryError::Io("package catalog load panicked".into()))
                    });
                loading_slot.finish(loaded, generation);
            });
        match spawned {
            Ok(_) => {
                state.loading = true;
                Ok(())
            }
            Err(error) => {
                // Forget the sources, so the next query tries again.
                state.fingerprint = None;
                state.checked = None;
                Err(QueryError::Io(error.to_string()))
            }
        }
    }
}
