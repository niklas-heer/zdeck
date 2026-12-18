//! Tests for `zdeck config check|backup|restore|migrate`.
//!
//! The end-to-end tests run the real binary with `HOME` and `XDG_CONFIG_HOME`
//! pointed at a temporary directory, so no real config is ever read or written.
//! The module tests compile `recovery.rs` into this test crate directly.

#![allow(clippy::expect_used)]

#[allow(dead_code)]
#[path = "../src/config.rs"]
mod config;

#[allow(dead_code)]
#[path = "../src/recovery.rs"]
mod recovery;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use recovery::{Action, Severity};
use tempfile::TempDir;

/// A config with legacy forms, unknown keys, comments and values that must stay private.
const LEGACY: &str = r#"# my zdeck settings
theme = "tokyo-night"
max_menu_rows = 100 # too many
cobra_allowlist = ["kubectl"]
history_exclude = ["hunter2-history"]
mystery = "keep me"

[abbr]
deploy = "TOKEN=hunter2-abbr ./deploy"

[plugins]
# legacy names
allow_capabilities = ["zdeck.git_branches", "env", "zdeck.env"]
frobnicate = true
"#;

const SECRETS: [&str; 2] = ["hunter2-history", "hunter2-abbr"];

struct Sandbox {
    dir: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("tempdir"),
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    /// The default config path inside the sandbox.
    fn config(&self) -> PathBuf {
        self.root().join("zdeck").join("config.toml")
    }

    fn write_config(&self, text: &str) -> PathBuf {
        let path = self.config();
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(&path, text).expect("write config");
        path
    }

    fn backups(&self) -> Vec<PathBuf> {
        let dir = self.root().join("zdeck").join("backups");
        let mut found: Vec<PathBuf> = fs::read_dir(dir)
            .map(|entries| entries.map(|entry| entry.expect("entry").path()).collect())
            .unwrap_or_default();
        found.sort();
        found
    }

