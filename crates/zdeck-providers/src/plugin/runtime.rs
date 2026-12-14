//! Compilation, `CacheEnvelope` bytecode caching, typed stepped execution,
//! sandboxed test execution, and pure Morrow config evaluation.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use morrow::{
    CacheEnvelope, CallError, CompileError, CompileLimits, CompileOptions, ConfigError,
    FuzzOptions, Instance, Limits, LinkError, Program, ReachDiff, ReachSnapshot, RenderOptions,
    RunStats, SourceSet, Step, TestReport, Trap, Vm, compile_with_sources, eval_pure_value,
    export_output_type, load_program, reach_diff, run_tests_with, source_fingerprint,
    value_to_typed_json,
};
use zdeck_core::{Candidate, CursorContext};

use crate::CancelToken;

use super::bindings;
use super::capabilities::{AuditError, CapabilityPolicy, PluginAudit, audit_program};
use super::host::{HostScope, PluginHost, dispatch_host_call};
use super::iface::{
    ZDECK_INTERFACE, ZDECK_MODULE, from_morrow_candidates, has_unsafe_chars, to_morrow_context,
};

/// Default total instruction fuel per completion invocation.
pub const DEFAULT_FUEL_LIMIT: u64 = 200_000;

/// Default peak VM heap memory per completion invocation (2 MiB).
pub const DEFAULT_MEMORY_LIMIT_BYTES: u64 = 2 * 1024 * 1024;

/// Default maximum VM call depth.
pub const DEFAULT_CALL_DEPTH: u32 = 64;

/// Default instructions executed per cooperative preemption slice.
///
/// Between slices the runtime checks [`CancelToken`] so new keystrokes preempt
/// running plugins promptly via `Instance::cancel`.
pub const DEFAULT_SLICE_FUEL: u64 = 500;

/// Default cap on candidates returned by a single plugin invocation.
pub const DEFAULT_MAX_CANDIDATES: usize = 256;

/// Export name evaluated when loading a Morrow `config.mr` file.
pub const CONFIG_EXPORT: &str = "config";

/// Resource and preemption budgets for compiling and running Morrow plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginLimits {
    /// Bounds enforced by the Morrow compiler.
    pub compile: CompileLimits,
    /// Fuel, heap memory, and call-depth bounds enforced by the Morrow VM.
    pub vm: Limits,
    /// Fuel executed per cooperative preemption slice in stepped mode.
    pub slice_fuel: u64,
    /// Maximum candidates decoded from one plugin call.
    pub max_candidates: usize,
}

impl Default for PluginLimits {
    fn default() -> Self {
        Self {
            compile: CompileLimits::default(),
            vm: Limits {
                fuel: DEFAULT_FUEL_LIMIT,
                memory_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
                call_depth: DEFAULT_CALL_DEPTH,
            },
            slice_fuel: DEFAULT_SLICE_FUEL,
            max_candidates: DEFAULT_MAX_CANDIDATES,
        }
    }
}

/// Structured failure while compiling, loading, or auditing a Morrow plugin.
#[derive(Debug, Clone)]
pub enum PluginLoadError {
    /// Could not read the plugin file from disk.
    Io {
        /// File path that failed.
        path: PathBuf,
        /// OS error description.
        message: String,
    },
    /// Self-contained Morrow compilation error carrying diagnostics and augmented `SourceSet`.
    Compile(CompileError),
    /// An embedded test failed in a watched source plugin.
    SelfTest,
    /// Invalid or corrupt `.mrb` bytecode image.
    Decode(String),
    /// Static contract or capability policy failure.
    Audit(AuditError),
    /// Linker failed to bind an extern declared by the program.
    Link(LinkError),
}

impl PluginLoadError {
    /// Formats compiler diagnostics using Morrow's canonical JSON format (`schema_version: 1`).
    #[must_use]
    pub fn diagnostics_json(&self) -> Option<String> {
        match self {
            Self::Compile(err) => Some(err.to_json()),
            _ => None,
        }
    }

