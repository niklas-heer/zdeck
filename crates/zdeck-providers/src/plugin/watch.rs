//! Prompt-boundary hot reload for user plugins.
//!
//! Like the theme reloader in `zdeck-cli`, this needs no inotify or kqueue: the
//! host calls [`UserPluginWatcher::reload_if_changed`] whenever the shell
//! returns to a prompt. That call stats every `*.mr` and `*.mrb` file in the
//! user plugin directory (`O(N)` metadata reads, no file contents) and returns
//! `None` when nothing changed.
//!
//! When something changed, only the edited, added, or removed files are
//! touched:
//!
//! - An edited source file that compiles, passes audit and passes its tests replaces its previous plugin.
//! - An edited file that fails keeps its last-good plugin running, so a
//!   half-saved buffer never wipes a working completer.
//! - A deleted file drops its plugin; a new file adds one.
//!
//! Each change produces a short, sanitized notice (file name and reason only,
//! never paths or compiler output) for the host to show in its status line.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use zdeck_core::PluginStatus;

use super::{
    BuiltinPlugins, LoadedPlugin, PluginConfig, PluginHost, PluginLoadError, PluginLoadFailure,
    PluginProvider, discover_plugin_files,
};

/// Longest file name shown in a notice, in characters.
const MAX_NOTICE_NAME: usize = 64;
/// Most notices returned by one reload; the rest are summarized.
const MAX_NOTICES: usize = 16;

/// Metadata of one plugin file that changes whenever the file is rewritten.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PluginFileStamp {
    /// File name inside the plugin directory (lossy UTF-8).
    pub file_name: String,
    /// File size in bytes.
    pub len: u64,
    /// Whole seconds of the modification time since the Unix epoch (`0` if unknown).
    pub mtime_secs: u64,
    /// Sub-second nanoseconds of the modification time (`0` if unknown).
    pub mtime_nanos: u32,
}

impl PluginFileStamp {
    /// Stats `path`, returning `None` when it vanished or is unreadable.
    fn of(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let since_epoch = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .unwrap_or_default();
        Some(Self {
            file_name: path.file_name()?.to_string_lossy().into_owned(),
            len: meta.len(),
            mtime_secs: since_epoch.as_secs(),
            mtime_nanos: since_epoch.subsec_nanos(),
        })
    }
}

/// Deterministic fingerprint of the user plugin directory.
///
/// Two snapshots compare equal exactly when the same plugin files exist with
/// the same sizes and modification times, and the directory and enabled flag
/// are unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginDirSnapshot {
    enabled: bool,
    dir: Option<PathBuf>,
    /// Sorted by path, as returned by [`discover_plugin_files`].
    files: Vec<(PathBuf, PluginFileStamp)>,
}

impl PluginDirSnapshot {
    /// Stats every `*.mr` and `*.mrb` file in `config.dir`.
    ///
    /// A disabled config or a missing directory yields a snapshot with no files.
    #[must_use]
    pub fn capture(config: &PluginConfig) -> Self {
        let files = match config.dir.as_deref() {
            Some(dir) if config.enabled => discover_plugin_files(dir)
                .into_iter()
                .filter_map(|path| PluginFileStamp::of(&path).map(|stamp| (path, stamp)))
                .collect(),
            _ => Vec::new(),
        };
        Self {
            enabled: config.enabled,
            dir: config.dir.clone(),
            files,
        }
    }

    /// File stamps in deterministic path order.
    pub fn stamps(&self) -> impl Iterator<Item = &PluginFileStamp> {
        self.files.iter().map(|(_, stamp)| stamp)
    }

    /// Number of plugin files in the snapshot.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.files.len()
    }

    /// Returns `true` when the snapshot holds no plugin files.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// What the watcher knows about one plugin file.
#[derive(Debug)]
struct WatchedFile {
    stamp: PluginFileStamp,
    /// The plugin currently serving this file: the fresh one, or the last good
    /// one when the current source is broken.
    plugin: Option<Arc<LoadedPlugin>>,
    /// Why the current source failed to load, if it did.
    failure: Option<PluginLoadError>,
}

/// Result of a reload that found changes.
#[derive(Debug)]
pub struct UserReloadOutcome {
    /// Provider holding the updated plugin set, ready to replace the running one.
    pub provider: PluginProvider,
    /// Short sanitized notices such as `"git.mr: compile error (kept previous)"`.
    pub notices: Vec<String>,
}

impl UserReloadOutcome {
    /// Plugin status snapshot for `Event::Plugins`.
    #[must_use]
    pub fn status(&self) -> PluginStatus {
        PluginStatus {
            active: !self.provider.is_empty(),
            loaded_count: self.provider.len(),
            pending_trust: Vec::new(),
            task_manifest_cwd: None,
            notices: self.notices.clone(),
        }
    }
}

/// Reloads user plugins when their files change, keeping last-good plugins
/// alive across broken edits.
#[derive(Debug, Default)]
pub struct UserPluginWatcher {
    /// Directory state at the last reload; `None` before the first one.
    snapshot: Option<PluginDirSnapshot>,
    /// Per-file state keyed by path.
    files: BTreeMap<PathBuf, WatchedFile>,
    /// Optional shared built-in completer cache reused across every reload.
    builtins: Option<Arc<BuiltinPlugins>>,
}

