//! Sandboxed Morrow completer plugin provider for `zdeck`.
//!
//! Plugins live as `.mr` source files or precompiled `.mrb` bytecode images
//! (by default under `$XDG_CONFIG_HOME/zdeck/plugins`). Every plugin is
//! statically checked against the embedded `zdeck` host interface and audited
//! with `morrow::export_reaches` before executing a single instruction.
//!
//! During completion, each plugin executes cooperatively through Morrow's
//! stepped API (`start`/`resume`/`provide`/`cancel`) under strict fuel and
//! memory caps so new keystrokes preempt running plugins promptly.

pub mod capabilities;
pub mod host;
pub mod iface;
pub mod runtime;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use zdeck_core::{
    Candidate, CursorContext, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use crate::{CancelToken, Provider};

pub use self::capabilities::{
    AuditError, Capability, CapabilityPolicy, DEFAULT_ALLOWED_ENV, PluginAudit, audit_program,
};
pub use self::host::{
    DEFAULT_GIT_TIMEOUT, ENV_FUEL, GIT_BRANCHES_FUEL, GIT_REMOTES_FUEL, HostCallReply, PluginHost,
    SystemPluginHost,
};
pub use self::iface::{COMPLETE_EXPORT, ZDECK_INTERFACE, ZDECK_MODULE};
pub use self::runtime::{
    DEFAULT_CALL_DEPTH, DEFAULT_FUEL_LIMIT, DEFAULT_MAX_CANDIDATES, DEFAULT_MEMORY_LIMIT_BYTES,
    DEFAULT_SLICE_FUEL, LoadedPlugin, PluginLimits, PluginLoadError, PluginRunError,
    PluginRunOutcome, check_plugin_source, check_plugin_source_with_origin, plugin_module_name,
    render_plugin_trap, test_plugin_source, test_plugin_source_with_origin,
};

/// Report of a plugin file that failed to load while scanning a directory.
#[derive(Debug, Clone)]
pub struct PluginLoadFailure {
    /// Path of the plugin file that failed.
    pub path: PathBuf,
    /// Structured compilation, decode, audit, or link error.
    pub error: PluginLoadError,
}

/// Configuration for [`PluginProvider`].
#[derive(Debug, Clone)]
pub struct PluginConfig {
    /// Whether plugin loading and execution are enabled.
    pub enabled: bool,
    /// Directory scanned for `.mr` and `.mrb` plugins (`None` loads no files).
    pub dir: Option<PathBuf>,
    /// Allowed host capabilities and environment variables.
    pub policy: CapabilityPolicy,
    /// Compile, VM fuel/memory, and preemption slice limits.
    pub limits: PluginLimits,
}

impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: default_plugins_dir(),
            policy: CapabilityPolicy::default(),
            limits: PluginLimits::default(),
        }
    }
}

/// Default plugin directory: `$XDG_CONFIG_HOME/zdeck/plugins` or `~/.config/zdeck/plugins`.
#[must_use]
pub fn default_plugins_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("zdeck").join("plugins"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("zdeck")
                .join("plugins")
        })
}

/// Completion provider executing sandboxed Morrow plugins for [`SourceId::Plugin`].
pub struct PluginProvider {
    plugins: Vec<LoadedPlugin>,
    failures: Vec<PluginLoadFailure>,
    host: Arc<dyn PluginHost>,
    policy: CapabilityPolicy,
    limits: PluginLimits,
}

