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
    allow_capabilities: List<String>,
}}

pub record Config {{
    theme: String = "tokyo-night",
    icons: Bool = true,
    plugins: Plugins,
}}

pub fn config() -> Config {{
    Config(
        plugins: Plugins(allow_capabilities: ["git_branches"]),
    )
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
