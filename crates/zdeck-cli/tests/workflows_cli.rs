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

fn zdeck_with_input(state: &Path, cwd: &Path, args: &[&str], input: &str) -> Output {
    use std::io::Write as _;
    let mut child = Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(args)
        .current_dir(cwd)
        .env("XDG_STATE_HOME", state)
        .env("XDG_CONFIG_HOME", state.join("config"))
        .env("HOME", state)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn zdeck binary");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write input");
    child.wait_with_output().expect("wait for zdeck")
}

fn save_restart(state: &Path) {
    ok(&zdeck(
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
}

#[test]
fn fill_prompts_and_prints_without_saving_values() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    save_restart(state);
    let before = std::fs::read(state.join("zdeck").join("workflows.json")).expect("read");

    let out = zdeck_with_input(
        state,
        state,
        &["workflow", "fill", "restart"],
        "\nweb; rm -rf ~\n",
    );
    assert_eq!(
        ok(&out),
        "kubectl -n prod rollout restart deploy/'web; rm -rf ~'\n",
        "only the command reaches stdout"
    );
    let prompts = String::from_utf8_lossy(&out.stderr);
    assert!(prompts.contains("ns (default prod): "), "{prompts}");
    assert!(prompts.contains("nothing has run"), "{prompts}");
    let after = std::fs::read(state.join("zdeck").join("workflows.json")).expect("read");
    assert_eq!(before, after, "typed values are never saved");

    let cancelled = zdeck_with_input(state, state, &["workflow", "fill", "restart"], "dev\n");
    assert!(!cancelled.status.success());
    assert_eq!(
        String::from_utf8_lossy(&cancelled.stdout),
        "",
        "cancel prints no command"
    );
    assert!(String::from_utf8_lossy(&cancelled.stderr).contains("cancelled"));

    let secret = zdeck_with_input(
        state,
        state,
        &["workflow", "fill", "restart", "-p", "ns=dev"],
        "ghp_abcdefghijklmnopqrstuvwxyz0123\nghp_abcdefghijklmnopqrstuvwxyz0123\nghp_abcdefghijklmnopqrstuvwxyz0123\n",
    );
    assert!(!secret.status.success());
    assert_eq!(String::from_utf8_lossy(&secret.stdout), "");

    let native = zdeck_with_input(
        state,
        state,
        &["workflow", "fill", "restart", "--shell", "--", "--native"],
        "",
    );
    assert_eq!(
        native.status.code(),
        Some(2),
        "a draft needs the zdeck editor"
    );
    assert!(
        !String::from_utf8_lossy(&native.stderr).contains("Fill in"),
        "bad options fail before the form asks anything"
    );
}

#[test]
fn project_pins_notes_and_last_session() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = tmp.path();
    let api = state.join("api");
    let web = state.join("web");
    std::fs::create_dir(&api).expect("mkdir");
    std::fs::create_dir(&web).expect("mkdir");
    ok(&zdeck(
        state,
        &api,
        &["session", "save", "api", "--draft", "cargo test"],
    ));
    ok(&zdeck(state, &web, &["session", "save", "web"]));

    ok(&zdeck(
        state,
        &api,
        &["session", "pin", ".", "cargo nextest run"],
    ));
    ok(&zdeck(
        state,
        &api,
        &["session", "note", ".", "retry flag is flaky"],
    ));
    let dup = zdeck(state, &api, &["session", "pin", "api", "cargo nextest run"]);
    assert!(!dup.status.success(), "no duplicate pins");
    let secret = zdeck(
        state,
        &api,
        &[
            "session",
            "pin",
            "api",
            "curl https://me:hunter2@example.com/",
        ],
    );
    assert!(!secret.status.success());

    let last = ok(&zdeck(state, state, &["session", "show", "-", "--json"]));
    let json: serde_json::Value = serde_json::from_str(&last).expect("json");
    assert_eq!(json["name"], "api", "pinning marks the session used");
    assert_eq!(json["pinned"][0], "cargo nextest run");
    assert_eq!(json["notes"][0], "retry flag is flaky");

    ok(&zdeck(
        state,
        state,
        &["session", "save", "api", "--dir", "api", "--force"],
    ));
    let replaced = ok(&zdeck(state, state, &["session", "show", "api", "--json"]));
    let json: serde_json::Value = serde_json::from_str(&replaced).expect("json");
    assert!(json.get("draft").is_none(), "--force replaces the draft");
    assert_eq!(
        json["pinned"][0], "cargo nextest run",
        "pins survive --force"
    );

    ok(&zdeck(
        state,
        state,
        &[
            "session",
            "update",
            "web",
            "--draft",
            "npm test",
            "--context",
            "css",
        ],
    ));
    let listed = ok(&zdeck(state, &web, &["session", "list"]));
    assert!(
        listed.lines().any(|line| line.starts_with(". web  ")),
        "{listed}"
    );
    assert!(listed.contains("api  "), "{listed}");

    ok(&zdeck(state, state, &["session", "unpin", "api", "1"]));
    ok(&zdeck(
        state,
        state,
        &["session", "unnote", "api", "retry flag is flaky"],
    ));
    let shown = ok(&zdeck(state, state, &["session", "show", "api", "--json"]));
    let json: serde_json::Value = serde_json::from_str(&shown).expect("json");
    assert!(
        json.get("pinned").is_none() && json.get("notes").is_none(),
        "{shown}"
    );

    let nowhere = zdeck(state, state, &["session", "show", "."]);
    assert!(!nowhere.status.success(), "no session for the state dir");
}
