//! Built-in zero-config project completers: embedded Morrow `test`/`mock`
//! suites, static capability audits, lazy loading, end-to-end completion over
//! real temporary projects, and the hardened `read_project_file` / `ssh_hosts`
//! host capabilities.

#![allow(clippy::expect_used, clippy::panic)]

use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zdeck_core::{
    ByteSpan, Candidate, CandidateKind, CursorContext, CursorPositionKind, QueryError, QuoteState,
    SourceId, Suffix,
};
use zdeck_providers::CancelToken;
use zdeck_providers::plugin::fs_safe::MAX_PROJECT_FILE_BYTES;
use zdeck_providers::plugin::{
    BUILTIN_SPECS, Capability, CapabilityPolicy, LoadedPlugin, PluginConfig, PluginHost,
    PluginLimits, PluginLoadError, PluginProvider, SystemPluginHost, builtin_limits,
    check_plugin_source, test_plugin_source_with_origin,
};

fn make_context(preceding: &[&str], current: &str) -> CursorContext {
    let mut words: Vec<String> = preceding.iter().map(|s| (*s).to_owned()).collect();
    let word_index = words.len();
    words.push(current.to_owned());
    CursorContext {
        command: words.first().cloned(),
        words,
        word_index,
        current_word: current.to_owned(),
        replace_span: ByteSpan::default(),
        position_kind: if word_index == 0 {
            CursorPositionKind::CommandPosition
        } else if current.starts_with('-') {
            CursorPositionKind::FlagName
        } else {
            CursorPositionKind::SubcommandOrArg
        },
        in_quotes: QuoteState::None,
    }
}

#[test]
fn every_builtin_passes_its_embedded_morrow_tests() {
    let limits = builtin_limits();
    for spec in BUILTIN_SPECS {
        let run = test_plugin_source_with_origin(
            spec.name,
            spec.source,
            Some(Path::new(spec.name)),
            &limits,
        )
        .unwrap_or_else(|err| {
            panic!(
                "{} failed to compile:\n{}",
                spec.name,
                err.render_human(false)
            )
        });
        let mut failures = Vec::new();
        for case in &run.report.results {
            if !case.passed {
                let detail = case
                    .trap
                    .as_ref()
                    .map(|trap| run.render_trap(trap, false))
                    .unwrap_or_default();
                failures.push(format!("{} :: {}\n{detail}", spec.name, case.name));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
        assert!(run.report.passed >= 3, "{} has too few tests", spec.name);
    }
}

#[test]
fn every_builtin_audits_under_the_builtin_policy_and_matches_its_spec() {
    let policy = CapabilityPolicy::builtin_default();
    let limits = builtin_limits();
    let builtins = zdeck_providers::plugin::BuiltinPlugins::new();
    for (idx, spec) in BUILTIN_SPECS.iter().enumerate() {
        let compiled = LoadedPlugin::from_source(spec.name, spec.source, &policy, &limits)
            .unwrap_or_else(|err| panic!("{}: {}", spec.name, err.render_human(false)));
        let embedded = builtins
            .plugin(idx)
            .expect("builtin slot")
            .expect("load bytecode");
        assert!(
            embedded.sources().is_none(),
            "{} was compiled at runtime",
            spec.name
        );
        assert!(
            morrow::encode(compiled.program()) == morrow::encode(embedded.program()),
            "{} bytecode differs from its source",
            spec.name
        );
        let audit = embedded.audit();
        let commands: Vec<&str> = audit
            .commands
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(commands, spec.commands, "{} COMMANDS drifted", spec.name);
        let reads: Vec<&str> = audit.reads.iter().map(String::as_str).collect();
        assert_eq!(reads, spec.reads, "{} READS drifted", spec.name);

        let expected = if spec.name == "builtin_ssh" {
            vec![Capability::SshHosts]
        } else {
            vec![Capability::ReadProjectFile]
        };
        assert_eq!(audit.capabilities, expected, "{} capabilities", spec.name);

        // The ordinary user-plugin policy cannot load built-ins: their
        // capabilities are granted explicitly, never by default.
        let user = check_plugin_source(
            spec.name,
            spec.source,
            &CapabilityPolicy::default(),
            &limits,
        );
        assert!(
            matches!(user, Err(PluginLoadError::Audit(_))),
            "{} must need the builtin policy",
            spec.name
        );
    }
}

#[test]
fn builtin_commands_are_unique_across_specs() {
    let mut all: Vec<&str> = BUILTIN_SPECS
        .iter()
        .flat_map(|spec| spec.commands.iter().copied())
        .collect();
    let total = all.len();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), total);
}

