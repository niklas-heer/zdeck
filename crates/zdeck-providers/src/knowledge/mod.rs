//! Layered local command knowledge provider (`whatis`/man, local `tldr`, and
//! binary provenance).
//!
//! Never executes arbitrary user binaries and performs zero synchronous I/O on
//! `zdeck` startup. One low-priority background thread warms the disk-cached
//! `whatis` index for the shell's live `$PATH` so both the command completion menu and the contextual info
//! panel have real descriptions for every installed tool on the machine.

mod curated;
pub mod provenance;
pub mod shared_path;
pub mod tldr;
pub mod whatis;

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread;

use rustix::fs::{Mode, OFlags};

use zdeck_core::{
    CommandInfoData, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use self::provenance::ProvenanceCache;
use self::shared_path::{PathSnapshot, SharedPath};
use self::tldr::TldrStore;
use self::whatis::{SummaryMap, WhatisSnapshot};
use crate::{CancelToken, Provider};

/// Maximum number of ranked examples returned by [`CommandKnowledgeIndex`] so
/// `zdeck-core` can re-rank live against typed flags while capping display to
/// [`zdeck_core::info::MAX_EXAMPLES`].
const MAX_KNOWLEDGE_EXAMPLES: usize = 6;

/// Snapshot of local command knowledge availability for `zdeck doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnowledgeDiagnostics {
    /// System `apropos` binary path, if present.
    pub apropos_path: Option<&'static str>,
    /// Number of summaries currently cached on disk, if the cache exists.
    pub cached_entries: Option<usize>,
    /// Active local `tldr` / `tealdeer` pages directory, if discovered.
    pub tldr_root: Option<PathBuf>,
}

/// Shared local knowledge index used by both [`crate::fs::PathCommandsProvider`]
/// (fast O(1) command descriptions) and [`CommandKnowledgeProvider`] (info panel).
#[derive(Debug)]
pub struct CommandKnowledgeIndex {
    shared_path: SharedPath,
    home: Option<PathBuf>,
    cache_path: Option<PathBuf>,
    whatis: RwLock<SummaryMap>,
    warm: Mutex<WarmState>,
    tldr: TldrStore,
    provenance: ProvenanceCache,
}

/// Progress of the background `whatis` warm-up.
#[derive(Debug, Default)]
struct WarmState {
    /// Set for in-memory test indexes, which never touch the system.
    disabled: bool,
    /// Whether the disk cache was read before the shell reported its `$PATH`.
    preloaded: bool,
    /// Newest [`SharedPath`] generation that was, or is being, warmed.
    requested: Option<u64>,
    /// Whether the worker thread is running. It picks up newer requests itself.
    running: bool,
}

/// Work a warm-up request has to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WarmJob {
    /// Show whatever the disk cache holds. Runs no subprocess.
    Preload,
    /// Load a cache matching the current `$PATH`, or run `apropos`.
    Refresh,
}

impl WarmState {
    /// Decides what a warm-up request for `path` has to start, if anything.
    fn claim(&mut self, path: &PathSnapshot) -> Option<WarmJob> {
        if path.is_reported() {
            return self.claim_refresh(path);
        }
        if self.disabled || self.preloaded || self.requested.is_some() {
            return None;
        }
        self.preloaded = true;
        Some(WarmJob::Preload)
    }

    fn claim_refresh(&mut self, path: &PathSnapshot) -> Option<WarmJob> {
        if self.disabled || self.requested >= Some(path.generation()) {
            return None;
        }
        self.requested = Some(path.generation());
        let start = !self.running;
        self.running = true;
        start.then_some(WarmJob::Refresh)
    }
}

impl CommandKnowledgeIndex {
    /// Creates an index wired to `shared_path` and default system/XDG locations.
    ///
    /// Performs zero disk I/O and spawns no threads until
    /// [`Self::warm_or_refresh_background`] or [`Self::warm_background`] is called.
    #[must_use]
    pub fn new(shared_path: SharedPath, home: Option<PathBuf>) -> Arc<Self> {
        let tldr = TldrStore::discover(home.as_deref());
        Arc::new(Self {
            shared_path,
            home,
            cache_path: whatis::default_cache_path(),
            whatis: RwLock::new(SummaryMap::new()),
            warm: Mutex::new(WarmState::default()),
            tldr,
            provenance: ProvenanceCache::new(),
        })
    }

    /// Creates a deterministic, in-memory index for tests (no disk or subprocesses).
    #[must_use]
    pub fn for_tests(
        shared_path: SharedPath,
        home: Option<PathBuf>,
        summaries: SummaryMap,
        tldr_roots: Vec<PathBuf>,
    ) -> Arc<Self> {
        Arc::new(Self {
            shared_path,
            home,
            cache_path: None,
            whatis: RwLock::new(summaries),
            warm: Mutex::new(WarmState {
                disabled: true,
                ..WarmState::default()
            }),
            tldr: TldrStore::with_roots(tldr_roots),
            provenance: ProvenanceCache::new(),
        })
    }

