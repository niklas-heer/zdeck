//! Cobra `__complete` completion probe for Go CLIs without Carapace specs.
//!
//! A probe runs only on an explicit `Tab`, and only after the binary passed
//! strict `PATH` trust checks ([`trust`]) and a non-executing inspection
//! ([`detect`]) that found the Cobra markers. Inspection verdicts and recent
//! responses are cached ([`cache`]); the output is parsed by [`parse`].
//!
//! The probe runs `<canonical binary> __complete <args...> <current word>`
//! with stdin on `/dev/null`, a 300 ms budget, and a 256 KiB output cap. It
//! inherits zdeck's environment (not variables exported later in the Zsh
//! session, except for the live `PATH` of an attached [`SharedPath`]), with
//! colour, paging, prompts, and Cobra active help turned off.

pub mod cache;
pub mod detect;
pub mod parse;
pub mod trust;

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use zdeck_core::{
    Candidate, CursorContext, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use crate::knowledge::shared_path::{PathSnapshot, SharedPath};
use crate::pool::BoundedCommand;
use crate::tool_path::trusted_child_path;
use crate::{CancelToken, Provider};

use self::cache::{ResponseCache, ResponseKey, VerdictCache, VerdictKey};
pub use self::trust::CobraMode;
use self::trust::TrustedBinary;

/// Deadline for one `__complete` probe, cleanup included.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// Largest probe stdout accepted before the child is killed.
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;

/// Hidden Cobra command that prints completions.
const COMPLETE_COMMAND: &str = "__complete";

/// Variables set for every probe so it prints plain, non-interactive output.
const PROBE_ENV: &[(&str, &str)] = &[
    ("COBRA_ACTIVE_HELP", "0"),
    ("NO_COLOR", "1"),
    ("TERM", "dumb"),
    ("PAGER", "cat"),
    ("GIT_TERMINAL_PROMPT", "0"),
];

/// Settings for [`CobraProvider`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CobraConfig {
    /// Which commands may be probed.
    pub mode: CobraMode,
    /// Directory for the persisted verdicts file; `None` keeps them in memory.
    pub cache_dir: Option<PathBuf>,
    /// `PATH` used to resolve commands; `None` uses the attached
    /// [`SharedPath`], or zdeck's `PATH` per query without one.
    pub path: Option<OsString>,
    /// Deadline for one probe.
    pub timeout: Duration,
}

impl Default for CobraConfig {
    fn default() -> Self {
        Self {
            mode: CobraMode::default(),
            cache_dir: cache::default_cache_dir(),
            path: None,
            timeout: PROBE_TIMEOUT,
        }
    }
}

/// Provider asking trusted Cobra binaries for their own completions.
#[derive(Debug)]
pub struct CobraProvider {
    mode: CobraMode,
    path: Option<OsString>,
    shared_path: Option<SharedPath>,
    timeout: Duration,
    verdicts: VerdictCache,
    responses: Mutex<PathResponses>,
}

/// Probe responses recorded under one live `PATH` generation.
#[derive(Debug, Default)]
struct PathResponses {
    generation: u64,
    cache: ResponseCache,
}

impl PathResponses {
    /// Returns the cache for `generation`, emptied if `PATH` moved on since,
    /// or `None` for a query that a newer generation already overtook.
    fn for_generation(&mut self, generation: u64) -> Option<&mut ResponseCache> {
        if generation > self.generation {
            self.generation = generation;
            self.cache = ResponseCache::new();
        }
        (generation == self.generation).then_some(&mut self.cache)
    }
}

