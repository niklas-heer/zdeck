//! Parse cargo-make, Poe the Poet, and Python entry-point manifests into
//! [`Recipe`]s.
//!
//! These parsers only read the given text. They never execute anything,
//! follow `extend` files, Poe `include`s or script files, or expand
//! variables. Each script is the literal source text, with dependencies and
//! referenced tasks inlined before it. Expansion visits each task at most
//! once, so cycles stop, and it is bounded by depth and step count.
//!
//! Formats:
//!
//! - cargo-make `Makefile.toml`: `[tasks.<name>]` with `description`,
//!   `command` + `args`, `script` (string, array, `{ file }`, or
//!   `{ pre, main, post }`), `dependencies`, `alias`, `run_task`, task-level
//!   `extend`, `private`, and `disabled`.
//! - Poe the Poet: `[tool.poe.tasks]` in `pyproject.toml`, or top-level
//!   `[tasks]` in `poe_tasks.toml`. Names starting with `_` are private.
//! - `[project.scripts]` and `[tool.poetry.scripts]`: `name = "module:func"`;
//!   Poetry also accepts `{ reference = "...", type = "console" | "file" }`.

use std::collections::BTreeSet;

use toml::{Table, Value};

use super::Recipe;
use super::scripts::{PreviewStops, contains_pair};

/// Maximum literal steps collected for one recipe.
const MAX_STEPS: usize = 32;
/// Maximum nesting of references, aliases, `extend` chains, and inline tasks.
const MAX_DEPTH: usize = 16;

/// Steps collected while walking one recipe.
#[derive(Default)]
struct Walk<'a> {
    seen: BTreeSet<&'a str>,
    steps: Vec<String>,
    stops: PreviewStops,
}

impl<'a> Walk<'a> {
    fn push(&mut self, step: &str) {
        if step.trim().is_empty() {
            return;
        }
        if self.steps.len() >= MAX_STEPS {
            self.stops.mark(PreviewStops::TRUNCATED);
            return;
        }
        self.steps.push(step.trim_end().to_owned());
    }

    /// Claim a named task. Returns `false` if it was already visited or a
    /// bound was reached, so callers stop without re-expanding it.
    fn enter(&mut self, name: &'a str, depth: usize) -> bool {
        if depth > MAX_DEPTH || self.seen.len() >= MAX_STEPS {
            self.stops.mark(PreviewStops::TRUNCATED);
            return false;
        }
        self.seen.insert(name)
    }

    fn finish(self) -> (Option<String>, PreviewStops) {
        (
            (!self.steps.is_empty()).then(|| self.steps.join("\n")),
            self.stops,
        )
    }
}

fn strings(value: &Value) -> Vec<&str> {
    value.as_array().map_or_else(
        || value.as_str().into_iter().collect(),
        |items| items.iter().filter_map(Value::as_str).collect(),
    )
}

fn is_true(value: Option<&Value>) -> bool {
    value.and_then(Value::as_bool).unwrap_or(false)
}

/// Quote one argument for display only when it would otherwise be ambiguous.
fn display_arg(arg: &str) -> String {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '\\'))
    {
        return arg.to_owned();
    }
    format!("'{}'", arg.replace('\'', "'\\''"))
}

/// First word of a task invocation such as `"build --release"`.
fn invoked(invocation: &str) -> Option<&str> {
    invocation.split_whitespace().next()
}

// ---------------------------------------------------------------------------
// cargo-make
// ---------------------------------------------------------------------------

/// Parse a cargo-make `Makefile.toml`.
pub(super) fn cargo_make(text: &str) -> Vec<Recipe> {
    let Ok(doc) = toml::from_str::<Table>(text) else {
        return Vec::new();
    };
    let Some(tasks) = doc.get("tasks").and_then(Value::as_table) else {
        return Vec::new();
    };
    let file_includes = doc.contains_key("extend");
    let make = CargoMake { tasks };
    tasks
        .iter()
        .filter(|(name, task)| task.is_table() && !name.is_empty() && make.listed(name))
        .take(super::MAX_PROJECT_TASKS.saturating_add(1))
        .map(|(name, _)| {
            let mut walk = Walk::default();
            if file_includes {
                walk.stops.mark(PreviewStops::INCLUDES);
            }
            make.expand(name, &mut walk, 0);
            let (script, stops) = walk.finish();
            Recipe {
                args: vec![name.clone()],
                description: make.description(name),
                script,
                stops,
            }
        })
        .collect()
}

