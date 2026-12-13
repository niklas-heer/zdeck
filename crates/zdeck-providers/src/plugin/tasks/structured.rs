//! Static parsers for structured task manifests: go-task `Taskfile.yml`
//! (and its naming variants) and Deno `deno.json` / `deno.jsonc`.
//!
//! Nothing here runs. Templates such as `{{.VAR}}` stay literal text,
//! `includes:` and imports are never followed, and dependencies resolve only
//! against tasks defined in the same document. A dependency cycle or shared
//! dependency contributes its steps at most once.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;
use serde_yaml_ng::Value as Yaml;

use super::Recipe;
use super::scripts::{PreviewStops, contains_pair};

/// go-task default Taskfile names, in the order `task` searches them.
pub(super) const TASKFILE_NAMES: &[&str] = &[
    "Taskfile.yml",
    "taskfile.yml",
    "Taskfile.yaml",
    "taskfile.yaml",
    "Taskfile.dist.yml",
    "taskfile.dist.yml",
    "Taskfile.dist.yaml",
    "taskfile.dist.yaml",
];

/// Deno configuration names, in the order `deno` prefers them.
pub(super) const DENO_NAMES: &[&str] = &["deno.json", "deno.jsonc"];

/// Most tasks expanded into one preview, cycles and diamonds included.
const MAX_EXPANDED: usize = 32;
/// Most steps collected into one preview.
const MAX_STEPS: usize = 128;

/// One task as written, before dependency expansion.
#[derive(Default)]
struct Task {
    description: Option<String>,
    deps: Vec<String>,
    steps: Vec<Step>,
    deferred: Vec<Step>,
    stops: PreviewStops,
}

/// A command line or a call to another task.
enum Step {
    Command(String),
    Call(String),
}

/// Dependency expansion over one document's tasks.
struct Graph<'a> {
    tasks: &'a BTreeMap<String, Task>,
    aliases: &'a BTreeMap<String, String>,
    include_namespaces: &'a BTreeSet<String>,
    flattened_includes: bool,
    /// Runner words used to render calls that do not resolve locally.
    runner: &'static str,
}

impl Graph<'_> {
    fn resolve<'n>(&'n self, name: &'n str) -> Option<(&'n str, &'n Task)> {
        let name = self.aliases.get(name).map_or(name, String::as_str);
        self.tasks
            .get_key_value(name)
            .map(|(key, task)| (key.as_str(), task))
    }

    fn script(&self, name: &str) -> (Option<String>, PreviewStops) {
        let mut seen = BTreeSet::new();
        let mut lines = Vec::new();
        let mut stops = PreviewStops::default();
        if self.flattened_includes {
            stops.mark(PreviewStops::INCLUDES);
        }
        self.expand(name, &mut seen, &mut lines, &mut stops);
        if seen.len() >= MAX_EXPANDED || lines.len() >= MAX_STEPS {
            lines.truncate(MAX_STEPS);
            stops.mark(PreviewStops::TRUNCATED);
        }
        let lines: Vec<String> = lines.into_iter().filter(|line| !line.is_empty()).collect();
        ((!lines.is_empty()).then(|| lines.join("\n")), stops)
    }

    fn expand<'n>(
        &'n self,
        name: &'n str,
        seen: &mut BTreeSet<&'n str>,
        lines: &mut Vec<String>,
        stops: &mut PreviewStops,
    ) {
        let Some((key, task)) = self.resolve(name) else {
            lines.push(format!("{} {name}", self.runner));
            stops.mark(PreviewStops::UNRESOLVED);
            if self.flattened_includes
                || name
                    .split_once(':')
                    .is_some_and(|(ns, _)| self.include_namespaces.contains(ns))
                || !self.include_namespaces.is_empty()
            {
                stops.mark(PreviewStops::INCLUDES);
            }
            if contains_pair(name, "{{", "}}") {
                stops.mark(PreviewStops::RUNNER_EXPANSION);
            }
            return;
        };
        if seen.len() >= MAX_EXPANDED || lines.len() >= MAX_STEPS {
            stops.mark(PreviewStops::TRUNCATED);
            return;
        }
        if !seen.insert(key) {
            return;
        }
        stops.merge(task.stops);
        for dep in &task.deps {
            if lines.len() >= MAX_STEPS {
                stops.mark(PreviewStops::TRUNCATED);
                return;
            }
            self.expand(dep, seen, lines, stops);
        }
        for step in task.steps.iter().chain(&task.deferred) {
            if lines.len() >= MAX_STEPS {
                stops.mark(PreviewStops::TRUNCATED);
                return;
            }
            match step {
                Step::Command(command) => {
                    let available = MAX_STEPS.saturating_sub(lines.len());
                    let total = command.lines().count();
                    if total > available {
                        stops.mark(PreviewStops::TRUNCATED);
                    }
                    lines.extend(
                        command
                            .lines()
                            .take(available)
                            .map(str::trim)
                            .map(String::from),
                    );
                }
                Step::Call(callee) => self.expand(callee, seen, lines, stops),
            }
        }
    }

    fn recipes(&self, order: &[String]) -> Vec<Recipe> {
        order
            .iter()
            .take(super::MAX_PROJECT_TASKS.saturating_add(1))
            .filter_map(|name| {
                let task = self.tasks.get(name)?;
                let (script, stops) = self.script(name);
                Some(Recipe {
                    args: vec![name.clone()],
                    description: task.description.clone(),
                    script,
                    stops,
                })
            })
            .collect()
    }
}

