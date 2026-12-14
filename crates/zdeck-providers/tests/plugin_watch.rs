//! Tests for prompt-boundary user plugin hot reload (`UserPluginWatcher`).

// `clippy.toml` relaxes these lints inside `#[test]` functions only; the
// helpers below are test code too.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    reason = "integration-test helpers may fail loudly"
)]

use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tempfile::TempDir;
use zdeck_core::{ByteSpan, CursorContext, CursorPositionKind, QuoteState};
use zdeck_providers::CancelToken;
use zdeck_providers::plugin::{
    CapabilityPolicy, PluginConfig, PluginDirSnapshot, PluginHost, PluginLimits, PluginProvider,
    SystemPluginHost, UserPluginWatcher,
};

/// A pure `deploy` completer offering `targets` as subcommands.
fn deploy_plugin(targets: &[&str]) -> String {
    let list = targets
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"
import zdeck

pub const COMMANDS: List<String> = ["deploy"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {{
    [{list}]
        .filter(|t| t.starts_with(ctx.current))
        .map(|t| zdeck.Candidate(value: t, description: None, kind: zdeck.Kind::Subcommand))
}}
"#
    )
}

const BROKEN_PLUGIN: &str = r#"
import zdeck

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    [zdeck.Candidate(value: "oops", description: None, kind: zdeck.Kind::Subcommand
"#;

fn config(dir: &Path) -> PluginConfig {
    PluginConfig {
        enabled: true,
        builtins_enabled: false,
        dir: Some(dir.to_path_buf()),
        cache_dir: None,
        policy: CapabilityPolicy::default(),
        limits: PluginLimits::default(),
    }
}

fn host() -> Arc<dyn PluginHost> {
    Arc::new(SystemPluginHost::new())
}

/// Writes `contents` to `path` and pins its mtime to `secs` past the epoch, so
/// every edit has a distinct stamp regardless of file system timestamp
/// granularity.
fn write_at(path: &Path, contents: &str, secs: u64) {
    fs::write(path, contents).expect("write plugin");
    let file = File::options().write(true).open(path).expect("open plugin");
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
        .expect("set mtime");
}

fn context(preceding: &[&str], current: &str) -> CursorContext {
    let mut words: Vec<String> = preceding.iter().map(|s| (*s).to_owned()).collect();
    let word_index = words.len();
    words.push(current.to_owned());
    CursorContext {
        command: words.first().cloned(),
        words,
        word_index,
        current_word: current.to_owned(),
        replace_span: ByteSpan::default(),
        position_kind: CursorPositionKind::SubcommandOrArg,
        in_quotes: QuoteState::None,
    }
}

fn deploy_values(provider: &PluginProvider) -> Vec<String> {
    provider
        .complete(&context(&["deploy"], ""), "/", &CancelToken::new())
        .expect("complete")
        .into_iter()
        .map(|c| c.value)
        .collect()
}

#[test]
fn first_reload_loads_and_unchanged_dir_returns_none() {
    let dir = TempDir::new().expect("temp dir");
    let cfg = config(dir.path());
    write_at(
        &dir.path().join("deploy.mr"),
        &deploy_plugin(&["staging"]),
        1_000,
    );
    let mut watcher = UserPluginWatcher::new();

    let first = watcher
        .reload_if_changed(&cfg, &host())
        .expect("first call loads");
    assert_eq!(first.provider.len(), 1);
    assert!(first.notices.is_empty(), "{:?}", first.notices);
    let status = first.status();
    assert!(status.active);
    assert_eq!(status.loaded_count, 1);
    assert_eq!(deploy_values(&first.provider), ["staging"]);

    assert!(watcher.reload_if_changed(&cfg, &host()).is_none());
    assert!(watcher.reload_if_changed(&cfg, &host()).is_none());
    assert_eq!(
        watcher.snapshot(),
        Some(&PluginDirSnapshot::capture(&cfg)),
        "the snapshot matches the directory"
    );
}

#[test]
fn editing_a_plugin_updates_its_completions() {
    let dir = TempDir::new().expect("temp dir");
    let cfg = config(dir.path());
    let path = dir.path().join("deploy.mr");
    write_at(&path, &deploy_plugin(&["staging"]), 1_000);
    let mut watcher = UserPluginWatcher::new();
    let _ = watcher.reload_if_changed(&cfg, &host()).expect("load");

    write_at(&path, &deploy_plugin(&["production", "staging"]), 2_000);
    let reloaded = watcher
        .reload_if_changed(&cfg, &host())
        .expect("edit is detected");
    assert_eq!(reloaded.notices, ["deploy.mr: reloaded"]);
    assert_eq!(deploy_values(&reloaded.provider), ["production", "staging"]);
    assert!(reloaded.provider.failures().is_empty());
}

#[test]
fn broken_edit_keeps_previous_plugin_and_recovers() {
    let dir = TempDir::new().expect("temp dir");
    let cfg = config(dir.path());
    let path = dir.path().join("deploy.mr");
    write_at(&path, &deploy_plugin(&["staging"]), 1_000);
    let mut watcher = UserPluginWatcher::new();
    let _ = watcher.reload_if_changed(&cfg, &host()).expect("load");

    write_at(&path, BROKEN_PLUGIN, 2_000);
    let broken = watcher
        .reload_if_changed(&cfg, &host())
        .expect("broken edit is detected");
    assert_eq!(broken.notices, ["deploy.mr: compile error (kept previous)"]);
    assert_eq!(deploy_values(&broken.provider), ["staging"]);
    assert_eq!(broken.provider.len(), 1);
    assert_eq!(broken.provider.failures().len(), 1);
    // The broken source is not recompiled on every prompt.
    assert!(watcher.reload_if_changed(&cfg, &host()).is_none());

    write_at(&path, &deploy_plugin(&["canary"]), 3_000);
    let fixed = watcher
        .reload_if_changed(&cfg, &host())
        .expect("fix is detected");
    assert_eq!(fixed.notices, ["deploy.mr: reloaded"]);
    assert_eq!(deploy_values(&fixed.provider), ["canary"]);
    assert!(fixed.provider.failures().is_empty());
}

#[test]
fn new_broken_plugin_is_reported_without_touching_others() {
    let dir = TempDir::new().expect("temp dir");
    let cfg = config(dir.path());
    write_at(
        &dir.path().join("deploy.mr"),
        &deploy_plugin(&["staging"]),
        1_000,
    );
    let mut watcher = UserPluginWatcher::new();
    let _ = watcher.reload_if_changed(&cfg, &host()).expect("load");

    write_at(&dir.path().join("half.mr"), BROKEN_PLUGIN, 2_000);
    let outcome = watcher
        .reload_if_changed(&cfg, &host())
        .expect("new file is detected");
    assert_eq!(outcome.notices, ["half.mr: compile error"]);
    assert_eq!(outcome.provider.len(), 1);
    assert_eq!(deploy_values(&outcome.provider), ["staging"]);
}

#[test]
fn adding_and_deleting_plugins_updates_the_set() {
    let dir = TempDir::new().expect("temp dir");
    let cfg = config(dir.path());
    let deploy = dir.path().join("deploy.mr");
    write_at(&deploy, &deploy_plugin(&["staging"]), 1_000);
    let mut watcher = UserPluginWatcher::new();
    let _ = watcher.reload_if_changed(&cfg, &host()).expect("load");

    write_at(
        &dir.path().join("other.mr"),
        &deploy_plugin(&["preview"]),
        2_000,
    );
    let added = watcher
        .reload_if_changed(&cfg, &host())
        .expect("addition is detected");
    assert_eq!(added.notices, ["other.mr: added"]);
    assert_eq!(added.provider.len(), 2);
    assert_eq!(deploy_values(&added.provider), ["staging", "preview"]);

    fs::remove_file(&deploy).expect("delete plugin");
    let removed = watcher
        .reload_if_changed(&cfg, &host())
        .expect("deletion is detected");
    assert_eq!(removed.notices, ["deploy.mr: removed"]);
    assert_eq!(removed.provider.len(), 1);
    assert_eq!(deploy_values(&removed.provider), ["preview"]);
    assert_eq!(removed.status().loaded_count, 1);
}

#[test]
fn disabling_plugins_unloads_everything() {
    let dir = TempDir::new().expect("temp dir");
    let mut cfg = config(dir.path());
    write_at(
        &dir.path().join("deploy.mr"),
        &deploy_plugin(&["staging"]),
        1_000,
    );
    let mut watcher = UserPluginWatcher::new();
    let _ = watcher.reload_if_changed(&cfg, &host()).expect("load");

    cfg.enabled = false;
    let disabled = watcher
        .reload_if_changed(&cfg, &host())
        .expect("disable is detected");
    assert!(disabled.provider.is_empty());
    assert!(!disabled.status().active);
}

#[test]
fn notices_sanitize_control_characters_in_file_names() {
    let dir = TempDir::new().expect("temp dir");
    let cfg = config(dir.path());
    let mut watcher = UserPluginWatcher::new();
    let _ = watcher
        .reload_if_changed(&cfg, &host())
        .expect("load empty dir");

    write_at(&dir.path().join("evil\u{1b}[2J.mr"), BROKEN_PLUGIN, 2_000);
    let outcome = watcher
        .reload_if_changed(&cfg, &host())
        .expect("new file is detected");
    assert_eq!(outcome.notices, ["evil?[2J.mr: compile error"]);
}

#[test]
fn failing_self_test_never_replaces_a_live_plugin() {
    let dir = TempDir::new().expect("temp dir");
    let cfg = config(dir.path());
    let path = dir.path().join("deploy.mr");
    let mut watcher = UserPluginWatcher::new();
    write_at(&path, &deploy_plugin(&["old"]), 1_000);
    watcher.reload_if_changed(&cfg, &host()).unwrap();
    let candidate = deploy_plugin(&["new"]) + "\ntest \"works\" { assert_eq(1, 2) }\n";
    write_at(&path, &candidate, 2_000);
    let refused = watcher.reload_if_changed(&cfg, &host()).unwrap();
    assert_eq!(deploy_values(&refused.provider), ["old"]);
    assert_eq!(
        refused.notices,
        ["deploy.mr: self-test failed (kept previous)"]
    );
    assert!(watcher.reload_if_changed(&cfg, &host()).is_none());
    write_at(&path, &candidate.replace("1, 2", "2, 2"), 3_000);
    assert_eq!(
        deploy_values(&watcher.reload_if_changed(&cfg, &host()).unwrap().provider),
        ["new"]
    );
}