    /// Formats a rich multi-span human diagnostic using `CompileError::render`,
    /// with optional ANSI color codes.
    #[must_use]
    pub fn render_human(&self, color: bool) -> String {
        match self {
            Self::Io { path, message } => format!("failed to read {}: {message}", path.display()),
            Self::Compile(err) => err.render(RenderOptions { color }).trim_end().to_owned(),
            Self::SelfTest => "plugin self-test failed".to_owned(),
            Self::Decode(message) => format!("invalid Morrow bytecode: {message}"),
            Self::Audit(err) => err.to_string(),
            Self::Link(err) => err.to_string(),
        }
    }

    /// Formats a plain (non-colored) human diagnostic message.
    #[must_use]
    pub fn human_message(&self) -> String {
        self.render_human(false)
    }
}

impl fmt::Display for PluginLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.human_message())
    }
}

impl std::error::Error for PluginLoadError {}

/// Outcome of running a single loaded plugin for a completion query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRunOutcome {
    /// Decoded candidates from `complete`.
    pub candidates: Vec<Candidate>,
    /// VM fuel and peak memory statistics.
    pub stats: RunStats,
    /// Number of cooperative VM slices executed before completion.
    pub slices: u64,
    /// Number of deferred host calls serviced during the run.
    pub host_calls: u64,
}

/// Undecoded result of one stepped `complete` call.
struct RawRun {
    rows: Vec<bindings::Candidate>,
    stats: RunStats,
    slices: u64,
    host_calls: u64,
}

/// Failure modes when invoking a loaded plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginRunError {
    /// Preempted cleanly via [`CancelToken`] and `Instance::cancel`.
    Cancelled,
    /// VM trapped cleanly (for example `OutOfFuel`, `OutOfMemory`, `CallDepthExceeded`, `HostError`).
    Trap(Trap),
    /// Export disappeared or host call failed outside a trap.
    Call(CallError),
    /// Return value failed typed `List<zdeck.Candidate>` decoding.
    Decode(String),
}

impl PluginRunError {
    /// Formats a runtime error, using `Trap::render` (source snippet, stack
    /// frames, limits, and `TrapKind::help`) for VM traps.
    #[must_use]
    pub fn render_human(&self, sources: Option<&SourceSet>, color: bool) -> String {
        match self {
            Self::Trap(trap) => trap
                .render(sources, RenderOptions { color })
                .trim_end()
                .to_owned(),
            other => other.to_string(),
        }
    }
}

impl fmt::Display for PluginRunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("plugin execution cancelled"),
            Self::Trap(trap) => write!(f, "plugin trapped: {trap}"),
            Self::Call(err) => write!(f, "plugin call failed: {err}"),
            Self::Decode(msg) => write!(f, "invalid plugin output: {msg}"),
        }
    }
}

impl std::error::Error for PluginRunError {}

/// A compiled, statically audited, linked Morrow completer plugin ready for fast stepped calls.
pub struct LoadedPlugin {
    name: String,
    path: Option<PathBuf>,
    sources: Option<SourceSet>,
    source_fingerprint: Option<[u8; 32]>,
    from_cache: bool,
    audit: PluginAudit,
    instance: Instance<()>,
}

impl fmt::Debug for LoadedPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedPlugin")
            .field("name", &self.name)
            .field("path", &self.path)
            .field("from_cache", &self.from_cache)
            .field("sha256", &self.audit.sha256)
            .field("may_call", &self.audit.may_call)
            .field("commands", &self.audit.commands)
            .finish_non_exhaustive()
    }
}

