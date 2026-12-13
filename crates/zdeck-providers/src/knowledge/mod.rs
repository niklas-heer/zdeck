//! Layered local command knowledge provider (`whatis`/man, local `tldr`, and
//! binary provenance).
//!
//! Never executes arbitrary user binaries and performs zero synchronous I/O on
//! `zdeck` startup. One low-priority background thread warms the disk-cached
//! `whatis` index so both the command completion menu and the contextual info
//! panel have real descriptions for every installed tool on the machine.

mod curated;
pub mod provenance;
pub mod shared_path;
pub mod tldr;
pub mod whatis;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;

use zdeck_core::{
    CommandInfoData, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use self::provenance::ProvenanceCache;
use self::shared_path::SharedPath;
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
    warm_started: AtomicBool,
    tldr: TldrStore,
    provenance: ProvenanceCache,
}

impl CommandKnowledgeIndex {
    /// Creates an index wired to `shared_path` and default system/XDG locations.
    ///
    /// Performs zero disk I/O and spawns no threads until [`Self::warm_background`]
    /// is called.
    #[must_use]
    pub fn new(shared_path: SharedPath, home: Option<PathBuf>) -> Arc<Self> {
        let tldr = TldrStore::discover(home.as_deref());
        Arc::new(Self {
            shared_path,
            home,
            cache_path: whatis::default_cache_path(),
            whatis: RwLock::new(SummaryMap::new()),
            warm_started: AtomicBool::new(false),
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
            warm_started: AtomicBool::new(true),
            tldr: TldrStore::with_roots(tldr_roots),
            provenance: ProvenanceCache::new(),
        })
    }

    /// Spawns one detached background thread to load the cached `whatis` TSV
    /// (or refresh it via system `apropos`). Safe to call once at startup;
    /// subsequent calls are no-ops.
    pub fn warm_background(self: &Arc<Self>) {
        if self.warm_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let index = Arc::clone(self);
        let _ = thread::Builder::new()
            .name("zdeck-knowledge".to_owned())
            .spawn(move || {
                let cancel = CancelToken::new();
                let snapshot: WhatisSnapshot =
                    whatis::load_or_refresh(index.cache_path.as_deref(), &cancel);
                if !snapshot.summaries.is_empty() {
                    let mut guard = index
                        .whatis
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    *guard = snapshot.summaries;
                }
            });
    }

    /// Returns the cached one-line summary for `command`, if known.
    ///
    /// Never blocks on I/O or subprocesses; returns `None` while the background
    /// warm-up is still in flight.
    #[must_use]
    pub fn summary(&self, command: &str) -> Option<String> {
        let guard = self
            .whatis
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.get(command).cloned()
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
    pub fn diagnose(home: Option<&std::path::Path>) -> KnowledgeDiagnostics {
        let cache_path = whatis::default_cache_path();
        let tldr = TldrStore::discover(home);
        KnowledgeDiagnostics {
            apropos_path: whatis::system_apropos_path(),
            cached_entries: whatis::cached_entry_count(cache_path.as_deref()),
            tldr_root: tldr.active_root().map(std::path::Path::to_path_buf),
        }
    }

    fn lookup_whatis_parts(
        &self,
        command: &str,
        subcommands: &[String],
    ) -> (Option<String>, Option<String>) {
        let guard = self
            .whatis
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sub_summary = subcommands
            .first()
            .and_then(|sub| guard.get(&format!("{command}-{sub}")).cloned());
        let root_summary = guard.get(command).cloned();
        drop(guard);
        (sub_summary, root_summary)
    }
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
