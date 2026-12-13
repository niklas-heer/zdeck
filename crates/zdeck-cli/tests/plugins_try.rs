//! End-to-end CLI tests for `zdeck plugins try`, the offline completion preview.

#![allow(clippy::expect_used, reason = "test helpers may fail loudly")]

use std::path::Path;
use std::process::{Command, Output};

use tempfile::TempDir;

const BRANCH_PLUGIN: &str = r#"
import zdeck

pub const COMMANDS: List<String> = ["git"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    zdeck.git_branches(ctx.cwd)
        .filter(|b| b.starts_with(ctx.current))
        .map(|b| zdeck.Candidate(value: b, description: Some("branch"), kind: zdeck.Kind::Branch))
}
"#;

const READS_PLUGIN: &str = r#"
import zdeck

pub const COMMANDS: List<String> = ["tool"]
pub const READS: List<String> = ["tool.txt"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some(text) = zdeck.read_project_file("tool.txt") else {
        return []
    }
    text.lines().map(|l| zdeck.Candidate(value: l, description: None, kind: zdeck.Kind::Value))
}
"#;

const TRAP_PLUGIN: &str = r"
import zdeck

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let xs: List<String> = []
    [zdeck.Candidate(value: xs[3], description: None, kind: zdeck.Kind::Value)]
}
";

/// Runs `zdeck` with an isolated home so no real config or plugins leak in.
fn zdeck(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_STATE_HOME", home.join(".state"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("NO_COLOR", "1")
        .output()
        .expect("run zdeck")
}

fn write(dir: &Path, name: &str, text: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, text).expect("write file");
    path.display().to_string()
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).expect("utf8 stdout")
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).expect("utf8 stderr")
}

