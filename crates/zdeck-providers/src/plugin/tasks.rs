//! Project task discovery for the `Alt-T` task picker.
//!
//! Runs only the embedded `mise`, `just`, `make`, and `package.json` built-in
//! completers ([`super::builtins`]) against a synthetic "first task argument"
//! cursor context, then turns each candidate into complete, literal shell
//! input such as `just build` or `pnpm run 'build; rm -rf ~'`.
//!
//! Safety rules:
//!
//! - User and repository plugins never run, and no project command is executed.
//! - A built-in is compiled only when one of its manifests exists.
//! - Each built-in only reads the manifests in the nearest directory holding one
//!   of them, so a `GNUmakefile` in the repository root never shadows a
//!   `Makefile` in the working directory.
//! - Every command starts with a fixed, allowlisted runner prefix. Task names
//!   are quoted with [`quote_literal_word`], and flag-like names are skipped so
//!   a task named `-rf` can never become an option.
//! - Results are capped at [`MAX_PROJECT_TASKS`] and report truncation.

use std::collections::BTreeSet;
use std::path::Path;

use morrow::HostError;
use serde_json::Value;
use zdeck_core::output::quote_literal_word;
use zdeck_core::{
    ByteSpan, CursorContext, CursorPositionKind, ProjectTask, QueryError, QuoteState,
};

use crate::CancelToken;

use super::builtins::{BUILTIN_SPECS, BuiltinPlugins};
use super::host::PluginHost;
use super::runtime::PluginRunError;

/// Maximum number of project tasks returned for one query.
pub const MAX_PROJECT_TASKS: usize = 512;

/// Package managers allowed as the `package.json` script runner.
pub const PACKAGE_MANAGERS: &[&str] = &["npm", "pnpm", "yarn", "bun"];

/// Maximum `package.json` files inspected for a `packageManager` declaration.
const MAX_PACKAGE_MANAGER_LOOKUPS: usize = 8;

/// How a built-in's task names become shell commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runner {
    /// `mise run <task>`.
    Mise,
    /// `just <recipe>`.
    Just,
    /// `make [-C <dir>] <target>`; GNU make does not search parent directories.
    Make,
    /// `<package manager> run <script>`.
    PackageScripts,
}

/// One task source: the built-in to run and the words before the task argument.
struct TaskSource {
    builtin: &'static str,
    words: &'static [&'static str],
    runner: Runner,
}

/// Task sources in picker order.
const TASK_SOURCES: &[TaskSource] = &[
    TaskSource {
        builtin: "builtin_mise",
        words: &["mise", "run"],
        runner: Runner::Mise,
    },
    TaskSource {
        builtin: "builtin_just",
        words: &["just"],
        runner: Runner::Just,
    },
    TaskSource {
        builtin: "builtin_make",
        words: &["make"],
        runner: Runner::Make,
    },
    TaskSource {
        builtin: "builtin_npm",
        words: &["npm", "run"],
        runner: Runner::PackageScripts,
    },
];

/// Project tasks found for one working directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectTasks {
    /// Runnable tasks in source order (mise, just, make, package scripts).
    pub entries: Vec<ProjectTask>,
    /// `true` when tasks were dropped to stay within [`MAX_PROJECT_TASKS`].
    pub truncated: bool,
}

/// Host view for one built-in that can read only the manifests in the nearest
/// manifest directory and has no other capability.
struct ScopedHost<'a> {
    inner: &'a dyn PluginHost,
    readable: Vec<&'static str>,
}

impl PluginHost for ScopedHost<'_> {
    fn git_branches(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Err(HostError::new(String::from(
            "unavailable during task discovery",
        )))
    }

    fn git_remotes(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Err(HostError::new(String::from(
            "unavailable during task discovery",
        )))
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
        if self.readable.contains(&name) {
            self.inner.read_local_manifest(host_cwd, name, cancel)
        } else {
            None
        }
    }
}

impl BuiltinPlugins {
    /// Discovers runnable project tasks for `cwd` with the `mise`, `just`,
    /// `make`, and `package.json` built-ins.
    ///
    /// # Errors
    ///
    /// Returns [`QueryError::Cancelled`] if cancelled before or during discovery.
    pub fn project_tasks(
        &self,
        cwd: &str,
        host: &dyn PluginHost,
        cancel: &CancelToken,
    ) -> Result<ProjectTasks, QueryError> {
        let mut out = ProjectTasks::default();
        let mut seen = BTreeSet::new();
        for source in TASK_SOURCES {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            let found = self.source_tasks(source, cwd, host, cancel)?;
            out.truncated |= found.truncated;
            for task in found.entries {
                if out.entries.len() >= MAX_PROJECT_TASKS {
                    out.truncated = true;
                    return Ok(out);
                }
                if seen.insert(task.command.clone()) {
                    out.entries.push(task);
                }
            }
        }
        Ok(out)
    }

