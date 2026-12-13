//! Opt-in project task providers written as user Morrow plugins.
//!
//! A user plugin opts in with `pub const TASK_PREFIX: List<String>`, such as
//! `["deploy", "run"]`. Discovery calls the plugin's ordinary `complete`
//! export with those words and an empty current word, then stages each
//! candidate as `deploy run <candidate>`. An optional `script` field on the
//! candidate feeds the task X-Ray and never reaches the completion menu.
//!
//! Safety rules:
//!
//! - Only user plugins take part. Repository plugins and built-ins never do.
//! - The prefix is validated at load time ([`validate_task_prefix`]): fixed,
//!   simple words whose first entry is in `COMMANDS`, plus a non-empty `READS`.
//! - During discovery a plugin may only read its declared `READS` project
//!   files, and only when the user's policy allows `read_project_file`. Git,
//!   environment, and SSH host capabilities are denied, so a call traps and the
//!   plugin is skipped.
//! - Existing fuel, memory, and slice limits apply. Results are capped at
//!   [`MAX_PROJECT_TASKS`](super::MAX_PROJECT_TASKS).
//!
//! [`validate_task_prefix`]: crate::plugin::capabilities::validate_task_prefix

use std::collections::BTreeSet;

use morrow::HostError;
use zdeck_core::{ProjectTask, QueryError};

use super::super::PluginProvider;
use super::super::bindings;
use super::super::capabilities::{Capability, CapabilityPolicy};
use super::super::host::PluginHost;
use super::super::runtime::{LoadedPlugin, PluginLimits, PluginRunError};
use super::{MAX_PROJECT_TASKS, Recipe, recipe_task, task_context};
use crate::CancelToken;

/// Returns `true` when any loaded user plugin declares a valid `TASK_PREFIX`.
pub(in crate::plugin) fn enabled(provider: &PluginProvider) -> bool {
    provider
        .plugins()
        .iter()
        .any(|plugin| plugin.task_prefix().is_some())
}

/// Discovers tasks from user plugins that declare `TASK_PREFIX`.
///
/// With `command`, only plugins whose prefix starts that exact command run,
/// and only a task whose staged command equals it is returned.
///
/// # Errors
///
/// Returns [`QueryError::Cancelled`] if cancelled before or during discovery.
pub(in crate::plugin) fn discover(
    provider: &PluginProvider,
    cwd: &str,
    cancel: &CancelToken,
    command: Option<&str>,
) -> Result<Vec<ProjectTask>, QueryError> {
    let policy = discovery_policy(&provider.policy);
    let host = DiscoveryHost {
        inner: provider.host.as_ref(),
    };
    let mut limits = provider.limits;
    limits.max_candidates = limits
        .max_candidates
        .min(MAX_PROJECT_TASKS.saturating_add(1));

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for plugin in provider.plugins() {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        let Some(words) = plugin.task_prefix() else {
            continue;
        };
        let prefix = words.join(" ");
        if command.is_some_and(|typed| !starts_with_prefix(typed, &prefix)) {
            continue;
        }
        let rows = match run(plugin, words, cwd, &host, &policy, &limits, cancel) {
            Ok(rows) => rows,
            Err(PluginRunError::Cancelled) => return Err(QueryError::Cancelled),
            // One broken provider never hides the others.
            Err(PluginRunError::Trap(_) | PluginRunError::Call(_) | PluginRunError::Decode(_)) => {
                continue;
            }
        };
        let source = source_label(plugin);
        for row in rows {
            if !is_task_row(&row) {
                continue;
            }
            let recipe = Recipe {
                args: vec![row.value],
                description: row.description,
                script: row.script,
                stops: super::scripts::PreviewStops::default(),
            };
            let Some(task) = recipe_task(&prefix, recipe, &source) else {
                continue;
            };
            if command.is_some_and(|typed| typed != task.command) {
                continue;
            }
            if !seen.insert(task.command.clone()) {
                continue;
            }
            out.push(task);
            if out.len() > MAX_PROJECT_TASKS || command.is_some() {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

fn run(
    plugin: &LoadedPlugin,
    words: &[String],
    cwd: &str,
    host: &DiscoveryHost<'_>,
    policy: &CapabilityPolicy,
    limits: &PluginLimits,
    cancel: &CancelToken,
) -> Result<Vec<bindings::Candidate>, PluginRunError> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let context = task_context(&words);
    plugin.run_task_rows(&context, cwd, host, policy, limits, cancel)
}

/// The user's policy narrowed to confined, declared project file reads.
fn discovery_policy(user: &CapabilityPolicy) -> CapabilityPolicy {
    let mut policy = CapabilityPolicy::pure_only();
    if user.allowed.contains(&Capability::ReadProjectFile) {
        policy.allowed.insert(Capability::ReadProjectFile);
    }
    policy
}

/// `true` when `typed` is `prefix` followed by at least one more word.
fn starts_with_prefix(typed: &str, prefix: &str) -> bool {
    typed
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with(' '))
}

/// Keeps rows that name a whole, non-option task argument.
fn is_task_row(row: &bindings::Candidate) -> bool {
    row.kind != bindings::Kind::Flag
        && !row.value.starts_with('-')
        && !row.value.ends_with(['/', '=', ':'])
}

/// The plugin's file name, or its module name when it has no path.
fn source_label(plugin: &LoadedPlugin) -> String {
    let label = plugin
        .path()
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .map_or_else(|| plugin.name().to_owned(), str::to_owned);
    crate::plugin::iface::sanitize_display(&label)
}

/// Read-only host view: confined project file reads and nothing else.
struct DiscoveryHost<'a> {
    inner: &'a dyn PluginHost,
}

impl PluginHost for DiscoveryHost<'_> {
    fn git_branches(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Err(unavailable())
    }

    fn git_remotes(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Err(unavailable())
    }

    fn env(&self, _name: &str) -> Option<String> {
        None
    }

    fn read_project_file(
        &self,
        host_cwd: &str,
        name: &str,
        cancel: &CancelToken,
    ) -> Option<String> {
        self.inner.read_project_file(host_cwd, name, cancel)
    }

    fn project_file_depth(
        &self,
        host_cwd: &str,
        name: &str,
        cancel: &CancelToken,
    ) -> Option<usize> {
        self.inner.project_file_depth(host_cwd, name, cancel)
    }

    fn project_root_depth(&self, host_cwd: &str) -> usize {
        self.inner.project_root_depth(host_cwd)
    }
}

fn unavailable() -> HostError {
    HostError::new(String::from("unavailable during task discovery"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_match_needs_a_following_word() {
        assert!(starts_with_prefix("deploy run staging", "deploy run"));
        assert!(!starts_with_prefix("deploy run", "deploy run"));
        assert!(!starts_with_prefix("deploy runner x", "deploy run"));
        assert!(!starts_with_prefix("make build", "deploy run"));
    }

    #[test]
    fn discovery_policy_only_keeps_project_reads() {
        let mut user = CapabilityPolicy::default();
        assert!(discovery_policy(&user).allowed.is_empty());
        user.allowed.insert(Capability::ReadProjectFile);
        user.allowed.insert(Capability::SshHosts);
        let policy = discovery_policy(&user);
        assert_eq!(
            policy.allowed,
            BTreeSet::from([Capability::ReadProjectFile])
        );
        assert!(policy.allowed_env.is_empty());
        assert!(policy.require_declared_reads);
    }
}