struct CargoMake<'a> {
    tasks: &'a Table,
}

impl<'a> CargoMake<'a> {
    /// Look up `key` on a task, following task-level `extend` chains.
    fn field(&self, name: &str, key: &str) -> Option<&'a Value> {
        let mut current = name;
        for _ in 0..=MAX_DEPTH {
            let task = self.tasks.get(current)?.as_table()?;
            if let Some(value) = task.get(key) {
                return Some(value);
            }
            current = task.get("extend")?.as_str()?;
            if current == name {
                return None;
            }
        }
        None
    }

    fn listed(&self, name: &str) -> bool {
        !is_true(self.field(name, "private")) && !is_true(self.field(name, "disabled"))
    }

    fn alias(&self, name: &str) -> Option<&'a str> {
        self.field(name, "alias")?
            .as_str()
            .filter(|alias| !alias.is_empty())
    }

    fn description(&self, name: &str) -> Option<String> {
        let mut current = name;
        for _ in 0..=MAX_DEPTH {
            if let Some(text) = self.field(current, "description").and_then(Value::as_str) {
                return Some(text.to_owned());
            }
            current = self.alias(current)?;
        }
        None
    }

    fn has_unresolved_extend(&self, name: &str) -> bool {
        let mut current = name;
        for _ in 0..=MAX_DEPTH {
            let Some(task) = self.tasks.get(current).and_then(Value::as_table) else {
                return true;
            };
            let Some(parent) = task.get("extend").and_then(Value::as_str) else {
                return false;
            };
            if parent == name {
                return false;
            }
            if !self.tasks.contains_key(parent) {
                return true;
            }
            current = parent;
        }
        false
    }

    fn expand(&self, name: &str, walk: &mut Walk<'a>, depth: usize) {
        let Some((key, _)) = self.tasks.get_key_value(name) else {
            walk.stops.mark(PreviewStops::UNRESOLVED);
            return;
        };
        if is_true(self.field(name, "disabled")) || !walk.enter(key, depth) {
            return;
        }
        if self.has_unresolved_extend(name) {
            walk.stops.mark(PreviewStops::UNRESOLVED);
        }
        if self.field(name, "condition").is_some() || self.field(name, "condition_script").is_some()
        {
            walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
        }
        let next = depth.saturating_add(1);
        if let Some(alias) = self.alias(name) {
            self.expand(alias, walk, next);
            return;
        }
        if let Some(deps) = self.field(name, "dependencies").and_then(Value::as_array) {
            for dep in deps {
                self.dependency(dep, walk, next);
            }
        }
        if let Some(command) = self.field(name, "command").and_then(Value::as_str) {
            if has_cargo_make_expansion(command, true) {
                walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
            }
            let mut line = command.to_owned();
            for arg in self.field(name, "args").map_or_else(Vec::new, strings) {
                if has_cargo_make_expansion(arg, true) {
                    walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
                }
                line.push(' ');
                line.push_str(&display_arg(arg));
            }
            walk.push(&line);
        } else if let Some(script) = self.field(name, "script") {
            push_script(script, walk);
        }
        if let Some(run) = self.field(name, "run_task") {
            self.run_task(run, walk, next);
        }
    }

    fn dependency(&self, dep: &Value, walk: &mut Walk<'a>, depth: usize) {
        if let Some(name) = dep.as_str() {
            if has_cargo_make_expansion(name, true) {
                walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
            }
            self.expand(name, walk, depth);
            return;
        }
        let Some(name) = dep.get("name").and_then(Value::as_str) else {
            walk.stops.mark(PreviewStops::UNRESOLVED);
            return;
        };
        match dep.get("path").and_then(Value::as_str) {
            // Another makefile or directory: name it, never read it.
            Some(path) => {
                walk.stops.mark(PreviewStops::INCLUDES);
                walk.push(&format!("# dependency: {name} ({path})"));
            }
            None => self.expand(name, walk, depth),
        }
    }

    fn run_task(&self, run: &Value, walk: &mut Walk<'a>, depth: usize) {
        if let Some(name) = run.as_str() {
            self.expand(name, walk, depth);
        } else if let Some(names) = run.get("name") {
            let list = strings(names);
            if list.is_empty() {
                walk.stops.mark(PreviewStops::UNRESOLVED);
            }
            for name in list {
                self.expand(name, walk, depth);
            }
        } else if let Some(candidates) = run.as_array() {
            // Conditional routing: only the first matching entry runs, which
            // depends on the environment. List the candidates literally.
            walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
            let names: Vec<&str> = candidates
                .iter()
                .filter_map(|entry| entry.get("name").and_then(Value::as_str))
                .collect();
            if names.is_empty() {
                walk.stops.mark(PreviewStops::UNRESOLVED);
            } else {
                walk.push(&format!("# run_task (first match): {}", names.join(", ")));
            }
        } else {
            walk.stops.mark(PreviewStops::UNRESOLVED);
        }
    }
}

