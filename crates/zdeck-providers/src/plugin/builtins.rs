//! Zero-config built-in project task completers shipped as embedded Morrow plugins.
//!
//! Each completer is ordinary Morrow source under `crates/zdeck-providers/plugins/`
//! embedded with `include_str!`, so it goes through exactly the same contract
//! verification and capability audit as user plugins, under the explicit
//! [`CapabilityPolicy::builtin_default`] policy.
//!
//! Startup cost is zero: [`BUILTIN_SPECS`] is a static command routing table,
//! and each built-in is compiled, audited, and cached in a [`OnceLock`] only on
//! the first completion query for one of its commands.

use std::sync::OnceLock;

use zdeck_core::{Candidate, CursorContext, QueryError};

use crate::CancelToken;

use super::capabilities::CapabilityPolicy;
use super::host::PluginHost;
use super::runtime::{LoadedPlugin, PluginLimits, PluginLoadError, PluginRunError};

/// Total instruction fuel per built-in completion call.
///
/// Built-ins parse whole manifests with `std.json`/`std.toml`/`std.yaml`, which
/// costs roughly 30 fuel per JSON byte or 1,000 fuel per TOML/YAML line, so the
/// budget covers the 128 KiB `read_project_file` cap.
pub const BUILTIN_FUEL_LIMIT: u64 = 6_000_000;

/// Peak VM heap memory per built-in completion call (32 MiB).
pub const BUILTIN_MEMORY_LIMIT_BYTES: u64 = 32 * 1024 * 1024;

/// Fuel executed per cooperative preemption slice for built-ins.
pub const BUILTIN_SLICE_FUEL: u64 = 2_000;

/// Static description of one embedded built-in completer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinSpec {
    /// Morrow module name used for diagnostics.
    pub name: &'static str,
    /// Commands routed to this completer (must match the plugin's `pub const COMMANDS`).
    pub commands: &'static [&'static str],
    /// Project files the completer reads (must match the plugin's `pub const READS`).
    pub reads: &'static [&'static str],
    /// Embedded Morrow source.
    pub source: &'static str,
}

/// Static command-to-builtin routing table.
pub const BUILTIN_SPECS: &[BuiltinSpec] = &[
    BuiltinSpec {
        name: "builtin_mise",
        commands: &["mise"],
        reads: &["mise.toml", ".mise.toml"],
        source: include_str!("../../plugins/mise.mr"),
    },
    BuiltinSpec {
        name: "builtin_just",
        commands: &["just"],
        reads: &["justfile", "Justfile", "JustFile", ".justfile"],
        source: include_str!("../../plugins/just.mr"),
    },
    BuiltinSpec {
        name: "builtin_make",
        commands: &["make"],
        reads: &["Makefile", "GNUmakefile", "makefile"],
        source: include_str!("../../plugins/make.mr"),
    },
    BuiltinSpec {
        name: "builtin_npm",
        commands: &["npm", "pnpm", "bun", "yarn"],
        reads: &["package.json"],
        source: include_str!("../../plugins/npm.mr"),
    },
    BuiltinSpec {
        name: "builtin_cargo",
        commands: &["cargo"],
        reads: &["Cargo.toml"],
        source: include_str!("../../plugins/cargo.mr"),
    },
    BuiltinSpec {
        name: "builtin_compose",
        commands: &["docker", "podman"],
        reads: &[
            "compose.yaml",
            "compose.yml",
            "docker-compose.yaml",
            "docker-compose.yml",
        ],
        source: include_str!("../../plugins/compose.mr"),
    },
    BuiltinSpec {
        name: "builtin_ssh",
        commands: &["ssh", "scp", "sftp"],
        reads: &[],
        source: include_str!("../../plugins/ssh.mr"),
    },
];

/// Resource limits applied to built-in completers.
#[must_use]
pub fn builtin_limits() -> PluginLimits {
    let mut limits = PluginLimits::default();
    limits.vm.fuel = BUILTIN_FUEL_LIMIT;
    limits.vm.memory_bytes = BUILTIN_MEMORY_LIMIT_BYTES;
    limits.slice_fuel = BUILTIN_SLICE_FUEL;
    limits
}