    fn source_tasks(
        &self,
        source: &TaskSource,
        cwd: &str,
        host: &dyn PluginHost,
        cancel: &CancelToken,
    ) -> Result<ProjectTasks, QueryError> {
        let Some((idx, spec)) = BUILTIN_SPECS
            .iter()
            .enumerate()
            .find(|(_, spec)| spec.name == source.builtin)
        else {
            return Ok(ProjectTasks::default());
        };
        let Some((depth, readable)) = nearest_manifests(spec.reads, cwd, host, cancel) else {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            return Ok(ProjectTasks::default());
        };
        let Some(dir) = Path::new(cwd).ancestors().nth(depth).and_then(Path::to_str) else {
            return Ok(ProjectTasks::default());
        };
        let scoped = ScopedHost {
            inner: host,
            readable,
        };
        let prefix = match source.runner {
            Runner::Mise => String::from("mise run"),
            Runner::Just => String::from("just"),
            Runner::Make if depth == 0 => String::from("make"),
            Runner::Make => format!("make -C {}", vec![".."; depth].join("/")),
            Runner::PackageScripts => {
                format!("{} run", package_manager(cwd, depth, host, cancel))
            }
        };

        // Compile only now that a manifest exists.
        let Some(Ok(plugin)) = self.plugin(idx) else {
            return Ok(ProjectTasks::default());
        };
        let mut limits = *self.limits();
        limits.max_candidates = MAX_PROJECT_TASKS.saturating_add(1);
        let context = task_context(source.words);
        let candidates =
            match plugin.run_complete(&context, dir, &scoped, self.policy(), &limits, cancel) {
                Ok(outcome) => outcome.candidates,
                Err(PluginRunError::Cancelled) => return Err(QueryError::Cancelled),
                Err(
                    PluginRunError::Trap(_) | PluginRunError::Call(_) | PluginRunError::Decode(_),
                ) => return Ok(ProjectTasks::default()),
            };

        let mut out = ProjectTasks {
            entries: Vec::new(),
            truncated: candidates.len() > MAX_PROJECT_TASKS,
        };
        for candidate in candidates.into_iter().take(MAX_PROJECT_TASKS) {
            // `display` holds the raw name; `value` is already escaped for insertion.
            let name = candidate.display;
            if name.starts_with('-') {
                continue;
            }
            let Some(quoted) = quote_literal_word(&name) else {
                continue;
            };
            out.entries.push(ProjectTask {
                command: format!("{prefix} {quoted}"),
                description: candidate.description,
            });
        }
        Ok(out)
    }
}

/// Finds the nearest directory holding any of `reads`.
///
/// Returns its depth above `cwd` and the manifests that live exactly there.
fn nearest_manifests(
    reads: &'static [&'static str],
    cwd: &str,
    host: &dyn PluginHost,
    cancel: &CancelToken,
) -> Option<(usize, Vec<&'static str>)> {
    let depths: Vec<(&'static str, usize)> = reads
        .iter()
        .filter_map(|name| {
            if cancel.is_cancelled() {
                return None;
            }
            host.project_file_depth(cwd, name, cancel)
                .map(|depth| (*name, depth))
        })
        .collect();
    if cancel.is_cancelled() {
        return None;
    }
    let nearest = depths.iter().map(|(_, depth)| *depth).min()?;
    let readable = depths
        .into_iter()
        .filter(|(_, depth)| *depth == nearest)
        .map(|(name, _)| name)
        .collect();
    Some((nearest, readable))
}

/// The allowlisted package manager named by the nearest `packageManager`
/// field (for example `pnpm@9.1.0`), or `npm`.
///
/// Checks the scripts' `package.json`, `depth` levels above `cwd`, then each
/// ancestor `package.json` up to the repository root (never further than
/// manifest reads may reach, and at most [`MAX_PACKAGE_MANAGER_LOOKUPS`]
/// directories), because workspaces usually declare the package manager only
/// at their root. The first declaration decides.
fn package_manager(
    cwd: &str,
    depth: usize,
    host: &dyn PluginHost,
    cancel: &CancelToken,
) -> &'static str {
    let root_depth = host.project_root_depth(cwd);
    let dirs = Path::new(cwd)
        .ancestors()
        .skip(depth)
        .take(root_depth.saturating_add(1).saturating_sub(depth))
        .take(MAX_PACKAGE_MANAGER_LOOKUPS);
    for dir in dirs {
        if cancel.is_cancelled() {
            break;
        }
        let Some(dir) = dir.to_str() else {
            break;
        };
        let declared = host
            .read_local_manifest(dir, "package.json", cancel)
            .and_then(|src| serde_json::from_str::<Value>(&src).ok())
            .and_then(|doc| doc.get("packageManager").cloned());
        if let Some(declared) = declared {
            return declared
                .as_str()
                .and_then(|spec| spec.split('@').next())
                .and_then(|name| PACKAGE_MANAGERS.iter().find(|pm| **pm == name.trim()))
                .copied()
                .unwrap_or("npm");
        }
    }
    "npm"
}

/// Cursor context completing the first task argument after `words`.
fn task_context(words: &[&str]) -> CursorContext {
    let mut owned: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    let word_index = owned.len();
    owned.push(String::new());
    CursorContext {
        command: owned.first().cloned(),
        words: owned,
        word_index,
        current_word: String::new(),
        replace_span: ByteSpan::default(),
        position_kind: CursorPositionKind::SubcommandOrArg,
        in_quotes: QuoteState::None,
    }
}

/// Lightweight shortcut discovery on the background plugin thread. This probes
/// the same confined files as the picker without compiling or calling a plugin.
#[must_use]
pub fn has_task_manifest(cwd: &str, host: &dyn PluginHost) -> bool {
    let cancel = CancelToken::new();
    BUILTIN_SPECS
        .iter()
        .filter(|spec| {
            TASK_SOURCES
                .iter()
                .any(|source| source.builtin == spec.name)
        })
        .flat_map(|spec| spec.reads)
        .any(|name| host.project_file_depth(cwd, name, &cancel).is_some())
}