    fn zdeck(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_zdeck"))
            .arg("config")
            .args(args)
            .env_clear()
            .env("HOME", self.root())
            .env("XDG_CONFIG_HOME", self.root())
            .env("PATH", "/usr/bin:/bin")
            .output()
            .expect("run zdeck")
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn assert_private(output: &Output) {
    let all = format!("{}{}", stdout(output), stderr(output));
    for secret in SECRETS {
        assert!(!all.contains(secret), "leaked {secret}:\n{all}");
    }
}

#[test]
fn check_reports_problems_and_migrations_without_printing_values() {
    let sandbox = Sandbox::new();
    let path = sandbox.write_config(LEGACY);
    let output = sandbox.zdeck(&["check"]);
    let text = stdout(&output);
    assert!(output.status.success(), "{text}{}", stderr(&output));
    assert_private(&output);
    assert!(
        text.contains("mystery: zdeck does not use this key"),
        "{text}"
    );
    assert!(text.contains("plugins.frobnicate"), "{text}");
    assert!(!text.contains("theme:"), "theme is a known key:\n{text}");
    assert!(text.contains("Migrations: 3 pending"), "{text}");
    assert!(text.contains("Result: 0 errors, 2 warnings"), "{text}");
    assert_eq!(fs::read_to_string(&path).expect("read"), LEGACY);
    assert!(sandbox.backups().is_empty(), "check must not write");

    let json = sandbox.zdeck(&["check", "--json"]);
    assert_private(&json);
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    assert_eq!(report["ok"], true);
    assert_eq!(report["migrations"].as_array().map(Vec::len), Some(3));
}

#[test]
fn check_fails_on_invalid_values_and_names_the_location_only() {
    let sandbox = Sandbox::new();
    sandbox.write_config("theme = \"auto\"\nlocal_history = \"hunter2-history\"\n");
    let output = sandbox.zdeck(&["check"]);
    assert!(!output.status.success());
    assert_private(&output);
    assert!(
        stdout(&output).contains("line 2, column 17"),
        "{}",
        stdout(&output)
    );
    assert!(stderr(&output).contains("config check found 1 error"));

    sandbox.write_config("[statusbar]\nposition = \"sideways\"\n");
    let output = sandbox.zdeck(&["check"]);
    assert!(
        stdout(&output).contains("the status bar falls back to its defaults"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn migrate_previews_then_applies_with_a_backup_and_keeps_comments() {
    let sandbox = Sandbox::new();
    let path = sandbox.write_config(LEGACY);

    let preview = sandbox.zdeck(&["migrate"]);
    assert!(preview.status.success(), "{}", stderr(&preview));
    assert_private(&preview);
    assert!(stdout(&preview).contains("Nothing changed"));
    assert_eq!(fs::read_to_string(&path).expect("read"), LEGACY);
    assert_eq!(sandbox.backups(), Vec::<PathBuf>::new());

    let applied = sandbox.zdeck(&["migrate", "--yes"]);
    assert!(applied.status.success(), "{}", stderr(&applied));
    assert_private(&applied);
    let migrated = fs::read_to_string(&path).expect("read");
    for kept in [
        "# my zdeck settings",
        "# too many",
        "# legacy names",
        "mystery = \"keep me\"",
        "frobnicate = true",
        "hunter2-abbr",
    ] {
        assert!(migrated.contains(kept), "lost {kept}:\n{migrated}");
    }
    assert!(
        migrated.contains("max_menu_rows = 30 # too many"),
        "{migrated}"
    );
    assert!(
        migrated.contains("cobra_complete = \"allowlist\""),
        "{migrated}"
    );
    assert!(
        migrated.contains("allow_capabilities = [\"git_branches\", \"env\"]"),
        "{migrated}"
    );

    let backups = sandbox.backups();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read_to_string(&backups[0]).expect("backup"), LEGACY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&backups[0])
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let again = sandbox.zdeck(&["migrate", "--yes"]);
    assert!(stdout(&again).contains("up to date"), "{}", stdout(&again));
    assert_eq!(sandbox.backups().len(), 1);
}

#[test]
fn backup_never_overwrites_and_skips_identical_copies() {
    let sandbox = Sandbox::new();
    let missing = sandbox.zdeck(&["backup"]);
    assert!(!missing.status.success());

    sandbox.write_config("theme = \"nord\"\n");
    assert!(sandbox.zdeck(&["backup"]).status.success());
    let same = sandbox.zdeck(&["backup"]);
    assert!(
        stdout(&same).contains("already matches"),
        "{}",
        stdout(&same)
    );
    assert_eq!(sandbox.backups().len(), 1);

    sandbox.write_config("theme = \"dracula\"\n");
    assert!(sandbox.zdeck(&["backup"]).status.success());
    let backups = sandbox.backups();
    assert_eq!(backups.len(), 2);
    let contents: Vec<String> = backups
        .iter()
        .map(|path| fs::read_to_string(path).expect("read"))
        .collect();
    assert!(contents.contains(&"theme = \"nord\"\n".to_owned()));
    assert!(contents.contains(&"theme = \"dracula\"\n".to_owned()));
}

#[test]
fn restore_repairs_a_broken_config_only_with_yes() {
    let sandbox = Sandbox::new();
    let path = sandbox.write_config("theme = \"nord\"\n");
    assert!(sandbox.zdeck(&["backup"]).status.success());
    let broken = "theme = \"nord\n[abbr\n";
    fs::write(&path, broken).expect("break");

    let check = sandbox.zdeck(&["check"]);
    assert!(!check.status.success());
    assert!(
        stdout(&check).contains("restore latest"),
        "{}",
        stdout(&check)
    );
    assert!(!sandbox.zdeck(&["migrate", "--yes"]).status.success());
    assert_eq!(fs::read_to_string(&path).expect("read"), broken);

    let listing = sandbox.zdeck(&["restore"]);
    assert!(stdout(&listing).contains("config-"), "{}", stdout(&listing));

    let dry = sandbox.zdeck(&["restore", "latest"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    assert!(stdout(&dry).contains("Run again with --yes"));
    assert_eq!(fs::read_to_string(&path).expect("read"), broken);

    let done = sandbox.zdeck(&["restore", "latest", "--yes"]);
    assert!(done.status.success(), "{}", stderr(&done));
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "theme = \"nord\"\n"
    );
    // The broken file was saved before it was replaced.
    let saved: Vec<String> = sandbox
        .backups()
        .iter()
        .map(|backup| fs::read_to_string(backup).expect("read"))
        .collect();
    assert!(saved.contains(&broken.to_owned()), "{saved:?}");
}

#[test]
fn restore_shows_changed_keys_and_refuses_invalid_backups() {
    let sandbox = Sandbox::new();
    let path = sandbox.write_config("theme = \"nord\"\n[abbr]\ngs = \"git status\"\n");
    assert!(sandbox.zdeck(&["backup"]).status.success());
    let name = sandbox.backups()[0]
        .file_name()
        .and_then(|name| name.to_str())
        .expect("name")
        .to_owned();
    fs::write(&path, "theme = \"dracula\"\nicons = true\n").expect("edit");

    let dry = sandbox.zdeck(&["restore", &name]);
    let text = stdout(&dry);
    assert!(text.contains("adds: abbr.gs"), "{text}");
    assert!(text.contains("removes: icons"), "{text}");
    assert!(text.contains("changes: theme"), "{text}");
    assert!(
        !text.contains("dracula") && !text.contains("git status"),
        "{text}"
    );

    let unknown = sandbox.zdeck(&["restore", "nope.toml", "--yes"]);
    assert!(!unknown.status.success());

    let bad = sandbox.root().join("bad.toml");
    fs::write(&bad, "max_menu_rows = \"many\"\n").expect("write");
    let refused = sandbox.zdeck(&["restore", bad.to_str().expect("utf8"), "--yes"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("refusing to restore"),
        "{}",
        stderr(&refused)
    );
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "theme = \"dracula\"\nicons = true\n"
    );
}

#[cfg(unix)]
#[test]
fn writes_refuse_symlinked_configs() {
    let sandbox = Sandbox::new();
    let real = sandbox.root().join("dotfiles.toml");
    fs::write(&real, LEGACY).expect("write");
    let link = sandbox.config();
    fs::create_dir_all(link.parent().expect("parent")).expect("mkdir");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");

    let check = sandbox.zdeck(&["check"]);
    assert!(
        stdout(&check).contains("is a symlink"),
        "{}",
        stdout(&check)
    );
    let migrate = sandbox.zdeck(&["migrate", "--yes"]);
    assert!(!migrate.status.success());
    assert!(stderr(&migrate).contains("symlink"));
    // Backups read through the link; restore still refuses to replace it.
    assert!(sandbox.zdeck(&["backup"]).status.success());
    let restore = sandbox.zdeck(&["restore", "latest", "--yes"]);
    assert!(!restore.status.success());
    assert!(
        fs::symlink_metadata(&link)
            .expect("meta")
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&real).expect("read"), LEGACY);

    // The real file can be migrated explicitly.
    let explicit = sandbox.zdeck(&["migrate", "--yes", "--config", real.to_str().expect("utf8")]);
    assert!(explicit.status.success(), "{}", stderr(&explicit));
    assert_ne!(fs::read_to_string(&real).expect("read"), LEGACY);
}

#[test]
fn explicit_config_paths_leave_the_default_config_alone() {
    let sandbox = Sandbox::new();
    let other = sandbox.root().join("work").join("zdeck.toml");
    fs::create_dir_all(other.parent().expect("parent")).expect("mkdir");
    fs::write(&other, LEGACY).expect("write");
    let flag = format!("--config={}", other.display());

    assert!(sandbox.zdeck(&["backup", &flag]).status.success());
    assert!(sandbox.zdeck(&["migrate", &flag, "--yes"]).status.success());
    assert!(!sandbox.config().exists());
    let backups: Vec<_> = fs::read_dir(other.with_file_name("backups"))
        .expect("backups")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("utf8")
        })
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert!(
        backups[0].starts_with("zdeck-")
            && Path::new(&backups[0])
                .extension()
                .is_some_and(|ext| ext == "toml")
    );
}

#[test]
fn morrow_configs_are_checked_but_never_rewritten() {
    let sandbox = Sandbox::new();
    let path = sandbox.root().join("zdeck").join("config.mr");
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(&path, "this is not morrow").expect("write");
    let check = sandbox.zdeck(&["check"]);
    assert!(
        stdout(&check).contains("config.mr (Morrow)"),
        "{}",
        stdout(&check)
    );
    assert!(!check.status.success());
    let migrate = sandbox.zdeck(&["migrate", "--yes"]);
    assert!(!migrate.status.success());
    assert_eq!(
        fs::read_to_string(&path).expect("read"),
        "this is not morrow"
    );
}

#[test]
fn usage_errors_are_reported() {
    let sandbox = Sandbox::new();
    for args in [
        &[][..],
        &["frobnicate"],
        &["check", "--yes"],
        &["migrate", "extra"],
        &["restore", "--yes"],
        &["check", "--config"],
    ] {
        let output = sandbox.zdeck(args);
        assert!(!output.status.success(), "{args:?} should fail");
    }
}

// Module-level checks for edge cases that are cheaper to reach directly.

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| (*arg).to_owned()).collect()
}