    /// Spawns one detached background thread to load the cached `whatis` TSV
    /// (or refresh it via system `apropos`) for the current `$PATH`, whether or
    /// not the shell has reported it. Later calls are no-ops.
    ///
    /// Prefer [`Self::warm_or_refresh_background`], which waits for the live
    /// `$PATH` and follows its changes.
    pub fn warm_background(self: &Arc<Self>) {
        let snapshot = self.shared_path.snapshot();
        let job = {
            let mut warm = self.lock_warm();
            if warm.requested.is_some() {
                return;
            }
            warm.claim_refresh(&snapshot)
        };
        self.spawn_warm(job);
    }

    /// Keeps the `whatis` index in step with the shell's live `$PATH`.
    ///
    /// Cheap enough to call at startup and after every shell report:
    ///
    /// - Before the first report it only shows what the disk cache holds.
    ///   `apropos` does not run yet, because its answer for `zdeck`'s startup
    ///   `$PATH` may miss most tools.
    /// - Afterwards it refreshes once per [`SharedPath`] generation. A refresh
    ///   requested while another one runs is picked up by that same thread.
    pub fn warm_or_refresh_background(self: &Arc<Self>) {
        let job = self.lock_warm().claim(&self.shared_path.snapshot());
        self.spawn_warm(job);
    }

    fn spawn_warm(self: &Arc<Self>, job: Option<WarmJob>) {
        let Some(job) = job else {
            return;
        };
        let index = Arc::clone(self);
        let spawned = thread::Builder::new()
            .name("zdeck-knowledge".to_owned())
            .spawn(move || match job {
                WarmJob::Preload => {
                    index.publish_summaries(whatis::load_stale(index.cache_path.as_deref()));
                }
                WarmJob::Refresh => index.refresh_until_current(|path| {
                    whatis::load_or_refresh(index.cache_path.as_deref(), path, &CancelToken::new())
                }),
            });
        if spawned.is_err() {
            // Let a later call try again.
            let mut warm = self.lock_warm();
            warm.requested = None;
            warm.running = false;
        }
    }

    /// Loads summaries until they match the newest requested generation.
    fn refresh_until_current(&self, mut load: impl FnMut(&PathSnapshot) -> WhatisSnapshot) {
        loop {
            let path = self.shared_path.snapshot();
            let loaded = load(&path);
            let mut warm = self.lock_warm();
            if warm.requested > Some(path.generation()) {
                continue;
            }
            // Publishing under the lock keeps a later refresh from being
            // overwritten by this one.
            self.publish_summaries(loaded);
            warm.requested = Some(path.generation());
            warm.running = false;
            drop(warm);
            return;
        }
    }

    /// Replaces the summaries unless `loaded` is empty or a stale fallback for
    /// something better.
    fn publish_summaries(&self, loaded: WhatisSnapshot) {
        let mut summaries = self.whatis.write().unwrap_or_else(PoisonError::into_inner);
        if !loaded.summaries.is_empty() && (!loaded.stale || summaries.is_empty()) {
            *summaries = loaded.summaries;
        }
    }

    fn lock_warm(&self) -> MutexGuard<'_, WarmState> {
        self.warm.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Drops cached provenance, found and missing alike, because executables in
    /// the live `$PATH` directories were added, removed, or replaced.
    pub fn invalidate_path_contents(&self) {
        self.provenance.invalidate();
    }

    /// Grows with every [`Self::invalidate_path_contents`] call.
    #[must_use]
    pub fn content_generation(&self) -> u64 {
        self.provenance.content_generation()
    }

    /// Returns the cached one-line summary for `command`, if known.
    ///
    /// Never blocks on I/O or subprocesses; returns `None` while the background
    /// warm-up is still in flight.
    #[must_use]
    pub fn summary(&self, command: &str) -> Option<String> {
        self.whatis
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(command)
            .cloned()
    }

    /// Resolves rich [`CommandInfoData`] for `command` + `subcommands` from
    /// local `tldr` pages, curated offline examples (when local pages are
    /// absent), the `whatis` index, and live `$PATH` provenance.
    #[must_use]
    pub fn lookup_info(&self, command: &str, subcommands: &[String]) -> Option<CommandInfoData> {
        self.lookup_info_with_flag(command, subcommands, None)
    }

