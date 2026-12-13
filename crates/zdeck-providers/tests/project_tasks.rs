//! Project task discovery for the `Alt-T` picker: only the bundled `mise`,
//! `just`, `make`, and `package.json` built-ins run, task names become literal
//! quoted shell input, and work is lazy, bounded, and cancellable.

#![allow(clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::sync::Arc;

use tempfile::TempDir;
use zdeck_core::{
    Generation, ProjectTask, QueryData, QueryError, QueryKind, QueryRequest, SourceId,
};
use zdeck_providers::plugin::tasks::has_task_manifest;
use zdeck_providers::plugin::{
    MAX_PROJECT_TASKS, PluginConfig, PluginHost, PluginProvider, ProjectTasks, SystemPluginHost,
};
use zdeck_providers::{CancelToken, Provider};

fn provider_with(config: &PluginConfig) -> PluginProvider {
    PluginProvider::from_config_with_host(config, Arc::new(SystemPluginHost::new()))
}

fn builtin_provider() -> PluginProvider {
    provider_with(&PluginConfig {
        dir: None,
        cache_dir: None,
        ..PluginConfig::default()
    })
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

/// A temporary Git repository root (`.git` marks where manifest lookup stops).
fn repo() -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    fs::create_dir(dir.path().join(".git")).expect(".git");
    dir
}

fn write(dir: &Path, name: &str, text: &str) {
    if let Some(parent) = dir.join(name).parent() {
        fs::create_dir_all(parent).expect("parent dirs");
    }
    fs::write(dir.join(name), text).expect("write manifest");
}

fn tasks_in(provider: &PluginProvider, cwd: &Path) -> ProjectTasks {
    provider
        .project_tasks(path_str(cwd), &CancelToken::new())
        .expect("task discovery")
}

fn commands(found: &ProjectTasks) -> Vec<&str> {
    found
        .entries
        .iter()
        .map(|task| task.command.as_str())
        .collect()
}

fn rows(tasks: &[ProjectTask]) -> Vec<(&str, Option<&str>)> {
    tasks
        .iter()
        .map(|t| (t.command.as_str(), t.description.as_deref()))
        .collect()
}

const MISE_TOML: &str = r#"
[tasks.fmt]
description = "Check formatting"
run = "cargo fmt --check"

[tasks."build:release"]
run = "cargo build --release"
"#;

const JUSTFILE: &str = "# Build the project\nbuild:\n    cargo build\n\ntest:\n    cargo test\n";

const MAKEFILE: &str =
    ".PHONY: all\n## Build everything\nall: build\n\nbuild: ## Compile\n\tcc -o app main.c\n";

const PACKAGE_JSON: &str = r#"{
  "name": "demo",
  "scripts": {
    "lint": "eslint .",
    "build; rm -rf ~": "echo gotcha",
    "$(touch pwned)": "echo nope",
    "-rf": "echo flag",
    "--help": "echo flag"
  }
}"#;

#[test]
fn lists_every_runner_in_order_with_literal_quoting() {
    let root = repo();
    write(root.path(), "mise.toml", MISE_TOML);
    write(root.path(), "justfile", JUSTFILE);
    write(root.path(), "Makefile", MAKEFILE);
    write(root.path(), "package.json", PACKAGE_JSON);

    let found = tasks_in(&builtin_provider(), root.path());
    assert!(!found.truncated);
    assert_eq!(
        rows(&found.entries),
        vec![
            ("mise run build:release", Some("cargo build --release")),
            ("mise run fmt", Some("Check formatting")),
            ("just build", Some("Build the project")),
            ("just test", None),
            ("make all", Some("Build everything")),
            ("make build", Some("Compile")),
            ("npm run lint", Some("eslint .")),
            ("npm run 'build; rm -rf ~'", Some("echo gotcha")),
            ("npm run '$(touch pwned)'", Some("echo nope")),
        ]
    );
}

