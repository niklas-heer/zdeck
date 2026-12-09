//! Layered local command knowledge provider (`whatis`/man, local `tldr`, and
//! binary provenance).
//!
//! Never executes arbitrary user binaries and performs zero synchronous I/O on
//! `zdeck` startup. One low-priority background thread warms the disk-cached
//! `whatis` index so both the command completion menu and the contextual info
//! panel have real descriptions for every installed tool on the machine.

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
    /// local `tldr` pages, the `whatis` index, and live `$PATH` provenance.
    #[must_use]
    pub fn lookup_info(&self, command: &str, subcommands: &[String]) -> Option<CommandInfoData> {
        let base_name = command.rsplit('/').next().unwrap_or(command);
        let tldr_page = if command.contains('/') {
            None
        } else {
            self.tldr.lookup(base_name, subcommands)
        };
        let whatis_summary = if command.contains('/') {
            None
        } else {
            self.lookup_whatis_for_chain(base_name, subcommands)
        };
        let provenance = self
            .provenance
            .lookup(command, &self.shared_path, self.home.as_deref());

        let summary = tldr_page
            .as_ref()
            .filter(|page| !page.summary.is_empty())
            .map(|page| page.summary.clone())
            .or(whatis_summary)
            .or_else(|| {
                provenance
                    .as_ref()
                    .and_then(|prov| prov.script_comment.clone())
            })
            .or_else(|| provenance.as_ref().map(|prov| prov.display_path.clone()))
            .unwrap_or_default();

        let examples = tldr_page.map_or_else(Vec::new, |page| page.examples);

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

    fn lookup_whatis_for_chain(&self, command: &str, subcommands: &[String]) -> Option<String> {
        let guard = self
            .whatis
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(sub) = subcommands.first() {
            let hyphenated = format!("{command}-{sub}");
            if let Some(found) = guard.get(&hyphenated) {
                return Some(found.clone());
            }
        }
        guard.get(command).cloned()
    }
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
                    ..
                } => Ok(QueryData::CommandInfo(
                    self.index.lookup_info(command, subcommands),
                )),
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
