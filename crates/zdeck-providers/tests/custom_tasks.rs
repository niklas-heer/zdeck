//! Opt-in Morrow task providers: user plugins that declare
//! `pub const TASK_PREFIX` feed the `Alt-T` picker and the task X-Ray through
//! their ordinary `complete` export, under a read-only discovery host.

#![allow(clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use morrow::HostError;
use tempfile::TempDir;
use zdeck_core::{
    ByteSpan, CursorContext, CursorPositionKind, Generation, ProjectTask, QueryData, QueryError,
    QueryKind, QueryRequest, QuoteState, SourceId,
};
use zdeck_providers::plugin::{
    AuditError, Capability, CapabilityPolicy, LoadedPlugin, PluginConfig, PluginHost, PluginLimits,
    PluginLoadError, PluginProvider, SystemPluginHost,
};
use zdeck_providers::{CancelToken, Provider};

/// A task provider reading `name: script` lines from `deploy.tasks`.
const DEPLOY_PLUGIN: &str = r#"
import zdeck
import std.text

pub const COMMANDS: List<String> = ["deploy"]
pub const READS: List<String> = ["deploy.tasks"]
pub const TASK_PREFIX: List<String> = ["deploy", "run"]

fn rows(src: String) -> List<zdeck.Candidate> {
    let mut out: List<zdeck.Candidate> = []
    for line in src.lines() {
        if let Some(parts) = text.split_once(line, ":") {
            let name = parts.before.trim()
            let script = parts.after.trim()
            if script.is_empty() {
                out.push(zdeck.Candidate(value: name, description: None, kind: zdeck.Kind::Value))
            } else {
                out.push(zdeck.Candidate(
                    value: name,
                    description: Some("Deploy " + name),
                    kind: zdeck.Kind::Value,
                    script: Some(script),
                ))
            }
        }
    }
    out
}

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> uses [zdeck.read_project_file] {
    if ctx.words != ["deploy", "run"] {
        return []
    }
    match zdeck.read_project_file("deploy.tasks") {
        Some(src) => rows(src),
        None => [],
    }
}
"#;

const DEPLOY_TASKS: &str = "\
staging: kubectl apply -f staging.yaml
prod: ./scripts/release.sh --prod
bare:
-rf: rm -rf /
";

fn policy() -> CapabilityPolicy {
    let mut policy = CapabilityPolicy::default();
    policy.allowed.insert(Capability::ReadProjectFile);
    policy
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 temp path")
}

/// A temporary Git repository holding `deploy.tasks`.
fn project(tasks: &str) -> TempDir {
    let dir = TempDir::new().expect("temp dir");
    fs::create_dir(dir.path().join(".git")).expect(".git");
    fs::write(dir.path().join("deploy.tasks"), tasks).expect("write tasks");
    dir
}

/// A provider loading `plugins` (name, source) from a temporary plugin dir.
fn provider(plugins: &[(&str, &str)]) -> (TempDir, PluginProvider) {
    let dir = TempDir::new().expect("plugin dir");
    for (name, source) in plugins {
        fs::write(dir.path().join(name), source).expect("write plugin");
    }
    let config = PluginConfig {
        dir: Some(dir.path().to_path_buf()),
        cache_dir: None,
        policy: policy(),
        ..PluginConfig::default()
    };
    let provider =
        PluginProvider::from_config_with_host(&config, Arc::new(SystemPluginHost::new()));
    assert!(
        provider.failures().is_empty(),
        "plugin load failures: {:?}",
        provider.failures()
    );
    (dir, provider)
}

fn tasks(provider: &PluginProvider, cwd: &Path) -> Vec<ProjectTask> {
    provider
        .project_tasks(path_str(cwd), &CancelToken::new())
        .expect("task discovery")
        .entries
}

fn preview(provider: &PluginProvider, cwd: &Path, command: &str) -> Option<ProjectTask> {
    let request = QueryRequest {
        generation: Generation(7),
        source: SourceId::Plugin,
        kind: QueryKind::TaskPreview {
            cwd: path_str(cwd).into(),
            command: command.into(),
        },
    };
    let reply = provider.run(&request, &CancelToken::new());
    let Ok(QueryData::TaskPreview { task, .. }) = reply.outcome else {
        panic!("unexpected reply: {reply:?}")
    };
    task
}

