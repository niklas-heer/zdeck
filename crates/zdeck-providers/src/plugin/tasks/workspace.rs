//! Declared workspace members only. All member paths are traversed from a
//! pinned root descriptor, including the fast path for a recalled command.

use super::{
    BUILTIN_SPECS, BuiltinPlugins, CancelToken, PluginHost, ProjectTasks, QueryError, ScopedHost,
    TASK_SOURCES, extra, package_manager, quote_literal_word, structured,
};
use crate::plugin::fs_safe::{
    MAX_PROJECT_FILE_BYTES, Probe, is_denied_component, open_confined_regular, read_capped_text,
};
use crate::xray::glob_match;
use rustix::fs::{AtFlags, Dir, Mode, OFlags, openat, statat};
use serde_json::Value;
use std::{collections::BTreeSet, os::fd::OwnedFd, path::Path, sync::LazyLock};

const MAX_MEMBERS: usize = 64;
const MAX_ENTRIES: usize = 2048;
const MAX_DEPTH: usize = 6;
const MAX_PATTERNS: usize = 128;
const MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Default)]
struct Workspace {
    include: Vec<Vec<String>>,
    exclude: Vec<Vec<String>>,
    runner: Option<&'static str>,
    truncated: bool,
}

fn allowed(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && !part.contains(['\\', '\u{2028}', '\u{2029}'])
        && !matches!(
            part,
            "node_modules" | "target" | "vendor" | "dist" | "build" | "__pycache__"
        )
        && !is_denied_component(part)
        && quote_literal_word(part).is_some()
}

impl Workspace {
    fn add(&mut self, pattern: &str, exclude: bool) {
        let (pattern, exclude) = pattern
            .strip_prefix('!')
            .map_or((pattern, exclude), |p| (p, true));
        let pattern = pattern
            .strip_prefix("./")
            .unwrap_or(pattern)
            .trim_end_matches('/');
        if pattern.len() > 512 || !pattern.split('/').all(allowed) {
            return;
        }
        if self.include.len().saturating_add(self.exclude.len()) >= MAX_PATTERNS
            || pattern.split('/').count() > MAX_DEPTH
        {
            self.truncated = true;
            return;
        }
        let target = if exclude {
            &mut self.exclude
        } else {
            &mut self.include
        };
        target.push(pattern.split('/').map(str::to_owned).collect());
    }

    fn arrays(&mut self, doc: &Value) {
        for key in ["members", "packages", "exclude", ""] {
            if let Some(items) = doc
                .get(key)
                .or_else(|| key.is_empty().then_some(doc))
                .and_then(Value::as_array)
            {
                for item in items.iter().filter_map(Value::as_str) {
                    self.add(item, key == "exclude");
                }
            }
        }
    }