impl LoadedPlugin {
    /// Compiles, audits, and links a Morrow plugin from `.mr` source text.
    ///
    /// # Errors
    ///
    /// Returns [`PluginLoadError`] on syntax, type, contract/capability audit, or linking failure.
    pub fn from_source(
        name: impl Into<String>,
        source: &str,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
    ) -> Result<Self, PluginLoadError> {
        let name = name.into();
        let (program, sources) =
            compile_plugin_source(&name, source, None, &limits.compile, false)?;
        Self::from_program(name, None, Some(sources), None, false, &program, policy)
    }

    /// Loads, validates, audits, and links a precompiled `.mrb` bytecode plugin.
    ///
    /// # Errors
    ///
    /// Returns [`PluginLoadError`] on invalid bytecode, audit failure, or linking failure.
    pub fn from_bytecode(
        name: impl Into<String>,
        bytes: &[u8],
        policy: &CapabilityPolicy,
    ) -> Result<Self, PluginLoadError> {
        let name = name.into();
        let program =
            load_program(bytes).map_err(|err| PluginLoadError::Decode(err.to_string()))?;
        Self::from_program(name, None, None, None, false, &program, policy)
    }

    /// Loads a `.mr` or `.mrb` plugin file from disk without disk caching.
    ///
    /// # Errors
    ///
    /// Returns [`PluginLoadError`] if the file cannot be read, compiled, decoded, audited, or linked.
    pub fn from_file(
        path: &Path,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
    ) -> Result<Self, PluginLoadError> {
        Self::from_file_cached(path, None, policy, limits)
    }

    /// Loads a `.mr` or `.mrb` plugin file from disk, optionally reusing and
    /// populating a `CacheEnvelope` bytecode cache under `cache_dir`.
    ///
    /// The cache key is keyed by `morrow::source_fingerprint(&sources, name)`
    /// (covering Morrow version, MRBC version, `zdeck.mr` interface source, and
    /// plugin source). Stale, corrupt, or unreadable cache files silently fall
    /// back to recompiling from `.mr`.
    ///
    /// # Errors
    ///
    /// Returns [`PluginLoadError`] if the file cannot be read, compiled, decoded, audited, or linked.
    pub fn from_file_cached(
        path: &Path,
        cache_dir: Option<&Path>,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
    ) -> Result<Self, PluginLoadError> {
        Self::load_file(path, cache_dir, policy, limits, false)
    }