impl UserPluginWatcher {
    /// Creates a watcher with nothing loaded; the first
    /// [`Self::reload_if_changed`] call loads every plugin.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Attaches a shared [`BuiltinPlugins`] cache reused across every reload.
    #[must_use]
    pub fn with_shared_builtins(mut self, builtins: Arc<BuiltinPlugins>) -> Self {
        self.builtins = Some(builtins);
        self
    }

    /// Snapshot taken at the last reload, if any.
    #[must_use]
    pub const fn snapshot(&self) -> Option<&PluginDirSnapshot> {
        self.snapshot.as_ref()
    }

    /// Stats the plugin directory and reloads changed files.
    ///
    /// Returns `None` without reading any file contents when the directory is
    /// unchanged since the last reload. Otherwise recompiles only the files
    /// whose stamps changed and returns the new provider with notices.
    /// The first call always loads.
    pub fn reload_if_changed(
        &mut self,
        config: &PluginConfig,
        host: &Arc<dyn PluginHost>,
    ) -> Option<UserReloadOutcome> {
        let snapshot = PluginDirSnapshot::capture(config);
        if self.snapshot.as_ref() == Some(&snapshot) {
            return None;
        }
        let initial = self.snapshot.is_none();
        let mut previous = std::mem::take(&mut self.files);
        let mut notices = Vec::new();

        for (path, stamp) in &snapshot.files {
            let kept = match previous.remove(path) {
                // Unchanged file: reuse its plugin without recompiling.
                Some(prior) if prior.stamp == *stamp => {
                    self.files.insert(path.clone(), prior);
                    continue;
                }
                prior => prior.and_then(|prior| prior.plugin),
            };
            let label = sanitize_name(&stamp.file_name);
            let watched = match LoadedPlugin::load_file(
                path,
                config.cache_dir.as_deref(),
                &config.policy,
                &config.limits,
                true,
            ) {
                Ok(loaded) => {
                    if kept.is_some() {
                        notices.push(format!("{label}: reloaded"));
                    } else if !initial {
                        notices.push(format!("{label}: added"));
                    }
                    WatchedFile {
                        stamp: stamp.clone(),
                        plugin: Some(Arc::new(loaded)),
                        failure: None,
                    }
                }
                Err(error) => {
                    let reason = failure_reason(&error);
                    if kept.is_some() {
                        notices.push(format!("{label}: {reason} (kept previous)"));
                    } else {
                        notices.push(format!("{label}: {reason}"));
                    }
                    WatchedFile {
                        stamp: stamp.clone(),
                        plugin: kept,
                        failure: Some(error),
                    }
                }
            };
            self.files.insert(path.clone(), watched);
        }
        // Whatever is left in `previous` no longer exists on disk.
        for removed in previous.into_values() {
            notices.push(format!(
                "{}: removed",
                sanitize_name(&removed.stamp.file_name)
            ));
        }
        self.snapshot = Some(snapshot);
        Some(UserReloadOutcome {
            provider: self.provider(config, host),
            notices: cap_notices(notices),
        })
    }

    /// Builds a provider from the current per-file state, in path order.
    fn provider(&self, config: &PluginConfig, host: &Arc<dyn PluginHost>) -> PluginProvider {
        let plugins = self
            .files
            .values()
            .filter_map(|file| file.plugin.clone())
            .collect();
        let failures = self
            .files
            .iter()
            .filter_map(|(path, file)| {
                file.failure.clone().map(|error| PluginLoadFailure {
                    path: path.clone(),
                    error,
                })
            })
            .collect();
        let mut provider = PluginProvider::from_shared(
            plugins,
            failures,
            Arc::clone(host),
            config.policy.clone(),
            config.limits,
        );
        if config.enabled && config.builtins_enabled {
            provider = match &self.builtins {
                Some(shared) => provider.with_shared_builtins(Arc::clone(shared)),
                None => provider.with_builtins(),
            };
        }
        provider
    }
}

/// Short, path-free reason for a load failure.
const fn failure_reason(error: &PluginLoadError) -> &'static str {
    match error {
        PluginLoadError::Io { .. } => "read error",
        PluginLoadError::SelfTest => "self-test failed",
        PluginLoadError::Compile(_) => "compile error",
        PluginLoadError::Decode(_) => "invalid bytecode",
        PluginLoadError::Audit(_) => "audit failed",
        PluginLoadError::Link(_) => "link error",
    }
}

/// Makes a file name safe to print in a terminal status line: control
/// characters become `?` and long names are shortened with `...`.
fn sanitize_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .take(MAX_NOTICE_NAME)
        .map(|ch| if ch.is_control() { '?' } else { ch })
        .collect();
    if name.chars().nth(MAX_NOTICE_NAME).is_some() {
        out.push_str("...");
    }
    out
}

/// Keeps at most [`MAX_NOTICES`] notices, summarizing the rest.
fn cap_notices(mut notices: Vec<String>) -> Vec<String> {
    let total = notices.len();
    if let Some(extra) = total.checked_sub(MAX_NOTICES).filter(|extra| *extra > 0) {
        notices.truncate(MAX_NOTICES);
        notices.push(format!("... and {extra} more plugin changes"));
    }
    notices
}
