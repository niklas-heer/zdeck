//! Extract literal commands from the same bounded input the built-in sees.
//! This is not a runner. Never expand variables, evaluate templates, follow
//! includes, or look outside this snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::Runner;
use crate::plugin::iface::sanitize_display;
use zdeck_core::TaskPreview;
use zdeck_core::output::sensitive_script;

const MAX_SCRIPT_BYTES: usize = 8192;
const MAX_STEPS: usize = 32;
pub(super) const HIDDEN: &str = "[sensitive script hidden]";
pub(super) const LIMIT_REACHED: &str = "[preview limit reached]";

/// Static boundaries where task preview inspection stops.
///
/// Only fixed category flags are stored so manifest values, paths, or
/// arguments can never leak into a preview note.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct PreviewStops(u8);

impl PreviewStops {
    /// External includes, extended manifests, or script files were skipped.
    pub(super) const INCLUDES: Self = Self(1 << 0);
    /// Imported modules or script plugins were skipped.
    pub(super) const IMPORTS: Self = Self(1 << 1);
    /// Referenced dependencies, aliases, or steps could not be resolved locally.
    pub(super) const UNRESOLVED: Self = Self(1 << 2);
    /// Runner templates, variables, loops, or conditional branches were not expanded.
    pub(super) const RUNNER_EXPANSION: Self = Self(1 << 3);
    /// Expansion hit its bounded step, depth, or byte limit.
    pub(super) const TRUNCATED: Self = Self(1 << 4);