#[test]
fn parse_accepts_a_leading_config_word() {
    let parsed = recovery::parse(&args(&["config", "restore", "latest", "-y"])).expect("parse");
    assert_eq!(
        parsed.action,
        Action::Restore {
            from: Some("latest".into()),
            yes: true
        }
    );
    assert!(recovery::parse(&args(&["check", "--config", "a", "--config", "b"])).is_err());
}

#[test]
fn sanitize_hides_quoted_values() {
    assert_eq!(
        recovery::sanitize("invalid type: string \"hunter2\", expected a boolean\nsnippet"),
        "invalid type: string \"…\", expected a boolean"
    );
    assert_eq!(
        recovery::sanitize("unknown variant `hunter2`, expected `search` or `cycle`"),
        "unknown variant `…`, expected `search` or `cycle`"
    );
}

#[test]
fn every_documented_key_is_known() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("config.toml");
    fs::write(
        &path,
        r#"theme = "auto"
local_history = true
history_limit = 100
history_exclude = []
shell = "auto"
up_key_mode = "cycle"
icons = false
cobra_complete = "off"
cobra_allowlist = []
show_info_panel = true
max_menu_rows = 8
max_editor_lines = 8
duration_threshold_ms = 100
boot_timeout_ms = 5000
completion_debounce_ms = 40
cursor_query_timeout_ms = 800
output_capture = true
output_capture_bytes = 65536
guardrails = true
xray_preview = true
command_knowledge = true
command_discovery = true

[statusbar]
position = "top"

[abbr]
gs = "git status"

[plugins]
enabled = true
dir = "~/plugins"
allow_capabilities = ["env"]
allow_env = ["HOME"]
fuel_limit = 100000
memory_limit_bytes = 1048576
slice_fuel = 1000
builtins = true
"#,
    )
    .expect("write");
    let report = recovery::check(&path);
    let unknown: Vec<_> = report
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Info)
        .collect();
    assert!(unknown.is_empty(), "{unknown:?}");
    assert!(report.migrations.is_empty(), "{:?}", report.migrations);
}