/// Parse a go-task Taskfile. Internal and wildcard tasks are not listed but
/// still expand as dependencies.
pub(super) fn task(text: &str) -> Vec<Recipe> {
    let Ok(mut doc) = serde_yaml_ng::from_str::<Yaml>(text) else {
        return Vec::new();
    };
    if doc.apply_merge().is_err() {
        return Vec::new();
    }
    let Some(entries) = doc.get("tasks").and_then(Yaml::as_mapping) else {
        return Vec::new();
    };
    let mut include_namespaces = BTreeSet::new();
    let mut flattened_includes = false;
    if let Some(includes) = doc.get("includes").and_then(Yaml::as_mapping) {
        for (key, value) in includes {
            if let Some(ns) = yaml_key(key) {
                include_namespaces.insert(ns);
            }
            if value.get("flatten").and_then(Yaml::as_bool) == Some(true) {
                flattened_includes = true;
            }
        }
    }
    let mut tasks = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    let mut order = Vec::new();
    for (key, value) in entries {
        let Some(name) = yaml_key(key) else {
            continue;
        };
        let (task, internal, names) = taskfile_task(value);
        for alias in names {
            aliases.entry(alias).or_insert_with(|| name.clone());
        }
        if !internal && !name.contains('*') {
            order.push(name.clone());
        }
        tasks.insert(name, task);
    }
    Graph {
        tasks: &tasks,
        aliases: &aliases,
        include_namespaces: &include_namespaces,
        flattened_includes,
        runner: "task",
    }
    .recipes(&order)
}

fn yaml_key(key: &Yaml) -> Option<String> {
    match key {
        Yaml::String(name) => Some(name.clone()),
        Yaml::Number(number) => Some(number.to_string()),
        _ => None,
    }
    .filter(|name| !name.trim().is_empty())
}

