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

#[derive(Default)]
pub(super) struct Scripts {
    bodies: BTreeMap<String, (&'static str, Arc<str>)>,
    before: BTreeMap<String, Arc<[String]>>,
    npm_hooks: bool,
}

impl Scripts {
    pub(super) fn parse(runner: Runner, files: &[(&'static str, String)], npm_hooks: bool) -> Self {
        let mut scripts = Self {
            npm_hooks,
            ..Self::default()
        };
        for (file, text) in files {
            match runner {
                Runner::Mise => scripts.mise(file, text),
                Runner::PackageScripts => scripts.package(file, text),
                Runner::Just | Runner::Make => scripts.recipes(file, text, runner == Runner::Make),
            }
        }
        scripts
    }

    fn mise(&mut self, file: &'static str, text: &str) {
        let Ok(doc) = toml::from_str::<toml::Table>(text) else {
            return;
        };
        let Some(tasks) = doc.get("tasks").and_then(toml::Value::as_table) else {
            return;
        };
        for (name, task) in tasks {
            if self.bodies.contains_key(name) {
                continue;
            }
            if let Some(deps) = task.get("depends").and_then(toml::Value::as_array) {
                self.before.insert(
                    name.clone(),
                    deps.iter()
                        .filter_map(toml::Value::as_str)
                        .take(MAX_STEPS)
                        .map(str::to_owned)
                        .collect(),
                );
            }
            let run = task.get("run").unwrap_or(task);
            let body = run.as_array().map_or_else(
                || run.as_str().unwrap_or_default().to_owned(),
                |steps| {
                    steps
                        .iter()
                        .filter_map(toml::Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n")
                },
            );
            self.bodies.insert(name.clone(), (file, body.into()));
        }
    }

    fn package(&mut self, file: &'static str, text: &str) {
        let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else {
            return;
        };
        if let Some(scripts) = doc.get("scripts").and_then(serde_json::Value::as_object) {
            for (name, body) in scripts {
                if let Some(body) = body.as_str() {
                    self.bodies.insert(name.clone(), (file, body.into()));
                }
            }
        }
    }

    fn recipes(&mut self, file: &'static str, text: &str, make: bool) {
        let mut lines = text.lines().peekable();
        while let Some(header) = lines.next() {
            if header.starts_with(['#', ' ', '\t']) || header.contains(":=") {
                continue;
            }
            let Some((head, tail)) = header.split_once(':') else {
                continue;
            };
            let mut steps = Vec::new();
            if make && let Some((_, inline)) = tail.split_once(';') {
                steps.push(inline);
            }
            while let Some(line) = lines.next_if(|line| {
                line.trim().is_empty() || line.starts_with('\t') || (!make && line.starts_with(' '))
            }) {
                let step = line.trim();
                if !step.is_empty() && !step.starts_with('#') {
                    steps.push(step.trim_start_matches(['@', '-', '+']).trim_start());
                }
            }
            let deps: Arc<[String]> = tail
                .split([';', '#'])
                .next()
                .unwrap_or_default()
                .split_whitespace()
                .take(MAX_STEPS)
                .map(str::to_owned)
                .collect();
            let body: Arc<str> = steps.join("\n").into();
            for name in head
                .split_whitespace()
                .take(if make { usize::MAX } else { 1 })
            {
                let name = name.trim_start_matches('@');
                self.before.insert(name.into(), Arc::clone(&deps));
                self.bodies.insert(name.into(), (file, Arc::clone(&body)));
            }
        }
    }

    // Visit only named tasks in this snapshot. No imports, shell expansion or
    // external lookups. A cycle or shared dependency contributes at most once.
    fn collect<'a>(&'a self, name: &str, seen: &mut BTreeSet<&'a str>, steps: &mut Vec<&'a str>) {
        let Some((key, (_, body))) = self.bodies.get_key_value(name) else {
            return;
        };
        if seen.len() >= MAX_STEPS || !seen.insert(key) {
            return;
        }
        if let Some(deps) = self.before.get(name) {
            for dep in &**deps {
                self.collect(dep, seen, steps);
            }
        }
        if !body.trim().is_empty() {
            steps.push(body);
        }
    }

    pub(super) fn preview(&self, name: &str, depth: usize) -> Option<TaskPreview> {
        let (file, _) = self.bodies.get(name)?;
        let mut steps = Vec::new();
        let mut seen = BTreeSet::new();
        if self.npm_hooks {
            self.collect(&format!("pre{name}"), &mut seen, &mut steps);
        }
        self.collect(name, &mut seen, &mut steps);
        if self.npm_hooks {
            self.collect(&format!("post{name}"), &mut seen, &mut steps);
        }
        render(
            &format!("{}{file}", "../".repeat(depth)),
            &steps,
            seen.len() >= MAX_STEPS,
        )
    }
}

/// All providers use the same redaction and preview limits.
pub(super) fn render(source: &str, steps: &[&str], truncated: bool) -> Option<TaskPreview> {
    let mut lines = Vec::new();
    let mut remaining = MAX_SCRIPT_BYTES;
    let mut hidden_risk = None;
    for &body in steps {
        let Some(left) = remaining.checked_sub(body.len()) else {
            lines.push(String::from("[preview limit reached]"));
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
    if truncated {
        lines.push(String::from("[preview limit reached]"));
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
