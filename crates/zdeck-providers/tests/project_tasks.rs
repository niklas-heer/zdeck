//! Project task discovery, literal staging, completion and typed inspection.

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
fn missing_manifests_load_nothing() {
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
        assert!(!builtins.is_loaded(other), "{other} loaded");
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
    assert!(host.read_local_manifest(cwd, "Makefile", &cancel).is_none());
    assert!(
        host.read_local_manifest(cwd, "../Makefile", &cancel)
            .is_none()
    );
    assert!(host.read_local_manifest(".", "Makefile", &cancel).is_none());

    write(&subdir, "justfile", "check:\n  echo ok");
    assert_eq!(
        host.read_local_manifest(cwd, "justfile", &cancel)
            .as_deref(),
        Some("check:\n  echo ok")
    );
    cancel.cancel();
    assert!(host.read_local_manifest(cwd, "justfile", &cancel).is_none());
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
        (
            "just test",
            "justfile",
            "cargo build\necho {{name}}\n[preview incomplete: runner expansion]",
        ),
        (
            "make check",
            "Makefile",
            "echo preparing\necho $(NAME)\n[preview incomplete: runner expansion]",
        ),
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

fn lookup(provider: &PluginProvider, root: &Path, line: &str) -> Option<ProjectTask> {
    let request = QueryRequest {
        generation: Generation(42),
        source: SourceId::Plugin,
        kind: QueryKind::TaskPreview {
            cwd: path_str(root).to_owned(),
            command: line.to_owned(),
        },
    };
    let Ok(QueryData::TaskPreview { task, .. }) =
        provider.run(&request, &CancelToken::new()).outcome
    else {
        panic!("missing preview reply")
    };
    task
}

#[test]
fn runner_matrix_shares_commands_across_tab_picker_and_typed_preview() {
    let repo = repo();
    let dir = repo.path();
    for (name, body) in [
        ("JustFile", "mixed:\n    echo mixed\n"),
        (
            "maskfile.md",
            "# Project\n## db\n### seed (target)\n> Seed database\n```sh\necho seed\n```\n",
        ),
        (
            "README.md",
            "## Tasks\n### release\nBuild tarball\n```sh\necho release\n```\n",
        ),
        (
            "Taskfile.yaml",
            "version: '3'\ntasks:\n  verify:\n    cmds: [echo verify]\n",
        ),
        ("deno.jsonc", r#"{"tasks":{"dev":"echo dev",},}"#),
        ("Makefile.toml", "[tasks.deploy]\nscript = 'echo deploy'"),
        (
            "pyproject.toml",
            "[project.scripts]\nserver='app.cli:start'\n[tool.poetry.scripts]\nlegacy='old.cli:start'\n[tool.poe.tasks]\ntest='pytest'",
        ),
        (
            "build.gradle.kts",
            "tasks.register<Exec>(\"report\") {\n commandLine(\"echo\", \"report\")\n}\n",
        ),
    ] {
        write(dir, name, body);
    }
    let provider = builtin_provider();
    let found = tasks_in(&provider, dir);
    for cmd in [
        "just mixed",
        "mask db seed",
        "xc release",
        "task verify",
        "deno task dev",
        "cargo make deploy",
        "uv run server",
        "poetry run legacy",
        "poe test",
        "gradle report",
    ] {
        let row = found
            .entries
            .iter()
            .find(|t| t.command == cmd)
            .unwrap_or_else(|| panic!("{cmd} missing in {found:?}"));
        assert!(row.preview.is_some(), "{cmd} has no preview");
        assert_eq!(lookup(&provider, dir, cmd).as_ref(), Some(row));
        let (prefix, last) = cmd.rsplit_once(' ').expect("task");
        let text = format!("{prefix} ");
        let ctx = zdeck_core::syntax::cursor_context(&text, text.len());
        let items = provider
            .complete(&ctx, path_str(dir), &CancelToken::new())
            .expect("tab");
        assert!(
            items.iter().any(|item| item.display == last),
            "{cmd}: {items:?}"
        );
    }
    assert!(lookup(&provider, dir, "mask db seed && false").is_none());
}

#[test]
fn workspace_paths_are_quoted_and_recalled_from_root_and_sibling() {
    let repo = repo();
    let dir = repo.path();
    write(
        dir,
        "pnpm-workspace.yaml",
        "packages:\n  - 'packages/*'\n  - '!packages/ignored'\n",
    );
    write(
        dir,
        "packages/web app's/package.json",
        r#"{"name":"@demo/ui","scripts":{"dev":"echo ui"}}"#,
    );
    write(
        dir,
        "packages/api/package.json",
        r#"{"name":"api","packageManager":"bun@1","scripts":{"serve":"echo api"}}"#,
    );
    write(dir, "packages/ignored/Makefile", "hidden: ; touch bad\n");
    let provider = builtin_provider();
    for (cwd, base, count) in [
        (dir.to_owned(), "./", 2),
        (dir.join("packages/api"), "../../", 2),
    ] {
        let found = tasks_in(&provider, &cwd);
        assert_eq!(found.entries.len(), count, "{found:?}");
        let web = found
            .entries
            .iter()
            .find(|t| t.command.contains("pnpm"))
            .expect("inherited runner");
        assert_eq!(
            web.workspace.as_deref(),
            Some("@demo/ui · packages/web app's")
        );
        assert_eq!(
            web.command,
            format!(r"(builtin cd -- '{base}packages/web app'\''s' && pnpm run dev)")
        );
        assert_eq!(lookup(&provider, &cwd, &web.command).as_ref(), Some(web));
        assert!(
            found
                .entries
                .iter()
                .any(|t| t.command.contains("bun run serve"))
        );
        assert!(lookup(&provider, &cwd, &format!("{} && pwd", web.command)).is_none());
    }
}

#[test]
fn workspace_walk_rejects_symlink_components_traversal_and_nested_repositories() {
    let repo = repo();
    let dir = repo.path();
    let outside = TempDir::new().expect("outside");
    write(outside.path(), "app/Makefile", "outside: ; echo outside\n");
    write(
        dir,
        "package.json",
        r#"{"workspaces":{"packages":["libs/**","../outside","/tmp","node_modules/*"]}}"#,
    );
    for name in [
        "libs/local",
        "libs/.hidden",
        "libs/vendor/other",
        "node_modules/tool",
        "libs/nested/inner",
    ] {
        write(dir, &format!("{name}/Makefile"), "check: ; echo check\n");
    }
    fs::create_dir(dir.join("libs/nested/.git")).expect("nested");
    symlink(outside.path(), dir.join("libs/linked")).expect("symlink");
    symlink(
        outside.path().join("app/Makefile"),
        dir.join("libs/Makefile"),
    )
    .expect("linked file");
    let provider = builtin_provider();
    let found = tasks_in(&provider, dir);
    assert_eq!(
        commands(&found),
        ["(builtin cd -- ./libs/local && make check)"]
    );
    for member in [
        "libs/linked/app",
        "libs/../libs/local",
        "libs/.hidden",
        "libs/nested/inner",
        "node_modules/tool",
    ] {
        assert!(
            lookup(
                &provider,
                dir,
                &format!("(builtin cd -- ./{member} && make check)")
            )
            .is_none()
        );
    }
}

#[test]
fn cargo_uv_deno_and_gradle_workspaces_discover_declared_packages() {
    for (file, body) in [
        (
            "Cargo.toml",
            "[workspace]\nmembers=['modules/*']\nexclude=['modules/other']",
        ),
        (
            "pyproject.toml",
            "[tool.uv.workspace]\nmembers=['modules/demo']",
        ),
        ("deno.jsonc", r#"{"workspace":["./modules/demo",],}"#),
        ("settings.gradle.kts", r#"include(":modules:demo")"#),
    ] {
        let repo = repo();
        let dir = repo.path();
        write(dir, file, body);
        for name in ["modules/demo", "modules/other"] {
            write(
                dir,
                &format!("{name}/Taskfile.yml"),
                "tasks:\n  inspect: echo inspect\n",
            );
        }
        let provider = builtin_provider();
        let found = tasks_in(&provider, dir);
        assert_eq!(
            commands(&found),
            ["(builtin cd -- ./modules/demo && task inspect)"],
            "{file}"
        );
        let row = found.entries.first().expect("member");
        assert_eq!(lookup(&provider, dir, &row.command).as_ref(), Some(row));
    }
}

#[test]
fn ancestor_tasks_preserve_the_source_directory_and_reject_ambiguous_commands() {
    let repo = repo();
    let dir = repo.path();
    write(dir, "maskfile.md", "## launch\n```sh\necho launch\n```\n");
    let sub = dir.join("src");
    fs::create_dir(&sub).expect("src");
    let provider = builtin_provider();
    let found = tasks_in(&provider, &sub);
    let command = "(builtin cd -- .. && mask launch)";
    assert_eq!(commands(&found), [command]);
    assert_eq!(
        lookup(&provider, &sub, command).as_ref(),
        found.entries.first()
    );
    assert!(lookup(&provider, &sub, "(builtin cd -- ../.. && mask launch)").is_none());
}

#[test]
fn workspace_scan_stops_at_the_member_budget_and_keeps_local_tasks() {
    let repo = repo();
    let dir = repo.path();
    write(
        dir,
        "package.json",
        r#"{"workspaces":["apps/*"],"scripts":{"root":"echo root"}}"#,
    );
    for n in 0..70 {
        write(
            dir,
            &format!("apps/pkg{n:02}/deno.json"),
            r#"{"tasks":{"check":"echo check"}}"#,
        );
    }
    let found = tasks_in(&builtin_provider(), dir);
    assert!(found.truncated);
    assert_eq!(found.entries.len(), 65);
    assert_eq!(commands(&found).first(), Some(&"npm run root"));
}

#[test]
fn executable_local_gradle_wrapper_is_staged_without_running_or_following_links() {
    use std::os::unix::fs::PermissionsExt;
    let repo = repo();
    let dir = repo.path();
    let provider = builtin_provider();
    write(dir, "build.gradle", "task hello { description = 'Demo' }");
    let script = dir.join("gradlew");
    write(dir, "gradlew", "#!/bin/sh\ntouch unexpected\n");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("executable");
    let found = tasks_in(&provider, dir);
    assert_eq!(commands(&found), ["./gradlew hello"]);
    assert_eq!(
        lookup(&provider, dir, "./gradlew hello").as_ref(),
        found.entries.first()
    );
    assert!(lookup(&provider, dir, "gradle hello").is_some());
    let ctx = zdeck_core::syntax::cursor_context("./gradlew ", 10);
    assert!(
        provider
            .complete(&ctx, path_str(dir), &CancelToken::new())
            .expect("complete wrapper")
            .iter()
            .any(|c| c.display == "hello")
    );
    assert!(!dir.join("unexpected").exists());
    fs::rename(&script, dir.join("other")).expect("move");
    symlink("other", script).expect("symlink");
    assert_eq!(commands(&tasks_in(&provider, dir)), ["gradle hello"]);
    assert!(lookup(&provider, dir, "./gradlew hello").is_none());
}

fn assert_benign_previews(dir: &Path, cases: &[(&str, &str, &str)]) {
    let provider = builtin_provider();
    let found = tasks_in(&provider, dir);
    for &(command, source, expected) in cases {
        let task = found
            .entries
            .iter()
            .find(|t| t.command == command)
            .unwrap_or_else(|| panic!("{command} missing in {found:?}"));
        let preview = task.preview.as_ref().expect("preview");
        assert_eq!(preview.source, source, "{command}");
        assert_eq!(preview.script, expected, "{command}");
        assert_eq!(lookup(&provider, dir, command).as_ref(), Some(task));
        let risks = zdeck_core::xray::analyze_risk(
            &preview.script,
            &zdeck_core::ShellNames::default(),
            None,
        );
        assert!(risks.is_empty(), "{command} unexpected risks: {risks:?}");
    }
}

#[test]
fn builtin_previews_label_includes_imports_unresolved_steps_and_runner_expansion() {
    let repo = repo();
    let dir = repo.path();
    write(
        dir,
        "mise.toml",
        r#"
[task_config]
includes = ["tasks"]

[tasks.ship]
file = "scripts/ship.sh"

[tasks.release]
depends = ["missing"]
run = "echo {{arg(name='env')}}"
"#,
    );
    write(
        dir,
        "justfile",
        "import 'common.just'\n\nmod sub\n\nalias d := sub::deploy\n\nbuild:\n    cargo build\n\nship: missing_dep\n    echo {{env}}\n",
    );
    write(
        dir,
        "Makefile",
        "include rules.mk\n\n%.o: %.c\n\tcc -c $<\n\ndeploy: missing_target\n\techo $$HOME\n\nlink: main.o\n\tcc -o app main.o\n\nempty_remote: remote_step\n",
    );
    write(
        dir,
        "package.json",
        r#"{"packageManager":"pnpm@9","scripts":{"prebuild":"echo pre","build":"vite build","plain":"echo plain"}}"#,
    );

    assert_benign_previews(
        dir,
        &[
            (
                "mise run ship",
                "mise.toml",
                "[preview incomplete: includes skipped]",
            ),
            (
                "mise run release",
                "mise.toml",
                "echo {{arg(name='env')}}\n[preview incomplete: includes skipped, unresolved steps, runner expansion]",
            ),
            (
                "just build",
                "justfile",
                "cargo build\n[preview incomplete: imports skipped]",
            ),
            (
                "just ship",
                "justfile",
                "echo {{env}}\n[preview incomplete: imports skipped, unresolved steps, runner expansion]",
            ),
            (
                "just d",
                "justfile",
                "[preview incomplete: imports skipped, unresolved steps]",
            ),
            (
                "make deploy",
                "Makefile",
                // Escaped `$$HOME` is shell syntax, not Make expansion.
                "echo $$HOME\n[preview incomplete: includes skipped, unresolved steps]",
            ),
            (
                "make link",
                "Makefile",
                "cc -o app main.o\n[preview incomplete: includes skipped, unresolved steps, runner expansion]",
            ),
            (
                "make empty_remote",
                "Makefile",
                "[preview incomplete: includes skipped, unresolved steps]",
            ),
            (
                "pnpm run build",
                "package.json",
                "vite build\n[preview incomplete: runner expansion]",
            ),
            ("pnpm run plain", "package.json", "echo plain"),
        ],
    );
}

#[test]
fn extra_parser_previews_label_includes_imports_unresolved_steps_and_runner_expansion() {
    let repo = repo();
    let dir = repo.path();
    for (file, body) in [
        (
            "Taskfile.yml",
            "version: '3'\nincludes:\n  docs: ./docs/Taskfile.yml\ntasks:\n  site:\n    cmds:\n      - task: docs:serve\n      - for: [a, b]\n        cmd: echo {{.ITEM}}\n  plain:\n    cmds: [echo plain]\n",
        ),
        (
            "deno.json",
            r#"{"tasks":{"check":{"command":"deno check","dependencies":["missing"]},"plain":"deno test"}}"#,
        ),
        (
            "Makefile.toml",
            "extend = 'base.toml'\n[tasks.ext]\nscript = { file = 'scripts/ext.sh' }\n[tasks.cond]\nrun_task = [{ name = 'missing', condition = { platforms = ['linux'] } }]\n",
        ),
        (
            "pyproject.toml",
            "[tool.poe]\ninclude = 'extra.toml'\n[tool.poe.tasks]\nrun = { ref = 'remote' }\n",
        ),
        (
            "README.md",
            "## Tasks\n\n### unresolved\nRequires: does-not-exist\n",
        ),
        (
            "build.gradle.kts",
            "apply(from = \"shared.gradle.kts\")\ntasks.register<Exec>(\"deploy\") {\n  dependsOn(\"build\")\n  commandLine(\"sh\", \"-c\", dynamicCmd)\n}\n",
        ),
    ] {
        write(dir, file, body);
    }

    assert_benign_previews(
        dir,
        &[
            (
                "task site",
                "Taskfile.yml",
                "task docs:serve\necho {{.ITEM}}\n[preview incomplete: includes skipped, unresolved steps, runner expansion]",
            ),
            ("task plain", "Taskfile.yml", "echo plain"),
            (
                "deno task check",
                "deno.json",
                "deno task missing\ndeno check\n[preview incomplete: unresolved steps]",
            ),
            ("deno task plain", "deno.json", "deno test"),
            (
                "cargo make ext",
                "Makefile.toml",
                "# script file: scripts/ext.sh\n[preview incomplete: includes skipped]",
            ),
            (
                "cargo make cond",
                "Makefile.toml",
                "# run_task (first match): missing\n[preview incomplete: includes skipped, runner expansion]",
            ),
            (
                "poe run",
                "pyproject.toml",
                "[preview incomplete: includes skipped, unresolved steps]",
            ),
            (
                "xc unresolved",
                "README.md",
                "[preview incomplete: unresolved steps]",
            ),
            (
                "gradle deploy",
                "build.gradle.kts",
                "[preview incomplete: imports skipped, unresolved steps, runner expansion]",
            ),
        ],
    );
}

#[test]
fn incomplete_preview_notes_preserve_warnings_redaction_and_workspace_sources() {
    let repo = repo();
    let dir = repo.path();
    write(
        dir,
        "Makefile",
        "include secret_canary.mk\n\ndanger: missing_dep\n\trm -rf /\n\nredacted: missing_dep\n\tTOKEN=secret_canary rm -rf /\n",
    );
    write(dir, "package.json", r#"{"workspaces":["packages/*"]}"#);
    write(
        dir,
        "packages/web/justfile",
        "import 'common.just'\n\ncheck:\n    echo {{target}}\n",
    );

    let provider = builtin_provider();
    let found = tasks_in(&provider, dir);
    // Secret value in `include secret_canary.mk` or in redacted body never leaks.
    assert!(!format!("{found:?}").contains("secret_canary"));

    let danger = found
        .entries
        .iter()
        .find(|t| t.command == "make danger")
        .expect("danger task");
    let danger_preview = danger.preview.as_ref().expect("danger preview");
    assert_eq!(danger_preview.source, "Makefile");
    assert!(danger_preview.script.contains("rm -rf /"));
    assert!(
        danger_preview
            .script
            .contains("[preview incomplete: includes skipped, unresolved steps]")
    );
    let risks = zdeck_core::xray::analyze_risk(
        &danger_preview.script,
        &zdeck_core::ShellNames::default(),
        None,
    );
    assert_eq!(
        zdeck_core::xray::highest_severity(&risks),
        Some(zdeck_core::RiskSeverity::Danger)
    );

    let redacted = found
        .entries
        .iter()
        .find(|t| t.command == "make redacted")
        .expect("redacted task");
    assert!(redacted.description.is_none());
    let redacted_preview = redacted.preview.as_ref().expect("redacted preview");
    assert_eq!(redacted_preview.source, "Makefile");
    assert_eq!(
        redacted_preview.hidden_risk,
        Some(zdeck_core::RiskSeverity::Danger)
    );
    assert_eq!(
        redacted_preview.script,
        "[sensitive script hidden]\n[preview incomplete: includes skipped, unresolved steps]"
    );

    let web = found
        .entries
        .iter()
        .find(|t| t.command == "(builtin cd -- ./packages/web && just check)")
        .expect("workspace task");
    let web_preview = web.preview.as_ref().expect("workspace preview");
    assert_eq!(web_preview.source, "./packages/web/justfile");
    assert_eq!(
        web_preview.script,
        "echo {{target}}\n[preview incomplete: imports skipped, runner expansion]"
    );
    assert_eq!(lookup(&provider, dir, &web.command).as_ref(), Some(web));
}