fn yaml_text(value: &Yaml) -> Option<String> {
    match value {
        Yaml::String(text) => Some(text.clone()),
        Yaml::Number(number) => Some(number.to_string()),
        Yaml::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// A task reference; a leading `:` names the root Taskfile.
fn task_ref(value: &str) -> String {
    value.trim().trim_start_matches(':').to_owned()
}

fn taskfile_task(value: &Yaml) -> (Task, bool, Vec<String>) {
    let mut task = Task::default();
    match value {
        Yaml::String(_) | Yaml::Number(_) => {
            if let Some(cmd) = yaml_text(value) {
                if contains_pair(&cmd, "{{", "}}") {
                    task.stops.mark(PreviewStops::RUNNER_EXPANSION);
                }
                task.steps.push(Step::Command(cmd));
            }
        }
        Yaml::Sequence(items) => taskfile_cmds(items, &mut task),
        Yaml::Mapping(map) => {
            task.description = map
                .get("desc")
                .and_then(Yaml::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned);
            if let Some(vars) = map.get("vars").and_then(Yaml::as_mapping)
                && vars.values().any(|val| val.get("sh").is_some())
            {
                task.stops.mark(PreviewStops::RUNNER_EXPANSION);
            }
            if let Some(deps) = map.get("deps").and_then(Yaml::as_sequence) {
                for dep in deps {
                    if dep.get("for").is_some() {
                        task.stops.mark(PreviewStops::RUNNER_EXPANSION);
                    }
                    if let Some(name) = dep
                        .as_str()
                        .or_else(|| dep.get("task").and_then(Yaml::as_str))
                    {
                        if contains_pair(name, "{{", "}}") {
                            task.stops.mark(PreviewStops::RUNNER_EXPANSION);
                        }
                        task.deps.push(task_ref(name));
                    } else {
                        task.stops.mark(PreviewStops::UNRESOLVED);
                    }
                }
            }
            match map.get("cmds") {
                Some(Yaml::Sequence(items)) => taskfile_cmds(items, &mut task),
                Some(other) => {
                    if let Some(cmd) = yaml_text(other) {
                        if contains_pair(&cmd, "{{", "}}") {
                            task.stops.mark(PreviewStops::RUNNER_EXPANSION);
                        }
                        task.steps.push(Step::Command(cmd));
                    } else {
                        task.stops.mark(PreviewStops::UNRESOLVED);
                    }
                }
                None => {}
            }
            if let Some(cmd) = map.get("cmd").and_then(yaml_text) {
                if contains_pair(&cmd, "{{", "}}") {
                    task.stops.mark(PreviewStops::RUNNER_EXPANSION);
                }
                task.steps.push(Step::Command(cmd));
            }
            let internal = map.get("internal").and_then(Yaml::as_bool) == Some(true);
            let aliases = map
                .get("aliases")
                .and_then(Yaml::as_sequence)
                .map_or_else(Vec::new, |items| {
                    items.iter().filter_map(yaml_text).collect()
                });
            return (task, internal, aliases);
        }
        _ => {}
    }
    (task, false, Vec::new())
}

fn taskfile_cmds(items: &[Yaml], task: &mut Task) {
    for item in items {
        match item {
            Yaml::Mapping(map) => {
                if map.contains_key("for") {
                    task.stops.mark(PreviewStops::RUNNER_EXPANSION);
                }
                if let Some(step) = taskfile_step(item) {
                    note_taskfile_step_expansion(&step, &mut task.stops);
                    task.steps.push(step);
                } else if let Some(deferred_val) = map.get("defer") {
                    if let Some(deferred) = taskfile_step(deferred_val) {
                        note_taskfile_step_expansion(&deferred, &mut task.stops);
                        task.deferred.push(deferred);
                    } else {
                        task.stops.mark(PreviewStops::UNRESOLVED);
                    }
                } else {
                    task.stops.mark(PreviewStops::UNRESOLVED);
                }
            }
            other => {
                if let Some(step) = taskfile_step(other) {
                    note_taskfile_step_expansion(&step, &mut task.stops);
                    task.steps.push(step);
                } else {
                    task.stops.mark(PreviewStops::UNRESOLVED);
                }
            }
        }
    }
}

fn note_taskfile_step_expansion(step: &Step, stops: &mut PreviewStops) {
    let text = match step {
        Step::Command(text) | Step::Call(text) => text.as_str(),
    };
    if contains_pair(text, "{{", "}}") {
        stops.mark(PreviewStops::RUNNER_EXPANSION);
    }
}

/// A command string, `{cmd: ...}` (also inside `for:` loops), or `{task: ...}`.
fn taskfile_step(item: &Yaml) -> Option<Step> {
    if let Some(callee) = item.get("task").and_then(Yaml::as_str) {
        return Some(Step::Call(task_ref(callee)));
    }
    item.get("cmd")
        .and_then(yaml_text)
        .or_else(|| (!item.is_mapping()).then(|| yaml_text(item)).flatten())
        .map(Step::Command)
}

/// Parse a Deno `deno.json` or `deno.jsonc` configuration.
pub(super) fn deno(text: &str) -> Vec<Recipe> {
    let Ok(doc) = serde_json::from_str::<Json>(&strip_jsonc(text)) else {
        return Vec::new();
    };
    let Some(entries) = doc.get("tasks").and_then(Json::as_object) else {
        return Vec::new();
    };
    let mut tasks = BTreeMap::new();
    let mut order = Vec::new();
    for (name, value) in entries {
        if name.trim().is_empty() {
            continue;
        }
        let mut task = Task::default();
        match value {
            Json::String(command) => task.steps.push(Step::Command(command.clone())),
            Json::Object(map) => {
                task.steps.extend(
                    map.get("command")
                        .and_then(Json::as_str)
                        .map(|command| Step::Command(command.to_owned())),
                );
                task.description = map
                    .get("description")
                    .and_then(Json::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned);
                if let Some(deps) = map.get("dependencies").and_then(Json::as_array) {
                    task.deps
                        .extend(deps.iter().filter_map(Json::as_str).map(str::to_owned));
                }
            }
            _ => continue,
        }
        order.push(name.clone());
        tasks.insert(name.clone(), task);
    }
    let empty_aliases = BTreeMap::new();
    let empty_includes = BTreeSet::new();
    Graph {
        tasks: &tasks,
        aliases: &empty_aliases,
        include_namespaces: &empty_includes,
        flattened_includes: false,
        runner: "deno task",
    }
    .recipes(&order)
}

/// Turn JSONC into JSON: drop `//` and `/* */` comments, a leading byte order
/// mark, and trailing commas before `}` or `]`. String contents are untouched.
pub(super) fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    // Byte offset of a comma not yet followed by another value.
    let mut pending_comma: Option<usize> = None;
    while let Some(ch) = chars.next() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '/' if chars.peek() == Some(&'/') => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut star = false;
                for next in chars.by_ref() {
                    if star && next == '/' {
                        break;
                    }
                    star = next == '*';
                }
                out.push(' ');
            }
            '}' | ']' => {
                if let Some(at) = pending_comma.take() {
                    out.replace_range(at..=at, " ");
                }
                out.push(ch);
            }
            ',' => {
                pending_comma = Some(out.len());
                out.push(ch);
            }
            ch if ch.is_whitespace() => out.push(ch),
            _ => {
                pending_comma = None;
                in_string = ch == '"';
                out.push(ch);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    fn find<'a>(recipes: &'a [Recipe], name: &str) -> &'a Recipe {
        recipes
            .iter()
            .find(|recipe| recipe.args == [name])
            .unwrap_or_else(|| panic!("missing {name}"))
    }

    fn names(recipes: &[Recipe]) -> Vec<&str> {
        recipes
            .iter()
            .flat_map(|recipe| recipe.args.iter().map(String::as_str))
            .collect()
    }

    #[test]
    fn taskfile_shorthand_forms() {
        let recipes = task(
            "version: '3'\ntasks:\n  one: echo one\n  many:\n    - echo a\n    - echo b\n  single:\n    cmd: go build\n",
        );
        assert_eq!(names(&recipes), ["one", "many", "single"]);
        assert_eq!(find(&recipes, "one").script.as_deref(), Some("echo one"));
        assert_eq!(
            find(&recipes, "many").script.as_deref(),
            Some("echo a\necho b")
        );
        assert_eq!(find(&recipes, "single").script.as_deref(), Some("go build"));
        assert!(recipes.iter().all(|recipe| recipe.description.is_none()));
    }

    #[test]
    fn taskfile_real_format() {
        let text = r#"
version: '3'

vars:
  GREETING: Hello

includes:
  docs: ./docs/Taskfile.yml

tasks:
  default:
    cmds:
      - task: build

  build:
    desc: Build the {{.GREETING}} binary
    summary: |
      Long summary text.
    aliases: [b]
    deps: [generate, {task: lint, vars: {STRICT: true}}]
    cmds:
      - go build -o bin/app ./cmd/app
      - cmd: echo built {{.GREETING}}
        silent: true
      - defer: rm -rf tmp
      - for: [a, b]
        cmd: echo {{.ITEM}}
      - task: docs:serve

  generate:
    internal: true
    cmds: [go generate ./...]

  lint: golangci-lint run

  'release:*':
    cmds: ["echo {{index .MATCH 0}}"]
"#;
        let recipes = task(text);
        assert_eq!(names(&recipes), ["default", "build", "lint"]);
        let build = find(&recipes, "build");
        assert_eq!(
            build.description.as_deref(),
            Some("Build the {{.GREETING}} binary")
        );
        assert_eq!(
            build.script.as_deref(),
            Some(
                "go generate ./...\ngolangci-lint run\ngo build -o bin/app ./cmd/app\n\
                 echo built {{.GREETING}}\necho {{.ITEM}}\ntask docs:serve\nrm -rf tmp"
            )
        );
        assert!(build.stops.has(PreviewStops::INCLUDES));
        assert!(build.stops.has(PreviewStops::UNRESOLVED));
        assert!(build.stops.has(PreviewStops::RUNNER_EXPANSION));
        assert_eq!(find(&recipes, "lint").stops, PreviewStops::default());
        assert!(
            find(&recipes, "default")
                .script
                .as_deref()
                .is_some_and(|s| s.contains("go build"))
        );
        assert!(find(&recipes, "default").stops.has(PreviewStops::INCLUDES));
    }

    #[test]
    fn taskfile_aliases_and_root_refs_resolve() {
        let recipes = task(
            "tasks:\n  a:\n    deps: [':b']\n    cmds: [echo a]\n  real:\n    aliases: [b]\n    cmds: [echo b]\n",
        );
        assert_eq!(
            find(&recipes, "a").script.as_deref(),
            Some("echo b\necho a")
        );
    }

    #[test]
    fn taskfile_cycles_and_diamonds_expand_once() {
        let recipes = task(
            "tasks:\n  a: {deps: [b, c], cmds: [echo a]}\n  b: {deps: [d], cmds: [echo b]}\n  c: {deps: [d, a], cmds: [echo c]}\n  d: {cmds: [echo d, {task: a}]}\n",
        );
        assert_eq!(
            find(&recipes, "a").script.as_deref(),
            Some("echo d\necho b\necho c\necho a")
        );
        assert_eq!(
            find(&recipes, "d").script.as_deref(),
            Some("echo d\necho b\necho c\necho a")
        );
    }

    #[test]
    fn taskfile_merge_keys_apply() {
        let recipes = task(
            "x-base: &base\n  desc: Shared\n  cmds: [echo base]\ntasks:\n  one:\n    <<: *base\n",
        );
        let one = find(&recipes, "one");
        assert_eq!(one.description.as_deref(), Some("Shared"));
        assert_eq!(one.script.as_deref(), Some("echo base"));
    }

    #[test]
    fn taskfile_invalid_or_empty_yields_nothing() {
        assert_eq!(task(""), []);
        assert_eq!(task("tasks: ["), []);
        assert_eq!(task("version: '3'\n"), []);
        assert_eq!(task("tasks:\n  a: echo\n  a: echo\n"), []);
        let recipes = task("tasks:\n  empty: {}\n");
        assert_eq!(find(&recipes, "empty").script, None);
    }

    #[test]
    fn taskfile_dependency_blowup_is_capped() {
        let mut text = String::from("tasks:\n");
        for index in 0..200 {
            let next = index + 1;
            let _ = writeln!(
                text,
                "  t{index}: {{deps: [t{next}], cmds: [echo {index}]}}"
            );
        }
        let recipes = task(&text);
        let t0 = find(&recipes, "t0");
        assert!(t0.stops.has(PreviewStops::TRUNCATED));
        let script = t0.script.clone().unwrap_or_default();
        assert!(script.lines().count() <= MAX_STEPS);
    }

    #[test]
    fn deno_string_and_object_tasks() {
        let recipes = deno(
            r#"{
  "tasks": {
    "dev": "deno run --watch main.ts",
    "build": {
      "description": "Build the app",
      "command": "deno compile main.ts",
      "dependencies": ["check", "missing"]
    },
    "check": "deno check main.ts",
    "all": { "dependencies": ["build", "dev"] },
    "bad": 3
  }
}"#,
        );
        assert_eq!(names(&recipes).len(), 4);
        let build = find(&recipes, "build");
        assert_eq!(build.description.as_deref(), Some("Build the app"));
        assert_eq!(
            build.script.as_deref(),
            Some("deno check main.ts\ndeno task missing\ndeno compile main.ts")
        );
        assert!(build.stops.has(PreviewStops::UNRESOLVED));
        assert!(!build.stops.has(PreviewStops::INCLUDES));
        assert_eq!(find(&recipes, "dev").stops, PreviewStops::default());
        assert_eq!(
            find(&recipes, "all").script.as_deref(),
            Some(
                "deno check main.ts\ndeno task missing\ndeno compile main.ts\ndeno run --watch main.ts"
            )
        );
    }

    #[test]
    fn deno_cycles_expand_once() {
        let recipes = deno(
            r#"{"tasks":{"a":{"command":"echo a","dependencies":["b"]},"b":{"command":"echo b","dependencies":["a"]}}}"#,
        );
        assert_eq!(
            find(&recipes, "a").script.as_deref(),
            Some("echo b\necho a")
        );
    }

    #[test]
    fn deno_jsonc_comments_and_trailing_commas() {
        let recipes = deno(
            "\u{feff}{\n  // line comment\n  \"imports\": { \"@std/\": \"jsr:@std/\", },\n  /* block\n  comment */\n  \"tasks\": {\n    \"url\": \"curl https://example.com/a//b /* not */\", // trailing\n    \"q\": \"echo \\\"x,]\\\" ,\",\n  },\n}\n",
        );
        assert_eq!(
            find(&recipes, "url").script.as_deref(),
            Some("curl https://example.com/a//b /* not */")
        );
        assert_eq!(
            find(&recipes, "q").script.as_deref(),
            Some("echo \"x,]\" ,")
        );
    }

    #[test]
    fn deno_invalid_or_missing_tasks_yield_nothing() {
        assert_eq!(deno(""), []);
        assert_eq!(deno("{\"tasks\": "), []);
        assert_eq!(deno("{\"imports\": {}}"), []);
        assert_eq!(deno("[1, 2,]"), []);
    }

    #[test]
    fn jsonc_keeps_plain_json() {
        let json = "{\"a\": [1, 2], \"b\": \"//\"}";
        assert_eq!(strip_jsonc(json), json);
    }
}
