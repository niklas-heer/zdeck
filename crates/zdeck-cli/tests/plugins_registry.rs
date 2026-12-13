//! End-to-end CLI tests for the offline plugin registry: `zdeck plugins
//! browse`, `install`, and `diagnose`.

#![allow(clippy::expect_used, reason = "test helpers may fail loudly")]

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

/// Runs `zdeck` with an isolated home and `stdin` piped in (never a terminal).
fn zdeck(home: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_STATE_HOME", home.join(".state"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn zdeck");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("run zdeck")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn browse_lists_entries_and_previews_capabilities() {
    let home = TempDir::new().expect("tempdir");
    let out = zdeck(home.path(), &["plugins", "browse"], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    for name in ["docker", "git-workflows", "kubernetes"] {
        assert!(stdout.contains(name), "{stdout}");
    }

    let out = zdeck(home.path(), &["plugins", "browse", "docker"], "");
    let stdout = text(&out.stdout);
    assert!(stdout.contains("zdeck.read_project_file"), "{stdout}");
    assert!(stdout.contains("allow_capabilities"), "{stdout}");
    assert!(
        stdout.contains("adds Alt-T tasks: docker compose up"),
        "{stdout}"
    );

    let out = zdeck(home.path(), &["plugins", "browse", "k8s", "--json"], "");
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(json[0]["name"], "kubernetes");
    assert_eq!(json[0]["status"], "not installed");
    assert_eq!(json[0]["files"][0]["may_call"], serde_json::json!([]));

    let out = zdeck(home.path(), &["plugins", "browse", "nothing-here"], "");
    assert!(!out.status.success());
}

#[test]
fn install_requires_consent_and_never_clobbers() {
    let home = TempDir::new().expect("tempdir");
    let root = home.path().join("root");
    let root_arg = root.to_str().expect("utf-8 path");

    // Piped stdin cannot answer the prompt: nothing is written without --yes.
    let out = zdeck(
        home.path(),
        &["plugins", "install", "git-workflows", "--root", root_arg],
        "y\n",
    );
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("--yes"), "{}", text(&out.stderr));
    assert!(!root.exists());

    let out = zdeck(
        home.path(),
        &[
            "plugins",
            "install",
            "git-workflows",
            "--root",
            root_arg,
            "--yes",
        ],
        "",
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    for path in [
        "plugins/git_workflows.mr",
        "widgets/git_branch_guard.mr",
        "diagnostics/git_conflicts.mr",
    ] {
        assert!(root.join(path).is_file(), "{path} missing");
    }
    let installed = root.join("plugins/git_workflows.mr");
    let check = zdeck(
        home.path(),
        &["plugins", "check", installed.to_str().expect("utf-8")],
        "",
    );
    assert!(check.status.success(), "{}", text(&check.stderr));

    // Running it again is a no-op.
    let again = zdeck(
        home.path(),
        &[
            "plugins",
            "install",
            "git-workflows",
            "--root",
            root_arg,
            "--yes",
        ],
        "",
    );
    assert!(again.status.success());
    assert!(text(&again.stdout).contains("already installed"));

    // A user edit is a conflict: the install refuses and keeps the edit.
    std::fs::write(root.join("widgets/git_branch_guard.mr"), "// mine").expect("edit");
    std::fs::remove_file(root.join("diagnostics/git_conflicts.mr")).expect("remove");
    let conflict = zdeck(
        home.path(),
        &[
            "plugins",
            "install",
            "git-workflows",
            "--root",
            root_arg,
            "--yes",
        ],
        "",
    );
    assert!(!conflict.status.success());
    assert!(text(&conflict.stderr).contains("nothing was written"));
    assert_eq!(
        std::fs::read_to_string(root.join("widgets/git_branch_guard.mr")).expect("read"),
        "// mine"
    );
    assert!(!root.join("diagnostics/git_conflicts.mr").exists());
}

#[test]
fn install_uses_config_locations_by_default() {
    let home = TempDir::new().expect("tempdir");
    let out = zdeck(
        home.path(),
        &["plugins", "install", "kubernetes", "--yes"],
        "",
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let config = home.path().join(".config/zdeck");
    assert!(config.join("plugins/kubernetes.mr").is_file());
    assert!(config.join("widgets/kube_context.mr").is_file());
    let stdout = text(&out.stdout);
    assert!(stdout.contains("\"kube_context\""), "{stdout}");

    let list = zdeck(home.path(), &["plugins", "list"], "");
    assert!(list.status.success(), "{}", text(&list.stdout));
    assert!(text(&list.stdout).contains("kubernetes"));
}

const GIT_MERGE: &str = "Auto-merging src/lib.rs\nCONFLICT (content): Merge conflict in src/lib.rs\nAutomatic merge failed; fix conflicts and then commit the result.\n";

#[test]
fn diagnose_runs_bundled_and_installed_parsers() {
    let home = TempDir::new().expect("tempdir");
    let out = zdeck(
        home.path(),
        &["plugins", "diagnose", "git_conflicts", "--json"],
        GIT_MERGE,
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(json["ok"], true);
    assert_eq!(json["diagnostics"][0]["file"], "src/lib.rs");
    assert_eq!(json["diagnostics"][0]["code"], "conflict");
    assert_eq!(json["diagnostics"][0]["parser"], "git_conflicts");

    // Without a parser name, nothing is installed yet.
    let none = zdeck(home.path(), &["plugins", "diagnose"], GIT_MERGE);
    assert!(!none.status.success());
    assert!(
        text(&none.stderr).contains("install"),
        "{}",
        text(&none.stderr)
    );

    let root = home.path().join("root");
    let root_arg = root.to_str().expect("utf-8 path");
    let install = zdeck(
        home.path(),
        &["plugins", "install", "docker", "--root", root_arg, "--yes"],
        "",
    );
    assert!(install.status.success(), "{}", text(&install.stderr));
    let build = "Dockerfile:4\n>>> RUN make\nERROR: failed to solve: process \"/bin/sh -c make\" did not complete successfully: exit code: 2\n";
    let out = zdeck(
        home.path(),
        &[
            "plugins",
            "diagnose",
            "--root",
            root_arg,
            "--command",
            "docker build .",
            "--exit-code",
            "1",
        ],
        build,
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(
        text(&out.stdout).contains("Dockerfile:4: failed to solve"),
        "{}",
        text(&out.stdout)
    );

    // Routing by COMMANDS: the docker parser ignores git output.
    let skip = zdeck(
        home.path(),
        &[
            "plugins",
            "diagnose",
            "--root",
            root_arg,
            "--command",
            "git merge x",
        ],
        GIT_MERGE,
    );
    assert!(skip.status.success());
    assert!(text(&skip.stdout).contains("no diagnostics (0 parsers ran)"));
}

#[test]
fn diagnose_reports_broken_parsers() {
    let home = TempDir::new().expect("tempdir");
    let path = home.path().join("bad.mr");
    std::fs::write(
        &path,
        "import zdeck\npub extern fn leak() -> String\npub fn diagnose(out: zdeck.Output) -> List<zdeck.Diagnostic> { [] }\n",
    )
    .expect("write");
    let out = zdeck(
        home.path(),
        &["plugins", "diagnose", path.to_str().expect("utf-8")],
        "x\n",
    );
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("pure"), "{}", text(&out.stderr));
}
