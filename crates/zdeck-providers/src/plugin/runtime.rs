//! Compilation, linking, stepped preemptible execution, and sandboxed test
//! execution for Morrow completer plugins.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use morrow::{
    CallError, CompileLimits, CompileOptions, Diagnostic, Instance, Limits, LinkError, Linker,
    Program, RunStats, SourceSet, Step, TestReport, Trap, Vm, compile_with_options,
    diagnostics_to_json, load_program, run_tests,
};
use zdeck_core::{Candidate, CursorContext};

use crate::CancelToken;

use super::capabilities::{AuditError, CapabilityPolicy, PluginAudit, audit_program};
use super::host::{PluginHost, dispatch_host_call};
use super::iface::{
    COMPLETE_EXPORT, ZDECK_INTERFACE, ZDECK_MODULE, candidates_from_host_value,
    context_to_host_value,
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
    /// Morrow syntax or type diagnostics while compiling `.mr` source.
    Compile {
        /// Plugin source text (used to render line/column JSON diagnostics).
        source_name: String,
        /// Original plugin source.
        source_text: String,
        /// Compiler diagnostics in deterministic order.
        diagnostics: Vec<Diagnostic>,
    },
    /// Invalid or corrupt `.mrb` bytecode image.
    Decode(String),
    /// Static interface or capability policy failure.
    Audit(AuditError),
    /// Linker failed to bind an extern declared by the program.
    Link(LinkError),
}

impl PluginLoadError {
    /// Formats compiler diagnostics using Morrow's canonical JSON format when applicable.
    #[must_use]
    pub fn diagnostics_json(&self) -> Option<String> {
        let Self::Compile {
            source_name,
            source_text,
            diagnostics,
        } = self
        else {
            return None;
        };
        let sources = build_source_set(source_name, source_text).ok()?;
        Some(diagnostics_to_json(diagnostics, Some(&sources)))
    }

    /// Formats a readable human diagnostic message with line/column locations.
    #[must_use]
    pub fn human_message(&self) -> String {
        match self {
            Self::Io { path, message } => format!("failed to read {}: {message}", path.display()),
            Self::Compile {
                source_name,
                source_text,
                diagnostics,
            } => {
                let sources = build_source_set(source_name, source_text).ok();
                let mut lines = Vec::with_capacity(diagnostics.len());
                for diag in diagnostics {
                    let loc = sources
                        .as_ref()
                        .and_then(|set| set.get_by_id(diag.span.source))
                        .map_or_else(
                            || source_name.clone(),
                            |file| {
                                let (line, col) = line_col(&file.text, diag.span.start);
                                format!("{}:{line}:{col}", file.name)
                            },
                        );
                    lines.push(format!("{loc}: error[{}]: {}", diag.code, diag.message));
                }
                lines.join("\n")
            }
            Self::Decode(message) => format!("invalid Morrow bytecode: {message}"),
            Self::Audit(err) => err.to_string(),
            Self::Link(err) => err.to_string(),
        }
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

/// Failure modes when invoking a loaded plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginRunError {
    /// Preempted cleanly via [`CancelToken`] and `Instance::cancel`.
    Cancelled,
    /// VM trapped cleanly (for example `OutOfFuel`, `OutOfMemory`, `CallDepthExceeded`, `HostError`).
    Trap(Trap),
    /// Export disappeared or host call failed outside a trap.
    Call(CallError),
    /// Return value failed `List<zdeck.Candidate>` decoding.
    Decode(String),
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
    audit: PluginAudit,
    instance: Instance<()>,
}

impl fmt::Debug for LoadedPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedPlugin")
            .field("name", &self.name)
            .field("path", &self.path)
            .field("sha256", &self.audit.sha256)
            .field("may_call", &self.audit.may_call)
            .finish_non_exhaustive()
    }
}

impl LoadedPlugin {
    /// Compiles, audits, and links a Morrow plugin from `.mr` source text.
    ///
    /// # Errors
    ///
    /// Returns [`PluginLoadError`] on syntax, type, capability audit, or linking failure.
    pub fn from_source(
        name: impl Into<String>,
        source: &str,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
    ) -> Result<Self, PluginLoadError> {
        let name = name.into();
        let program = compile_plugin_source(&name, source, &limits.compile, false)?;
        Self::from_program(name, None, &program, policy)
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
        Self::from_program(name, None, &program, policy)
    }