    fn read(root: &str, host: &dyn PluginHost, cancel: &CancelToken) -> Self {
        let mut ws = Self::default();
        let read = |file| host.read_local_manifest(root, file, cancel);
        let package = read("package.json");
        if let Some(doc) = package
            .as_deref()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            && let Some(obj) = doc.get("workspaces")
        {
            ws.arrays(obj);
        }
        if let Some(doc) =
            read("pnpm-workspace.yaml").and_then(|s| serde_yaml_ng::from_str::<Value>(&s).ok())
        {
            ws.arrays(&doc);
            ws.runner = Some("pnpm");
        }
        if let Some(doc) = read("deno.json")
            .or_else(|| read("deno.jsonc"))
            .and_then(|s| serde_json::from_str::<Value>(&structured::strip_jsonc(&s)).ok())
            && let Some(obj) = doc.get("workspace")
        {
            ws.arrays(obj);
        }
        for (file, key) in [
            ("Cargo.toml", "/workspace"),
            ("pyproject.toml", "/tool/uv/workspace"),
        ] {
            if let Some(doc) = read(file).and_then(|s| toml::from_str::<Value>(&s).ok())
                && let Some(obj) = doc.pointer(key)
            {
                ws.arrays(obj);
            }
        }
        if let Some(settings) = read("settings.gradle.kts").or_else(|| read("settings.gradle")) {
            for line in settings
                .lines()
                .filter_map(|s| s.trim().strip_prefix("include"))
            {
                if !line.starts_with([' ', '(', '\t']) {
                    continue;
                }
                for arg in line
                    .trim()
                    .trim_matches(['(', ')'])
                    .split(',')
                    .map(str::trim)
                {
                    if let Some(name) = arg
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .or_else(|| arg.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                        && !name.contains('$')
                    {
                        ws.add(&name.trim_start_matches(':').replace(':', "/"), false);
                    }
                }
            }
        }
        if !ws.include.is_empty()
            && (ws.runner.is_none()
                || package
                    .as_deref()
                    .is_some_and(|s| s.contains("\"packageManager\"")))
        {
            ws.runner = Some(package_manager(
                root,
                0,
                package.as_deref().unwrap_or("{}"),
                host,
                cancel,
            ));
        }
        ws
    }

    /// Does this directory match a member, or lead to a possible member?
    fn accepts(&self, path: &str) -> (bool, bool) {
        let parts: Vec<_> = path.split('/').collect();
        if self.exclude.iter().any(|p| matches_parts(p, &parts).0) {
            return (false, false);
        }
        self.include
            .iter()
            .fold((false, false), |(hit, deeper), p| {
                let (here, below) = matches_parts(p, &parts);
                (hit || here, deeper || below)
            })
    }
}

// Both the path and pattern have a hard depth limit.
fn matches_parts(pattern: &[String], parts: &[&str]) -> (bool, bool) {
    let Some((first, rest)) = pattern.split_first() else {
        return (parts.is_empty(), false);
    };
    if first == "**" {
        let skip = matches_parts(rest, parts);
        let Some((_, tail)) = parts.split_first() else {
            return (skip.0, true);
        };
        let consume = matches_parts(pattern, tail);
        return (skip.0 || consume.0, skip.1 || consume.1);
    }
    let Some((part, tail)) = parts.split_first() else {
        return (false, true);
    };
    if glob_match(first, part) {
        matches_parts(rest, tail)
    } else {
        (false, false)
    }
}

fn child(base: &OwnedFd, name: &str) -> Option<OwnedFd> {
    if !allowed(name) {
        return None;
    }
    let dir = openat(
        base,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    if statat(&dir, ".git", AtFlags::SYMLINK_NOFOLLOW).err() != Some(rustix::io::Errno::NOENT) {
        return None;
    }
    Some(dir)
}

#[derive(Default)]
struct Walk {
    paths: BTreeSet<String>,
    visited: usize,
    truncated: bool,
}

impl Walk {
    fn collect(
        &mut self,
        ws: &Workspace,
        dir: &OwnedFd,
        prefix: &str,
        depth: usize,
        cancel: &CancelToken,
    ) {
        let Ok(entries) = Dir::read_from(dir) else {
            return;
        };
        let mut names = Vec::new();
        for entry in entries.flatten() {
            if cancel.is_cancelled() {
                return;
            }
            if self.visited >= MAX_ENTRIES {
                self.truncated = true;
                break;
            }
            self.visited = self.visited.saturating_add(1);
            if let Ok(name) = entry.file_name().to_str()
                && allowed(name)
            {
                names.push(name.to_owned());
            }
        }
        names.sort_unstable();
        names.dedup();
        for name in names {
            if cancel.is_cancelled() {
                return;
            }
            if self.paths.len() >= MAX_MEMBERS {
                self.truncated = true;
                return;
            }
            let path = format!("{prefix}{name}");
            let (member, descend) = ws.accepts(&path);
            if !(member || descend) {
                continue;
            }
            let Some(subdir) = child(dir, &name) else {
                continue;
            };
            if member {
                self.paths.insert(path.clone());
            }
            if descend && depth < MAX_DEPTH && self.visited < MAX_ENTRIES {
                self.collect(
                    ws,
                    &subdir,
                    &format!("{path}/"),
                    depth.saturating_add(1),
                    cancel,
                );
            } else if descend {
                self.truncated = true;
            }
        }
    }
}

/// Decode only a path emitted by this picker. Re-encoding and comparing the
/// complete command is required before returning an inspection result.
fn requested(command: &str, base: &str) -> Option<String> {
    let tail = command.strip_prefix("(builtin cd -- ")?;
    for (offset, _) in tail.match_indices(" && ") {
        let raw = tail.get(..offset)?;
        let decoded = raw
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .map_or_else(|| raw.to_owned(), |s| s.replace("'\\''", "'"));
        if quote_literal_word(&decoded).as_deref() != Some(raw) {
            continue;
        }
        let path = decoded.strip_prefix(base)?;
        if path.split('/').count() <= MAX_DEPTH && path.split('/').all(allowed) {
            return Some(path.to_owned());
        }
    }
    None
}

fn member_name(host: &ScopedHost) -> Option<String> {
    for (file, text) in &host.files {
        let name = match *file {
            "package.json" | "deno.json" | "deno.jsonc" => {
                serde_json::from_str::<Value>(&structured::strip_jsonc(text))
                    .ok()
                    .and_then(|d| d.get("name")?.as_str().map(str::to_owned))
            }
            "Cargo.toml" | "pyproject.toml" => toml::from_str::<Value>(text).ok().and_then(|d| {
                d.pointer("/package/name")
                    .or_else(|| d.pointer("/project/name"))?
                    .as_str()
                    .map(str::to_owned)
            }),
            _ => None,
        };
        if let Some(name) = name
            && !name.is_empty()
            && name.len() <= 96
            && quote_literal_word(&name).is_some()
            && !zdeck_core::output::sensitive_script(&name)
        {
            return Some(name);
        }
    }
    None
}

fn snapshot(
    dir: &OwnedFd,
    runner: Option<&'static str>,
    budget: &mut u64,
    cancel: &CancelToken,
) -> ScopedHost {
    // All members use the same sorted list. Only manifest names are shared.
    static NAMES: LazyLock<BTreeSet<&str>> = LazyLock::new(|| {
        BUILTIN_SPECS
            .iter()
            .filter(|s| TASK_SOURCES.iter().any(|t| t.builtin == s.name))
            .flat_map(|s| s.reads.iter().copied())
            .chain(extra::SPECS.iter().flat_map(|s| s.files.iter().copied()))
            .chain(["Cargo.toml"])
            .collect()
    });
    let mut files = Vec::new();
    for &file in NAMES.iter() {
        if *budget == 0 || cancel.is_cancelled() {
            break;
        }
        if let Probe::Found(fd) = open_confined_regular(dir, &[file])
            && let Ok(meta) = fd.metadata()
        {
            if meta.len() > MAX_PROJECT_FILE_BYTES {
                continue;
            }
            if meta.len() > *budget {
                *budget = 0;
                break;
            }
            *budget = budget.saturating_sub(meta.len());
            if let Some(text) = read_capped_text(&fd, meta.len()) {
                files.push((file, text));
            }
        }
    }
    let mut readable: Vec<_> = files.iter().map(|(name, _)| *name).collect();
    if super::ambiguous_names(&readable) {
        super::prefer_exact_names(&mut readable, dir, cancel);
        files.retain(|(file, _)| readable.contains(file));
    }
    ScopedHost { runner, files }
}

pub(super) fn discover(
    builtins: &BuiltinPlugins,
    cwd: &str,
    host: &dyn PluginHost,
    cancel: &CancelToken,
    command: Option<&str>,
) -> Result<Vec<ProjectTasks>, QueryError> {
    let mut groups = Vec::new();
    if !Path::new(cwd).is_absolute() {
        return Ok(groups);
    }
    let mut budget = MAX_BYTES;
    for (depth, root) in Path::new(cwd)
        .ancestors()
        .take(host.project_root_depth(cwd).saturating_add(1))
        .enumerate()
    {
        if cancel.is_cancelled() {
            return Err(QueryError::Cancelled);
        }
        let Some(root) = root.to_str() else {
            continue;
        };
        let Some(dir) = host.workspace_dir(root) else {
            continue;
        };
        let ws = Workspace::read(root, host, cancel);
        if ws.include.is_empty() {
            continue;
        }
        let base = if depth == 0 {
            String::from("./")
        } else {
            "../".repeat(depth)
        };
        let mut walk = Walk::default();
        if let Some(typed) = command {
            if let Some(member) = requested(typed, &base)
                && ws.accepts(&member).0
            {
                walk.paths.insert(member);
            }
        } else {
            walk.collect(&ws, &dir, "", 1, cancel);
        }
        for member in walk.paths {
            if cancel.is_cancelled() {
                return Err(QueryError::Cancelled);
            }
            let path = Path::new(root).join(&member);
            if Path::new(cwd).starts_with(&path) {
                continue;
            }
            let Some(arg) = quote_literal_word(&format!("{base}{member}")) else {
                continue;
            };
            let mut fd = rustix::io::dup(&dir).map_err(|_| QueryError::Unavailable)?;
            let mut valid = true;
            for part in member.split('/') {
                let Some(next) = child(&fd, part) else {
                    valid = false;
                    break;
                };
                fd = next;
            }
            if !valid {
                continue;
            }
            let local = snapshot(&fd, ws.runner, &mut budget, cancel);
            if local.files.is_empty() {
                continue;
            }
            let label = member_name(&local)
                .filter(|name| name != &member)
                .map_or_else(|| member.clone(), |name| format!("{name} · {member}"));
            let mut group = builtins.local_tasks(&path.to_string_lossy(), &local, cancel)?;
            for row in &mut group.entries {
                row.workspace = Some(label.clone());
                row.command = format!("(builtin cd -- {arg} && {})", row.command);
                if let Some(preview) = &mut row.preview {
                    preview.source = format!("{base}{member}/{}", preview.source);
                }
            }
            group.entries.retain(|row| {
                row.command.len() <= 1024 && command.is_none_or(|line| row.command == line)
            });
            groups.push(group);
            if budget == 0 {
                break;
            }
        }
        if ws.truncated || walk.truncated || budget == 0 {
            groups.push(ProjectTasks {
                entries: Vec::new(),
                truncated: true,
            });
        }
        break;
    }
    Ok(groups)
}