/// Returns indices into [`BUILTIN_SPECS`] routed for `command`, in table order.
pub fn builtin_indices_for(command: &str) -> impl Iterator<Item = usize> + '_ {
    BUILTIN_SPECS
        .iter()
        .enumerate()
        .filter(move |(_, spec)| spec.commands.contains(&command))
        .map(|(idx, _)| idx)
}

/// Lazily compiled, audited, and cached set of built-in completers.
pub struct BuiltinPlugins {
    slots: Vec<OnceLock<Result<LoadedPlugin, PluginLoadError>>>,
    policy: CapabilityPolicy,
    limits: PluginLimits,
}

impl std::fmt::Debug for BuiltinPlugins {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuiltinPlugins")
            .field("specs", &BUILTIN_SPECS.len())
            .field("loaded", &self.loaded_count())
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl Default for BuiltinPlugins {
    fn default() -> Self {
        Self::new()
    }
}

impl BuiltinPlugins {
    /// Creates the built-in set without compiling anything.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slots: BUILTIN_SPECS.iter().map(|_| OnceLock::new()).collect(),
            policy: CapabilityPolicy::builtin_default(),
            limits: builtin_limits(),
        }
    }

    /// The static routing table.
    #[must_use]
    pub const fn specs(&self) -> &'static [BuiltinSpec] {
        BUILTIN_SPECS
    }

    /// Number of built-ins compiled so far (successfully or not).
    #[must_use]
    pub fn loaded_count(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| slot.get().is_some())
            .count()
    }

    /// Returns `true` if built-in `name` has already been compiled.
    #[must_use]
    pub fn is_loaded(&self, name: &str) -> bool {
        BUILTIN_SPECS
            .iter()
            .zip(&self.slots)
            .any(|(spec, slot)| spec.name == name && slot.get().is_some())
    }

    /// Returns built-in `idx` (`None` if out of range), compiling and auditing it
    /// on first use. A failed load is cached and returned as `Some(Err(..))`.
    #[must_use]
    pub fn plugin(&self, idx: usize) -> Option<Result<&LoadedPlugin, &PluginLoadError>> {
        let spec = BUILTIN_SPECS.get(idx)?;
        let slot = self.slots.get(idx)?;
        let loaded = slot.get_or_init(|| {
            LoadedPlugin::from_source(spec.name, spec.source, &self.policy, &self.limits)
        });
        Some(loaded.as_ref())
    }

    /// Capability policy every built-in runs under.
    pub(super) const fn policy(&self) -> &CapabilityPolicy {
        &self.policy
    }

    /// Resource limits every built-in runs under.
    pub(super) const fn limits(&self) -> &PluginLimits {
        &self.limits
    }

    /// Runs every built-in routed for `command` and returns merged candidates.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Cancelled`] if cancelled before or during execution.
    pub fn complete(
        &self,
        command: Option<&str>,
        context: &CursorContext,
        cwd: &str,
        host: &dyn PluginHost,
        cancel: &CancelToken,
    ) -> Result<Vec<Candidate>, QueryError> {
        let Some(command) = command else {
            return Ok(Vec::new());
        };
        let mut out = super::tasks::extra::complete(command, context, cwd, host, cancel)?;
        for idx in builtin_indices_for(command) {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            let Some(Ok(plugin)) = self.plugin(idx) else {
                continue;
            };
            match plugin.run_complete(context, cwd, host, &self.policy, &self.limits, cancel) {
                Ok(outcome) => out.extend(outcome.candidates),
                Err(PluginRunError::Cancelled) => return Err(QueryError::Cancelled),
                Err(
                    PluginRunError::Trap(_) | PluginRunError::Call(_) | PluginRunError::Decode(_),
                ) => {}
            }
        }
        Ok(out)
    }
}