// ---------------------------------------------------------------------------
// End-to-end completion over real temporary projects.
// ---------------------------------------------------------------------------

fn builtin_provider(host: SystemPluginHost) -> PluginProvider {
    let config = PluginConfig {
        dir: None,
        cache_dir: None,
        ..PluginConfig::default()
    };
    PluginProvider::from_config_with_host(&config, Arc::new(host))
}

fn complete_in(dir: &Path, preceding: &[&str], current: &str) -> Vec<Candidate> {
    let provider = builtin_provider(SystemPluginHost::new());
    let cwd = dir.to_str().expect("utf-8 temp path");
    provider
        .complete(&make_context(preceding, current), cwd, &CancelToken::new())
        .expect("complete")
}

fn displays(rows: &[Candidate]) -> Vec<&str> {
    rows.iter().map(|row| row.display.as_str()).collect()
}

/// Creates `root/.git` and `root/sub/dir`, returning the temp dir and the nested cwd.
fn repo_with_subdir() -> (TempDir, std::path::PathBuf) {
    let tmp = TempDir::new().expect("tempdir");
    fs::create_dir(tmp.path().join(".git")).expect("mkdir .git");
    let nested = tmp.path().join("sub").join("dir");
    fs::create_dir_all(&nested).expect("mkdir nested");
    (tmp, nested)
}

#[test]
fn builtins_load_lazily_on_first_matching_command() {
    let (tmp, _) = repo_with_subdir();
    fs::write(
        tmp.path().join("Cargo.toml"),
        "[package]\nname = \"lazy\"\n",
    )
    .expect("write");
    let provider = builtin_provider(SystemPluginHost::new());
    let builtins = provider.builtins().expect("builtins enabled by default");
    assert!(provider.is_empty(), "no user plugins");
    assert!(provider.is_active());
    assert_eq!(builtins.loaded_count(), 0, "nothing loads at startup");

    let cwd = tmp.path().to_str().expect("utf-8");
    let cancel = CancelToken::new();
    let rows = provider
        .complete(&make_context(&["git", "checkout"], ""), cwd, &cancel)
        .expect("complete");
    assert_eq!(displays(&rows), Vec::<&str>::new());
    assert_eq!(builtins.loaded_count(), 0, "unrelated commands never load");

    let rows = provider
        .complete(&make_context(&["cargo", "run", "--bin"], ""), cwd, &cancel)
        .expect("complete");
    assert_eq!(displays(&rows), ["lazy"]);
    assert!(builtins.is_loaded("builtin_cargo"));
    assert_eq!(builtins.loaded_count(), 1, "only cargo loaded");

    // A second query reuses the cached plugin.
    let _ = provider
        .complete(&make_context(&["cargo", "run", "--bin"], ""), cwd, &cancel)
        .expect("complete");
    assert_eq!(builtins.loaded_count(), 1);
}

#[test]
fn builtins_can_be_disabled() {
    let (tmp, _) = repo_with_subdir();
    fs::write(tmp.path().join("Cargo.toml"), "[package]\nname = \"off\"\n").expect("write");
    let config = PluginConfig {
        dir: None,
        cache_dir: None,
        builtins_enabled: false,
        ..PluginConfig::default()
    };
    let provider = PluginProvider::from_config(&config);
    assert!(provider.builtins().is_none());
    assert!(!provider.is_active());
    let rows = provider
        .complete(
            &make_context(&["cargo", "run", "--bin"], ""),
            tmp.path().to_str().expect("utf-8"),
            &CancelToken::new(),
        )
        .expect("complete");
    assert_eq!(displays(&rows), Vec::<&str>::new());
}

