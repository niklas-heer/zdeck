//! Sandboxed Morrow completer plugin provider for `zdeck`.
//!
//! Plugins live as `.mr` source files or precompiled `.mrb` bytecode images
//! (by default under `$XDG_CONFIG_HOME/zdeck/plugins`) and are transparently
//! cached as fingerprinted `CacheEnvelope` blobs under
//! `$XDG_CACHE_HOME/zdeck/plugins`. Every plugin is statically verified
//! against the generated `zdeck` host contract ([`bindings`]) and audited with
//! `morrow::export_reaches` before executing a single instruction.
//!
//! Plugins that declare `pub const COMMANDS: List<String>` are indexed in an
//! `O(1)` command routing table so unrelated commands skip the VM completely.
//! Matching plugins execute cooperatively through Morrow's stepped API
//! (`start_complete`/`resume`/`provide`/`cancel`) under strict fuel and memory
//! caps so new keystrokes preempt running plugins promptly.
//!
//! Zero-config built-in project completers ([`builtins`]) for `mise`, `just`,
//! `make`, `npm`/`pnpm`/`bun`/`yarn`, `cargo`, `docker compose`, and
//! `ssh`/`scp`/`sftp` are compiled lazily on first use and merged after user
//! plugins, which take precedence on identical candidate values.
//!
//! Embedded completers, static parsers and opted-in user plugins supply
//! [`QueryKind::ProjectTasks`] for the `Alt-T` picker ([`tasks`]).

pub mod bindings;
pub mod builtins;
pub mod capabilities;
pub mod fs_safe;
pub mod host;
pub mod iface;
pub mod repo;
pub mod runtime;
pub mod ssh_hosts;
pub mod tasks;
pub mod trust;
pub mod watch;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use zdeck_core::{
    Candidate, CursorContext, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, SourceId,
};

use crate::{CancelToken, Provider};

pub use self::builtins::{
    BUILTIN_FUEL_LIMIT, BUILTIN_MEMORY_LIMIT_BYTES, BUILTIN_SPECS, BuiltinPlugins, BuiltinSpec,
    builtin_limits,
};
pub use self::capabilities::{
    AuditError, Capability, CapabilityPolicy, DEFAULT_ALLOWED_ENV, PluginAudit, audit_program,
    reachable_capabilities,
};
pub use self::host::{
    DEFAULT_GIT_TIMEOUT, ENV_FUEL, GIT_BRANCHES_FUEL, GIT_REMOTES_FUEL, HostCallReply, HostScope,
    PluginHost, READ_PROJECT_FILE_FUEL, SSH_HOSTS_FUEL, SystemPluginHost,
};
pub use self::iface::{COMPLETE_EXPORT, ZDECK_INTERFACE, ZDECK_MODULE, escape_shell_word};
pub use self::repo::{
    MAX_REPO_PLUGIN_BYTES, MAX_REPO_PLUGINS, REPO_PLUGIN_DIR, RepoLayer, RepoLocation,
    RepoPluginManager, RepoPluginSource, RepoScan, RepoScanIssue, ResolveTrustError, discover_repo,
    scan_repo_plugins,
};
pub use self::runtime::{
    CONFIG_EXPORT, DEFAULT_CALL_DEPTH, DEFAULT_FUEL_LIMIT, DEFAULT_MAX_CANDIDATES,
    DEFAULT_MEMORY_LIMIT_BYTES, DEFAULT_SLICE_FUEL, LoadedPlugin, PluginLimits, PluginLoadError,
    PluginRunError, PluginRunOutcome, PluginTestRun, check_plugin_source,
    check_plugin_source_with_origin, diff_plugin_files, eval_config_json, plugin_module_name,
    snapshot_plugin_file, test_plugin_source, test_plugin_source_with_options,
    test_plugin_source_with_origin,
};
pub use self::tasks::{MAX_PROJECT_TASKS, PACKAGE_MANAGERS, ProjectTasks};
pub use self::trust::{TRUST_FILE_NAME, TrustKey, TrustStore, TrustStoreError, default_trust_path};
pub use self::watch::{PluginDirSnapshot, PluginFileStamp, UserPluginWatcher, UserReloadOutcome};
pub use morrow::{FuzzOptions, HostError, REACH_DIFF_NOTE, ReachDiff, ReachSnapshot};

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
    /// Directory for `CacheEnvelope` compiled bytecode caches (`None` disables disk caching).
    pub cache_dir: Option<PathBuf>,
    /// Allowed host capabilities and environment variables.
    pub policy: CapabilityPolicy,
    /// Compile, VM fuel/memory, and preemption slice limits.
    pub limits: PluginLimits,
    /// Whether the embedded zero-config built-in project completers run (default `true`).
    pub builtins_enabled: bool,
}

impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            builtins_enabled: true,
            dir: default_plugins_dir(),
            cache_dir: default_plugins_cache_dir(),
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

/// Default plugin bytecode cache directory: `$XDG_CACHE_HOME/zdeck/plugins` or `~/.cache/zdeck/plugins`.
#[must_use]
pub fn default_plugins_cache_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("zdeck").join("plugins"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".cache")
                .join("zdeck")
                .join("plugins")
        })
}

/// Completion provider executing sandboxed Morrow plugins for [`SourceId::Plugin`].
pub struct PluginProvider {
    /// Shared so a hot reload can keep a last-good plugin while its file is broken.
    plugins: Vec<Arc<LoadedPlugin>>,
    /// Indices into `plugins` keyed by statically declared `pub const COMMANDS`.
    by_command: BTreeMap<String, Vec<usize>>,
    /// Indices into `plugins` that did not declare `pub const COMMANDS` (always run).
    wildcard_plugins: Vec<usize>,
    failures: Vec<PluginLoadFailure>,
    /// Lazily compiled built-in project completers (`None` when disabled).
    builtins: Option<Arc<BuiltinPlugins>>,
    host: Arc<dyn PluginHost>,
    policy: CapabilityPolicy,
    limits: PluginLimits,
    /// Approved repository plugins, run under [`CapabilityPolicy::repo_ceiling`].
    repo: Option<Arc<RepoLayer>>,
}

impl std::fmt::Debug for PluginProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginProvider")
            .field("plugins", &self.plugins)
            .field("routed_commands", &self.by_command.len())
            .field("wildcard_plugins", &self.wildcard_plugins.len())
            .field("failures", &self.failures.len())
            .field("builtins", &self.builtins)
            .field("policy", &self.policy)
            .field("limits", &self.limits)
            .field("repo_plugins", &self.repo.as_ref().map(|layer| layer.len()))
            .finish_non_exhaustive()
    }
}

impl PluginProvider {
    /// Creates an empty provider with no loaded plugins.
    #[must_use]
    pub fn empty() -> Self {
        Self::build(
            Vec::new(),
            Vec::new(),
            Arc::new(SystemPluginHost::new()),
            CapabilityPolicy::default(),
            PluginLimits::default(),
        )
    }