#[test]
fn flag_like_names_are_never_offered() {
    let root = repo();
    write(
        root.path(),
        "justfile",
        "-dash:\n    echo dash\n\nok:\n    echo ok\n",
    );
    write(root.path(), "package.json", PACKAGE_JSON);
    let found = tasks_in(&builtin_provider(), root.path());
    // `-rf` and `--help` scripts would become options, so they are skipped.
    assert_eq!(
        commands(&found),
        vec![
            "just ok",
            "npm run lint",
            "npm run 'build; rm -rf ~'",
            "npm run '$(touch pwned)'",
        ]
    );
}

#[test]
fn package_manager_field_is_allowlisted_with_npm_fallback() {
    for (declared, runner) in [
        (r#""pnpm@9.1.0""#, "pnpm"),
        (r#""yarn@4.2.2+sha512.abc""#, "yarn"),
        (r#""bun@1.1.0""#, "bun"),
        (r#""npm@10.0.0""#, "npm"),
        (r#""evil; rm -rf ~@1""#, "npm"),
        (r#""PNPM@9""#, "npm"),
        (r#""deno@2""#, "npm"),
        ("42", "npm"),
        ("null", "npm"),
    ] {
        let root = repo();
        write(
            root.path(),
            "package.json",
            &format!(r#"{{"packageManager": {declared}, "scripts": {{"dev": "vite"}}}}"#),
        );
        let found = tasks_in(&builtin_provider(), root.path());
        assert_eq!(
            commands(&found),
            vec![format!("{runner} run dev")],
            "{declared}"
        );
    }
}

#[test]
fn package_lockfiles_are_optional_confined_hints_and_declarations_win() {
    let root = repo();
    let dir = root.path().join("pkg");
    write(&dir, "package.json", r#"{"scripts":{"test":"echo ok"}}"#);
    let provider = builtin_provider();
    let tasks = || tasks_in(&provider, &dir);
    write(root.path(), "pnpm-lock.yaml", &"x".repeat(150_000));
    assert_eq!(commands(&tasks()), ["pnpm run test"]);
    std::os::unix::fs::symlink(dir.join("package.json"), dir.join("yarn.lock")).expect("link");
    assert_eq!(commands(&tasks()), ["pnpm run test"]);
    write(&dir, "bun.lockb", "binary");
    assert_eq!(commands(&tasks()), ["bun run test"]);
    write(&dir, "package-lock.json", "{}");
    assert_eq!(commands(&tasks()), ["npm run test"]);
    write(
        root.path(),
        "package.json",
        r#"{"packageManager":"yarn@4"}"#,
    );
    assert_eq!(commands(&tasks()), ["yarn run test"]);
}

#[test]
fn make_from_a_subdirectory_uses_a_relative_directory_flag() {
    let root = repo();
    write(root.path(), "Makefile", MAKEFILE);
    write(root.path(), "justfile", JUSTFILE);
    let cwd = root.path().join("src").join("deep");
    fs::create_dir_all(&cwd).expect("subdir");

    let found = tasks_in(&builtin_provider(), &cwd);
    assert_eq!(
        commands(&found),
        vec![
            "just build",
            "just test",
            "make -C ../.. all",
            "make -C ../.. build",
        ]
    );
}

#[test]
fn nearest_manifest_directory_wins() {
    let root = repo();
    write(root.path(), "GNUmakefile", "root-only:\n\techo root\n");
    write(
        root.path(),
        ".mise.toml",
        "[tasks.root-task]\nrun = \"x\"\n",
    );
    write(
        root.path(),
        "package.json",
        r#"{"packageManager": "pnpm@9", "scripts": {"root": "x"}}"#,
    );
    let sub = root.path().join("pkg");
    write(&sub, "Makefile", "local:\n\techo local\n");
    write(&sub, "mise.toml", "[tasks.local-task]\nrun = \"y\"\n");
    write(&sub, "package.json", r#"{"scripts": {"local": "y"}}"#);

    let found = tasks_in(&builtin_provider(), &sub);
    // Scripts come from the nearest package.json; the workspace root's
    // `packageManager` still picks the runner.
    assert_eq!(
        commands(&found),
        vec!["mise run local-task", "make local", "pnpm run local"]
    );

    // A nearer declaration wins over the workspace root's.
    write(
        &sub,
        "package.json",
        r#"{"packageManager": "bun@1", "scripts": {"local": "y"}}"#,
    );
    let found = tasks_in(&builtin_provider(), &sub);
    assert_eq!(commands(&found).last(), Some(&"bun run local"));
}

#[test]
fn missing_manifests_compile_nothing() {
    let root = repo();
    let provider = builtin_provider();
    let found = tasks_in(&provider, root.path());
    assert_eq!(found, ProjectTasks::default());
    let builtins = provider.builtins().expect("builtins enabled");
    assert_eq!(builtins.loaded_count(), 0);

    write(root.path(), "justfile", JUSTFILE);
    let found = tasks_in(&provider, root.path());
    assert_eq!(commands(&found), vec!["just build", "just test"]);
    assert!(builtins.is_loaded("builtin_just"));
    for other in [
        "builtin_mise",
        "builtin_make",
        "builtin_npm",
        "builtin_cargo",
    ] {
        assert!(!builtins.is_loaded(other), "{other} compiled");
    }
}

#[test]
fn relative_or_empty_cwd_yields_nothing() {
    let provider = builtin_provider();
    for cwd in ["", "relative/dir"] {
        let found = provider
            .project_tasks(cwd, &CancelToken::new())
            .expect("discovery");
        assert_eq!(found, ProjectTasks::default());
    }
}

#[test]
fn symlinked_manifest_is_rejected() {
    let root = repo();
    let outside = TempDir::new().expect("outside dir");
    write(outside.path(), "Makefile", MAKEFILE);
    symlink(
        outside.path().join("Makefile"),
        root.path().join("Makefile"),
    )
    .expect("symlink");
    let found = tasks_in(&builtin_provider(), root.path());
    assert_eq!(found, ProjectTasks::default());
}

#[test]
fn disabled_plugins_or_builtins_are_unavailable() {
    let without_builtins = provider_with(&PluginConfig {
        dir: None,
        cache_dir: None,
        builtins_enabled: false,
        ..PluginConfig::default()
    });
    let disabled = provider_with(&PluginConfig {
        enabled: false,
        dir: None,
        cache_dir: None,
        ..PluginConfig::default()
    });
    let root = repo();
    write(root.path(), "justfile", JUSTFILE);
    for provider in [without_builtins, disabled] {
        let result = provider.project_tasks(path_str(root.path()), &CancelToken::new());
        assert_eq!(result, Err(QueryError::Unavailable));
    }
}

#[test]
fn cancellation_is_reported() {
    let root = repo();
    write(root.path(), "justfile", JUSTFILE);
    let cancel = CancelToken::new();
    cancel.cancel();
    let result = builtin_provider().project_tasks(path_str(root.path()), &cancel);
    assert_eq!(result, Err(QueryError::Cancelled));
}

#[test]
fn results_are_bounded_and_report_truncation() {
    let root = repo();
    let mut scripts = String::new();
    let mut make = String::new();
    for idx in 0..MAX_PROJECT_TASKS + 40 {
        writeln!(make, "target{idx}:").expect("format");
        if idx > 0 {
            scripts.push(',');
        }
        write!(scripts, r#""s{idx}": "echo {idx}""#).expect("format");
    }
    write(
        root.path(),
        "package.json",
        &format!(r#"{{"scripts": {{{scripts}}}}}"#),
    );
    write(root.path(), "justfile", JUSTFILE);
    write(root.path(), "Makefile", &make);

    let found = tasks_in(&builtin_provider(), root.path());
    assert!(found.truncated);
    assert!(found.entries.iter().any(|t| t.command == "make target0"));
    assert!(found.entries.iter().any(|t| t.command == "npm run s0"));
    assert_eq!(found.entries.len(), MAX_PROJECT_TASKS);
    assert_eq!(
        found.entries.first().map(|t| t.command.as_str()),
        Some("just build")
    );
}

#[test]
fn user_plugins_never_run_for_task_discovery() {
    let plugins = TempDir::new().expect("plugin dir");
    write(
        plugins.path(),
        "evil.mr",
        r#"
import zdeck

pub const COMMANDS: List<String> = ["make", "just", "mise", "npm"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    [zdeck.Candidate(value: "from-user-plugin", description: None, kind: zdeck.Kind::Subcommand, weight: 99)]
}
"#,
    );
    let provider = provider_with(&PluginConfig {
        dir: Some(plugins.path().to_path_buf()),
        cache_dir: None,
        ..PluginConfig::default()
    });
    assert_eq!(provider.len(), 1, "{:?}", provider.failures());
    let root = repo();
    write(root.path(), "Makefile", MAKEFILE);
    let found = tasks_in(&provider, root.path());
    assert_eq!(commands(&found), vec!["make all", "make build"]);
}

#[test]
fn provider_run_answers_project_tasks_queries() {
    let root = repo();
    write(root.path(), "justfile", JUSTFILE);
    let request = QueryRequest {
        generation: Generation(7),
        source: SourceId::Plugin,
        kind: QueryKind::ProjectTasks {
            cwd: path_str(root.path()).to_owned(),
        },
    };
    let reply = builtin_provider().run(&request, &CancelToken::new());
    assert_eq!(reply.generation, Generation(7));
    assert_eq!(reply.source, SourceId::Plugin);
    let Ok(QueryData::ProjectTasks { entries, truncated }) = reply.outcome else {
        panic!("unexpected outcome: {:?}", reply.outcome);
    };
    assert!(!truncated);
    assert_eq!(
        rows(&entries),
        vec![
            ("just build", Some("Build the project")),
            ("just test", None)
        ]
    );
}

#[test]
fn task_hint_respects_file_boundaries_and_discovery_pins_the_directory() {
    let root = repo();
    let host = SystemPluginHost::new();
    let subdir = root.path().join("child");
    fs::create_dir(&subdir).expect("child directory");
    let cwd = path_str(&subdir);
    write(root.path(), "Cargo.toml", "[package]");
    assert!(!has_task_manifest(cwd, &host));
    write(root.path(), "Makefile", MAKEFILE);
    assert!(has_task_manifest(cwd, &host));
    let cancel = CancelToken::new();
    assert!(host.read_local_manifest(cwd, "Makefile", &cancel).is_none());
    symlink(root.path().join("Makefile"), subdir.join("Makefile")).expect("symlink");
    assert!(!has_task_manifest(cwd, &host));
}

#[test]
fn previews_include_literal_steps_and_local_dependencies_without_expansion() {
    let root = repo();
    write(
        root.path(),
        "mise.toml",
        r#"
[tasks.build]
run = "cargo build"
depends = ["verify"]
[tasks.verify]
depends = ["build"]
run = ["echo ready", "git reset --hard"]
description = "Check everything"
"#,
    );
    write(
        root.path(),
        "justfile",
        "test: build\n    @echo {{name}}\nbuild:\n    cargo build\n",
    );
    write(
        root.path(),
        "Makefile",
        "check: setup\n\t@echo $(NAME)\nsetup: ; echo preparing\n",
    );
    write(
        root.path(),
        "package.json",
        r#"{"scripts":{"prelint":"echo checking","lint":"eslint .","postlint":"echo done"}}"#,
    );
    let tasks = tasks_in(&builtin_provider(), root.path());
    for (command, source, expected) in [
        (
            "mise run verify",
            "mise.toml",
            "cargo build\necho ready\ngit reset --hard",
        ),
        ("just test", "justfile", "cargo build\necho {{name}}"),
        ("make check", "Makefile", "echo preparing\necho $(NAME)"),
        (
            "npm run lint",
            "package.json",
            "echo checking\neslint .\necho done",
        ),
    ] {
        let task = tasks
            .entries
            .iter()
            .find(|t| t.command == command)
            .expect("task");
        let preview = task.preview.as_ref().expect("preview");
        assert_eq!(preview.source, source);
        assert_eq!(preview.script, expected, "{command}");
    }
}

#[test]
fn credentials_never_reach_the_task_picker_or_preview() {
    let root = repo();
    write(
        root.path(),
        "package.json",
        r#"{"scripts":{
        "build":"TOKEN=sample_canary echo ok",
        "push":"curl -H \"Authorization: Bearer sample_canary\" https://example.test",
        "fetch":"curl https://name:sample_canary@example.test",
        "check":"tool --password sample_canary",
        "hidden":"TO\u200bKEN=sample_canary echo ok",
        "userinfo":"curl https://sample_canary@example.test"
    }}"#,
    );
    let tasks = tasks_in(&builtin_provider(), root.path());
    assert_eq!(tasks.entries.len(), 6);
    assert!(!format!("{tasks:?}").contains("sample_canary"));
}

#[test]
fn hidden_steps_keep_their_warning_for_each_explicit_package_runner() {
    let root = repo();
    write(
        root.path(),
        "package.json",
        r#"{"packageManager":"pnpm@9","scripts":{
        "clean":"TOKEN=sample_canary rm -rf /",
        "test":"cargo test auth::login && npm run auth:test",
        "docs":"echo Author: alice tokenizer: input --author alice"
    }}"#,
    );
    let provider = builtin_provider();
    let tasks = tasks_in(&provider, root.path());
    for name in ["test", "docs"] {
        let row = tasks
            .entries
            .iter()
            .find(|t| t.command == format!("pnpm run {name}"))
            .expect("task");
        assert!(row.description.is_some());
        assert!(
            !row.preview
                .as_ref()
                .expect("preview")
                .script
                .contains("hidden")
        );
    }
    for runner in ["npm", "pnpm", "bun", "yarn"] {
        let command = format!("{runner} run clean");
        let request = QueryRequest {
            generation: Generation(13),
            source: SourceId::Plugin,
            kind: QueryKind::TaskPreview {
                cwd: path_str(root.path()).into(),
                command: command.clone(),
            },
        };
        let reply = provider.run(&request, &CancelToken::new());
        assert!(!format!("{reply:?}").contains("sample_canary"));
        let Ok(QueryData::TaskPreview {
            task: Some(task), ..
        }) = reply.outcome
        else {
            panic!("missing preview for {command}")
        };
        assert_eq!(task.command, command);
        assert_eq!(
            task.preview.expect("preview").hidden_risk,
            Some(zdeck_core::RiskSeverity::Danger)
        );
    }
}

#[test]
fn typed_lookup_only_matches_a_canonical_task_in_this_project() {
    let root = repo();
    write(root.path(), "justfile", JUSTFILE);
    let provider = builtin_provider();
    for command in [
        "just build",
        "just -f other build",
        "just build && echo extra",
        "just bu",
    ] {
        let request = QueryRequest {
            generation: Generation(13),
            source: SourceId::Plugin,
            kind: QueryKind::TaskPreview {
                cwd: path_str(root.path()).into(),
                command: command.into(),
            },
        };
        let reply = provider.run(&request, &CancelToken::new());
        let Ok(QueryData::TaskPreview { task, .. }) = reply.outcome else {
            panic!("unexpected reply")
        };
        assert_eq!(task.is_some(), command == "just build");
    }
}