    pub(super) const fn merge(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub(super) const fn mark(&mut self, flag: Self) {
        self.0 |= flag.0;
    }

    pub(super) const fn has(self, flag: Self) -> bool {
        (self.0 & flag.0) != 0
    }

    /// Concise, display-safe label naming why the preview is incomplete.
    pub(super) fn note(self) -> Option<String> {
        let mut reasons = Vec::new();
        if self.has(Self::INCLUDES) {
            reasons.push("includes skipped");
        }
        if self.has(Self::IMPORTS) {
            reasons.push("imports skipped");
        }
        if self.has(Self::UNRESOLVED) {
            reasons.push("unresolved steps");
        }
        if self.has(Self::RUNNER_EXPANSION) {
            reasons.push("runner expansion");
        }
        if reasons.is_empty() {
            return None;
        }
        Some(format!("[preview incomplete: {}]", reasons.join(", ")))
    }
}

/// Returns `true` when `text` contains `open` followed later by `close`.
pub(super) fn contains_pair(text: &str, open: &str, close: &str) -> bool {
    text.split_once(open)
        .is_some_and(|(_, rest)| rest.contains(close))
}

#[derive(Default)]
struct TaskEntry {
    file: &'static str,
    steps: Vec<TaskStep>,
    before: Vec<String>,
    after: Vec<String>,
    stops: PreviewStops,
}

enum TaskStep {
    Command(Arc<str>),
    Call(String),
}

pub(super) struct Scripts {
    runner: Runner,
    tasks: BTreeMap<String, TaskEntry>,
    aliases: BTreeMap<String, (&'static str, String)>,
    file_stops: BTreeMap<&'static str, PreviewStops>,
    make_phony: BTreeSet<String>,
    make_patterns: Vec<(String, String)>,
    just_mods: BTreeSet<String>,
    npm_hooks: bool,
}

impl Scripts {
    pub(super) fn parse(runner: Runner, files: &[(&'static str, String)], npm_hooks: bool) -> Self {
        let mut scripts = Self {
            runner,
            tasks: BTreeMap::new(),
            aliases: BTreeMap::new(),
            file_stops: BTreeMap::new(),
            make_phony: BTreeSet::new(),
            make_patterns: Vec::new(),
            just_mods: BTreeSet::new(),
            npm_hooks,
        };
        for (file, text) in files {
            match runner {
                Runner::Mise => scripts.mise(file, text),
                Runner::PackageScripts => scripts.package(file, text),
                Runner::Just => scripts.just(file, text),
                Runner::Make => scripts.make(file, text),
            }
        }
        scripts
    }

    fn mise(&mut self, file: &'static str, text: &str) {
        let Ok(doc) = toml::from_str::<toml::Table>(text) else {
            return;
        };
        if has_nonempty_toml_entry(
            doc.get("task_config")
                .and_then(toml::Value::as_table)
                .and_then(|cfg| cfg.get("includes")),
        ) {
            self.file_stops
                .entry(file)
                .or_default()
                .mark(PreviewStops::INCLUDES);
        }
        let Some(tasks) = doc.get("tasks").and_then(toml::Value::as_table) else {
            return;
        };
        for (name, task) in tasks {
            if self.tasks.contains_key(name) {
                continue;
            }
            let mut entry = TaskEntry {
                file,
                ..TaskEntry::default()
            };
            if let Some(table) = task.as_table() {
                if table
                    .get("file")
                    .and_then(toml::Value::as_str)
                    .is_some_and(|path| !path.trim().is_empty())
                {
                    entry.stops.mark(PreviewStops::INCLUDES);
                }
                for key in ["depends", "wait_for"] {
                    if let Some(deps) = table.get(key) {
                        parse_mise_deps(deps, &mut entry.before, &mut entry.stops);
                    }
                }
                if let Some(post) = table.get("depends_post") {
                    parse_mise_deps(post, &mut entry.after, &mut entry.stops);
                }
                if let Some(run) = table.get("run") {
                    parse_mise_run(run, &mut entry.steps, &mut entry.stops);
                } else if table.contains_key("run_windows") {
                    entry.stops.mark(PreviewStops::RUNNER_EXPANSION);
                }
            } else {
                parse_mise_run(task, &mut entry.steps, &mut entry.stops);
            }
            self.tasks.insert(name.clone(), entry);
        }
    }

    fn package(&mut self, file: &'static str, text: &str) {
        let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else {
            return;
        };
        if let Some(scripts) = doc.get("scripts").and_then(serde_json::Value::as_object) {
            for (name, body) in scripts {
                if let Some(body) = body.as_str() {
                    let mut entry = TaskEntry {
                        file,
                        ..TaskEntry::default()
                    };
                    if !body.trim().is_empty() {
                        entry.steps.push(TaskStep::Command(Arc::from(body)));
                    }
                    self.tasks.insert(name.clone(), entry);
                }
            }
        }
    }

    fn just(&mut self, file: &'static str, text: &str) {
        let mut lines = text.lines().peekable();
        while let Some(header) = lines.next() {
            if header.starts_with(['#', ' ', '\t']) {
                continue;
            }
            let trimmed = header.trim();
            if trimmed.is_empty() || trimmed.starts_with('[') {
                continue;
            }
            let first = trimmed.split_whitespace().next().unwrap_or_default();
            match first {
                "import" | "import?" => {
                    self.file_stops
                        .entry(file)
                        .or_default()
                        .mark(PreviewStops::IMPORTS);
                    continue;
                }
                "mod" | "mod?" => {
                    if let Some(name) = trimmed
                        .split_whitespace()
                        .nth(1)
                        .map(|word| word.trim_matches(['\'', '"']))
                        .filter(|word| !word.is_empty())
                    {
                        self.just_mods.insert(name.to_owned());
                    }
                    continue;
                }
                "alias" => {
                    if let Some(rest) = trimmed.strip_prefix("alias")
                        && let Some((name, target)) = rest.split_once(":=")
                    {
                        let name = name.trim();
                        let target = target.trim();
                        if !name.is_empty() && !target.is_empty() {
                            self.aliases
                                .insert(name.to_owned(), (file, target.to_owned()));
                        }
                    }
                    continue;
                }
                "set" | "export" | "if" | "else" => continue,
                _ => {}
            }
            if trimmed.contains(":=") {
                continue;
            }
            let Some((head, tail)) = split_unquoted_colon(header) else {
                continue;
            };
            let mut body_lines = Vec::new();
            let mut stops = PreviewStops::default();
            if contains_pair(head, "`", "`") {
                stops.mark(PreviewStops::RUNNER_EXPANSION);
            }
            while let Some(line) =
                lines.next_if(|line| line.trim().is_empty() || line.starts_with([' ', '\t']))
            {
                let step = line.trim();
                if !step.is_empty() && !step.starts_with('#') {
                    let cleaned = step.trim_start_matches(['@', '-', '+']).trim_start();
                    if has_just_expansion(cleaned) {
                        stops.mark(PreviewStops::RUNNER_EXPANSION);
                    }
                    body_lines.push(cleaned);
                }
            }
            let Some(name) = head.split_whitespace().next() else {
                continue;
            };
            let name = name.trim_start_matches('@');
            if name.is_empty() {
                continue;
            }
            let (before, after) = parse_just_deps(tail, &mut stops);
            let mut commands = Vec::new();
            if !body_lines.is_empty() {
                commands.push(TaskStep::Command(Arc::from(body_lines.join("\n"))));
            }
            self.tasks.insert(
                name.to_owned(),
                TaskEntry {
                    file,
                    steps: commands,
                    before,
                    after,
                    stops,
                },
            );
        }
    }

    fn make(&mut self, file: &'static str, text: &str) {
        let mut lines = text.lines().peekable();
        let mut in_define = false;
        let mut cond_depth = 0usize;

        while let Some(header) = lines.next() {
            if header.starts_with('\t') {
                continue;
            }
            let trimmed = header.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let first = trimmed.split_whitespace().next().unwrap_or_default();
            if in_define {
                if first == "endef" {
                    in_define = false;
                }
                continue;
            }
            if first == "define" || trimmed.starts_with("override define") {
                in_define = true;
                continue;
            }
            if matches!(first, "include" | "-include" | "sinclude") {
                self.file_stops
                    .entry(file)
                    .or_default()
                    .mark(PreviewStops::INCLUDES);
                continue;
            }
            if matches!(first, "ifeq" | "ifneq" | "ifdef" | "ifndef") {
                cond_depth = cond_depth.saturating_add(1);
                continue;
            }
            if first == "endif" {
                cond_depth = cond_depth.saturating_sub(1);
                continue;
            }
            if matches!(
                first,
                "else" | "export" | "unexport" | "override" | "vpath" | "undefine" | "private"
            ) {
                continue;
            }
            if trimmed.contains("$(eval") || trimmed.contains("${eval") {
                self.file_stops
                    .entry(file)
                    .or_default()
                    .mark(PreviewStops::RUNNER_EXPANSION);
                continue;
            }
            if header.starts_with(' ') {
                continue;
            }
            self.make_rule(file, header, &mut lines, cond_depth > 0);
        }
    }

    fn make_rule(
        &mut self,
        file: &'static str,
        header: &str,
        lines: &mut std::iter::Peekable<std::str::Lines<'_>>,
        conditional: bool,
    ) {
        let Some((head, tail)) = header.split_once(':') else {
            return;
        };
        if head.contains('=') || tail.starts_with('=') || tail.starts_with(":=") {
            return;
        }
        let tail = tail.strip_prefix(':').unwrap_or(tail);
        let mut full_tail = tail.to_owned();
        while full_tail.trim_end().ends_with('\\') {
            if let Some(pos) = full_tail.rfind('\\') {
                full_tail.truncate(pos);
            }
            let Some(next) = lines.next() else {
                break;
            };
            full_tail.push(' ');
            full_tail.push_str(next.trim());
        }

        let mut combined = Vec::new();
        if let Some((_, inline)) = full_tail.split_once(';') {
            let inline = inline.trim();
            if !inline.is_empty() {
                combined.push(
                    inline
                        .trim_start_matches(['@', '-', '+'])
                        .trim_start()
                        .to_owned(),
                );
            }
        }
        while let Some(line) =
            lines.next_if(|line| line.trim().is_empty() || line.starts_with('\t'))
        {
            let step = line.trim();
            if !step.is_empty() && !step.starts_with('#') {
                combined.push(
                    step.trim_start_matches(['@', '-', '+'])
                        .trim_start()
                        .to_owned(),
                );
            }
        }

        let prereq_text = full_tail.split([';', '#']).next().unwrap_or_default();
        let prereqs: Vec<String> = prereq_text
            .split_whitespace()
            .filter(|word| *word != "|" && *word != "\\")
            .take(MAX_STEPS)
            .map(str::to_owned)
            .collect();

        if head.trim() == ".PHONY" {
            self.make_phony.extend(prereqs);
            return;
        }
        if head.trim_start().starts_with('.') {
            return;
        }
        if head.contains('%') {
            for target in head.split_whitespace() {
                if let Some((prefix, suffix)) = target.split_once('%') {
                    self.make_patterns
                        .push((prefix.to_owned(), suffix.to_owned()));
                }
            }
            return;
        }
        if head.contains('$') {
            self.file_stops
                .entry(file)
                .or_default()
                .mark(PreviewStops::RUNNER_EXPANSION);
            return;
        }

        let mut stops = PreviewStops::default();
        if conditional || combined.iter().any(|line| has_make_expansion(line)) {
            stops.mark(PreviewStops::RUNNER_EXPANSION);
        }
        let body: Option<Arc<str>> = (!combined.is_empty()).then(|| Arc::from(combined.join("\n")));

        for name in head.split_whitespace() {
            let entry = self
                .tasks
                .entry(name.to_owned())
                .or_insert_with(|| TaskEntry {
                    file,
                    ..TaskEntry::default()
                });
            entry.stops.merge(stops);
            for dep in &prereqs {
                if entry.before.len() < MAX_STEPS {
                    entry.before.push(dep.clone());
                } else {
                    entry.stops.mark(PreviewStops::TRUNCATED);
                    break;
                }
            }
            if let Some(body) = &body {
                entry.steps.push(TaskStep::Command(Arc::clone(body)));
            }
        }
    }

    fn resolve_alias<'a>(&'a self, mut name: &'a str) -> (&'a str, Option<&'static str>) {
        let mut alias_file = None;
        for _ in 0..MAX_STEPS {
            let Some((file, target)) = self.aliases.get(name) else {
                break;
            };
            alias_file.get_or_insert(*file);
            name = target.as_str();
        }
        (name, alias_file)
    }

    // Visit only named tasks in this snapshot. No imports, shell expansion or
    // external lookups. A cycle or shared dependency contributes at most once.
    fn collect<'a>(
        &'a self,
        name: &str,
        seen: &mut BTreeSet<&'a str>,
        bodies: &mut Vec<&'a str>,
        stops: &mut PreviewStops,
    ) {
        let (resolved, _) = self.resolve_alias(name);
        let Some((key, entry)) = self.tasks.get_key_value(resolved) else {
            self.note_unresolved(resolved, stops);
            return;
        };
        if seen.len() >= MAX_STEPS {
            stops.mark(PreviewStops::TRUNCATED);
            return;
        }
        if !seen.insert(key.as_str()) {
            return;
        }
        if let Some(file_stops) = self.file_stops.get(entry.file) {
            stops.merge(*file_stops);
        }
        stops.merge(entry.stops);
        for dep in &entry.before {
            self.collect(dep, seen, bodies, stops);
        }
        for step in &entry.steps {
            match step {
                TaskStep::Command(body) => {
                    if !body.trim().is_empty() {
                        bodies.push(body);
                    }
                }
                TaskStep::Call(callee) => {
                    self.collect(callee, seen, bodies, stops);
                }
            }
        }
        for dep in &entry.after {
            self.collect(dep, seen, bodies, stops);
        }
    }