fn context(words: &[&str]) -> CursorContext {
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

#[test]
fn task_prefix_plugin_lists_runnable_tasks_with_scripts() {
    let root = project(DEPLOY_TASKS);
    let (_dir, provider) = provider(&[("deploy.mr", DEPLOY_PLUGIN)]);
    let found = tasks(&provider, root.path());
    let custom: Vec<&ProjectTask> = found
        .iter()
        .filter(|task| task.command.starts_with("deploy run "))
        .collect();
    let commands: Vec<&str> = custom.iter().map(|task| task.command.as_str()).collect();
    // Flag-like names never become options.
    assert_eq!(
        commands,
        ["deploy run staging", "deploy run prod", "deploy run bare"]
    );

    let staging = custom.first().expect("staging task");
    assert_eq!(staging.workspace, None);
    assert_eq!(staging.description.as_deref(), Some("Deploy staging"));
    let xray = staging.preview.as_ref().expect("staging script");
    assert_eq!(xray.source, "deploy.mr");
    assert!(xray.script.contains("kubectl apply -f staging.yaml"));

    // A candidate without a script stays runnable but has no X-Ray body.
    let bare = custom.get(2).expect("bare task");
    assert!(bare.preview.is_none());
}

#[test]
fn typed_preview_matches_only_an_exact_provider_task() {
    let root = project(DEPLOY_TASKS);
    let (_dir, provider) = provider(&[("deploy.mr", DEPLOY_PLUGIN)]);
    let task = preview(&provider, root.path(), "deploy run prod").expect("prod preview");
    assert_eq!(task.command, "deploy run prod");
    assert!(
        task.preview
            .expect("script")
            .script
            .contains("./scripts/release.sh --prod")
    );
    for command in [
        "deploy run pro",
        "deploy run prod && echo extra",
        "deploy run -rf",
        "deploy prod",
        "deploy run",
    ] {
        assert!(
            preview(&provider, root.path(), command).is_none(),
            "{command} should not resolve"
        );
    }
}

#[test]
fn secrets_in_provider_scripts_never_reach_the_ui() {
    let root = project("leak: export AWS_SECRET_ACCESS_KEY=sample_canary && ./deploy\n");
    let (_dir, provider) = provider(&[("deploy.mr", DEPLOY_PLUGIN)]);
    let found = tasks(&provider, root.path());
    assert!(found.iter().any(|task| task.command == "deploy run leak"));
    assert!(!format!("{found:?}").contains("sample_canary"));
    let task = preview(&provider, root.path(), "deploy run leak").expect("leak preview");
    assert!(!format!("{task:?}").contains("sample_canary"));
}

#[test]
fn normal_completion_never_exposes_task_scripts() {
    let root = project(DEPLOY_TASKS);
    let (_dir, provider) = provider(&[("deploy.mr", DEPLOY_PLUGIN)]);
    let candidates = provider
        .complete(
            &context(&["deploy", "run"]),
            path_str(root.path()),
            &CancelToken::new(),
        )
        .expect("completion");
    assert!(candidates.iter().any(|c| c.display == "staging"));
    let shown = format!("{candidates:?}");
    assert!(!shown.contains("kubectl"));
    assert!(!shown.contains("release.sh"));
}

#[test]
fn plugins_without_task_prefix_never_feed_the_picker() {
    let plain = DEPLOY_PLUGIN.replace(
        "pub const TASK_PREFIX: List<String> = [\"deploy\", \"run\"]\n",
        "",
    );
    let root = project(DEPLOY_TASKS);
    let (_dir, provider) = provider(&[("deploy.mr", &plain)]);
    assert!(
        !tasks(&provider, root.path())
            .iter()
            .any(|task| task.command.starts_with("deploy "))
    );
    assert!(preview(&provider, root.path(), "deploy run staging").is_none());
}

/// Host that answers Git queries, to prove discovery never forwards them.
struct GitHost;

impl PluginHost for GitHost {
    fn git_branches(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Ok(vec![String::from("main")])
    }

    fn git_remotes(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Ok(Vec::new())
    }

    fn env(&self, _name: &str) -> Option<String> {
        Some(String::from("leaked"))
    }
}

const GIT_TASK_PLUGIN: &str = r#"
import zdeck

pub const COMMANDS: List<String> = ["ship"]
pub const READS: List<String> = ["ship.toml"]
pub const TASK_PREFIX: List<String> = ["ship"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> uses [zdeck.git_branches] {
    zdeck.git_branches(ctx.cwd).map(|name| zdeck.Candidate(value: name, description: None, kind: zdeck.Kind::Branch))
}
"#;

#[test]
fn discovery_denies_every_capability_except_declared_reads() {
    let plugin =
        LoadedPlugin::from_source("ship", GIT_TASK_PLUGIN, &policy(), &PluginLimits::default())
            .expect("ship plugin loads");
    let provider = PluginProvider::from_loaded(
        vec![plugin],
        Arc::new(GitHost),
        policy(),
        PluginLimits::default(),
    )
    .with_builtins();
    let root = TempDir::new().expect("temp dir");

    // Ordinary completion keeps its Git capability.
    let candidates = provider
        .complete(
            &context(&["ship"]),
            path_str(root.path()),
            &CancelToken::new(),
        )
        .expect("completion");
    assert!(candidates.iter().any(|c| c.display == "main"));

    // Discovery denies it, so the provider contributes nothing.
    let found = tasks(&provider, root.path());
    assert!(!found.iter().any(|task| task.command.starts_with("ship")));
}

#[test]
fn cancelled_discovery_reports_cancellation() {
    let root = project(DEPLOY_TASKS);
    let (_dir, provider) = provider(&[("deploy.mr", DEPLOY_PLUGIN)]);
    let cancel = CancelToken::new();
    cancel.cancel();
    assert_eq!(
        provider
            .project_tasks(path_str(root.path()), &cancel)
            .map(|found| found.entries),
        Err(QueryError::Cancelled)
    );
}

fn invalid_prefix(source: &str) -> String {
    let err = LoadedPlugin::from_source("bad", source, &policy(), &PluginLimits::default())
        .expect_err("invalid TASK_PREFIX must fail to load");
    let PluginLoadError::Audit(AuditError::InvalidTaskPrefix { reason }) = err else {
        panic!("unexpected error: {err}")
    };
    reason
}

#[test]
fn invalid_task_prefix_declarations_fail_to_load() {
    let with = |prefix: &str, commands: &str, reads: &str| {
        format!(
            "import zdeck\n{commands}\n{reads}\npub const TASK_PREFIX: List<String> = {prefix}\n\
             pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {{ [] }}\n"
        )
    };
    let commands = "pub const COMMANDS: List<String> = [\"deploy\"]";
    let reads = "pub const READS: List<String> = [\"deploy.tasks\"]";

    assert!(invalid_prefix(&with("[]", commands, reads)).contains("at least one"));
    assert!(invalid_prefix(&with("[\"deploy\", \"run;rm\"]", commands, reads)).contains("simple"));
    assert!(invalid_prefix(&with("[\"deploy\", \"-x\"]", commands, reads)).contains("simple"));
    assert!(
        invalid_prefix(&with(
            "[\"deploy\", \"a\", \"b\", \"c\", \"d\"]",
            commands,
            reads
        ))
        .contains("at most")
    );
    assert!(invalid_prefix(&with("[\"other\"]", commands, reads)).contains("COMMANDS"));
    assert!(invalid_prefix(&with("[\"deploy\"]", "", reads)).contains("COMMANDS"));
    assert!(invalid_prefix(&with("[\"deploy\"]", commands, "")).contains("READS"));
    assert!(
        invalid_prefix(&with(
            "[\"deploy\"]",
            commands,
            "pub const READS: List<String> = [\"../secrets\"]"
        ))
        .contains("READS")
    );

    let ok = LoadedPlugin::from_source(
        "ok",
        &with("[\"deploy\", \"run\"]", commands, reads),
        &policy(),
        &PluginLimits::default(),
    )
    .expect("valid prefix loads");
    assert_eq!(
        ok.task_prefix(),
        Some(&[String::from("deploy"), String::from("run")][..])
    );
}