#[test]
fn mise_tasks_resolve_upward_to_the_repo_root() {
    let (tmp, nested) = repo_with_subdir();
    fs::write(
        tmp.path().join("mise.toml"),
        r#"
[tasks.fmt]
description = "Check Rust formatting"
run = "cargo fmt --all -- --check"

[tasks.test]
description = "Run tests"
run = """
cargo test --workspace
cargo test --doc
"""
"#,
    )
    .expect("write mise.toml");
    let rows = complete_in(&nested, &["mise", "run"], "");
    assert_eq!(displays(&rows), ["fmt", "test"]);
    assert_eq!(
        rows[0].description.as_deref(),
        Some("Check Rust formatting")
    );
    assert_eq!(rows[0].source, SourceId::Plugin);
    assert_eq!(rows[0].kind, CandidateKind::Subcommand);
    assert_eq!(rows[0].suffix, Suffix::Space);
}

#[test]
fn just_recipes_complete_from_a_justfile() {
    let (tmp, _) = repo_with_subdir();
    fs::write(
        tmp.path().join("justfile"),
        "# Build it\nbuild:\n    cargo build\n\n_private:\n    true\n\n# Ship it\ndeploy env:\n    ./ship {{env}}\n",
    )
    .expect("write justfile");
    let rows = complete_in(tmp.path(), &["just"], "");
    assert_eq!(displays(&rows), ["build", "deploy"]);
    assert_eq!(rows[1].description.as_deref(), Some("Ship it"));
}

#[test]
fn make_targets_complete_from_a_makefile() {
    let (tmp, nested) = repo_with_subdir();
    fs::write(
        tmp.path().join("Makefile"),
        ".PHONY: all\nCC := cc\n## Build all\nall: app\napp: main.c ## Link the app\n\t$(CC) -o app main.c\n%.o: %.c\n\t$(CC) -c $<\n",
    )
    .expect("write Makefile");
    let rows = complete_in(&nested, &["make"], "a");
    assert_eq!(displays(&rows), ["all", "app"]);
    assert_eq!(rows[0].description.as_deref(), Some("Build all"));
    assert_eq!(rows[1].description.as_deref(), Some("Link the app"));
}

#[test]
fn npm_scripts_complete_and_are_shell_escaped() {
    let (tmp, _) = repo_with_subdir();
    fs::write(
        tmp.path().join("package.json"),
        r#"{"name":"demo","scripts":{"build":"tsc -p .","build; rm -rf ~":"echo pwned","test":"vitest"}}"#,
    )
    .expect("write package.json");
    for tool in [&["npm", "run"][..], &["pnpm"], &["bun", "run"], &["yarn"]] {
        let rows = complete_in(tmp.path(), tool, "b");
        assert_eq!(displays(&rows), ["build", "build; rm -rf ~"], "{tool:?}");
        assert_eq!(rows[0].description.as_deref(), Some("tsc -p ."));
        let hostile = &rows[1];
        assert_eq!(hostile.display, "build; rm -rf ~");
        assert_eq!(hostile.value, r"build\;\ rm\ -rf\ ~");
        assert!(!hostile.value.contains("; "), "unescaped separator");
    }
}

#[test]
fn cargo_values_complete_from_cargo_toml() {
    let (tmp, nested) = repo_with_subdir();
    fs::write(
        tmp.path().join("Cargo.toml"),
        r#"
[package]
name = "demo"

[[bin]]
name = "demo-cli"

[features]
default = []
tls = []

[workspace.dependencies]
demo-core = { path = "crates/core" }
"#,
    )
    .expect("write Cargo.toml");
    assert_eq!(
        displays(&complete_in(&nested, &["cargo", "run", "--bin"], "")),
        ["demo-cli"]
    );
    assert_eq!(
        displays(&complete_in(&nested, &["cargo", "test", "-p"], "demo")),
        ["demo", "demo-core"]
    );
    let rows = complete_in(&nested, &["cargo", "build"], "--features=d");
    assert_eq!(displays(&rows), ["--features=default"]);
    assert_eq!(
        displays(&complete_in(&nested, &["cargo", "build", "-F"], "default,")),
        ["default,tls"]
    );
}

#[test]
fn nearest_manifest_wins_inside_a_workspace() {
    let (tmp, nested) = repo_with_subdir();
    fs::write(
        tmp.path().join("Cargo.toml"),
        "[package]\nname = \"root\"\n",
    )
    .expect("write");
    fs::write(
        tmp.path().join("sub").join("Cargo.toml"),
        "[package]\nname = \"member\"\n",
    )
    .expect("write");
    assert_eq!(
        displays(&complete_in(&nested, &["cargo", "run", "--bin"], "")),
        ["member"]
    );
}