    /// Loads every `.mr` and `.mrb` file in `config.dir` (sorted deterministically by path),
    /// using `config.cache_dir` for `CacheEnvelope` bytecode caching when set.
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
            return Self::build(
                Vec::new(),
                Vec::new(),
                host,
                config.policy.clone(),
                config.limits,
            );
        }
        let mut plugins = Vec::new();
        let mut failures = Vec::new();
        if let Some(dir) = config.dir.as_deref() {
            for path in discover_plugin_files(dir) {
                match LoadedPlugin::from_file_cached(
                    &path,
                    config.cache_dir.as_deref(),
                    &config.policy,
                    &config.limits,
                ) {
                    Ok(loaded) => plugins.push(Arc::new(loaded)),
                    Err(error) => failures.push(PluginLoadFailure { path, error }),
                }
            }
        }
        let provider = Self::build(
            plugins,
            failures,
            host,
            config.policy.clone(),
            config.limits,
        );
        if config.builtins_enabled {
            provider.with_builtins()
        } else {
            provider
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
        let shared = plugins.into_iter().map(Arc::new).collect();
        Self::build(shared, Vec::new(), host, policy, limits)
    }

    /// Constructs a provider from shared plugins and load failures, as produced
    /// by [`UserPluginWatcher`] hot reloads.
    #[must_use]
    pub fn from_shared(
        plugins: Vec<Arc<LoadedPlugin>>,
        failures: Vec<PluginLoadFailure>,
        host: Arc<dyn PluginHost>,
        policy: CapabilityPolicy,
        limits: PluginLimits,
    ) -> Self {
        Self::build(plugins, failures, host, policy, limits)
    }

    fn build(
        plugins: Vec<Arc<LoadedPlugin>>,
        failures: Vec<PluginLoadFailure>,
        host: Arc<dyn PluginHost>,
        policy: CapabilityPolicy,
        limits: PluginLimits,
    ) -> Self {
        let mut by_command: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut wildcard_plugins = Vec::new();
        for (idx, plugin) in plugins.iter().enumerate() {
            if let Some(commands) = plugin.commands() {
                for cmd in commands {
                    let list = by_command.entry(cmd.clone()).or_default();
                    if list.last().copied() != Some(idx) {
                        list.push(idx);
                    }
                }
            } else {
                wildcard_plugins.push(idx);
            }
        }
        Self {
            plugins,
            by_command,
            wildcard_plugins,
            failures,
            builtins: None,
            host,
            policy,
            limits,
            repo: None,
        }
    }

    /// Attaches the shared layer of user-approved repository plugins.
    ///
    /// Repository plugins only run for commands listed in their `COMMANDS`,
    /// after every user plugin, and always under the layer's policy (at most
    /// [`CapabilityPolicy::repo_ceiling`]).
    #[must_use]
    pub fn with_repo_layer(mut self, layer: Arc<RepoLayer>) -> Self {
        self.repo = Some(layer);
        self
    }

    /// Enables the embedded built-in project completers (compiled lazily on first use).
    #[must_use]
    pub fn with_builtins(mut self) -> Self {
        self.builtins = Some(Arc::new(BuiltinPlugins::new()));
        self
    }

    /// Attaches a shared built-in completer cache so hot reloads keep compiled built-ins warm.
    #[must_use]
    pub fn with_shared_builtins(mut self, builtins: Arc<BuiltinPlugins>) -> Self {
        self.builtins = Some(builtins);
        self
    }

    /// Returns `true` when no user plugins are loaded (built-ins and repo plugins are not counted).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Returns `true` when user plugins or built-in completers can answer queries.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !self.plugins.is_empty() || self.builtins.is_some()
    }

    /// Built-in project completers, if enabled.
    #[must_use]
    pub fn builtins(&self) -> Option<&BuiltinPlugins> {
        self.builtins.as_deref()
    }

    /// Number of successfully loaded plugins.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.plugins.len()
    }

    /// Successfully loaded plugins in deterministic execution order.
    #[must_use]
    pub fn plugins(&self) -> &[Arc<LoadedPlugin>] {
        &self.plugins
    }

    /// Files that failed to compile, decode, audit, or link during directory load.
    #[must_use]
    pub fn failures(&self) -> &[PluginLoadFailure] {
        &self.failures
    }

    /// Returns indices of plugins eligible for `context`, in deterministic load order.
    ///
    /// Uses `pub const COMMANDS` routing so plugins targeting other commands are
    /// skipped in `O(1)` without launching the VM.
    fn routed_indices(&self, context: &CursorContext) -> Vec<usize> {
        let active_cmd = active_command(context);
        let mut indices = self.wildcard_plugins.clone();
        if let Some(cmd) = active_cmd
            && let Some(routed) = self.by_command.get(cmd)
        {
            indices.extend_from_slice(routed);
        }
        indices.sort_unstable();
        indices.dedup();
        indices
    }

    /// Runs matching user plugins, then routed built-ins, for `context` and `cwd`.
    ///
    /// User plugin candidates come first; built-in candidates whose shell-escaped
    /// value duplicates a user candidate are dropped.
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
        let repo_plugins = self
            .repo
            .as_ref()
            .map(|layer| (layer.snapshot(), layer.policy()));
        if !self.is_active() && repo_plugins.as_ref().is_none_or(|(set, _)| set.is_empty()) {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for idx in self.routed_indices(context) {
            if let Some(plugin) = self.plugins.get(idx) {
                self.run_one(plugin, &self.policy, context, cwd, cancel, &mut out)?;
            }
        }
        let active_cmd = active_command(context);
        if let Some((snapshot, policy)) = repo_plugins
            && snapshot.matches_cwd(cwd)
        {
            for plugin in snapshot.plugins.iter() {
                // Repo plugins always declare `COMMANDS`; never run them as wildcards.
                if plugin.commands().is_some() && plugin.matches_command(active_cmd) {
                    self.run_one(plugin, policy, context, cwd, cancel, &mut out)?;
                }
            }
        }
        if let Some(builtins) = &self.builtins {
            let extra = builtins.complete(
                active_command(context),
                context,
                cwd,
                self.host.as_ref(),
                cancel,
            )?;
            if out.is_empty() {
                out = extra;
            } else {
                let seen: BTreeSet<String> = out.iter().map(|c| c.value.clone()).collect();
                out.extend(extra.into_iter().filter(|c| !seen.contains(&c.value)));
            }
        }
        Ok(out)
    }

    /// Whether a built-in or user plugin can supply project tasks.
    #[must_use]
    pub fn tasks_enabled(&self) -> bool {
        self.builtins.is_some() || tasks::custom::enabled(self)
    }

    /// Additional literal runner prefixes for debounced task previews.
    #[must_use]
    pub fn task_prefixes(&self) -> Vec<String> {
        let mut prefixes: Vec<_> = self
            .plugins()
            .iter()
            .filter_map(|p| p.task_prefix().map(|words| words.join(" ")))
            .collect();
        if self.builtins.is_some() {
            prefixes.extend(tasks::extra::SPECS.iter().map(|s| s.prefix.to_owned()));
            prefixes.push(String::from("./gradlew"));
            prefixes.push(String::from("(builtin cd --"));
        }
        prefixes
    }

    /// Lists built-ins first, followed by opted-in user task providers.
    ///
    /// # Errors
    ///
    /// Returns an error when no providers are available or the scan was cancelled.
    pub fn project_tasks(
        &self,
        cwd: &str,
        cancel: &CancelToken,
    ) -> Result<ProjectTasks, QueryError> {
        if !self.tasks_enabled() {
            return Err(QueryError::Unavailable);
        }
        let mut groups = Vec::new();
        if let Some(builtins) = &self.builtins {
            groups.push(builtins.project_tasks(cwd, self.host.as_ref(), cancel)?);
        }
        let mut entries = tasks::custom::discover(self, cwd, cancel, None)?;
        let truncated = entries.len() > MAX_PROJECT_TASKS;
        entries.truncate(MAX_PROJECT_TASKS);
        groups.push(ProjectTasks { entries, truncated });
        Ok(tasks::combine(groups))
    }

    fn preview_task(
        &self,
        cwd: &str,
        command: &str,
        cancel: &CancelToken,
    ) -> Result<Option<zdeck_core::ProjectTask>, QueryError> {
        if !self.tasks_enabled() {
            return Err(QueryError::Unavailable);
        }
        if let Some(builtins) = &self.builtins
            && let Some(task) = builtins.preview_task(cwd, command, self.host.as_ref(), cancel)?
        {
            return Ok(Some(task));
        }
        Ok(tasks::custom::discover(self, cwd, cancel, Some(command))?
            .into_iter()
            .find(|task| task.command == command))
    }

    fn run_one(
        &self,
        plugin: &LoadedPlugin,
        policy: &CapabilityPolicy,
        context: &CursorContext,
        cwd: &str,
        cancel: &CancelToken,
        out: &mut Vec<Candidate>,
    ) -> Result<(), QueryError> {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        match plugin.run_complete(
            context,
            cwd,
            self.host.as_ref(),
            policy,
            &self.limits,
            cancel,
        ) {
            Ok(outcome) => out.extend(outcome.candidates),
            Err(PluginRunError::Cancelled) => return Err(QueryError::Cancelled),
            // Isolate individual plugin traps/errors so other plugins still answer.
            Err(PluginRunError::Trap(_) | PluginRunError::Call(_) | PluginRunError::Decode(_)) => {}
        }
        Ok(())
    }
}

/// The command word routing a completion query: the first completed word, or
/// the parsed command name.
#[must_use]
pub fn active_command(context: &CursorContext) -> Option<&str> {
    context
        .words
        .get(..context.word_index)
        .and_then(|preceding| preceding.first())
        .map(String::as_str)
        .or(context.command.as_deref())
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
            QueryKind::TaskPreview { cwd, command } => {
                self.preview_task(cwd, command, cancel)
                    .map(|task| QueryData::TaskPreview {
                        cwd: cwd.clone(),
                        task,
                    })
            }
            QueryKind::ProjectTasks { cwd } => {
                self.project_tasks(cwd, cancel)
                    .map(|found| QueryData::ProjectTasks {
                        entries: found.entries,
                        truncated: found.truncated,
                    })
            }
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