impl std::fmt::Debug for PluginProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginProvider")
            .field("plugins", &self.plugins)
            .field("failures", &self.failures.len())
            .field("policy", &self.policy)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl PluginProvider {
    /// Creates an empty provider with no loaded plugins.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            plugins: Vec::new(),
            failures: Vec::new(),
            host: Arc::new(SystemPluginHost::new()),
            policy: CapabilityPolicy::default(),
            limits: PluginLimits::default(),
        }
    }

    /// Loads every `.mr` and `.mrb` file in `config.dir` (sorted deterministically by path).
    ///
    /// A missing plugin directory yields an empty provider with no failures.
    /// Individual broken or disallowed plugins are recorded in [`Self::failures`]
    /// and skipped so one bad plugin never blocks valid plugins or shell startup.
    #[must_use]
    pub fn from_config(config: &PluginConfig) -> Self {
        Self::from_config_with_host(config, Arc::new(SystemPluginHost::new()))
    }

    /// Same as [`Self::from_config`], with an explicit [`PluginHost`] implementation.
    #[must_use]
    pub fn from_config_with_host(config: &PluginConfig, host: Arc<dyn PluginHost>) -> Self {
        if !config.enabled {
            return Self {
                plugins: Vec::new(),
                failures: Vec::new(),
                host,
                policy: config.policy.clone(),
                limits: config.limits,
            };
        }
        let mut plugins = Vec::new();
        let mut failures = Vec::new();
        if let Some(dir) = config.dir.as_deref() {
            for path in discover_plugin_files(dir) {
                match LoadedPlugin::from_file(&path, &config.policy, &config.limits) {
                    Ok(loaded) => plugins.push(loaded),
                    Err(error) => failures.push(PluginLoadFailure { path, error }),
                }
            }
        }
        Self {
            plugins,
            failures,
            host,
            policy: config.policy.clone(),
            limits: config.limits,
        }
    }

    /// Constructs a provider directly from pre-loaded plugins (useful in tests and benchmarks).
    #[must_use]
    pub fn from_loaded(
        plugins: Vec<LoadedPlugin>,
        host: Arc<dyn PluginHost>,
        policy: CapabilityPolicy,
        limits: PluginLimits,
    ) -> Self {
        Self {
            plugins,
            failures: Vec::new(),
            host,
            policy,
            limits,
        }
    }

    /// Returns `true` when no plugins are loaded.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Number of successfully loaded plugins.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.plugins.len()
    }

    /// Successfully loaded plugins in deterministic execution order.
    #[must_use]
    pub fn plugins(&self) -> &[LoadedPlugin] {
        &self.plugins
    }

    /// Files that failed to compile, decode, audit, or link during directory load.
    #[must_use]
    pub fn failures(&self) -> &[PluginLoadFailure] {
        &self.failures
    }

    /// Runs all loaded plugins for `context` and `cwd`, returning merged candidates.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Cancelled`] if cancelled before or during execution.
    pub fn complete(
        &self,
        context: &CursorContext,
        cwd: &str,
        cancel: &CancelToken,
    ) -> Result<Vec<Candidate>, QueryError> {
        if self.plugins.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for plugin in &self.plugins {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            match plugin.run_complete(
                context,
                cwd,
                self.host.as_ref(),
                &self.policy,
                &self.limits,
                cancel,
            ) {
                Ok(outcome) => out.extend(outcome.candidates),
                Err(PluginRunError::Cancelled) => return Err(QueryError::Cancelled),
                // Isolate individual plugin traps/errors so other plugins still answer.
                Err(
                    PluginRunError::Trap(_) | PluginRunError::Call(_) | PluginRunError::Decode(_),
                ) => {}
            }
        }
        Ok(out)
    }
}

impl Provider for PluginProvider {
    fn source_id(&self) -> SourceId {
        SourceId::Plugin
    }

    fn run(&self, request: &QueryRequest, cancel: &CancelToken) -> QueryReply {
        let outcome = match &request.kind {
            QueryKind::Complete { context, cwd, .. } => self
                .complete(context, cwd, cancel)
                .map(QueryData::Candidates),
            _ => Err(QueryError::Unavailable),
        };
        QueryReply {
            generation: request.generation,
            source: SourceId::Plugin,
            outcome,
        }
    }
}

/// Discovers `.mr` and `.mrb` files in `dir`, sorted lexicographically for determinism.
#[must_use]
pub fn discover_plugin_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_plugin_extension(path))
        .collect();
    paths.sort();
    paths
}

fn is_plugin_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mr") || ext.eq_ignore_ascii_case("mrb"))
}