    fn note_unresolved(&self, dep: &str, stops: &mut PreviewStops) {
        match self.runner {
            Runner::Make => {
                if has_make_expansion(dep) || matches_make_pattern(dep, &self.make_patterns) {
                    stops.mark(PreviewStops::RUNNER_EXPANSION);
                    stops.mark(PreviewStops::UNRESOLVED);
                } else if self.make_phony.contains(dep)
                    || self
                        .file_stops
                        .values()
                        .any(|s| s.has(PreviewStops::INCLUDES))
                    || (!dep.contains('.') && !dep.contains('/'))
                {
                    stops.mark(PreviewStops::UNRESOLVED);
                }
            }
            Runner::Just => {
                stops.mark(PreviewStops::UNRESOLVED);
                if dep.contains("::") || !self.just_mods.is_empty() {
                    stops.mark(PreviewStops::IMPORTS);
                }
            }
            Runner::Mise => {
                stops.mark(PreviewStops::UNRESOLVED);
            }
            Runner::PackageScripts => {}
        }
    }

    pub(super) fn preview(&self, name: &str, depth: usize) -> Option<TaskPreview> {
        let (resolved, alias_file) = self.resolve_alias(name);
        let file = self
            .tasks
            .get(resolved)
            .map(|entry| entry.file)
            .or(alias_file)?;
        let mut bodies = Vec::new();
        let mut seen = BTreeSet::new();
        let mut stops = self.file_stops.get(file).copied().unwrap_or_default();
        if self.runner == Runner::PackageScripts {
            let pre = format!("pre{name}");
            let post = format!("post{name}");
            if self.npm_hooks {
                if self.tasks.contains_key(&pre) {
                    self.collect(&pre, &mut seen, &mut bodies, &mut stops);
                }
                self.collect(name, &mut seen, &mut bodies, &mut stops);
                if self.tasks.contains_key(&post) {
                    self.collect(&post, &mut seen, &mut bodies, &mut stops);
                }
            } else {
                if self.tasks.contains_key(&pre) || self.tasks.contains_key(&post) {
                    stops.mark(PreviewStops::RUNNER_EXPANSION);
                }
                self.collect(name, &mut seen, &mut bodies, &mut stops);
            }
        } else {
            self.collect(name, &mut seen, &mut bodies, &mut stops);
        }
        render(&format!("{}{file}", "../".repeat(depth)), &bodies, stops)
    }
}

fn has_nonempty_toml_entry(value: Option<&toml::Value>) -> bool {
    match value {
        Some(toml::Value::String(s)) => !s.trim().is_empty(),
        Some(toml::Value::Array(items)) => !items.is_empty(),
        Some(toml::Value::Table(map)) => !map.is_empty(),
        _ => false,
    }
}

fn has_mise_template(text: &str) -> bool {
    contains_pair(text, "{{", "}}") || contains_pair(text, "{%", "%}")
}

fn parse_mise_dep_str(spec: &str, out: &mut Vec<String>, stops: &mut PreviewStops) {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return;
    }
    if has_mise_template(trimmed) || trimmed.contains('*') {
        stops.mark(PreviewStops::RUNNER_EXPANSION);
        stops.mark(PreviewStops::UNRESOLVED);
        return;
    }
    let mut parts = trimmed.split_whitespace();
    if let Some(name) = parts.next() {
        if parts.next().is_some() {
            stops.mark(PreviewStops::RUNNER_EXPANSION);
        }
        if out.len() < MAX_STEPS {
            out.push(name.to_owned());
        } else {
            stops.mark(PreviewStops::TRUNCATED);
        }
    }
}

fn parse_mise_deps(value: &toml::Value, out: &mut Vec<String>, stops: &mut PreviewStops) {
    match value {
        toml::Value::String(spec) => parse_mise_dep_str(spec, out, stops),
        toml::Value::Array(items) => {
            for item in items {
                match item {
                    toml::Value::String(spec) => parse_mise_dep_str(spec, out, stops),
                    toml::Value::Array(args) => {
                        if args.len() > 1 {
                            stops.mark(PreviewStops::RUNNER_EXPANSION);
                        }
                        if let Some(spec) = args.first().and_then(toml::Value::as_str) {
                            parse_mise_dep_str(spec, out, stops);
                        } else {
                            stops.mark(PreviewStops::UNRESOLVED);
                        }
                    }
                    _ => stops.mark(PreviewStops::UNRESOLVED),
                }
            }
        }
        _ => stops.mark(PreviewStops::UNRESOLVED),
    }
}

fn parse_mise_run(value: &toml::Value, out: &mut Vec<TaskStep>, stops: &mut PreviewStops) {
    match value {
        toml::Value::String(body) => {
            if has_mise_template(body) {
                stops.mark(PreviewStops::RUNNER_EXPANSION);
            }
            if !body.trim().is_empty() {
                out.push(TaskStep::Command(Arc::from(body.as_str())));
            }
        }
        toml::Value::Array(items) => {
            for item in items {
                match item {
                    toml::Value::String(body) => {
                        if has_mise_template(body) {
                            stops.mark(PreviewStops::RUNNER_EXPANSION);
                        }
                        if !body.trim().is_empty() {
                            out.push(TaskStep::Command(Arc::from(body.as_str())));
                        }
                    }
                    toml::Value::Table(map) => {
                        let mut found = false;
                        if let Some(name) = map.get("task").and_then(toml::Value::as_str) {
                            found = true;
                            let mut calls = Vec::new();
                            parse_mise_dep_str(name, &mut calls, stops);
                            out.extend(calls.into_iter().map(TaskStep::Call));
                        }
                        if let Some(tasks) = map.get("tasks") {
                            found = true;
                            let mut calls = Vec::new();
                            parse_mise_deps(tasks, &mut calls, stops);
                            out.extend(calls.into_iter().map(TaskStep::Call));
                        }
                        if !found {
                            stops.mark(PreviewStops::UNRESOLVED);
                        }
                    }
                    _ => stops.mark(PreviewStops::UNRESOLVED),
                }
            }
        }
        _ => stops.mark(PreviewStops::UNRESOLVED),
    }
}

fn has_just_expansion(line: &str) -> bool {
    contains_pair(line, "{{", "}}")
}

/// Splits a Just recipe header on its first `:` outside quotes.
fn split_unquoted_colon(line: &str) -> Option<(&str, &str)> {
    let mut quote = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && q == '"' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            ':' => {
                let head = line.get(..idx)?;
                let tail = line.get(idx.saturating_add(1)..)?;
                return Some((head, tail));
            }
            _ => {}
        }
    }
    None
}