fn has_cargo_make_expansion(text: &str, include_dollar_var: bool) -> bool {
    contains_pair(text, "%{", "}")
        || contains_pair(text, "@{", "}")
        || (include_dollar_var && contains_pair(text, "${", "}"))
}

fn push_script(script: &Value, walk: &mut Walk<'_>) {
    if let Some(table) = script.as_table() {
        if let Some(file) = table.get("file").and_then(Value::as_str) {
            walk.stops.mark(PreviewStops::INCLUDES);
            walk.push(&format!("# script file: {file}"));
            return;
        }
        for part in ["pre", "main", "post"] {
            if let Some(value) = table.get(part) {
                let text = strings(value).join("\n");
                if has_cargo_make_expansion(&text, false) {
                    walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
                }
                walk.push(&text);
            }
        }
        return;
    }
    let text = strings(script).join("\n");
    if has_cargo_make_expansion(&text, false) {
        walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
    }
    walk.push(&text);
}

// ---------------------------------------------------------------------------
// Poe the Poet
// ---------------------------------------------------------------------------

/// Task keys that select a Poe task type, in lookup order.
const POE_TYPES: &[&str] = &[
    "cmd", "shell", "script", "expr", "ref", "sequence", "parallel", "switch",
];

/// Parse Poe the Poet tasks from `pyproject.toml` or `poe_tasks.toml`.
pub(super) fn poe(text: &str) -> Vec<Recipe> {
    let Ok(doc) = toml::from_str::<Table>(text) else {
        return Vec::new();
    };
    let nested = doc
        .get("tool")
        .and_then(|tool| tool.get("poe"))
        .and_then(Value::as_table);
    // `poe_tasks.toml` may omit the `tool.poe` namespace. A `pyproject.toml`
    // always uses it, so never read its unrelated top-level tables.
    let root = match nested {
        Some(poe) => poe,
        None if doc.contains_key("project") || doc.contains_key("build-system") => {
            return Vec::new();
        }
        None => &doc,
    };
    let Some(tasks) = root.get("tasks").and_then(Value::as_table) else {
        return Vec::new();
    };
    let file_includes = root.contains_key("include") || root.contains_key("include_script");
    let option =
        |key: &str, default: &'static str| root.get(key).and_then(Value::as_str).unwrap_or(default);
    let poe = Poe {
        tasks,
        default_task: option("default_task_type", "cmd"),
        default_item: option("default_array_item_task_type", "ref"),
    };
    tasks
        .iter()
        .filter(|(name, _)| !name.is_empty() && !name.starts_with('_'))
        .take(super::MAX_PROJECT_TASKS.saturating_add(1))
        .map(|(name, task)| {
            let mut walk = Walk::default();
            if file_includes {
                walk.stops.mark(PreviewStops::INCLUDES);
            }
            poe.expand(name, &mut walk, 0);
            let (script, stops) = walk.finish();
            Recipe {
                args: vec![name.clone()],
                description: task.get("help").and_then(Value::as_str).map(str::to_owned),
                script,
                stops,
            }
        })
        .collect()
}