#[test]
fn migrations_never_change_behavior() {
    let (rewritten, migrations) = recovery::migrate_text(LEGACY).expect("migrate");
    assert_eq!(migrations.len(), 3);
    let before = config::FileConfig::from_toml(LEGACY).expect("before");
    let after = config::FileConfig::from_toml(&rewritten).expect("after");
    assert_eq!(before.cobra_mode(), after.cobra_mode());
    assert_eq!(before.plugin_config().policy, after.plugin_config().policy);
    assert_eq!(before.to_deck_config(false), after.to_deck_config(false));
    let (again, none) = recovery::migrate_text(&rewritten).expect("idempotent");
    assert_eq!(none, Vec::new());
    assert_eq!(again, rewritten);
}

#[test]
fn backups_sort_by_time_then_sequence() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("config.toml");
    let backups = dir.path().join("backups");
    fs::create_dir(&backups).expect("mkdir");
    for name in [
        "config-20261214T101500Z-2.toml",
        "config-20261214T101500Z.toml",
        "config-20251231T235959Z.toml",
        "config-notatime.toml",
        "other-20261214T101500Z.toml",
    ] {
        fs::write(backups.join(name), "").expect("write");
    }
    let names: Vec<String> = recovery::list_backups(&config)
        .expect("list")
        .into_iter()
        .map(|backup| backup.name)
        .collect();
    assert_eq!(
        names,
        [
            "config-20251231T235959Z.toml",
            "config-20261214T101500Z.toml",
            "config-20261214T101500Z-2.toml",
        ]
    );
}