fn parse_just_deps(tail: &str, stops: &mut PreviewStops) -> (Vec<String>, Vec<String>) {
    let text = tail.split('#').next().unwrap_or_default().trim();
    let (pre_str, post_str) = text.split_once("&&").map_or((text, ""), |(a, b)| (a, b));
    let mut before = Vec::new();
    let mut after = Vec::new();
    parse_just_dep_list(pre_str, &mut before, stops);
    parse_just_dep_list(post_str, &mut after, stops);
    (before, after)
}

fn parse_just_dep_list(text: &str, out: &mut Vec<String>, stops: &mut PreviewStops) {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.peek().copied() {
        if ch.is_whitespace() {
            let _ = chars.next();
            continue;
        }
        if ch == '(' {
            let _ = chars.next();
            stops.mark(PreviewStops::RUNNER_EXPANSION);
            let mut inner = String::new();
            let mut depth = 1usize;
            for next in chars.by_ref() {
                match next {
                    '(' => depth = depth.saturating_add(1),
                    ')' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                inner.push(next);
            }
            if let Some(name) = inner.split_whitespace().next() {
                if out.len() < MAX_STEPS {
                    out.push(name.to_owned());
                } else {
                    stops.mark(PreviewStops::TRUNCATED);
                }
            }
        } else {
            let mut word = String::new();
            while let Some(next) = chars.peek().copied() {
                if next.is_whitespace() || next == '(' {
                    break;
                }
                word.push(next);
                let _ = chars.next();
            }
            if !word.is_empty() {
                if out.len() < MAX_STEPS {
                    out.push(word);
                } else {
                    stops.mark(PreviewStops::TRUNCATED);
                }
            }
        }
    }
}

/// Returns `true` when `line` contains an unescaped Make `$` expansion
/// (`$(VAR)`, `${VAR}`, `$@`, `$<`, etc.), ignoring escaped `$$`.
fn has_make_expansion(line: &str) -> bool {
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '$' {
            continue;
        }
        match chars.peek().copied() {
            Some('$') => {
                let _ = chars.next();
            }
            Some(next)
                if matches!(next, '(' | '{' | '@' | '<' | '^' | '*' | '?' | '+')
                    || next.is_ascii_alphanumeric()
                    || next == '_' =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn matches_make_pattern(dep: &str, patterns: &[(String, String)]) -> bool {
    patterns.iter().any(|(prefix, suffix)| {
        dep.strip_prefix(prefix.as_str())
            .and_then(|rest| rest.strip_suffix(suffix.as_str()))
            .is_some_and(|stem| !stem.is_empty())
    })
}

/// All providers use the same redaction and preview limits.
pub(super) fn render(source: &str, bodies: &[&str], stops: PreviewStops) -> Option<TaskPreview> {
    let mut lines = Vec::new();
    let mut remaining = MAX_SCRIPT_BYTES;
    let mut hidden_risk = None;
    let mut hit_limit = stops.has(PreviewStops::TRUNCATED);
    for &body in bodies {
        let Some(left) = remaining.checked_sub(body.len()) else {
            hit_limit = true;
            break;
        };
        remaining = left;
        let start = lines.len();
        lines.extend(
            body.lines()
                .map(sanitize_display)
                .filter(|line| !line.is_empty()),
        );
        // Filter what the user would see as well as the raw source.
        // A hidden character can split a credential key in the file.
        if sensitive_script(body) || lines.iter().skip(start).any(|line| sensitive_script(line)) {
            // Never send raw secrets or rule explanations (which can
            // contain arguments) back to the UI. Retain severity only.
            let risks =
                zdeck_core::xray::analyze_risk(body, &zdeck_core::ShellNames::default(), None);
            hidden_risk = hidden_risk.max(zdeck_core::xray::highest_severity(&risks));
            lines.truncate(start);
            lines.push(HIDDEN.to_owned());
        }
    }
    if hit_limit {
        lines.push(String::from(LIMIT_REACHED));
    }
    if let Some(note) = stops.note() {
        lines.push(note);
    }
    if lines.is_empty() {
        return None;
    }
    Some(TaskPreview {
        source: sanitize_display(source),
        hidden_risk,
        script: lines.join("\n"),
    })
}
