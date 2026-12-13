//! Project task discovery for the `Alt-T` task picker.
//!
//! Combines embedded Morrow completers, static manifest parsers and
//! explicitly opted-in user task providers. Each stages literal shell input.
//!
//! Safety rules:
//!
//! - Repository plugins never participate, and no project command is executed.
//! - A built-in is compiled only when one of its manifests exists.
//! - Each built-in only reads the manifests in the nearest directory holding one
//!   of them, so a `GNUmakefile` in the repository root never shadows a
//!   `Makefile` in the working directory.
//! - Every command starts with a fixed, allowlisted runner prefix. Task names
//!   are quoted with [`quote_literal_word`], and flag-like names are skipped so
//!   a task named `-rf` can never become an option.
//! - Results are capped at [`MAX_PROJECT_TASKS`] and report truncation.

pub(super) mod custom;
pub(super) mod extra;
mod gradle;
mod markdown;
mod python_cargo;
mod scripts;
mod structured;
mod workspace;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Recipe {
    args: Vec<String>,
    description: Option<String>,
    script: Option<String>,
    stops: scripts::PreviewStops,
}

/// Construct a single staged command. Only the runner supplies the prefix.
fn recipe_task(prefix: &str, recipe: Recipe, source: &str) -> Option<ProjectTask> {
    if recipe.args.is_empty() || recipe.args.len() > 16 {
        return None;
    }
    let mut command = prefix.to_owned();
    for arg in recipe.args {
        if !valid_arg(&arg) {
            return None;
        }
        command.push(' ');
        command.push_str(&quote_literal_word(&arg)?);
        if command.len() > 1024 {
            return None;
        }
    }
    let steps: Vec<&str> = recipe.script.as_deref().into_iter().collect();
    let preview = scripts::render(source, &steps, recipe.stops);
    let description = recipe
        .description
        .map(|s| super::iface::sanitize_display(&s))
        .filter(|s| {
            !s.is_empty()
                && !zdeck_core::output::sensitive_script(s)
                && !preview
                    .as_ref()
                    .is_some_and(|p| p.script.contains(scripts::HIDDEN))
        })
        .map(|s| s.chars().take(240).collect());
    Some(ProjectTask {
        workspace: None,
        command,
        description,
        preview,
    })
}

fn valid_arg(arg: &str) -> bool {
    !arg.trim().is_empty()
        && !arg.starts_with('-')
        && arg.len() <= 1024
        && !arg.contains(['\u{2028}', '\u{2029}', '\u{2065}'])
        && quote_literal_word(arg).is_some()
}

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
    /// Runnable tasks in discovery order.
    pub entries: Vec<ProjectTask>,
    /// `true` when tasks were dropped to stay within [`MAX_PROJECT_TASKS`].
    pub truncated: bool,
}

/// Host view for one built-in that can read only the manifests in the nearest
/// manifest directory and has no other capability.
struct ScopedHost {
    runner: Option<&'static str>,
    files: Vec<(&'static str, String)>,
}

impl PluginHost for ScopedHost {
    fn lockfile_runner(&self, _dir: &str) -> Option<&'static str> {
        self.runner
    }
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
    /// Discovers runnable tasks for `cwd` without executing project code.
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
        let mut groups = vec![self.local_tasks(cwd, host, cancel)?];
        groups.push(combine(workspace::discover(self, cwd, host, cancel, None)?));
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        Ok(combine(groups))
    }

    fn local_tasks(
        &self,
        cwd: &str,
        host: &dyn PluginHost,
        cancel: &CancelToken,
    ) -> Result<ProjectTasks, QueryError> {
        let mut groups = Vec::new();
        for source in TASK_SOURCES {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            groups.push(self.source_tasks(source, cwd, host, cancel, None)?);
        }
        groups.extend(extra::groups(cwd, host, cancel, None)?);
        Ok(combine(groups))
    }

    pub(super) fn preview_task(
        &self,
        cwd: &str,
        command: &str,
        host: &dyn PluginHost,
        cancel: &CancelToken,
    ) -> Result<Option<ProjectTask>, QueryError> {
        if command.starts_with("(builtin cd -- ") {
            if command.starts_with("(builtin cd -- ..")
                && command.split_once(" && ").is_some_and(|(path, _)| {
                    path.trim_start_matches("(builtin cd -- ")
                        .split('/')
                        .all(|c| c == "..")
                })
            {
                return Ok(self
                    .local_tasks(cwd, host, cancel)?
                    .entries
                    .into_iter()
                    .find(|row| row.command == command));
            }
            let groups = workspace::discover(self, cwd, host, cancel, Some(command))?;
            return Ok(groups
                .into_iter()
                .flat_map(|group| group.entries)
                .find(|row| row.command == command));
        }
        if let Some(task) = extra::groups(cwd, host, cancel, Some(command))?
            .into_iter()
            .flat_map(|group| group.entries)
            .next()
        {
            return Ok(Some(task));
        }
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
        let scoped = ScopedHost {
            files,
            runner: None,
        };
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
            if !valid_arg(&name) {
                continue;
            }
            let Some(quoted) = quote_literal_word(&name) else {
                continue;
            };
            let command = format!("{prefix} {quoted}");
            if command.len() > 1024 {
                continue;
            }
            let preview = scripts.preview(&name, depth);
            let description = candidate.description.filter(|text| {
                !zdeck_core::output::sensitive_script(text)
                    && !preview
                        .as_ref()
                        .is_some_and(|p| p.script.contains(scripts::HIDDEN))
            });
            out.entries.push(ProjectTask {
                workspace: None,
                command,
                preview,
                description,
            });
        }
        Ok(out)
    }
}