struct Poe<'a> {
    tasks: &'a Table,
    default_task: &'a str,
    default_item: &'a str,
}

impl<'a> Poe<'a> {
    fn expand(&self, invocation: &str, walk: &mut Walk<'a>, depth: usize) {
        let Some((key, task)) = invoked(invocation).and_then(|name| self.tasks.get_key_value(name))
        else {
            walk.stops.mark(PreviewStops::UNRESOLVED);
            return;
        };
        if walk.enter(key, depth) {
            self.task(task, None, walk, depth.saturating_add(1));
        }
    }

    /// Render one task definition. `item_type` overrides the string default
    /// for items inside a sequence or parallel group.
    fn task(&self, task: &'a Value, item_type: Option<&str>, walk: &mut Walk<'a>, depth: usize) {
        if depth > MAX_DEPTH {
            walk.stops.mark(PreviewStops::TRUNCATED);
            return;
        }
        match task {
            Value::String(body) => {
                self.typed(item_type.unwrap_or(self.default_task), body, walk, depth);
            }
            Value::Array(items) => {
                // `default_array_task_type` picks `sequence` or `parallel`;
                // both list their items in order.
                self.items(items, item_type.unwrap_or(self.default_item), walk, depth);
            }
            Value::Table(table) => self.table(table, walk, depth),
            _ => {}
        }
    }

    fn table(&self, table: &'a Table, walk: &mut Walk<'a>, depth: usize) {
        if let Some(deps) = table.get("deps") {
            for dep in strings(deps) {
                self.expand(dep, walk, depth);
            }
        }
        if let Some(uses) = table.get("uses").and_then(Value::as_table) {
            for used in uses.values().filter_map(Value::as_str) {
                self.expand(used, walk, depth);
            }
        }
        let Some((kind, body)) = POE_TYPES
            .iter()
            .find_map(|kind| table.get(*kind).map(|body| (*kind, body)))
        else {
            return;
        };
        let next = depth.saturating_add(1);
        match (kind, body) {
            ("sequence" | "parallel", Value::Array(items)) => {
                let item_type = table
                    .get("default_item_type")
                    .and_then(Value::as_str)
                    .unwrap_or(self.default_item);
                self.items(items, item_type, walk, next);
            }
            ("switch", Value::Array(cases)) => {
                walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
                if let Some(control) = table.get("control") {
                    self.task(control, None, walk, next);
                }
                for case in cases {
                    self.task(case, None, walk, next);
                }
            }
            // `cmd` may also be written as an argument array.
            ("cmd", Value::Array(_)) => {
                let joined = strings(body)
                    .into_iter()
                    .map(display_arg)
                    .collect::<Vec<_>>()
                    .join(" ");
                if table.contains_key("args") && contains_pair(&joined, "${", "}") {
                    walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
                }
                walk.push(&joined);
            }
            (_, Value::String(text)) => {
                if kind == "cmd" && table.contains_key("args") && contains_pair(text, "${", "}") {
                    walk.stops.mark(PreviewStops::RUNNER_EXPANSION);
                }
                self.typed(kind, text, walk, next);
            }
            _ => walk.stops.mark(PreviewStops::UNRESOLVED),
        }
    }

    fn items(&self, items: &'a [Value], item_type: &str, walk: &mut Walk<'a>, depth: usize) {
        for item in items {
            self.task(item, Some(item_type), walk, depth);
        }
    }

    fn typed(&self, kind: &str, body: &str, walk: &mut Walk<'a>, depth: usize) {
        if kind == "ref" {
            self.expand(body, walk, depth);
        } else {
            walk.push(body);
        }
    }
}

// ---------------------------------------------------------------------------
// Python entry points
// ---------------------------------------------------------------------------

/// Parse `[project.scripts]` console entry points from `pyproject.toml`.
pub(super) fn python(text: &str) -> Vec<Recipe> {
    entry_points(text, &["project", "scripts"])
}