    /// Like [`Self::lookup_info`], additionally ranking examples using an
    /// optional active `flag` token from the cursor context.
    #[must_use]
    pub fn lookup_info_with_flag(
        &self,
        command: &str,
        subcommands: &[String],
        flag: Option<&str>,
    ) -> Option<CommandInfoData> {
        let base_name = command.rsplit('/').next().unwrap_or(command);
        let tldr_lookup = if command.contains('/') {
            None
        } else {
            self.tldr
                .lookup_contextual(base_name, subcommands, flag, MAX_KNOWLEDGE_EXAMPLES)
        };
        let curated_match = if command.contains('/') {
            None
        } else {
            curated::lookup(base_name, subcommands, flag, MAX_KNOWLEDGE_EXAMPLES)
        };
        let (whatis_sub_summary, whatis_root_summary) = if command.contains('/') {
            (None, None)
        } else {
            self.lookup_whatis_parts(base_name, subcommands)
        };
        let provenance = self
            .provenance
            .lookup(command, &self.shared_path, self.home.as_deref());

        let (summary, examples) = resolve_summary_and_examples(
            tldr_lookup,
            curated_match,
            whatis_sub_summary,
            whatis_root_summary,
            provenance.as_ref(),
        );

        if summary.is_empty() && examples.is_empty() {
            return None;
        }

        let synopsis = match provenance.as_ref() {
            Some(prov) if summary != prov.display_path && subcommands.is_empty() => {
                format!("{base_name} ({})", prov.display_path)
            }
            _ => String::new(),
        };

        Some(CommandInfoData {
            synopsis,
            summary,
            active_flag: None,
            expected_arg: None,
            examples,
        })
    }

    /// Inspects system `apropos`, disk cache count, and local `tldr` roots for
    /// `zdeck doctor` without spawning subprocesses.
    #[must_use]
    pub fn diagnose(home: Option<&Path>) -> KnowledgeDiagnostics {
        let cache_path = whatis::default_cache_path();
        let tldr = TldrStore::discover(home);
        KnowledgeDiagnostics {
            apropos_path: whatis::system_apropos_path(),
            cached_entries: whatis::cached_entry_count(cache_path.as_deref()),
            tldr_root: tldr.active_root().map(Path::to_path_buf),
        }
    }

    fn lookup_whatis_parts(
        &self,
        command: &str,
        subcommands: &[String],
    ) -> (Option<String>, Option<String>) {
        let guard = self.whatis.read().unwrap_or_else(PoisonError::into_inner);
        let sub_summary = subcommands
            .first()
            .and_then(|sub| guard.get(&format!("{command}-{sub}")).cloned());
        let root_summary = guard.get(command).cloned();
        drop(guard);
        (sub_summary, root_summary)
    }
}

/// Reads a UTF-8 file of at most `max_bytes`, refusing symlinks and anything
/// that is not a regular file.
fn read_regular_file(path: &Path, max_bytes: usize) -> Option<String> {
    let limit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    // `NONBLOCK` keeps a planted FIFO from blocking the open.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(rustix::fs::open(path, flags, Mode::empty()).ok()?);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut out = String::new();
    file.take(limit).read_to_string(&mut out).ok()?;
    Some(out)
}

/// Combines local `tldr`, curated offline fallback, `whatis`, and provenance
/// while keeping exact local `tldr` pages authoritative.
fn resolve_summary_and_examples(
    tldr: Option<tldr::TldrLookup>,
    curated: Option<curated::CuratedMatch>,
    whatis_sub: Option<String>,
    whatis_root: Option<String>,
    provenance: Option<&provenance::CommandProvenance>,
) -> (String, Vec<String>) {
    let curated_sub_summary = curated
        .as_ref()
        .filter(|m| m.matched_subcommand)
        .map(|m| m.summary.to_owned());
    let curated_root_summary = curated.as_ref().map(|m| m.summary.to_owned());

    let tldr_summary = tldr.as_ref().and_then(|lookup| {
        let use_tldr_summary =
            lookup.exact_scope || lookup.matched_subcommand || curated_sub_summary.is_none();
        (use_tldr_summary && !lookup.summary.is_empty()).then(|| lookup.summary.clone())
    });

    let summary = tldr_summary
        .or(whatis_sub)
        .or(curated_sub_summary)
        .or(whatis_root)
        .or_else(|| provenance.and_then(|prov| prov.script_comment.clone()))
        .or(curated_root_summary)
        .or_else(|| provenance.map(|prov| prov.display_path.clone()))
        .unwrap_or_default();

    let examples = match (tldr, curated) {
        (Some(tldr_data), _) if tldr_data.exact_scope => tldr_data.examples,
        (Some(tldr_data), Some(curated_data))
            if !tldr_data.matched_subcommand && curated_data.matched_subcommand =>
        {
            merge_dedup_examples(
                curated_data.examples,
                tldr_data.examples,
                MAX_KNOWLEDGE_EXAMPLES,
            )
        }
        (Some(tldr_data), Some(curated_data)) if curated_data.matched_subcommand => {
            merge_dedup_examples(
                tldr_data.examples,
                curated_data.examples,
                MAX_KNOWLEDGE_EXAMPLES,
            )
        }
        (Some(tldr_data), _) => tldr_data.examples,
        (None, Some(curated_data)) => curated_data.examples,
        (None, None) => Vec::new(),
    };

    (summary, examples)
}