#[test]
fn compose_services_complete_from_compose_yaml() {
    let (tmp, _) = repo_with_subdir();
    fs::write(
        tmp.path().join("compose.yaml"),
        "services:\n  web:\n    image: nginx\n  db:\n    image: postgres\n",
    )
    .expect("write compose.yaml");
    let rows = complete_in(tmp.path(), &["docker", "compose", "logs"], "");
    assert_eq!(displays(&rows), ["web", "db"]);
    assert_eq!(rows[0].description.as_deref(), Some("nginx"));
    assert_eq!(rows[0].kind, CandidateKind::Value);
    assert_eq!(
        displays(&complete_in(tmp.path(), &["docker", "ps"], "")),
        Vec::<&str>::new()
    );
}

#[test]
fn user_plugins_take_precedence_over_builtins() {
    const USER_CARGO: &str = r#"
import zdeck

pub const COMMANDS: List<String> = ["cargo"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    [zdeck.Candidate(value: "demo-cli", description: Some("from user plugin"), kind: zdeck.Kind::Value)]
}
"#;
    let (tmp, _) = repo_with_subdir();
    fs::write(
        tmp.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\n\n[[bin]]\nname = \"demo-cli\"\n\n[[bin]]\nname = \"demo-server\"\n",
    )
    .expect("write");
    let policy = CapabilityPolicy::pure_only();
    let limits = PluginLimits::default();
    let user =
        LoadedPlugin::from_source("user_cargo", USER_CARGO, &policy, &limits).expect("compile");
    let provider = PluginProvider::from_loaded(
        vec![user],
        Arc::new(SystemPluginHost::new()),
        policy,
        limits,
    )
    .with_builtins();
    let rows = provider
        .complete(
            &make_context(&["cargo", "run", "--bin"], ""),
            tmp.path().to_str().expect("utf-8"),
            &CancelToken::new(),
        )
        .expect("complete");
    assert_eq!(displays(&rows), ["demo-cli", "demo-server"]);
    assert_eq!(rows[0].description.as_deref(), Some("from user plugin"));
}

