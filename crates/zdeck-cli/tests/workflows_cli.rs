//! End-to-end tests for `zdeck workflow` and `zdeck session` with an isolated
//! state directory.

#![allow(clippy::expect_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn zdeck(state: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(args)
        .current_dir(cwd)
        .env("XDG_STATE_HOME", state)
        .env("XDG_CONFIG_HOME", state.join("config"))
        .env("HOME", state)
        .stdin(Stdio::null())
        .output()
        .expect("run zdeck binary")
}

fn ok(output: &Output) -> String {
    assert!(
        output.status.success(),
        "zdeck failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn workflow_lifecycle_quotes_parameters() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    let saved = ok(&zdeck(
        state,
        state,
        &[
            "workflow",
            "save",
            "restart",
            "kubectl -n {ns} rollout restart deploy/{app}",
            "--param",
            "ns=prod",
            "--param",
            "app",
        ],
    ));
    assert!(
        saved.contains("kubectl -n prod rollout restart deploy/'<app>'"),
        "{saved}"
    );

    let dup = zdeck(state, state, &["workflow", "save", "restart", "true"]);
    assert!(
        !dup.status.success(),
        "save without --force keeps the old one"
    );

    let shown = ok(&zdeck(
        state,
        state,
        &[
            "workflow",
            "show",
            "restart",
            "--param",
            "app=web; rm -rf ~",
        ],
    ));
    assert_eq!(
        shown,
        "kubectl -n prod rollout restart deploy/'web; rm -rf ~'\n"
    );

    ok(&zdeck(
        state,
        state,
        &["workflow", "set", "restart", "app=api"],
    ));
    let listed = ok(&zdeck(state, state, &["workflow", "list", "--json"]));
    let json: serde_json::Value = serde_json::from_str(&listed).expect("json");
    assert_eq!(json[0]["params"][1]["default"], "api");

    let file = state.join("zdeck").join("workflows.json");
    let mode = std::fs::metadata(&file).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    ok(&zdeck(state, state, &["workflow", "forget", "restart"]));
    let empty = ok(&zdeck(state, state, &["workflow", "list"]));
    assert!(empty.starts_with("No saved workflows"), "{empty}");
}

#[test]
fn secrets_are_refused() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    let out = zdeck(
        state,
        state,
        &[
            "workflow",
            "save",
            "clone",
            "git clone https://me:hunter2@example.com/r",
        ],
    );
    assert!(!out.status.success());
    let out = zdeck(
        state,
        state,
        &[
            "session",
            "save",
            "s",
            "--draft",
            "export T=ghp_abcdefghijklmnopqrstuvwxyz0123",
        ],
    );
    assert!(!out.status.success());
    assert!(!state.join("zdeck").join("workflows.json").exists());
}

#[test]
fn session_save_show_and_forget() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    let project = state.join("my project");
    std::fs::create_dir(&project).expect("mkdir");
    ok(&zdeck(
        state,
        &project,
        &[
            "session",
            "save",
            "bug",
            "--draft",
            "cargo test login",
            "--context",
            "flaky login",
        ],
    ));
    let shown = ok(&zdeck(state, state, &["session", "show", "bug", "--json"]));
    let json: serde_json::Value = serde_json::from_str(&shown).expect("json");
    let cwd = json["cwd"].as_str().expect("cwd");
    assert!(cwd.ends_with("my project"), "{cwd}");
    assert_eq!(json["draft"], "cargo test login");
    assert_eq!(json["context"], "flaky login");

    let gone = zdeck(state, state, &["session", "resume", "nope"]);
    assert!(!gone.status.success());
    let native = zdeck(state, state, &["session", "resume", "bug", "--native"]);
    assert_eq!(native.status.code(), Some(2));

    ok(&zdeck(state, state, &["session", "forget", "bug"]));
    assert!(
        !zdeck(state, state, &["session", "show", "bug"])
            .status
            .success()
    );
}
