//! Additional runners use one parser for discovery, X-Ray and completion.
//! Only known prefixes and literal task arguments reach the command line.
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::{MAX_PROJECT_TASKS, ProjectTasks, Recipe, nearest_manifests, recipe_task, structured};
use crate::CancelToken;
use crate::plugin::{PluginHost, iface};
use zdeck_core::{Candidate, CandidateKind, CursorContext, QueryError, SourceId, Suffix};

pub(in crate::plugin) struct Spec {
    pub(in crate::plugin) prefix: &'static str,
    pub(super) files: &'static [&'static str],
    parse: fn(&str) -> Vec<Recipe>,
}

pub(in crate::plugin) const SPECS: &[Spec] = &[
    Spec {
        prefix: "gradle",
        files: &["build.gradle", "build.gradle.kts"],
        parse: super::gradle::gradle,
    },
    Spec {
        prefix: "mask",
        files: &["maskfile.md", "Maskfile.md"],
        parse: super::markdown::mask,
    },
    Spec {
        prefix: "xc",
        files: &["README.md", "readme.md"],
        parse: super::markdown::xc,
    },
    Spec {
        prefix: "cargo make",
        files: &["Makefile.toml"],
        parse: super::python_cargo::cargo_make,
    },
    Spec {
        prefix: "poe",
        files: &["pyproject.toml", "poe_tasks.toml"],
        parse: super::python_cargo::poe,
    },
    Spec {
        prefix: "uv run",
        files: &["pyproject.toml"],
        parse: super::python_cargo::python,
    },
    Spec {
        prefix: "poetry run",
        files: &["pyproject.toml"],
        parse: super::python_cargo::poetry,
    },
    Spec {
        prefix: "task",
        files: structured::TASKFILE_NAMES,
        parse: structured::task,
    },
    Spec {
        prefix: "deno task",
        files: structured::DENO_NAMES,
        parse: structured::deno,
    },
];

impl Spec {
    fn matches(&self, command: &str) -> bool {
        command
            .strip_prefix(self.prefix)
            .is_some_and(|rest| rest.starts_with(' '))
    }

    fn load(
        &self,
        cwd: &str,
        host: &dyn PluginHost,
        cancel: &CancelToken,
    ) -> Option<(usize, &'static str, Vec<Recipe>)> {
        let (depth, files) = nearest_manifests(self.files, cwd, host, cancel)?;
        let file = *files.first()?;
        let dir = Path::new(cwd).ancestors().nth(depth)?.to_str()?;
        let text = host.read_local_manifest(dir, file, cancel)?;
        Some((depth, file, (self.parse)(&text)))
    }
}

/// Prefer a local, executable Gradle wrapper. Inspect its mode only.
fn gradle_wrapper(cwd: &str, host: &dyn PluginHost) -> bool {
    use crate::plugin::fs_safe::{Probe, open_confined_regular};
    host.workspace_dir(cwd).is_some_and(|dir| {
        matches!(open_confined_regular(&dir,&["gradlew"]),Probe::Found(file) if file.metadata().is_ok_and(|meta|meta.permissions().mode() & 0o111 != 0))
    })
}

pub(super) fn groups(
    cwd: &str,
    host: &dyn PluginHost,
    cancel: &CancelToken,
    command: Option<&str>,
) -> Result<Vec<ProjectTasks>, QueryError> {
    let mut groups = Vec::new();
    for spec in SPECS {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        let wants_wrapper =
            spec.prefix == "gradle" && command.is_some_and(|line| line.starts_with("./gradlew "));
        if !wants_wrapper && command.is_some_and(|line| !spec.matches(line)) {
            continue;
        }
        let Some((depth, file, recipes)) = spec.load(cwd, host, cancel) else {
            continue;
        };
        let prefix = if spec.prefix == "gradle"
            && depth == 0
            && (command.is_none() || wants_wrapper)
            && gradle_wrapper(cwd, host)
        {
            "./gradlew"
        } else {
            spec.prefix
        };
        let path = "../".repeat(depth);
        let source = format!("{path}{file}");
        let mut group = ProjectTasks::default();
        for recipe in recipes {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            if group.entries.len() >= MAX_PROJECT_TASKS {
                group.truncated = true;
                break;
            }
            if let Some(mut task) = recipe_task(prefix, recipe, &source) {
                if depth > 0 {
                    task.command = format!(
                        "(builtin cd -- {} && {})",
                        path.trim_end_matches('/'),
                        task.command
                    );
                }
                if task.command.len() <= 1024 && command.is_none_or(|line| line == task.command) {
                    group.entries.push(task);
                }
            }
        }
        groups.push(group);
    }
    Ok(groups)
}

/// Complete one argument at a time, including nested Markdown headings.
pub(in crate::plugin) fn complete(
    command: &str,
    ctx: &CursorContext,
    cwd: &str,
    host: &dyn PluginHost,
    cancel: &CancelToken,
) -> Result<Vec<Candidate>, QueryError> {
    let Some(words) = ctx.words.get(..ctx.word_index) else {
        return Ok(Vec::new());
    };
    let command = if command == "./gradlew" && gradle_wrapper(cwd, host) {
        "gradle"
    } else {
        command
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for spec in SPECS {
        let mut prefix = spec.prefix.split_whitespace();
        if prefix.next() != Some(command) {
            continue;
        }
        let len = spec.prefix.split_whitespace().count();
        let Some(args) = words.get(len..) else {
            continue;
        };
        if !words.iter().skip(1).take(len.saturating_sub(1)).eq(prefix) {
            continue;
        }
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        let Some((_, file, recipes)) = spec.load(cwd, host, cancel) else {
            continue;
        };
        for recipe in recipes {
            if out.len() >= MAX_PROJECT_TASKS {
                break;
            }
            if !recipe.args.starts_with(args) {
                continue;
            }
            let Some(name) = recipe.args.get(args.len()).cloned() else {
                continue;
            };
            let Some(task) = recipe_task(spec.prefix, recipe, file) else {
                continue;
            };
            if !seen.insert(name.clone()) {
                continue;
            }
            out.push(Candidate {
                value: iface::escape_shell_word(&name),
                display: name,
                description: task.description,
                kind: CandidateKind::Subcommand,
                tag: None,
                source: SourceId::Plugin,
                weight: None,
                suffix: Suffix::Space,
            });
        }
    }
    Ok(out)
}
