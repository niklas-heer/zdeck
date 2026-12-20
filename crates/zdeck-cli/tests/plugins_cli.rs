//! End-to-end CLI tests for `zdeck plugins` (`check`, `test`, `list`, `iface`)
//! and `zdeck doctor` plugin reporting.

use std::fs;
use std::process::Command;

use tempfile::TempDir;

const SAMPLE_PLUGIN: &str = r#"
import zdeck

pub const COMMANDS: List<String> = ["git"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some("git") = ctx.words.first() else {
        return []
    }
    let branches = zdeck.git_branches(ctx.cwd)
    branches
        .filter(|b| b.starts_with(ctx.current))
        .map(|b| zdeck.Candidate(value: b, description: Some("branch"), kind: zdeck.Kind::Branch))
}

test "completes mocked branches" {
    mock zdeck.git_branches = |cwd| ["main", "feature/ui"]
    let ctx = zdeck.Context(words: ["git"], current: "f", cwd: "/repo")
    let out = complete(ctx)
    assert_eq(out.len(), 1)
    assert_eq(out[0].value, "feature/ui")
}
"#;

const fn zdeck_bin() -> &'static str {
    env!("CARGO_BIN_EXE_zdeck")
}

#[test]
fn plugins_iface_prints_zdeck_module() {
    let out = Command::new(zdeck_bin())
        .args(["plugins", "iface"])
        .output()
        .expect("run zdeck plugins iface");
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).expect("utf8");
    assert!(stdout.contains("pub record Candidate"));
    assert!(stdout.contains("pub extern fn git_branches"));
}

#[test]
fn plugins_check_and_test_workflows_human_and_json() {
    let dir = TempDir::new().expect("temp dir");
    let valid_path = dir.path().join("git_branch.mr");
    fs::write(&valid_path, SAMPLE_PLUGIN).expect("write valid plugin");

    // 1. `zdeck plugins check --json` succeeds with capability manifest
    let check_json = Command::new(zdeck_bin())
        .args(["plugins", "check", "--json"])
        .arg(&valid_path)
        .output()
        .expect("run check --json");
    assert!(
        check_json.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&check_json.stderr)
    );
    let schema: serde_json::Value =
        serde_json::from_slice(&check_json.stdout).expect("valid schema json");
    assert_eq!(schema["schema_version"], 1);
    assert_eq!(schema["exports"][0]["name"], "complete");
    assert_eq!(schema["exports"][0]["may_call"][0], "zdeck.git_branches");

    // 2. `zdeck plugins check` fails when config disallows `git_branches`
    let pure_cfg = dir.path().join("pure.toml");
    fs::write(&pure_cfg, "[plugins]\nallow_capabilities = []\n").expect("write pure config");
    let denied = Command::new(zdeck_bin())
        .args(["plugins", "check", "--json", "--config"])
        .arg(&pure_cfg)
        .arg(&valid_path)
        .output()
        .expect("run denied check");
    assert!(!denied.status.success());
    let denied_json: serde_json::Value =
        serde_json::from_slice(&denied.stdout).expect("valid error json");
    assert_eq!(denied_json["ok"], false);
    assert!(
        denied_json["error"]
            .as_str()
            .expect("error string")
            .contains("zdeck.git_branches")
    );

    // 3. `zdeck plugins test --json` executes mocked test blocks
    let test_json = Command::new(zdeck_bin())
        .args(["plugins", "test", "--json"])
        .arg(&valid_path)
        .output()
        .expect("run test --json");
    assert!(
        test_json.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&test_json.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&test_json.stdout).expect("valid test json");
    assert_eq!(report["ok"], true);
    assert_eq!(report["passed"], 1);
    assert_eq!(report["failed"], 0);

    // 4. Invalid script returns exit 1 with structured JSON diagnostics
    let invalid_path = dir.path().join("broken.mr");
    fs::write(
        &invalid_path,
        "import zdeck\npub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> { \"nope\" }\n",
    )
    .expect("write invalid plugin");
    let broken = Command::new(zdeck_bin())
        .args(["plugins", "check", "--json"])
        .arg(&invalid_path)
        .output()
        .expect("run broken check");
    assert!(!broken.status.success());
    let diags: serde_json::Value =
        serde_json::from_slice(&broken.stdout).expect("valid diagnostics json");
    assert_eq!(diags["schema_version"], 1);
    assert_eq!(diags["ok"], false);
    assert_ne!(diags["diagnostics"].as_array().expect("non-empty").len(), 0);

    // 4b. Human `zdeck plugins check` renders rich multi-span diagnostic with file path
    let broken_human = Command::new(zdeck_bin())
        .args(["plugins", "check"])
        .arg(&invalid_path)
        .env("NO_COLOR", "1")
        .output()
        .expect("run broken human check");
    assert!(!broken_human.status.success());
    let stderr = String::from_utf8(broken_human.stderr).expect("utf8");
    assert!(stderr.contains("-->") && stderr.contains("broken.mr:2:"));

    // 5. `zdeck plugins list --json` reports both valid and failed plugins in a directory
    let list_cfg = dir.path().join("list.toml");
    fs::write(
        &list_cfg,
        format!("[plugins]\ndir = {:?}\n", dir.path().display().to_string()),
    )
    .expect("write list config");
    let list_out = Command::new(zdeck_bin())
        .args(["plugins", "list", "--json", "--config"])
        .arg(&list_cfg)
        .output()
        .expect("run list --json");
    assert!(!list_out.status.success()); // exits 1 because broken.mr failed to load
    let listed: serde_json::Value =
        serde_json::from_slice(&list_out.stdout).expect("valid list json");
    assert_eq!(listed["plugins"].as_array().expect("plugins").len(), 1);
    assert_eq!(listed["plugins"][0]["name"], "git_branch");
    assert_eq!(listed["plugins"][0]["commands"][0], "git");
    assert_eq!(listed["failures"].as_array().expect("failures").len(), 1);
}