fn merge_dedup_examples(primary: Vec<String>, secondary: Vec<String>, limit: usize) -> Vec<String> {
    let mut out = Vec::with_capacity(limit.min(primary.len().saturating_add(secondary.len())));
    for example in primary.into_iter().chain(secondary) {
        if out.len() >= limit {
            break;
        }
        if !example.is_empty() && !out.iter().any(|existing| existing == &example) {
            out.push(example);
        }
    }
    out
}

/// Asynchronous provider serving [`QueryKind::CommandInfo`] from [`CommandKnowledgeIndex`].
#[derive(Debug, Clone)]
pub struct CommandKnowledgeProvider {
    index: Arc<CommandKnowledgeIndex>,
}

impl CommandKnowledgeProvider {
    /// Creates a provider backed by `index`.
    #[must_use]
    pub const fn new(index: Arc<CommandKnowledgeIndex>) -> Self {
        Self { index }
    }
}

impl Provider for CommandKnowledgeProvider {
    fn source_id(&self) -> SourceId {
        SourceId::CommandKnowledge
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = if cancel.is_cancelled() {
            Err(QueryError::Cancelled)
        } else {
            match &request.kind {
                QueryKind::CommandInfo {
                    command,
                    subcommands,
                    flag,
                } => Ok(QueryData::CommandInfo(self.index.lookup_info_with_flag(
                    command,
                    subcommands,
                    flag.as_deref(),
                ))),
                _ => Err(QueryError::Unavailable),
            }
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::CommandKnowledge,
            outcome,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summaries(name: &str) -> WhatisSnapshot {
        WhatisSnapshot {
            summaries: SummaryMap::from([("tool".to_owned(), name.to_owned())]),
            ..WhatisSnapshot::default()
        }
    }

    #[test]
    fn warming_waits_for_the_live_path_and_follows_it() {
        let shared = SharedPath::new();
        let mut warm = WarmState::default();
        assert_eq!(warm.claim(&shared.snapshot()), Some(WarmJob::Preload));
        assert_eq!(warm.claim(&shared.snapshot()), None);

        // The first report counts even if `$PATH` is the one we started with.
        let same = shared.snapshot().path_env().to_str().unwrap().to_owned();
        shared.update_from_shell(&same, None);
        assert_eq!(warm.claim(&shared.snapshot()), Some(WarmJob::Refresh));
        assert_eq!(warm.claim(&shared.snapshot()), None);

        // While the worker runs, it picks up the request itself.
        shared.update_from_shell("/a", None);
        assert_eq!(warm.claim(&shared.snapshot()), None);
        assert_eq!(warm.requested, Some(2));
        warm.running = false;
        assert_eq!(warm.claim(&shared.snapshot()), None);
        shared.update_from_shell("/a", Some("/man"));
        assert_eq!(warm.claim(&shared.snapshot()), Some(WarmJob::Refresh));
    }

    #[test]
    fn refresh_repeats_when_a_newer_path_was_requested_meanwhile() {
        let shared = SharedPath::new();
        shared.update_from_shell("/minimal", None);
        let index =
            CommandKnowledgeIndex::for_tests(shared.clone(), None, SummaryMap::new(), Vec::new());
        index.lock_warm().disabled = false;
        assert_eq!(
            index.lock_warm().claim(&shared.snapshot()),
            Some(WarmJob::Refresh)
        );
        let mut seen = Vec::new();
        index.refresh_until_current(|path| {
            let path_env = path.path_env().to_str().unwrap().to_owned();
            if seen.is_empty() {
                shared.update_from_shell("/homebrew", None);
                assert_eq!(index.lock_warm().claim(&shared.snapshot()), None);
            }
            seen.push(path_env.clone());
            summaries(&path_env)
        });
        assert_eq!(seen, ["/minimal", "/homebrew"]);
        assert_eq!(index.summary("tool").as_deref(), Some("/homebrew"));
        assert!(!index.lock_warm().running);
    }

    #[test]
    fn stale_summaries_never_replace_loaded_ones() {
        let shared = SharedPath::with_dirs(Vec::new());
        let index = CommandKnowledgeIndex::for_tests(shared, None, SummaryMap::new(), Vec::new());
        let stale = |name| WhatisSnapshot {
            stale: true,
            ..summaries(name)
        };
        index.publish_summaries(stale("old"));
        assert_eq!(index.summary("tool").as_deref(), Some("old"));
        index.publish_summaries(summaries("live"));
        index.publish_summaries(stale("old"));
        index.publish_summaries(WhatisSnapshot::default());
        assert_eq!(index.summary("tool").as_deref(), Some("live"));
    }
}