    /// Loads a `.mr` or `.mrb` plugin file from disk.
    ///
    /// # Errors
    ///
    /// Returns [`PluginLoadError`] if the file cannot be read, compiled, decoded, audited, or linked.
    pub fn from_file(
        path: &Path,
        policy: &CapabilityPolicy,
        limits: &PluginLimits,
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
            Self::from_source(name, &source, policy, limits)?
        };
        loaded.path = Some(path.to_path_buf());
        Ok(loaded)
    }

    fn from_program(
        name: String,
        path: Option<PathBuf>,
        program: &Arc<Program>,
        policy: &CapabilityPolicy,
    ) -> Result<Self, PluginLoadError> {
        let audit = audit_program(program, policy).map_err(PluginLoadError::Audit)?;
        let instance = link_deferred(program).map_err(PluginLoadError::Link)?;
        Ok(Self {
            name,
            path,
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

    /// Static audit manifest (`sha256`, `may_call`, `schema_json`).
    #[must_use]
    pub const fn audit(&self) -> &PluginAudit {
        &self.audit
    }

    /// Underlying verified Morrow [`Program`].
    #[must_use]
    pub fn program(&self) -> &Program {
        self.instance.program()
    }

    /// Runs `complete(ctx)` using cooperative stepped execution (`start`/`resume`/`provide`/`cancel`).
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
        if cancel.is_cancelled() {
            return Err(PluginRunError::Cancelled);
        }

        let mut vm = Vm::new();
        let arg = context_to_host_value(context, cwd);
        self.instance
            .start(&mut vm, COMPLETE_EXPORT, &[arg], limits.vm)
            .map_err(map_call_error)?;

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
                    let candidates =
                        candidates_from_host_value(&outcome.value, limits.max_candidates)
                            .map_err(|err| PluginRunError::Decode(err.message))?;
                    return Ok(PluginRunOutcome {
                        candidates,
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
                    let extern_name = self
                        .instance
                        .extern_name(pending.extern_idx)
                        .unwrap_or("<unknown>");
                    let reply =
                        dispatch_host_call(host, policy, extern_name, &pending.args, cancel);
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

/// Checks a `.mr` plugin source (syntax, types, `test` blocks, and capability audit).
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
    let program = compile_plugin_source(name, source, &limits.compile, true)?;
    audit_program(&program, policy).map_err(PluginLoadError::Audit)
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
    let program = compile_plugin_source(name, source, &limits.compile, true)?;
    Ok(run_tests(&program, limits.vm))
}

/// Builds a `SourceSet` containing the embedded `zdeck` host interface and the plugin module.
fn build_source_set(name: &str, source: &str) -> Result<SourceSet, PluginLoadError> {
    let mut sources = SourceSet::new();
    sources
        .add(ZDECK_MODULE, ZDECK_INTERFACE)
        .map_err(|err| PluginLoadError::Decode(err.to_string()))?;
    sources
        .add(name, source)
        .map_err(|err| PluginLoadError::Io {
            path: PathBuf::from(name),
            message: err.to_string(),
        })?;
    Ok(sources)
}

fn compile_plugin_source(
    name: &str,
    source: &str,
    limits: &CompileLimits,
    include_tests: bool,
) -> Result<Arc<Program>, PluginLoadError> {
    let sources = build_source_set(name, source)?;
    let options = CompileOptions {
        limits: *limits,
        include_tests,
    };
    compile_with_options(&sources, name, &options).map_err(|diagnostics| PluginLoadError::Compile {
        source_name: name.to_owned(),
        source_text: source.to_owned(),
        diagnostics,
    })
}

/// Links a program with every `zdeck.*` extern deferred so the stepped loop
/// controls cancellation, policy checks, and host fuel charging.
fn link_deferred(program: &Arc<Program>) -> Result<Instance<()>, LinkError> {
    let mut linker = Linker::<()>::new();
    linker.defer("zdeck.git_branches")?;
    linker.defer("zdeck.git_remotes")?;
    linker.defer("zdeck.env")?;
    linker.instantiate(program)
}

fn map_call_error(err: CallError) -> PluginRunError {
    match err {
        CallError::Trap(trap) => PluginRunError::Trap(trap),
        other @ CallError::ExportNotFound(_) => PluginRunError::Call(other),
    }
}

/// Computes 1-based `(line, col)` for a UTF-8 byte offset within `text`.
fn line_col(text: &str, byte_offset: u32) -> (u32, u32) {
    let target = usize::try_from(byte_offset).unwrap_or(usize::MAX);
    let mut line: u32 = 1;
    let mut col: u32 = 1;
    for (idx, ch) in text.char_indices() {
        if idx >= target {
            break;
        }
        if ch == '\n' {
            line = line.saturating_add(1);
            col = 1;
        } else {
            col = col.saturating_add(1);
        }
    }
    (line, col)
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
    if ident.is_empty() || ident == ZDECK_MODULE {
        String::from("plugin")
    } else {
        ident
    }
}