/// Parse `[tool.poetry.scripts]` from `pyproject.toml`.
pub(super) fn poetry(text: &str) -> Vec<Recipe> {
    entry_points(text, &["tool", "poetry", "scripts"])
}

fn entry_points(text: &str, path: &[&str]) -> Vec<Recipe> {
    let Ok(doc) = toml::from_str::<Table>(text) else {
        return Vec::new();
    };
    let mut table = &doc;
    for key in path {
        let Some(next) = table.get(*key).and_then(Value::as_table) else {
            return Vec::new();
        };
        table = next;
    }
    table
        .iter()
        .filter(|(name, _)| !name.is_empty())
        .filter_map(|(name, target)| {
            // Poetry tables use `reference`; old releases used `callable`.
            let reference = target.as_str().or_else(|| {
                ["reference", "callable"]
                    .iter()
                    .find_map(|key| target.get(*key).and_then(Value::as_str))
            })?;
            Some(Recipe {
                args: vec![name.clone()],
                description: None,
                script: (!reference.trim().is_empty()).then(|| reference.to_owned()),
                stops: PreviewStops::default(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    fn find<'r>(recipes: &'r [Recipe], name: &str) -> Option<&'r Recipe> {
        recipes.iter().find(|recipe| recipe.args == [name])
    }

    fn script<'r>(recipes: &'r [Recipe], name: &str) -> &'r str {
        find(recipes, name)
            .and_then(|recipe| recipe.script.as_deref())
            .unwrap_or_default()
    }

    fn names(recipes: &[Recipe]) -> Vec<&str> {
        recipes
            .iter()
            .map(|recipe| recipe.args[0].as_str())
            .collect()
    }

    #[test]
    fn cargo_make_reads_commands_scripts_and_dependencies() {
        let recipes = cargo_make(
            r#"
[env]
X = "1"

[tasks.format]
description = "Format code"
command = "cargo"
args = ["fmt", "--", "--emit files"]

[tasks.build]
description = "Build"
dependencies = ["format", { name = "remote", path = "../other" }]
script = '''
echo building
cargo build
'''

[tasks.steps]
script = ["echo one", "echo two"]

[tasks.wrapped]
script.pre = "echo pre"
script.main = ["echo main"]
script.post = "echo post"

[tasks.external]
script = { file = "scripts/run.sh" }
"#,
        );
        assert_eq!(
            names(&recipes),
            ["build", "external", "format", "steps", "wrapped"]
        );
        let format = find(&recipes, "format").unwrap();
        assert_eq!(format.description.as_deref(), Some("Format code"));
        assert_eq!(
            format.script.as_deref(),
            Some("cargo fmt -- '--emit files'")
        );
        assert_eq!(
            script(&recipes, "build"),
            "cargo fmt -- '--emit files'\n# dependency: remote (../other)\necho building\ncargo build"
        );
        assert_eq!(script(&recipes, "steps"), "echo one\necho two");
        assert_eq!(
            script(&recipes, "wrapped"),
            "echo pre\necho main\necho post"
        );
        assert!(
            find(&recipes, "build")
                .unwrap()
                .stops
                .has(PreviewStops::INCLUDES)
        );
        assert!(
            find(&recipes, "external")
                .unwrap()
                .stops
                .has(PreviewStops::INCLUDES)
        );
        assert_eq!(
            find(&recipes, "format").unwrap().stops,
            PreviewStops::default()
        );
    }

    #[test]
    fn cargo_make_skips_private_and_disabled_tasks() {
        let recipes = cargo_make(
            r#"
[tasks.hidden]
private = true
script = "echo hidden"

[tasks.off]
disabled = true
script = "echo off"

[tasks.public]
dependencies = ["hidden", "off"]
script = "echo public"
"#,
        );
        assert_eq!(names(&recipes), ["public"]);
        // Private tasks still run as dependencies; disabled ones do not.
        assert_eq!(script(&recipes, "public"), "echo hidden\necho public");
    }

    #[test]
    fn cargo_make_follows_alias_extend_and_run_task() {
        let recipes = cargo_make(
            r#"
[tasks.base]
description = "Base"
script = "echo base"

[tasks.child]
extend = "base"

[tasks.short]
alias = "base"

[tasks.chain]
run_task = { name = ["base", "other"] }

[tasks.other]
command = "echo"
args = ["other"]

[tasks.choose]
run_task = [{ name = "base", condition = { platforms = ["linux"] } }, { name = "other" }]
"#,
        );
        let child = find(&recipes, "child").unwrap();
        assert_eq!(child.description.as_deref(), Some("Base"));
        assert_eq!(child.script.as_deref(), Some("echo base"));
        let short = find(&recipes, "short").unwrap();
        assert_eq!(short.description.as_deref(), Some("Base"));
        assert_eq!(short.script.as_deref(), Some("echo base"));
        assert_eq!(script(&recipes, "chain"), "echo base\necho other");
        assert_eq!(
            script(&recipes, "choose"),
            "# run_task (first match): base, other"
        );
        assert!(
            find(&recipes, "choose")
                .unwrap()
                .stops
                .has(PreviewStops::RUNNER_EXPANSION)
        );
        assert_eq!(
            find(&recipes, "chain").unwrap().stops,
            PreviewStops::default()
        );
    }

    #[test]
    fn cargo_make_stops_cycles() {
        let recipes = cargo_make(
            r#"
[tasks.a]
dependencies = ["b"]
script = "echo a"

[tasks.b]
dependencies = ["a"]
script = "echo b"

[tasks.loop]
alias = "loop"

[tasks.x]
extend = "y"
[tasks.y]
extend = "x"
"#,
        );
        assert_eq!(script(&recipes, "a"), "echo b\necho a");
        assert_eq!(script(&recipes, "b"), "echo a\necho b");
        assert_eq!(find(&recipes, "loop").unwrap().script, None);
        assert_eq!(find(&recipes, "x").unwrap().script, None);
    }

    #[test]
    fn cargo_make_bounds_long_chains() {
        let mut text = String::new();
        for index in 0..100 {
            writeln!(
                text,
                "[tasks.t{index}]\ndependencies = [\"t{}\"]\nscript = \"echo {index}\"",
                index + 1
            )
            .unwrap();
        }
        let recipes = cargo_make(&text);
        let t0 = find(&recipes, "t0").unwrap();
        assert!(t0.stops.has(PreviewStops::TRUNCATED));
        let body = t0.script.as_deref().unwrap_or_default();
        assert!(body.lines().count() <= MAX_STEPS);
    }

    #[test]
    fn cargo_make_ignores_invalid_input() {
        assert_eq!(cargo_make("not = [toml"), vec![]);
        assert_eq!(cargo_make("[env]\nA = 1"), vec![]);
        assert_eq!(cargo_make("tasks = 3"), vec![]);
    }

    #[test]
    fn poe_reads_pyproject_task_types() {
        let recipes = poe(r#"
[project]
name = "demo"

[tool.poe.tasks]
test = "pytest -q"
_private = "echo secret"
lint = ["_private", "test"]
serve.script = "demo.app:run(port=1)"
tunnel = { shell = "ssh -N host", help = "Open a tunnel" }
argv = { cmd = ["echo", "two words"] }
calc.expr = "1 + 1"
again = { ref = "test --verbose" }
inline = [{ cmd = "black ." }, { script = "demo:check" }, "test"]
check.parallel = ["test", "calc"]

[tool.poe.tasks.release]
help = "Release it"
deps = ["lint"]
uses = { VERSION = "calc" }
cmd = "twine upload"

[[tool.poe.tasks.ordered.sequence]]
cmd = "echo first"
[[tool.poe.tasks.ordered.sequence]]
ref = "test"

[tool.poe.tasks.build]
control.expr = "sys.platform"
[[tool.poe.tasks.build.switch]]
case = "win32"
cmd = "build.bat"
[[tool.poe.tasks.build.switch]]
shell = "make build"
"#);
        assert!(find(&recipes, "_private").is_none());
        assert_eq!(script(&recipes, "test"), "pytest -q");
        assert_eq!(script(&recipes, "lint"), "echo secret\npytest -q");
        assert_eq!(script(&recipes, "serve"), "demo.app:run(port=1)");
        let tunnel = find(&recipes, "tunnel").unwrap();
        assert_eq!(tunnel.description.as_deref(), Some("Open a tunnel"));
        assert_eq!(tunnel.script.as_deref(), Some("ssh -N host"));
        assert_eq!(script(&recipes, "argv"), "echo 'two words'");
        assert_eq!(script(&recipes, "calc"), "1 + 1");
        assert_eq!(script(&recipes, "again"), "pytest -q");
        assert_eq!(script(&recipes, "inline"), "black .\ndemo:check\npytest -q");
        assert_eq!(script(&recipes, "check"), "pytest -q\n1 + 1");
        let release = find(&recipes, "release").unwrap();
        assert_eq!(release.description.as_deref(), Some("Release it"));
        assert_eq!(
            release.script.as_deref(),
            Some("echo secret\npytest -q\n1 + 1\ntwine upload")
        );
        assert_eq!(script(&recipes, "ordered"), "echo first\npytest -q");
        assert_eq!(
            script(&recipes, "build"),
            "sys.platform\nbuild.bat\nmake build"
        );
        assert!(
            find(&recipes, "build")
                .unwrap()
                .stops
                .has(PreviewStops::RUNNER_EXPANSION)
        );
        assert_eq!(
            find(&recipes, "test").unwrap().stops,
            PreviewStops::default()
        );
    }

    #[test]
    fn poe_reads_standalone_file_and_global_defaults() {
        let recipes = poe(r#"
default_task_type = "script"
default_array_item_task_type = "cmd"

[tasks]
run = "demo:main"
all = ["echo a", "echo b"]
"#);
        assert_eq!(script(&recipes, "run"), "demo:main");
        assert_eq!(script(&recipes, "all"), "echo a\necho b");
        // A namespaced standalone file works too.
        assert_eq!(names(&poe("[tool.poe.tasks]\nx = \"echo x\"")), ["x"]);
    }

    #[test]
    fn poe_ignores_top_level_tasks_in_pyproject() {
        assert_eq!(
            poe("[project]\nname = \"x\"\n[tasks]\nrun = \"echo\""),
            vec![]
        );
        assert_eq!(poe("[tool.other]\nx = 1"), vec![]);
        assert_eq!(poe("broken = ["), vec![]);
    }

    #[test]
    fn poe_stops_cycles() {
        let recipes = poe(r#"
[tool.poe.tasks]
a = ["b", "echo-a"]
b = ["a"]
echo-a = "echo a"
self = { ref = "self" }
"#);
        assert_eq!(script(&recipes, "a"), "echo a");
        assert_eq!(script(&recipes, "b"), "echo a");
        assert_eq!(find(&recipes, "self").unwrap().script, None);
    }

    #[test]
    fn python_reads_project_scripts() {
        let text = r#"
[project]
name = "demo"
[project.scripts]
demo = "demo.cli:main"
"" = "skip:me"

[tool.poetry.scripts]
legacy = "demo.cli:legacy"
tool = { reference = "demo.cli:tool", type = "console" }
binary = { reference = "bin/run.sh", type = "file" }
old = { callable = "demo.cli:old" }
broken = { type = "console" }
"#;
        let project = python(text);
        assert_eq!(names(&project), ["demo"]);
        assert_eq!(script(&project, "demo"), "demo.cli:main");
        assert_eq!(find(&project, "demo").unwrap().description, None);

        let tool = poetry(text);
        assert_eq!(names(&tool), ["binary", "legacy", "old", "tool"]);
        assert_eq!(script(&tool, "tool"), "demo.cli:tool");
        assert_eq!(script(&tool, "binary"), "bin/run.sh");
        assert_eq!(script(&tool, "old"), "demo.cli:old");

        assert_eq!(python("[tool.poetry]\nname = 'x'"), vec![]);
        assert_eq!(poetry("[project.scripts]\nx = 'a:b'"), vec![]);
        assert_eq!(python("nope = ["), vec![]);
    }
}