#[test]
fn plugins_test_renders_rich_trap_on_failure() {
    let fail_dir = TempDir::new().expect("temp fail dir");
    let failing_test_path = fail_dir.path().join("failing_test.mr");
    fs::write(
        &failing_test_path,
        "import zdeck\npub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> { [] }\ntest \"boom\" {\n    assert_eq(1, 2)\n}\n",
    )
    .expect("write failing test");
    let fail_out = Command::new(zdeck_bin())
        .args(["plugins", "test"])
        .arg(&failing_test_path)
        .env("NO_COLOR", "1")
        .output()
        .expect("run failing test");
    assert!(!fail_out.status.success());
    let fail_stdout = String::from_utf8(fail_out.stdout).expect("utf8");
    assert!(fail_stdout.contains("[FAIL] boom"));
    assert!(fail_stdout.contains("trap ["));
    assert!(fail_stdout.contains("failing_test.mr:"));
}

#[test]
fn morrow_config_mr_file_configures_plugins_and_cli() {
    let dir = TempDir::new().expect("temp dir");
    let plugins_dir = dir.path().join("plugins");
    fs::create_dir_all(&plugins_dir).expect("create plugins dir");
    fs::write(plugins_dir.join("git_branch.mr"), SAMPLE_PLUGIN).expect("write sample plugin");

    let cfg_path = dir.path().join("config.mr");
    let escaped_dir = plugins_dir
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    fs::write(
        &cfg_path,
        format!(
            r#"
pub record Plugins {{
    enabled: Bool = true,
    dir: String = "{escaped_dir}",
    allow_capabilities: List<String> = ["git_branches"],
}}

pub record Config {{
    theme: String = "auto",
    icons: Bool = true,
    plugins: Plugins = Plugins(),
}}

pub fn config() -> Config {{
    Config(theme: "tokyo-night")
}}
"#
        ),
    )
    .expect("write config.mr");

    let out = Command::new(zdeck_bin())
        .args(["plugins", "list", "--json", "--config"])
        .arg(&cfg_path)
        .output()
        .expect("run plugins list with config.mr");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let listed: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid list json");
    assert_eq!(listed["enabled"], true);
    assert_eq!(listed["plugins"].as_array().expect("plugins").len(), 1);
    assert_eq!(listed["plugins"][0]["name"], "git_branch");
    assert_eq!(listed["plugins"][0]["commands"][0], "git");
    assert!(listed["plugins"][0]["cached"].is_boolean());
}