#[test]
fn scaffold_then_try_previews_the_menu() {
    let dir = TempDir::new().expect("temp dir");
    let out_dir = dir.path().join("plugins");
    let out_dir_str = out_dir.display().to_string();
    let created = zdeck(
        dir.path(),
        &["plugins", "new", "deploy", "--dir", &out_dir_str],
    );
    assert!(created.status.success(), "{}", stderr(&created));
    assert!(stdout(&created).contains("zdeck plugins try"));

    let plugin = out_dir.join("deploy.mr").display().to_string();
    let out = zdeck(
        dir.path(),
        &["plugins", "try", &plugin, "--line", "deploy b"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(
        text.contains("context: words [\"deploy\"], current \"b\""),
        "{text}"
    );
    assert!(text.contains("build"), "{text}");
    assert!(text.contains("compile the project"), "{text}");
    assert!(text.contains("-> \"deploy build \""), "{text}");
    assert!(text.contains("1 candidate"), "{text}");
}

#[test]
fn try_uses_mock_branches_and_reports_host_calls_as_json() {
    let dir = TempDir::new().expect("temp dir");
    let plugin = write(dir.path(), "branches.mr", BRANCH_PLUGIN);

    let defaults = zdeck(
        dir.path(),
        &["plugins", "try", &plugin, "--line", "git checkout f"],
    );
    assert!(defaults.status.success(), "{}", stderr(&defaults));
    let text = stdout(&defaults);
    assert!(text.contains("feature/login"), "{text}");
    assert!(
        text.contains("zdeck.git_branches(\"/mock/project\")"),
        "{text}"
    );

    let out = zdeck(
        dir.path(),
        &[
            "plugins",
            "try",
            "--json",
            &plugin,
            "--line",
            "git checkout 'my",
            "--branch",
            "main",
            "--branch=my branch",
            "--cwd",
            "/repo",
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let report: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("json report");
    assert_eq!(report["ok"], true);
    assert_eq!(report["host"], "mock");
    assert_eq!(report["routed"], true);
    assert_eq!(report["context"]["quote"], "single");
    let rows = report["candidates"].as_array().expect("candidates");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["value"], "my branch");
    assert_eq!(rows[0]["insert"], "my\\ branch");
    assert_eq!(rows[0]["kind"], "branch");
    assert_eq!(rows[0]["line_after"], "git checkout 'my branch' ");
    assert_eq!(
        report["host_calls"][0]["call"],
        "zdeck.git_branches(\"/repo\")"
    );
}

#[test]
fn mock_reports_hide_sensitive_descriptions_and_strip_terminal_escapes() {
    let dir = TempDir::new().expect("temp dir");
    let source = BRANCH_PLUGIN.replace("Some(\"branch\")", "Some(\"TOKEN=fixture_canary\")");
    let plugin = write(dir.path(), "branches.mr", &source);
    for mode in ["--json", "--cwd"] {
        let mut args = vec!["plugins", "try", &plugin, "--line", "git ", mode];
        if mode == "--cwd" {
            args.push("/mock/\x1b[31mproject");
        }
        let output = zdeck(dir.path(), &args);
        assert!(output.status.success(), "{}", stderr(&output));
        let text = stdout(&output);
        assert!(text.contains("feature/login"));
        assert!(!text.contains("fixture_canary"));
        assert!(!text.contains('\x1b'));
    }
}

#[test]
fn try_notes_when_commands_would_not_route_the_line() {
    let dir = TempDir::new().expect("temp dir");
    let plugin = write(dir.path(), "branches.mr", BRANCH_PLUGIN);
    let out = zdeck(
        dir.path(),
        &["plugins", "try", &plugin, "--line", "hg up m"],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("note: zdeck would not run this plugin here"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn try_reads_project_file_fixtures_and_explains_denied_capabilities() {
    let dir = TempDir::new().expect("temp dir");
    let plugin = write(dir.path(), "reads.mr", READS_PLUGIN);
    let fixture = write(dir.path(), "fixture.txt", "alpha\nbeta\n");
    let file_arg = format!("tool.txt={fixture}");

    let denied = zdeck(
        dir.path(),
        &[
            "plugins", "try", &plugin, "--line", "tool ", "--file", &file_arg,
        ],
    );
    assert_eq!(denied.status.code(), Some(1));
    let err = stderr(&denied);
    assert!(err.contains("disallowed host capabilities"), "{err}");
    assert!(err.contains("allow_capabilities = ["), "{err}");

    let config = write(
        dir.path(),
        "config.toml",
        "[plugins]\nallow_capabilities = [\"git_branches\", \"read_project_file\"]\n",
    );
    let out = zdeck(
        dir.path(),
        &[
            "plugins", "try", &plugin, "--line", "tool ", "--file", &file_arg, "--config", &config,
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("-> \"tool alpha \""), "{text}");
    assert!(text.contains("-> \"tool beta \""), "{text}");

    let missing = zdeck(
        dir.path(),
        &[
            "plugins", "try", &plugin, "--line", "tool ", "--config", &config,
        ],
    );
    assert!(missing.status.success(), "{}", stderr(&missing));
    assert!(
        stdout(&missing).contains("None (pass --file tool.txt=PATH)"),
        "{}",
        stdout(&missing)
    );
}

#[test]
fn try_renders_traps_and_rejects_bad_arguments() {
    let dir = TempDir::new().expect("temp dir");
    let plugin = write(dir.path(), "trap.mr", TRAP_PLUGIN);

    let trapped = zdeck(dir.path(), &["plugins", "try", &plugin, "--line", "x y"]);
    assert_eq!(trapped.status.code(), Some(1));
    assert!(
        stderr(&trapped).contains("IndexOutOfBounds"),
        "{}",
        stderr(&trapped)
    );

    let trapped_json = zdeck(
        dir.path(),
        &["plugins", "try", &plugin, "--line", "x y", "--json"],
    );
    assert_eq!(trapped_json.status.code(), Some(1));
    let report: serde_json::Value =
        serde_json::from_str(&stdout(&trapped_json)).expect("json error");
    assert_eq!(report["ok"], false);

    let past_end = zdeck(
        dir.path(),
        &["plugins", "try", &plugin, "--line", "x y", "--cursor", "9"],
    );
    assert_eq!(past_end.status.code(), Some(1));
    assert!(stderr(&past_end).contains("past the end of the line"));

    let no_line = zdeck(dir.path(), &["plugins", "try", &plugin]);
    assert_eq!(no_line.status.code(), Some(2));
    assert!(stderr(&no_line).contains("requires --line"));

    let bad_env = zdeck(
        dir.path(),
        &["plugins", "try", &plugin, "--line", "x", "--env", "NOVALUE"],
    );
    assert_eq!(bad_env.status.code(), Some(2));
    assert!(stderr(&bad_env).contains("--env expects NAME=VALUE"));
}

#[test]
fn rejects_symlink_and_oversized_mock_fixtures() {
    let dir = TempDir::new().unwrap();
    let plugin = write(dir.path(), "sample.mr", BRANCH_PLUGIN);
    let oversize = write(dir.path(), "large", &"x".repeat(131_073));
    let symlink = dir.path().join("link");
    std::os::unix::fs::symlink(&plugin, &symlink).unwrap();
    for file in [symlink.display().to_string(), oversize] {
        let arg = format!("fixture={file}");
        let out = zdeck(
            dir.path(),
            &["plugins", "try", &plugin, "--line", "git ", "--file", &arg],
        );
        assert!(!out.status.success());
        assert!(stderr(&out).contains("regular UTF-8 file"));
    }
}