    pub(super) fn load_file(
        path: &Path,
        cache_dir: Option<&Path>,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
        check_tests: bool,
    ) -> Result<Self, PluginLoadError> {
        let name = plugin_module_name(path);
        let is_bytecode = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mrb"));
        let mut loaded = if is_bytecode {
            let bytes = fs::read(path).map_err(|err| PluginLoadError::Io {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;
            Self::from_bytecode(name, &bytes, policy)?
        } else {
            let source = fs::read_to_string(path).map_err(|err| PluginLoadError::Io {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;
            let cache_path = cache_dir.map(|dir| dir.join(format!("{name}.mrbc")));
            let plugin = Self::from_source_cached(
                name.clone(),
                &source,
                Some(path),
                cache_path.as_deref(),
                policy,
                limits,
            )?;
            // Test exactly the bytes we audited, including on a cache hit.
            if check_tests
                && !test_plugin_source_with_origin(&name, &source, Some(path), limits)?
                    .report
                    .all_passed()
            {
                return Err(PluginLoadError::SelfTest);
            }
            plugin
        };
        loaded.path = Some(path.to_path_buf());
        Ok(loaded)
    }

    /// Compiles, audits, and links already-read `.mr` source text, reusing and
    /// populating a `CacheEnvelope` bytecode cache at the explicit `cache_file`.
    ///
    /// `origin` is only a display path for diagnostics: the file is never
    /// reopened, so callers that hashed `source` can rely on the compiled
    /// program matching exactly those bytes. A stale or corrupt cache entry
    /// silently falls back to recompiling, because the envelope fingerprint
    /// covers the Morrow version, the `zdeck.mr` interface, and the source.
    ///
    /// # Errors
    ///
    /// Returns [`PluginLoadError`] on syntax, type, contract/capability audit, or linking failure.
    pub fn from_source_cached(
        name: impl Into<String>,
        source: &str,
        origin: Option<&Path>,
        cache_file: Option<&Path>,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
    ) -> Result<Self, PluginLoadError> {
        let name = name.into();
        let sources = build_plugin_sources(&name, source, origin)?;
        let fingerprint = source_fingerprint(&sources, &name);
        let origin = origin.map(Path::to_path_buf);
        if let Some(cached_file) = cache_file
            && let Ok(bytes) = fs::read(cached_file)
            && let Ok(program) = CacheEnvelope::decode(&bytes, fingerprint)
        {
            return Self::from_program(
                name,
                origin,
                Some(sources),
                Some(fingerprint),
                true,
                &program,
                policy,
            );
        }
        let options = CompileOptions {
            limits: limits.compile,
            include_tests: false,
        };
        let (program, compiled_sources) =
            compile_with_sources(&sources, &name, &options).map_err(PluginLoadError::Compile)?;
        let loaded = Self::from_program(
            name,
            origin,
            Some(compiled_sources),
            Some(fingerprint),
            false,
            &program,
            policy,
        )?;
        if let Some(cached_file) = cache_file {
            let encoded = CacheEnvelope::encode(&program, fingerprint);
            write_cache_atomic(cached_file, &encoded);
        }
        Ok(loaded)
    }

    /// Writes a fingerprinted `CacheEnvelope` for this plugin to `cache_file`,
    /// if the plugin was compiled from `.mr` source.
    pub fn write_cache(&self, cache_file: &Path) {
        if let Some(fingerprint) = self.source_fingerprint {
            let encoded = CacheEnvelope::encode(self.instance.program(), fingerprint);
            write_cache_atomic(cache_file, &encoded);
        }
    }

    fn from_program(
        name: String,
        path: Option<PathBuf>,
        sources: Option<SourceSet>,
        source_fingerprint: Option<[u8; 32]>,
        from_cache: bool,
        program: &Arc<Program>,
        policy: &CapabilityPolicy,
    ) -> Result<Self, PluginLoadError> {
        let audit = audit_program(program, policy).map_err(PluginLoadError::Audit)?;
        let instance = bindings::instantiate_deferred::<()>(program).map_err(|err| match err {
            bindings::BindError::Verify(verify) => {
                PluginLoadError::Audit(AuditError::Contract(verify))
            }
            bindings::BindError::Link(link) => PluginLoadError::Link(link),
        })?;
        Ok(Self {
            name,
            path,
            sources,
            source_fingerprint,
            from_cache,
            audit,
            instance,
        })
    }

    /// Plugin module name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Source file path, if loaded from disk.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Whether this plugin was loaded from a valid `CacheEnvelope` hit rather than freshly compiled.
    #[must_use]
    pub const fn from_cache(&self) -> bool {
        self.from_cache
    }

    /// Augmented [`SourceSet`] retained for rich trap rendering, if loaded from `.mr` source.
    #[must_use]
    pub const fn sources(&self) -> Option<&SourceSet> {
        self.sources.as_ref()
    }

    /// Static audit manifest (`sha256`, `may_call`, `capabilities`, `commands`, `schema_json`).
    #[must_use]
    pub const fn audit(&self) -> &PluginAudit {
        &self.audit
    }

    /// Returns a serializable Morrow `v0.8` [`ReachSnapshot`] of this compiled plugin.
    #[must_use]
    pub fn reach_snapshot(&self) -> ReachSnapshot {
        ReachSnapshot::from_program(self.instance.program())
    }

    /// Static `pub const COMMANDS: List<String>` routing list, if declared by this plugin.
    #[must_use]
    pub fn commands(&self) -> Option<&[String]> {
        self.audit.commands.as_deref()
    }

    /// Validated `pub const TASK_PREFIX` words, if this plugin opts into
    /// `Alt-T` project task discovery.
    #[must_use]
    pub fn task_prefix(&self) -> Option<&[String]> {
        self.audit.task_prefix.as_deref()
    }

    /// Returns `true` if this plugin should run for `command`.
    ///
    /// Plugins without `pub const COMMANDS` always match (`true`) for backward
    /// compatibility; plugins declaring `COMMANDS` only match listed commands.
    #[must_use]
    pub fn matches_command(&self, command: Option<&str>) -> bool {
        let Some(allowed) = self.commands() else {
            return true;
        };
        command.is_some_and(|cmd| allowed.iter().any(|entry| entry == cmd))
    }

    /// Underlying verified Morrow [`Program`].
    #[must_use]
    pub fn program(&self) -> &Program {
        self.instance.program()
    }

    /// Runs `complete(ctx)` using cooperative stepped execution (`start_complete` /
    /// `resume` / `decode_pending_call` / `provide` / `cancel`).
    ///
    /// Checks `cancel` before starting, between every fuel slice, and before/after
    /// every deferred host capability call. Cancelling releases VM state immediately.
    ///
    /// # Errors
    ///
    /// Returns [`PluginRunError`] on cancellation, VM trap, or invalid return value.
    pub fn run_complete(
        &self,
        context: &CursorContext,
        cwd: &str,
        host: &dyn PluginHost,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
        cancel: &CancelToken,
    ) -> Result<PluginRunOutcome, PluginRunError> {
        let raw = self.run_rows(context, cwd, host, policy, limits, cancel)?;
        Ok(PluginRunOutcome {
            candidates: from_morrow_candidates(raw.rows, limits.max_candidates),
            stats: raw.stats,
            slices: raw.slices,
            host_calls: raw.host_calls,
        })
    }

    /// Runs `complete(ctx)` like [`Self::run_complete`] but keeps the raw,
    /// unescaped rows, including the X-Ray-only `script` field, for task
    /// discovery. Unsafe or empty values are dropped and at most
    /// `limits.max_candidates` rows are returned. The caller owns redaction.
    pub(crate) fn run_task_rows(
        &self,
        context: &CursorContext,
        cwd: &str,
        host: &dyn PluginHost,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
        cancel: &CancelToken,
    ) -> Result<Vec<bindings::Candidate>, PluginRunError> {
        let raw = self.run_rows(context, cwd, host, policy, limits, cancel)?;
        Ok(raw
            .rows
            .into_iter()
            .filter(|row| !row.value.is_empty() && !has_unsafe_chars(&row.value))
            .take(limits.max_candidates)
            .collect())
    }

    fn run_rows(
        &self,
        context: &CursorContext,
        cwd: &str,
        host: &dyn PluginHost,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
        cancel: &CancelToken,
    ) -> Result<RawRun, PluginRunError> {
        if cancel.is_cancelled() {
            return Err(PluginRunError::Cancelled);
        }

        let mut vm = Vm::new();
        let ctx = to_morrow_context(context, cwd);
        bindings::start_complete(&self.instance, &mut vm, ctx, limits.vm)
            .map_err(map_invoke_error)?;

        let slice_fuel = limits.slice_fuel.max(1);
        let mut slices: u64 = 0;
        let mut host_calls: u64 = 0;

        loop {
            if cancel.is_cancelled() {
                self.instance.cancel(&mut vm);
                return Err(PluginRunError::Cancelled);
            }

            let step = match self.instance.resume(&mut vm, &mut (), slice_fuel) {
                Ok(step) => step,
                Err(err) => {
                    self.instance.cancel(&mut vm);
                    return Err(map_call_error(err));
                }
            };
            slices = slices.saturating_add(1);

            match step {
                Step::Done(outcome) => {
                    let rows = bindings::decode_complete_return(&outcome.value)
                        .map_err(|err| PluginRunError::Decode(err.message))?;
                    return Ok(RawRun {
                        rows,
                        stats: outcome.stats,
                        slices,
                        host_calls,
                    });
                }
                Step::Yielded => {}
                Step::HostCall(pending) => {
                    if cancel.is_cancelled() {
                        self.instance.cancel(&mut vm);
                        return Err(PluginRunError::Cancelled);
                    }
                    let scope = HostScope {
                        cwd,
                        allowed_reads: (policy.require_declared_reads
                            || !self.audit.reads.is_empty())
                        .then_some(self.audit.reads.as_slice()),
                    };
                    let reply = match bindings::decode_pending_call(&self.instance, &pending) {
                        Ok(call) => dispatch_host_call(host, policy, scope, call, cancel),
                        Err(err) => super::host::HostCallReply {
                            value: Err(morrow::HostError::new(err.message)),
                            fuel: 0,
                        },
                    };
                    host_calls = host_calls.saturating_add(1);
                    if cancel.is_cancelled() {
                        self.instance.cancel(&mut vm);
                        return Err(PluginRunError::Cancelled);
                    }
                    if let Err(err) = self.instance.provide(&mut vm, reply.value, reply.fuel) {
                        self.instance.cancel(&mut vm);
                        return Err(map_call_error(err));
                    }
                }
            }
        }
    }
}

/// Evaluates a pure Morrow config file (`pub fn config() -> ...` or `Result<..., String>`)
/// and materializes its return value as canonical typed JSON suitable for deserializing
/// into `zdeck`'s `FileConfig`.
///
/// Purity is enforced statically via `morrow::eval_pure_value` before executing a single
/// VM instruction, so a `config.mr` file can never reach any host extern.
///
/// # Errors
///
/// Returns a rendered human-readable error message (with source snippets on compile
/// errors and traps) when the script fails to compile, is impure, traps, or returns
/// `Result::Err`.
pub fn eval_config_json(source: &str, origin: Option<&Path>) -> Result<String, String> {
    let name = origin.map_or_else(|| String::from("config"), plugin_module_name);
    let mut sources = SourceSet::new();
    let added = if let Some(path) = origin {
        sources.add_with_origin(&name, source, path.display().to_string())
    } else {
        sources.add(&name, source)
    };
    added.map_err(|err| err.to_string())?;

    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests: false,
    };
    let (program, compiled) = compile_with_sources(&sources, &name, &options)
        .map_err(|err| err.render(RenderOptions::plain()).trim_end().to_owned())?;

    let limits = Limits {
        fuel: DEFAULT_FUEL_LIMIT,
        memory_bytes: DEFAULT_MEMORY_LIMIT_BYTES,
        call_depth: DEFAULT_CALL_DEPTH,
    };
    let outcome = eval_pure_value(&program, CONFIG_EXPORT, &[], limits).map_err(|err| {
        err.render(Some(&compiled), RenderOptions::plain())
            .trim_end()
            .to_owned()
    })?;
    let ty = export_output_type(&program, CONFIG_EXPORT).ok_or_else(|| {
        ConfigError::ExportNotFound(CONFIG_EXPORT.to_owned())
            .render(Some(&compiled), RenderOptions::plain())
            .trim_end()
            .to_owned()
    })?;
    value_to_typed_json(&program, &ty, &outcome.value).map_err(|err| {
        err.render(Some(&compiled), RenderOptions::plain())
            .trim_end()
            .to_owned()
    })
}

/// Checks a `.mr` plugin source (syntax, types, `test` blocks, contract, and capability audit).
///
/// # Errors
///
/// Returns [`PluginLoadError`] if compilation or capability auditing fails.
pub fn check_plugin_source(
    name: &str,
    source: &str,
    policy: &CapabilityPolicy,
    limits: &PluginLimits,
) -> Result<PluginAudit, PluginLoadError> {
    check_plugin_source_with_origin(name, source, None, policy, limits)
}

/// Same as [`check_plugin_source`], recording `origin` as the display path in diagnostics.
///
/// # Errors
///
/// Returns [`PluginLoadError`] if compilation or capability auditing fails.
pub fn check_plugin_source_with_origin(
    name: &str,
    source: &str,
    origin: Option<&Path>,
    policy: &CapabilityPolicy,
    limits: &PluginLimits,
) -> Result<PluginAudit, PluginLoadError> {
    let (program, _) = compile_plugin_source(name, source, origin, &limits.compile, true)?;
    audit_program(&program, policy).map_err(PluginLoadError::Audit)
}

/// Result of compiling and running a `.mr` plugin's sandboxed `test` suite,
/// retaining the augmented [`SourceSet`] for rich trap rendering.
#[derive(Debug, Clone)]
pub struct PluginTestRun {
    /// Test pass/fail counts and per-case results.
    pub report: TestReport,
    /// Augmented `SourceSet` (including `std.*`) for [`Trap::render`].
    pub sources: SourceSet,
}

impl PluginTestRun {
    /// Renders a failing case's [`Trap`] with source snippets, stack frames, and help text.
    #[must_use]
    pub fn render_trap(&self, trap: &Trap, color: bool) -> String {
        trap.render(Some(&self.sources), RenderOptions { color })
            .trim_end()
            .to_owned()
    }
}

/// Compiles a `.mr` plugin with `include_tests: true` and runs all sandboxed
/// `test "..." { mock ... }` blocks via `morrow::run_tests`.
///
/// # Errors
///
/// Returns [`PluginLoadError`] if compilation fails.
pub fn test_plugin_source(
    name: &str,
    source: &str,
    limits: &PluginLimits,
) -> Result<TestReport, PluginLoadError> {
    test_plugin_source_with_origin(name, source, None, limits).map(|run| run.report)
}

/// Same as [`test_plugin_source`], recording `origin` as the display path and
/// returning the augmented [`SourceSet`] for rich trap rendering.
///
/// # Errors
///
/// Returns [`PluginLoadError`] if compilation fails.
pub fn test_plugin_source_with_origin(
    name: &str,
    source: &str,
    origin: Option<&Path>,
    limits: &PluginLimits,
) -> Result<PluginTestRun, PluginLoadError> {
    test_plugin_source_with_options(name, source, origin, limits, &FuzzOptions::sample())
}

/// Compiles a `.mr` plugin with `include_tests: true` and runs all sandboxed
/// unit and property tests under `fuzz` options via `morrow::run_tests_with`.
///
/// # Errors
///
/// Returns [`PluginLoadError`] if compilation fails.
pub fn test_plugin_source_with_options(
    name: &str,
    source: &str,
    origin: Option<&Path>,
    limits: &PluginLimits,
    fuzz: &FuzzOptions,
) -> Result<PluginTestRun, PluginLoadError> {
    let (program, sources) = compile_plugin_source(name, source, origin, &limits.compile, true)?;
    let report = run_tests_with(&program, limits.vm, fuzz);
    Ok(PluginTestRun { report, sources })
}

/// Builds a static [`ReachSnapshot`] from a `.mr` source file, a `.mrb`
/// bytecode image, or a saved `morrow reach --json` snapshot file.
///
/// # Errors
///
/// Returns [`PluginLoadError`] if reading, compiling, or parsing fails.
pub fn snapshot_plugin_file(
    path: &Path,
    limits: &PluginLimits,
) -> Result<ReachSnapshot, PluginLoadError> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if ext == "json" {
        let text = fs::read_to_string(path).map_err(|err| PluginLoadError::Io {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;
        return ReachSnapshot::from_json(&text).map_err(PluginLoadError::Decode);
    }
    if ext == "mrb" {
        let bytes = fs::read(path).map_err(|err| PluginLoadError::Io {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;
        let program =
            load_program(&bytes).map_err(|err| PluginLoadError::Decode(err.to_string()))?;
        return Ok(ReachSnapshot::from_program(&program));
    }
    let source = fs::read_to_string(path).map_err(|err| PluginLoadError::Io {
        path: path.to_path_buf(),
        message: err.to_string(),
    })?;
    let name = plugin_module_name(path);
    let (program, _) = compile_plugin_source(&name, &source, Some(path), &limits.compile, false)?;
    Ok(ReachSnapshot::from_program(&program))
}

/// Compares static capability reachability of `complete` between `old` and `new`
/// (each may be `.mr`, `.mrb`, or a `morrow reach --json` snapshot).
///
/// # Errors
///
/// Returns [`PluginLoadError`] if either side cannot be loaded or compiled.
pub fn diff_plugin_files(
    old: &Path,
    new: &Path,
    limits: &PluginLimits,
) -> Result<ReachDiff, PluginLoadError> {
    let old_snap = snapshot_plugin_file(old, limits)?;
    let new_snap = snapshot_plugin_file(new, limits)?;
    Ok(reach_diff(
        &old_snap,
        &new_snap,
        Some(super::iface::COMPLETE_EXPORT),
    ))
}

fn build_plugin_sources(
    name: &str,
    source: &str,
    origin: Option<&Path>,
) -> Result<SourceSet, PluginLoadError> {
    let mut sources = SourceSet::new();
    sources
        .add(ZDECK_MODULE, ZDECK_INTERFACE)
        .map_err(|err| PluginLoadError::Decode(err.to_string()))?;
    let added = if let Some(path) = origin {
        sources.add_with_origin(name, source, path.display().to_string())
    } else {
        sources.add(name, source)
    };
    added.map_err(|err| PluginLoadError::Io {
        path: origin.map_or_else(|| PathBuf::from(name), Path::to_path_buf),
        message: err.to_string(),
    })?;
    Ok(sources)
}

fn compile_plugin_source(
    name: &str,
    source: &str,
    origin: Option<&Path>,
    limits: &CompileLimits,
    include_tests: bool,
) -> Result<(Arc<Program>, SourceSet), PluginLoadError> {
    let sources = build_plugin_sources(name, source, origin)?;
    let options = CompileOptions {
        limits: *limits,
        include_tests,
    };
    compile_with_sources(&sources, name, &options).map_err(PluginLoadError::Compile)
}

/// Best-effort atomic write of a compiled `CacheEnvelope` to disk.
fn write_cache_atomic(path: &Path, bytes: &[u8]) {
    let Some(parent) = path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let tmp = path.with_extension(format!("mrbc.tmp.{}", std::process::id()));
    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

fn map_call_error(err: CallError) -> PluginRunError {
    match err {
        CallError::Trap(trap) => PluginRunError::Trap(trap),
        other @ CallError::ExportNotFound(_) => PluginRunError::Call(other),
    }
}

fn map_invoke_error(err: bindings::InvokeError) -> PluginRunError {
    match err {
        bindings::InvokeError::Convert(conv) => PluginRunError::Decode(conv.message),
        bindings::InvokeError::Call(call) => map_call_error(call),
    }
}

/// Derives a valid Morrow module identifier from a plugin filename.
#[must_use]
pub fn plugin_module_name(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("plugin");
    let mut ident = String::with_capacity(stem.len());
    for (idx, ch) in stem.chars().enumerate() {
        let valid = if idx == 0 {
            ch.is_ascii_alphabetic() || ch == '_'
        } else {
            ch.is_ascii_alphanumeric() || ch == '_'
        };
        if valid {
            ident.push(ch);
        } else {
            ident.push('_');
        }
    }
    if ident.is_empty() || ident == ZDECK_MODULE || ident == "std" {
        String::from("plugin")
    } else {
        ident
    }
}