/// Runs `zdeck` with `args` and an isolated `XDG_CONFIG_HOME` under `home`.
#[allow(clippy::expect_used, reason = "test helper may fail loudly")]
fn zdeck_in(home: &std::path::Path, args: &[&std::ffi::OsStr]) -> std::process::Output {
    Command::new(zdeck_bin())
        .args(args)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .output()
        .expect("run zdeck")
}

#[test]
fn plugins_new_scaffold_passes_check_and_test_and_respects_force() {
    let home = TempDir::new().expect("temp dir");
    let out_dir = home.path().join("out");
    let new_args = |force: bool| {
        let mut args: Vec<&std::ffi::OsStr> = vec![
            "plugins".as_ref(),
            "new".as_ref(),
            "mytool".as_ref(),
            "--dir".as_ref(),
            out_dir.as_os_str(),
            "--commands".as_ref(),
            "mytool,mt".as_ref(),
        ];
        if force {
            args.push("--force".as_ref());
        }
        args
    };

    let created = zdeck_in(home.path(), &new_args(false));
    assert!(
        created.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&created.stderr)
    );
    let path = out_dir.join("mytool.mr");
    let source = fs::read_to_string(&path).expect("scaffold written");
    assert!(source.contains(r#"pub const COMMANDS: List<String> = ["mytool", "mt"]"#));
    assert!(source.contains("pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate>"));
    assert!(source.contains("zdeck.Kind::Subcommand"));
    assert!(source.contains("zdeck.Kind::Flag"));
    let stdout = String::from_utf8_lossy(&created.stdout);
    assert!(stdout.contains("zdeck plugins check"), "stdout: {stdout}");
    assert!(stdout.contains("zdeck plugins test"), "stdout: {stdout}");

    let check = zdeck_in(
        home.path(),
        &["plugins".as_ref(), "check".as_ref(), path.as_os_str()],
    );
    assert!(
        check.status.success(),
        "check stderr: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(String::from_utf8_lossy(&check.stdout).contains("commands: mytool, mt"));

    let test = zdeck_in(
        home.path(),
        &["plugins".as_ref(), "test".as_ref(), path.as_os_str()],
    );
    let test_out = String::from_utf8_lossy(&test.stdout);
    assert!(test.status.success(), "test stdout: {test_out}");
    assert!(test_out.contains("0 failed"), "test stdout: {test_out}");
    assert!(
        !test_out.contains("result: 0 passed"),
        "test stdout: {test_out}"
    );

    // An existing file is kept unless `--force` is given.
    fs::write(&path, "// my edits\n").expect("edit scaffold");
    let refused = zdeck_in(home.path(), &new_args(false));
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--force"));
    assert_eq!(fs::read_to_string(&path).expect("read"), "// my edits\n");

    let forced = zdeck_in(home.path(), &new_args(true));
    assert!(
        forced.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert_eq!(fs::read_to_string(&path).expect("read"), source);
}

#[test]
fn plugins_new_writes_a_morrow_project_for_editors_and_keeps_a_custom_one() {
    let home = TempDir::new().expect("temp dir");
    // The configured plugin directory, so `plugins list` sees the files.
    let out_dir = home.path().join("xdg").join("zdeck").join("plugins");
    let new_plugin = |name: &str| {
        let out = zdeck_in(
            home.path(),
            &[
                "plugins".as_ref(),
                "new".as_ref(),
                name.as_ref(),
                "--dir".as_ref(),
                out_dir.as_os_str(),
            ],
        );
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let iface_path = out_dir.join("interface").join("zdeck.mr");
    let manifest_path = out_dir.join("morrow.toml");

    let stdout = new_plugin("first");
    assert!(stdout.contains("interface/zdeck.mr"), "{stdout}");
    assert!(stdout.contains("morrow.toml"), "{stdout}");
    let iface = zdeck_in(home.path(), &["plugins".as_ref(), "iface".as_ref()]);
    assert_eq!(
        fs::read(&iface_path).expect("interface written"),
        iface.stdout
    );
    let manifest = fs::read_to_string(&manifest_path).expect("manifest written");
    assert!(
        manifest.contains("[libs]\nzdeck = \"interface/zdeck.mr\"\n"),
        "{manifest}"
    );
    assert!(manifest.contains("fuel = 200000\n"), "{manifest}");

    // The interface copy is not a plugin, so zdeck lists only `first`.
    let list = zdeck_in(
        home.path(),
        &["plugins".as_ref(), "list".as_ref(), "--json".as_ref()],
    );
    let listed = String::from_utf8_lossy(&list.stdout);
    assert!(listed.contains("first.mr"), "{listed}");
    assert!(!listed.contains("interface"), "{listed}");

    // A second plugin reuses both files and says nothing about them.
    let stdout = new_plugin("second");
    assert!(!stdout.contains("morrow.toml"), "{stdout}");
    assert!(!stdout.contains("interface/zdeck.mr"), "{stdout}");

    // A stale interface is refreshed; a custom manifest is kept with a hint.
    fs::write(&iface_path, "// old\n").expect("stale interface");
    fs::write(&manifest_path, "[libs]\nother = \"x.mr\"\n").expect("custom manifest");
    let stdout = new_plugin("third");
    assert!(stdout.contains("updated"), "{stdout}");
    assert!(stdout.contains("kept"), "{stdout}");
    assert_eq!(fs::read(&iface_path).expect("interface"), iface.stdout);
    assert_eq!(
        fs::read_to_string(&manifest_path).expect("manifest"),
        "[libs]\nother = \"x.mr\"\n"
    );
}

#[test]
fn plugins_new_defaults_to_the_configured_plugin_dir() {
    let home = TempDir::new().expect("temp dir");
    let out = zdeck_in(
        home.path(),
        &["plugins".as_ref(), "new".as_ref(), "deploy".as_ref()],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = home.path().join("xdg/zdeck/plugins/deploy.mr");
    let source = fs::read_to_string(&path).expect("scaffold in plugin dir");
    assert!(source.contains(r#"pub const COMMANDS: List<String> = ["deploy"]"#));

    let list = zdeck_in(
        home.path(),
        &["plugins".as_ref(), "list".as_ref(), "--json".as_ref()],
    );
    assert!(list.status.success());
    let report: serde_json::Value = serde_json::from_slice(&list.stdout).expect("list json");
    assert_eq!(report["plugins"][0]["name"], "deploy");
}

#[test]
fn plugins_new_rejects_invalid_names() {
    let home = TempDir::new().expect("temp dir");
    let out_dir = home.path().join("out");
    for name in ["../evil", "foo/bar", "Upper", "1st", "zdeck", ".."] {
        let out = zdeck_in(
            home.path(),
            &[
                "plugins".as_ref(),
                "new".as_ref(),
                name.as_ref(),
                "--dir".as_ref(),
                out_dir.as_os_str(),
            ],
        );
        assert!(!out.status.success(), "{name} should be rejected");
        assert!(
            !String::from_utf8_lossy(&out.stderr).is_empty(),
            "{name} needs an error message"
        );
    }
    let bad_command = zdeck_in(
        home.path(),
        &[
            "plugins".as_ref(),
            "new".as_ref(),
            "ok".as_ref(),
            "--dir".as_ref(),
            out_dir.as_os_str(),
            "--commands".as_ref(),
            "a\"b".as_ref(),
        ],
    );
    assert!(!bad_command.status.success());
    assert!(
        !home.path().join("evil.mr").exists() && !out_dir.exists(),
        "nothing is written for rejected names"
    );
}

#[test]
fn plugins_diff_detects_added_capabilities_and_supports_fail_on_added() {
    let dir = TempDir::new().expect("temp dir");
    let old_path = dir.path().join("v1.mr");
    let new_path = dir.path().join("v2.mr");

    fs::write(
        &old_path,
        r#"
import zdeck
pub const COMMANDS: List<String> = ["deploy"]
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> { [] }
"#,
    )
    .expect("write v1");

    fs::write(
        &new_path,
        r#"
import zdeck
pub const COMMANDS: List<String> = ["deploy"]
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let _ = zdeck.git_branches(ctx.cwd)
    []
}
"#,
    )
    .expect("write v2");

    // Identical plugin passes with --fail-on-added.
    let same = Command::new(zdeck_bin())
        .args(["plugins", "diff", "--fail-on-added", "--json"])
        .arg(&old_path)
        .arg(&old_path)
        .output()
        .expect("run diff same");
    assert!(
        same.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&same.stderr)
    );
    let same_json: serde_json::Value = serde_json::from_slice(&same.stdout).expect("same json");
    assert_eq!(same_json["widened"], false, "same json: {same_json}");
    assert_eq!(
        same_json["added_edges"]
            .as_array()
            .expect("added_edges")
            .len(),
        0
    );

    // Upgraded plugin that adds `zdeck.git_branches` fails when `--fail-on-added` is set.
    let escalated = Command::new(zdeck_bin())
        .args(["plugins", "diff", "--fail-on-added", "--json"])
        .arg(&old_path)
        .arg(&new_path)
        .output()
        .expect("run diff escalated");
    assert!(!escalated.status.success());
    let esc_json: serde_json::Value =
        serde_json::from_slice(&escalated.stdout).expect("escalated json");
    assert_eq!(esc_json["widened"], true, "escalated json: {esc_json}");
    let added = esc_json["added_edges"].as_array().expect("added_edges");
    assert!(
        added.iter().any(|edge| {
            edge["export"].as_str() == Some("complete")
                && (edge["extern"].as_str() == Some("zdeck.git_branches")
                    || edge["extern_name"].as_str() == Some("zdeck.git_branches"))
        }),
        "expected complete -> zdeck.git_branches in {esc_json}"
    );

    // Human output reports `+ complete -> zdeck.git_branches` cleanly.
    let human = Command::new(zdeck_bin())
        .args(["plugins", "diff"])
        .arg(&old_path)
        .arg(&new_path)
        .output()
        .expect("run diff human");
    assert!(human.status.success());
    let text = String::from_utf8(human.stdout).expect("utf8");
    assert!(
        text.contains("+ complete -> zdeck.git_branches"),
        "human diff: {text}"
    );
    assert!(text.contains("widened: yes"), "human diff: {text}");
}

#[test]
fn plugins_test_fuzz_runs_property_tests_and_reports_shrunk_counterexamples() {
    let dir = TempDir::new().expect("temp dir");

    // 1. Passing property test with `--fuzz --fuzz-cases 16 --fuzz-seed 7`.
    let pass_path = dir.path().join("prop_pass.mr");
    fs::write(
        &pass_path,
        r#"
import zdeck
pub const COMMANDS: List<String> = ["tool"]
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    if ctx.current.starts_with("--") {
        [zdeck.Candidate(value: "--help", description: Some("help"), kind: zdeck.Kind::Flag)]
    } else {
        []
    }
}
test "prefix invariant" (cur: String) {
    let out = complete(zdeck.Context(words: ["tool"], current: cur, cwd: "/"))
    assert(out.len() <= 1)
}
"#,
    )
    .expect("write prop_pass");

    let pass = Command::new(zdeck_bin())
        .args([
            "plugins",
            "test",
            "--fuzz",
            "--fuzz-cases",
            "16",
            "--fuzz-seed",
            "7",
            "--json",
        ])
        .arg(&pass_path)
        .output()
        .expect("run fuzz pass");
    assert!(
        pass.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&pass.stdout),
        String::from_utf8_lossy(&pass.stderr)
    );
    let pass_json: serde_json::Value = serde_json::from_slice(&pass.stdout).expect("pass json");
    assert_eq!(pass_json["ok"], true, "pass json: {pass_json}");
    assert_eq!(pass_json["passed"], 1, "pass json: {pass_json}");
    assert_eq!(
        pass_json["tests"][0]["fuzz"]["cases_run"], 16,
        "pass json: {pass_json}"
    );
    assert_eq!(
        pass_json["tests"][0]["fuzz"]["seed"], "7",
        "pass json: {pass_json}"
    );

    // 2. Failing property test reports a shrunk counterexample and seed.
    let fail_path = dir.path().join("prop_fail.mr");
    fs::write(
        &fail_path,
        r#"
import zdeck
pub const COMMANDS: List<String> = ["tool"]
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> { [] }
test "bad invariant" (n: Int) {
    assert(n < 5)
}
"#,
    )
    .expect("write prop_fail");

    let fail = Command::new(zdeck_bin())
        .args([
            "plugins",
            "test",
            "--fuzz",
            "--fuzz-cases",
            "64",
            "--fuzz-seed",
            "42",
        ])
        .arg(&fail_path)
        .env("NO_COLOR", "1")
        .output()
        .expect("run fuzz fail");
    assert!(!fail.status.success());
    let stdout = String::from_utf8(fail.stdout).expect("utf8");
    assert!(stdout.contains("[FAIL] bad invariant"), "stdout: {stdout}");
    assert!(stdout.contains("counterexample (case"), "stdout: {stdout}");
    assert!(
        stdout.contains(": [5]"),
        "expected minimal shrunk counterexample [5] in: {stdout}"
    );
}

const SAMPLE_WIDGET: &str = r#"
import zdeck

pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {
    zdeck.Segment(text: ctx.shell, style: "accent", priority: 100)
}

test "shows the shell name" {
    let ctx = zdeck.StatusContext(
        shell: "zsh", cwd: "/", branch: "", exit_code: 0, duration_ms: 0, jobs: 0,
        venv: "", is_ssh: false, clock: "", project: "", languages: "",
        kubernetes: "", starship: "", cpu: "", memory: "",
    )
    assert_eq(status(ctx).text, "zsh")
}
"#;

const SAMPLE_PARSER: &str = r#"
import zdeck

pub const COMMANDS: List<String> = ["git"]

pub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> {
    out.lines
        .filter(|line| line.starts_with("fatal: "))
        .map(|line| zdeck.Diagnostic(severity: zdeck.Severity::Error, message: line))
}

test "finds fatal lines" {
    let out = zdeck.Output(command: "git push", lines: ["ok", "fatal: no upstream"], exit_code: 128)
    assert_eq(diagnose(out).len(), 2)
}
"#;

/// Runs `zdeck plugins <args> <path>` with config isolated under `path`'s directory.
fn zdeck_plugins(args: &[&str], path: &std::path::Path) -> (bool, String, String) {
    let home = path.parent().unwrap_or(path);
    let mut command: Vec<&std::ffi::OsStr> = vec!["plugins".as_ref()];
    command.extend(args.iter().map(std::ffi::OsStr::new));
    command.push(path.as_os_str());
    let out = zdeck_in(home, &command);
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn plugins_check_and_test_detect_widgets_and_diagnostic_parsers() {
    let dir = TempDir::new().expect("temp dir");
    let widget = dir.path().join("shell_name.mr");
    fs::write(&widget, SAMPLE_WIDGET).expect("write widget");
    let parser = dir.path().join("git_fatal.mr");
    fs::write(&parser, SAMPLE_PARSER).expect("write parser");

    let (ok, stdout, stderr) = zdeck_plugins(&["check"], &widget);
    assert!(ok, "stderr: {stderr}");
    assert!(stdout.contains("(shell_name, widget)"), "{stdout}");

    let (ok, stdout, stderr) = zdeck_plugins(&["test"], &widget);
    assert!(ok, "stderr: {stderr}");
    assert!(stdout.contains("[pass] shows the shell name"), "{stdout}");
    assert!(stdout.contains("result: 1 passed, 0 failed"), "{stdout}");

    let (ok, stdout, stderr) = zdeck_plugins(&["check", "--json"], &parser);
    assert!(ok, "stderr: {stderr}");
    let report: serde_json::Value = serde_json::from_str(&stdout).expect("check json");
    assert_eq!(report["kind"], "diagnostics");
    assert_eq!(report["name"], "git_fatal");
    assert_eq!(report["commands"][0], "git");

    // A failing parser test exits 1 and points its trap at the file.
    let (ok, stdout, _) = zdeck_plugins(&["test"], &parser);
    assert!(!ok, "{stdout}");
    assert!(stdout.contains("[FAIL] finds fatal lines"), "{stdout}");
    assert!(stdout.contains("git_fatal.mr"), "{stdout}");

    // `--kind` overrides detection, and errors name the file.
    let (ok, _, stderr) = zdeck_plugins(&["check", "--kind", "completer"], &widget);
    assert!(!ok);
    assert!(stderr.contains("shell_name.mr"), "{stderr}");
    let (ok, _, stderr) = zdeck_plugins(&["test", "--kind=widget"], &parser);
    assert!(!ok);
    assert!(stderr.contains("git_fatal.mr"), "{stderr}");

    // Contract errors after compiling name the file too.
    let no_export = dir.path().join("empty_parser.mr");
    fs::write(&no_export, "import zdeck\n").expect("write empty parser");
    let (ok, _, stderr) = zdeck_plugins(&["check", "--kind", "diagnostics"], &no_export);
    assert!(!ok);
    assert!(stderr.contains("empty_parser.mr: "), "{stderr}");
    assert!(stderr.contains("does not export `diagnose`"), "{stderr}");
}

#[test]
fn plugins_editor_sets_up_every_configured_folder_and_doctor_tracks_it() {
    let home = TempDir::new().expect("temp dir");
    let zdeck_dir = home.path().join("xdg").join("zdeck");
    let run = |args: &[&str]| {
        let args: Vec<&std::ffi::OsStr> = args.iter().map(std::ffi::OsStr::new).collect();
        let out = zdeck_in(home.path(), &args);
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let doctor_line = || {
        let (_, stdout) = run(&["doctor"]);
        stdout
            .lines()
            .find(|line| line.starts_with("plugin_editor"))
            .unwrap_or_default()
            .to_owned()
    };
    assert!(doctor_line().contains("not set up"), "{}", doctor_line());

    // Installing a registry entry before setup suggests the command.
    let (ok, stdout) = run(&["plugins", "install", "kubernetes", "--yes"]);
    assert!(ok, "{stdout}");
    assert!(stdout.contains("zdeck plugins editor"), "{stdout}");

    let (ok, stdout) = run(&["plugins", "editor"]);
    assert!(ok, "{stdout}");
    assert_eq!(stdout.matches("created morrow.toml").count(), 3, "{stdout}");
    assert!(stdout.contains("(widgets)"), "{stdout}");
    assert!(stdout.contains("(diagnostic parsers)"), "{stdout}");
    let widget_iface =
        fs::read_to_string(zdeck_dir.join("widgets/interface/zdeck.mr")).expect("widget iface");
    assert!(widget_iface.contains("StatusContext"), "{widget_iface}");
    let parser_manifest =
        fs::read_to_string(zdeck_dir.join("diagnostics/morrow.toml")).expect("parser manifest");
    assert!(
        parser_manifest.contains("fuel = 5000000\n"),
        "{parser_manifest}"
    );
    assert!(
        doctor_line().contains("set up for completers, widgets, diagnostic parsers"),
        "{}",
        doctor_line()
    );

    // A second run changes nothing and says so.
    let (ok, stdout) = run(&["plugins", "editor"]);
    assert!(ok);
    assert_eq!(stdout.matches("up to date").count(), 3, "{stdout}");
    assert!(!stdout.contains("now resolve"), "{stdout}");

    // An interface copy from another version is flagged, then refreshed.
    fs::write(zdeck_dir.join("plugins/interface/zdeck.mr"), "// old\n").expect("stale");
    let line = doctor_line();
    assert!(
        line.contains("warn") && line.contains("zdeck plugins editor"),
        "{line}"
    );
    let (ok, stdout) = run(&["plugins", "editor", "--kind", "completer"]);
    assert!(ok, "{stdout}");
    assert!(stdout.contains("updated interface/zdeck.mr"), "{stdout}");
    assert!(!stdout.contains("(widgets)"), "{stdout}");

    // `--dir` picks the kind from the folder name.
    let other = home.path().join("elsewhere").join("diagnostics");
    let (ok, stdout) = run(&["plugins", "editor", "--dir", other.to_str().expect("utf8")]);
    assert!(ok, "{stdout}");
    assert!(stdout.contains("(diagnostic parsers)"), "{stdout}");
    let iface = fs::read_to_string(other.join("interface/zdeck.mr")).expect("parser iface");
    assert!(iface.contains("pub record Diagnostic"), "{iface}");
}