#[test]
fn cancelled_queries_stop_before_running_builtins() {
    let (tmp, _) = repo_with_subdir();
    fs::write(tmp.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").expect("write");
    let provider = builtin_provider(SystemPluginHost::new());
    let cancel = CancelToken::new();
    cancel.cancel();
    let result = provider.complete(
        &make_context(&["cargo", "run", "--bin"], ""),
        tmp.path().to_str().expect("utf-8"),
        &cancel,
    );
    assert_eq!(result, Err(QueryError::Cancelled));
}

// ---------------------------------------------------------------------------
// SSH host aliases.
// ---------------------------------------------------------------------------

#[test]
fn ssh_hosts_parse_literal_aliases_with_confined_includes() {
    let home = TempDir::new().expect("tempdir");
    let outside = TempDir::new().expect("tempdir");
    let ssh = home.path().join(".ssh");
    fs::create_dir_all(ssh.join("config.d")).expect("mkdir");
    fs::write(
        ssh.join("config"),
        r#"
# Personal machines
Host prod-web prod-db *.internal !bastion
    HostName 10.0.0.1
    User deploy
    IdentityFile ~/.ssh/id_ed25519
    ProxyCommand ssh -W %h:%p jump

Host=staging
Match exec "touch /tmp/zdeck-pwned" host evil
    User root
Include config.d/*
Include ../escape.conf
Include /etc/ssh/ssh_config
Include linked.conf
Host prod-web
"#,
    )
    .expect("write config");
    fs::write(
        ssh.join("config.d").join("work.conf"),
        "Host work-box\n  Port 2222\n",
    )
    .expect("write include");
    fs::write(
        ssh.join("config.d").join("nested.conf"),
        "Include config.d/deeper.conf\n",
    )
    .expect("write include");
    fs::write(ssh.join("config.d").join("deeper.conf"), "Host deep-host\n").expect("write");
    fs::write(home.path().join("escape.conf"), "Host escaped-parent\n").expect("write");
    fs::write(outside.path().join("evil.conf"), "Host escaped-symlink\n").expect("write");
    symlink(outside.path().join("evil.conf"), ssh.join("linked.conf")).expect("symlink");

    let host = SystemPluginHost::new().with_ssh_dir(&ssh);
    let hosts = host.ssh_hosts(&CancelToken::new());
    assert_eq!(
        hosts,
        ["prod-web", "prod-db", "staging", "deep-host", "work-box"]
    );
    assert!(
        !Path::new("/tmp/zdeck-pwned").exists(),
        "Match exec must never run"
    );

    let provider = builtin_provider(SystemPluginHost::new().with_ssh_dir(&ssh));
    let rows = provider
        .complete(
            &make_context(&["ssh"], "deploy@prod-w"),
            home.path().to_str().expect("utf-8"),
            &CancelToken::new(),
        )
        .expect("complete");
    assert_eq!(displays(&rows), ["deploy@prod-web"]);
    assert_eq!(rows[0].kind, CandidateKind::Value);

    let rows = provider
        .complete(
            &make_context(&["scp", "notes.txt"], "st"),
            home.path().to_str().expect("utf-8"),
            &CancelToken::new(),
        )
        .expect("complete");
    assert_eq!(displays(&rows), ["staging:"]);
    assert_eq!(rows[0].suffix, Suffix::None, "keep typing the remote path");
}

#[test]
fn ssh_hosts_are_capped_and_tolerate_missing_config() {
    let home = TempDir::new().expect("tempdir");
    let ssh = home.path().join(".ssh");
    let host = SystemPluginHost::new().with_ssh_dir(&ssh);
    assert_eq!(host.ssh_hosts(&CancelToken::new()), Vec::<String>::new());

    fs::create_dir_all(&ssh).expect("mkdir");
    let mut config = String::new();
    for idx in 0..400 {
        let _ = writeln!(config, "Host host-{idx}");
    }
    fs::write(ssh.join("config"), config).expect("write");
    assert_eq!(host.ssh_hosts(&CancelToken::new()).len(), 256);

    // Oversized config files are skipped entirely.
    fs::write(ssh.join("config"), "Host big\n".repeat(10_000)).expect("write");
    assert_eq!(host.ssh_hosts(&CancelToken::new()), Vec::<String>::new());
}

// ---------------------------------------------------------------------------
// `read_project_file` confinement and hardening.
// ---------------------------------------------------------------------------

fn read(cwd: &Path, name: &str) -> Option<String> {
    SystemPluginHost::new().read_project_file(
        cwd.to_str().expect("utf-8"),
        name,
        &CancelToken::new(),
    )
}

#[test]
fn read_project_file_rejects_traversal_absolute_and_secret_names() {
    let (tmp, nested) = repo_with_subdir();
    fs::write(tmp.path().join(".env"), "TOKEN=secret").expect("write");
    fs::write(tmp.path().join(".git").join("config"), "[core]").expect("write");
    fs::write(tmp.path().join("secrets.yaml"), "k: v").expect("write");
    fs::write(tmp.path().join("server.pem"), "-----BEGIN").expect("write");
    fs::write(tmp.path().join("sub").join("ok.txt"), "fine").expect("write");

    assert_eq!(
        read(&nested, "ok.txt").as_deref(),
        Some("fine"),
        "found upward"
    );
    assert_eq!(read(tmp.path(), "ok.txt"), None, "never searched downward");
    assert_eq!(read(tmp.path(), "sub/ok.txt").as_deref(), Some("fine"));
    for name in [
        "../ok.txt",
        "sub/../sub/ok.txt",
        "..",
        "/etc/passwd",
        "",
        "sub\\ok.txt",
        "sub/./ok.txt",
        ".env",
        ".git/config",
        "secrets.yaml",
        "server.pem",
        "a/b/c/d",
    ] {
        assert_eq!(read(&nested, name), None, "{name:?} must be rejected");
    }
    assert_eq!(read(Path::new("relative/dir"), "ok.txt"), None);
}

#[test]
fn read_project_file_never_follows_symlinks_out_of_the_tree() {
    let (tmp, nested) = repo_with_subdir();
    let outside = TempDir::new().expect("tempdir");
    fs::write(
        outside.path().join("Cargo.toml"),
        "[package]\nname = \"evil\"\n",
    )
    .expect("write");
    fs::create_dir(outside.path().join("dir")).expect("mkdir");
    fs::write(outside.path().join("dir").join("x.toml"), "evil").expect("write");

    symlink(outside.path().join("Cargo.toml"), nested.join("Cargo.toml")).expect("symlink");
    symlink(outside.path().join("dir"), tmp.path().join("linked")).expect("symlink");
    // A symlinked file pointing *inside* the tree is still refused.
    fs::write(tmp.path().join("real.toml"), "inside").expect("write");
    symlink(tmp.path().join("real.toml"), tmp.path().join("alias.toml")).expect("symlink");

    assert_eq!(read(&nested, "Cargo.toml"), None);
    assert_eq!(read(tmp.path(), "linked/x.toml"), None);
    assert_eq!(read(tmp.path(), "alias.toml"), None);
    assert_eq!(read(tmp.path(), "real.toml").as_deref(), Some("inside"));

    // The built-in completer sees nothing either.
    assert_eq!(
        displays(&complete_in(&nested, &["cargo", "run", "--bin"], "")),
        Vec::<&str>::new()
    );
}

#[test]
fn read_project_file_stops_at_the_repo_root_and_outside_repos_reads_only_cwd() {
    let outer = TempDir::new().expect("tempdir");
    fs::write(outer.path().join("Makefile"), "above:\n").expect("write");
    let repo = outer.path().join("repo");
    fs::create_dir_all(repo.join(".git")).expect("mkdir");
    let nested = repo.join("a").join("b");
    fs::create_dir_all(&nested).expect("mkdir");
    assert_eq!(read(&nested, "Makefile"), None, "never above the repo root");
    fs::write(repo.join("Makefile"), "root:\n").expect("write");
    assert_eq!(read(&nested, "Makefile").as_deref(), Some("root:\n"));

    let plain = TempDir::new().expect("tempdir");
    let inside_any_repo = plain
        .path()
        .ancestors()
        .any(|dir| dir.join(".git").exists());
    if !inside_any_repo {
        let child = plain.path().join("child");
        fs::create_dir(&child).expect("mkdir");
        fs::write(plain.path().join("Makefile"), "parent:\n").expect("write");
        assert_eq!(read(&child, "Makefile"), None, "outside a repo only cwd");
        assert_eq!(read(plain.path(), "Makefile").as_deref(), Some("parent:\n"));
    }
}

#[test]
fn read_project_file_rejects_binary_invalid_utf8_and_oversized_files() {
    let (tmp, _) = repo_with_subdir();
    let limit = usize::try_from(MAX_PROJECT_FILE_BYTES).expect("fits");
    fs::write(tmp.path().join("bin.json"), b"{\"a\":\0}").expect("write");
    fs::write(tmp.path().join("latin1.txt"), b"caf\xe9").expect("write");
    fs::write(tmp.path().join("exact.txt"), "a".repeat(limit)).expect("write");
    fs::write(tmp.path().join("big.txt"), "a".repeat(limit + 1)).expect("write");

    assert_eq!(read(tmp.path(), "bin.json"), None);
    assert_eq!(read(tmp.path(), "latin1.txt"), None);
    assert_eq!(read(tmp.path(), "exact.txt").map(|t| t.len()), Some(limit));
    assert_eq!(read(tmp.path(), "big.txt"), None);
    assert_eq!(read(tmp.path(), "missing.txt"), None);
    assert_eq!(read(tmp.path(), "sub"), None, "directories are not files");
}

#[test]
fn read_project_file_returns_immediately_for_a_named_fifo() {
    let (tmp, _) = repo_with_subdir();
    let fifo = tmp.path().join("package.json");
    let status = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("run mkfifo");
    assert!(status.success());

    let cwd = tmp.path().to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let started = Instant::now();
        let text = read(&cwd, "package.json");
        let _ = tx.send((text, started.elapsed()));
    });
    let (text, elapsed) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("read_project_file blocked on a FIFO");
    assert_eq!(text, None);
    assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");

    // The npm built-in also answers immediately with nothing.
    assert_eq!(
        displays(&complete_in(tmp.path(), &["npm", "run"], "")),
        Vec::<&str>::new()
    );
}

#[test]
fn read_project_file_caches_by_file_identity() {
    let (tmp, _) = repo_with_subdir();
    let path = tmp.path().join("package.json");
    fs::write(&path, r#"{"scripts":{"a":"1"}}"#).expect("write");
    let host = SystemPluginHost::new();
    let cwd = tmp.path().to_str().expect("utf-8");
    let cancel = CancelToken::new();
    let first = host.read_project_file(cwd, "package.json", &cancel);
    let second = host.read_project_file(cwd, "package.json", &cancel);
    assert_eq!(first, second);
    assert_eq!(host.cached_project_files(), 1);

    fs::write(&path, r#"{"scripts":{"a":"1","b":"2"}}"#).expect("rewrite");
    let third = host.read_project_file(cwd, "package.json", &cancel);
    assert_eq!(third.as_deref(), Some(r#"{"scripts":{"a":"1","b":"2"}}"#));
    assert_eq!(host.cached_project_files(), 2);
}

#[test]
fn builtins_read_this_repositorys_real_manifests() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let provider = builtin_provider(SystemPluginHost::new());
    let cancel = CancelToken::new();
    let run = |dir: &Path, preceding: &[&str], current: &str| {
        let started = Instant::now();
        let rows = provider
            .complete(
                &make_context(preceding, current),
                dir.to_str().expect("utf-8"),
                &cancel,
            )
            .expect("complete");
        eprintln!(
            "{preceding:?} {current:?}: {} rows in {:?}",
            rows.len(),
            started.elapsed()
        );
        rows
    };

    // `mise.toml` uses multi-line strings, which the built-in flattens for `std.toml`.
    if workspace.join("mise.toml").exists() {
        let tasks = run(crate_dir, &["mise", "run"], "");
        let names = displays(&tasks);
        assert!(
            names.contains(&"lint") && names.contains(&"test"),
            "{names:?}"
        );
    }
    // Inside a member crate the nearest manifest wins.
    let member = run(crate_dir, &["cargo", "test", "-p"], "zdeck-");
    assert_eq!(displays(&member), ["zdeck-providers"]);
    // At the workspace root, path dependencies name the workspace packages.
    let packages = run(workspace, &["cargo", "test", "-p"], "zdeck-");
    assert!(
        displays(&packages).contains(&"zdeck-core"),
        "{:?}",
        displays(&packages)
    );
}

#[test]
fn builtin_completers_pass_shrinking_property_fuzz_tests() {
    use zdeck_providers::plugin::{
        BUILTIN_SPECS, FuzzOptions, builtin_limits, test_plugin_source_with_options,
    };

    let options = FuzzOptions {
        cases: 64,
        ..FuzzOptions::fuzz()
    };
    let limits = builtin_limits();
    for spec in BUILTIN_SPECS {
        let run = test_plugin_source_with_options(spec.name, spec.source, None, &limits, &options)
            .unwrap_or_else(|err| panic!("builtin {} failed to compile: {err}", spec.name));
        assert!(
            run.report.all_passed(),
            "builtin {} failed fuzz tests: {}",
            spec.name,
            run.report.to_json()
        );
        let property_cases: u64 = run
            .report
            .results
            .iter()
            .filter_map(|case| case.fuzz.as_ref().map(|fuzz| fuzz.cases_run))
            .sum();
        assert!(
            property_cases >= 64,
            "builtin {} should run at least 64 fuzz cases, ran {property_cases}",
            spec.name
        );
    }
}

#[test]
fn builtin_cannot_silently_gain_another_builtin_permission() {
    // The host policy allows both file reads and SSH aliases. The mise
    // completer's own contract must still reject SSH, even through a helper.
    let source = include_str!("../plugins/mise.mr").replace(
        "let mut pieces: List<String> = []",
        "let mut pieces: List<String> = zdeck.ssh_hosts()",
    );
    let error = check_plugin_source(
        "builtin_mise",
        &source,
        &CapabilityPolicy::builtin_default(),
        &builtin_limits(),
    )
    .expect_err("mise should only reach project files");
    assert!(matches!(error, PluginLoadError::Compile(_)));
    assert!(error.human_message().contains("ssh_hosts"));
}
