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

mod scripts;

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
struct ScopedHost {
    files: Vec<(&'static str, String)>,
}

impl PluginHost for ScopedHost {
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
        _host_cwd: &str,
        name: &str,
        _cancel: &CancelToken,
    ) -> Option<String> {
        self.files
            .iter()
            .find(|(file, _)| *file == name)
            .map(|(_, text)| text.clone())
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
        let mut groups = Vec::new();
        for source in TASK_SOURCES {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            let found = self.source_tasks(source, cwd, host, cancel, None)?;
            out.truncated |= found.truncated;
            let mut rows = found.entries;
            rows.retain(|task| seen.insert(task.command.clone()));
            groups.push(rows);
        }
        // Share the cap across sources, giving unused space to larger
        // groups. Keep the original runner order in the finished picker.
        let mut remaining = MAX_PROJECT_TASKS;
        let mut ordered: Vec<_> = groups.iter_mut().collect();
        ordered.sort_by_key(|group| group.len());
        let count = ordered.len();
        for (i, group) in ordered.into_iter().enumerate() {
            let quota = remaining
                .checked_div(count.saturating_sub(i))
                .unwrap_or_default();
            if group.len() > quota {
                group.truncate(quota);
                out.truncated = true;
            }
            remaining = remaining.saturating_sub(group.len());
        }
        out.entries = groups.into_iter().flatten().collect();
        Ok(out)
    }

    pub(super) fn preview_task(
        &self,
        cwd: &str,
        command: &str,
        host: &dyn PluginHost,
        cancel: &CancelToken,
    ) -> Result<Option<ProjectTask>, QueryError> {
        let Some((runner, _)) = command.split_once(' ') else {
            return Ok(None);
        };
        let Some(source) = TASK_SOURCES.iter().find(|s| match s.runner {
            Runner::PackageScripts => PACKAGE_MANAGERS.contains(&runner),
            _ => s.words.first() == Some(&runner),
        }) else {
            return Ok(None);
        };
        let found = self.source_tasks(source, cwd, host, cancel, Some(runner))?;
        Ok(found
            .entries
            .into_iter()
            .find(|task| task.command == command))
    }

    fn source_tasks(
        &self,
        source: &TaskSource,
        cwd: &str,
        host: &dyn PluginHost,
        cancel: &CancelToken,
        typed_runner: Option<&str>,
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
        // Freeze one snapshot for both completion and inspection. Make has
        // a search order distinct from its list of permitted reads.
        let mut readable = readable;
        if source.runner == Runner::Make {
            readable.sort_by_key(|file| match *file {
                "GNUmakefile" => 0,
                "makefile" => 1,
                _ => 2,
            });
        }
        let files = readable
            .into_iter()
            .filter_map(|file| {
                host.read_local_manifest(dir, file, cancel)
                    .map(|text| (file, text))
            })
            .take(if source.runner == Runner::Mise { 2 } else { 1 })
            .collect();
        let scoped = ScopedHost { files };
        let prefix = match source.runner {
            Runner::Mise => String::from("mise run"),
            Runner::Just => String::from("just"),
            Runner::Make if depth == 0 => String::from("make"),
            Runner::Make => format!("make -C {}", vec![".."; depth].join("/")),
            Runner::PackageScripts => {
                let Some((_, manifest)) = scoped.files.first() else {
                    return Ok(ProjectTasks::default());
                };
                let runner = typed_runner
                    .filter(|r| PACKAGE_MANAGERS.contains(r))
                    .unwrap_or_else(|| package_manager(cwd, depth, manifest, host, cancel));
                format!("{runner} run")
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
        let scripts = scripts::Scripts::parse(source.runner, &scoped.files, prefix == "npm run");
        for candidate in candidates.into_iter().take(MAX_PROJECT_TASKS) {
            // `display` holds the raw name; `value` is already escaped for insertion.
            let name = candidate.display;
            if name.starts_with('-') {
                continue;
            }
            let Some(quoted) = quote_literal_word(&name) else {
                continue;
            };
            let preview = scripts.preview(&name, depth);
            let description = candidate.description.filter(|text| {
                !zdeck_core::output::sensitive_script(text)
                    && !preview
                        .as_ref()
                        .is_some_and(|p| p.script.contains(scripts::HIDDEN))
            });
            out.entries.push(ProjectTask {
                workspace: None,
                command: format!("{prefix} {quoted}"),
                preview,
                description,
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
/// at their root. Prefer a declaration, then the nearest lockfile, then npm.
fn package_manager(
    cwd: &str,
    depth: usize,
    manifest: &str,
    host: &dyn PluginHost,
    cancel: &CancelToken,
) -> &'static str {
    let root_depth = host.project_root_depth(cwd);
    let dirs = Path::new(cwd)
        .ancestors()
        .skip(depth)
        .take(root_depth.saturating_add(1).saturating_sub(depth))
        .take(MAX_PACKAGE_MANAGER_LOOKUPS);
    let mut lockfile = None;
    for (index, dir) in dirs.enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        let Some(dir) = dir.to_str() else {
            break;
        };
        let parent;
        let text = if index == 0 {
            Some(manifest)
        } else {
            parent = host.read_local_manifest(dir, "package.json", cancel);
            parent.as_deref()
        };
        let declared = text
            .and_then(|src| serde_json::from_str::<Value>(src).ok())
            .and_then(|doc| doc.get("packageManager").cloned());
        if let Some(declared) = declared {
            return declared
                .as_str()
                .and_then(|spec| spec.split('@').next())
                .and_then(|name| PACKAGE_MANAGERS.iter().find(|pm| **pm == name.trim()))
                .copied()
                .unwrap_or("npm");
        }
        lockfile = lockfile.or_else(|| host.lockfile_runner(dir));
    }
    lockfile
        .filter(|runner| PACKAGE_MANAGERS.contains(runner))
        .unwrap_or("npm")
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