/// Share a fixed result budget while preserving source and package order.
pub(super) fn combine(sources: Vec<ProjectTasks>) -> ProjectTasks {
    let mut out = ProjectTasks::default();
    let mut seen = BTreeSet::new();
    let mut groups = Vec::new();
    for mut group in sources {
        out.truncated |= group.truncated;
        group.entries.retain(|row| seen.insert(row.command.clone()));
        if !group.entries.is_empty() {
            groups.push(group.entries);
        }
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
    out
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
    let mut readable: Vec<_> = depths
        .into_iter()
        .filter(|(_, depth)| *depth == nearest)
        .map(|(name, _)| name)
        .collect();
    if ambiguous_names(&readable)
        && let Some(dir) = Path::new(cwd)
            .ancestors()
            .nth(nearest)?
            .to_str()
            .and_then(|path| host.workspace_dir(path))
    {
        prefer_exact_names(&mut readable, &dir, cancel);
    }
    Some((nearest, readable))
}

fn ambiguous_names(names: &[&str]) -> bool {
    names
        .iter()
        .any(|a| names.iter().any(|b| a != b && a.eq_ignore_ascii_case(b)))
}

// On a case-insensitive volume a single Makefile can satisfy both Make
// probes. Keep the actual directory spelling, retaining runner precedence
// when both entries really exist. Never open a name supplied by readdir.
fn prefer_exact_names(names: &mut Vec<&str>, dir: &std::os::fd::OwnedFd, cancel: &CancelToken) {
    let Ok(entries) = rustix::fs::Dir::read_from(dir) else {
        return;
    };
    let mut exact = BTreeSet::new();
    for (index, entry) in entries.enumerate() {
        // If a listing is incomplete, keep the runner's original search order.
        if index >= 2048 || cancel.is_cancelled() {
            return;
        }
        let Ok(entry) = entry else {
            return;
        };
        if let Some(&name) = names
            .iter()
            .find(|name| name.as_bytes() == entry.file_name().to_bytes())
        {
            exact.insert(name);
        }
    }
    names.retain(|name| {
        exact.contains(name) || !exact.iter().any(|actual| actual.eq_ignore_ascii_case(name))
    });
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
        .chain(extra::SPECS.iter().flat_map(|s| s.files).filter(|file| {
            !matches!(
                **file,
                "README.md" | "readme.md" | "pyproject.toml" | "build.gradle" | "build.gradle.kts"
            )
        }))
        .any(|name| host.project_file_depth(cwd, name, &cancel).is_some())
}

#[cfg(test)]
mod spelling_tests {
    use super::*;
    #[test]
    fn ambiguous_probes_keep_only_existing_spellings_in_runner_order() {
        let root = tempfile::tempdir().unwrap();
        let dir = crate::plugin::fs_safe::open_dir(root.path()).unwrap();
        std::fs::write(root.path().join("Makefile"), "").unwrap();
        std::fs::write(root.path().join("JustFile"), "").unwrap();
        let mut names = vec!["makefile", "Makefile", "justfile", "Justfile", "JustFile"];
        assert!(ambiguous_names(&names));
        prefer_exact_names(&mut names, &dir, &CancelToken::new());
        assert_eq!(names, ["Makefile", "JustFile"]);
        if !root.path().join("makefile").exists() {
            std::fs::write(root.path().join("makefile"), "").unwrap();
            let mut both = vec!["makefile", "Makefile"];
            prefer_exact_names(&mut both, &dir, &CancelToken::new());
            assert_eq!(both, ["makefile", "Makefile"]);
        }
    }
}