impl Default for CobraProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl CobraProvider {
    /// Creates a provider with the default [`CobraConfig`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(CobraConfig::default())
    }

    /// Creates a provider with explicit settings.
    #[must_use]
    pub fn with_config(config: CobraConfig) -> Self {
        Self {
            mode: config.mode,
            path: config.path,
            shared_path: None,
            timeout: config.timeout,
            verdicts: VerdictCache::new(config.cache_dir),
            responses: Mutex::new(PathResponses::default()),
        }
    }

    /// Resolves commands on the live `shared_path` and hands probes that
    /// `PATH`, so helpers such as `kubectl` auth plugins are found. Cached
    /// responses are dropped when it changes.
    ///
    /// An explicit [`CobraConfig::path`] still decides where commands are found.
    #[must_use]
    pub fn with_shared_path(mut self, shared_path: SharedPath) -> Self {
        self.shared_path = Some(shared_path);
        self
    }

    /// Answers a completion request.
    ///
    /// Speculative (non-`Tab`) requests and the command position return no
    /// candidates without touching the filesystem. Commands that fail a trust
    /// check, or are not Cobra binaries, also return no candidates.
    fn complete(
        &self,
        context: &CursorContext,
        cwd: &str,
        explicit: bool,
        cancel: &CancelToken,
    ) -> Result<Vec<Candidate>, QueryError> {
        if !explicit || context.word_index == 0 {
            return Ok(Vec::new());
        }
        let snapshot = self.shared_path.as_ref().map(SharedPath::snapshot);
        let generation = snapshot.as_deref().map_or(0, PathSnapshot::generation);
        let Some(binary) = self.trusted_binary(context, cwd, snapshot.as_deref()) else {
            return Ok(Vec::new());
        };
        if !self.is_cobra(&binary, cancel)? {
            return Ok(Vec::new());
        }
        let key = ResponseKey {
            path: binary.path_str.clone(),
            argv: probe_args(context),
            cwd: cwd.to_owned(),
        };
        let hit = self
            .lock_responses()
            .for_generation(generation)
            .and_then(|cache| cache.get(&key, Instant::now()));
        if let Some(hit) = hit {
            return Ok(hit);
        }
        // Refuse a binary replaced since it was checked and inspected.
        if !binary.unchanged() {
            return Ok(Vec::new());
        }
        let child_path = snapshot
            .as_deref()
            .map(|snapshot| trusted_child_path(snapshot, Some(Path::new(cwd))));
        let candidates = self.probe(
            &binary,
            &key,
            child_path.as_deref(),
            context.word_index,
            cancel,
        )?;
        if let Some(cache) = self.lock_responses().for_generation(generation) {
            cache.insert(key, candidates.clone(), Instant::now());
        }
        Ok(candidates)
    }

    /// Resolves the command word and runs every trust check on it.
    fn trusted_binary(
        &self,
        context: &CursorContext,
        cwd: &str,
        snapshot: Option<&PathSnapshot>,
    ) -> Option<TrustedBinary> {
        let command = trust::check_command_words(context).ok()?;
        if !self.mode.permits(command) {
            return None;
        }
        let cwd = Path::new(cwd);
        let uid = trust::current_uid();
        if let (None, Some(snapshot)) = (&self.path, snapshot) {
            return trust::resolve_trusted_in(command, snapshot.dirs(), cwd, uid).ok();
        }
        let path_var = self.path.clone().or_else(|| std::env::var_os("PATH"))?;
        trust::resolve_trusted(command, &path_var, cwd, uid).ok()
    }

    /// Returns the cached Cobra verdict for `binary`, scanning it on a miss.
    fn is_cobra(&self, binary: &TrustedBinary, cancel: &CancelToken) -> Result<bool, QueryError> {
        let key = VerdictKey::from(binary);
        if let Some(verdict) = self.verdicts.get(&key) {
            return Ok(verdict);
        }
        let verdict = detect::is_cobra_binary(&binary.path, cancel)?;
        self.verdicts.insert(&key, verdict);
        Ok(verdict)
    }

    /// Runs the probe and parses its output.
    fn probe(
        &self,
        binary: &TrustedBinary,
        key: &ResponseKey,
        child_path: Option<&OsStr>,
        word_index: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<Candidate>, QueryError> {
        let args: Vec<&str> = key.argv.iter().map(String::as_str).collect();
        let stdout = BoundedCommand::new(
            binary.path.as_os_str(),
            &args,
            self.timeout,
            MAX_OUTPUT_BYTES,
        )
        .cwd(Some(Path::new(&key.cwd)))
        .path(child_path)
        .env(PROBE_ENV)
        .stdout(cancel)?;
        let text =
            String::from_utf8(stdout).map_err(|err| QueryError::InvalidOutput(err.to_string()))?;
        Ok(parse::parse_cobra_output(&text, word_index)?.candidates)
    }

    fn lock_responses(&self) -> std::sync::MutexGuard<'_, PathResponses> {
        self.responses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// Builds `__complete <words after the command> <current word>`.
fn probe_args(context: &CursorContext) -> Vec<String> {
    let middle = context.words.get(1..context.word_index).unwrap_or_default();
    std::iter::once(COMPLETE_COMMAND.to_owned())
        .chain(middle.iter().cloned())
        .chain(std::iter::once(context.current_word.clone()))
        .collect()
}

impl Provider for CobraProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Cobra
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = match &request.kind {
            QueryKind::Complete {
                context,
                cwd,
                explicit,
            } if self.mode != CobraMode::Off => self
                .complete(context, cwd, *explicit, cancel)
                .map(QueryData::Candidates),
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::Cobra,
            outcome,
        }
    }
}
