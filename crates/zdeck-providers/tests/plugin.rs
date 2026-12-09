//! Comprehensive tests for the Morrow sandboxed plugin provider:
//! happy paths, `.mrb` bytecode parity, determinism, mid-slice & host-call
//! cancellation, `ProviderPool` generation preemption, out-of-fuel &
//! out-of-memory traps, `export_reaches` capability auditing, env allowlists,
//! sandboxed `test`/`mock` execution, diagnostics, and real Git integration.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use morrow::{HostError, TrapKind, encode};
use tempfile::TempDir;
use zdeck_core::{
    ByteSpan, CandidateKind, CursorContext, CursorPositionKind, Generation, QueryData, QueryError,
    QueryKind, QueryRequest, QuoteState, SourceId, Suffix,
};
use zdeck_providers::plugin::{
    AuditError, Capability, CapabilityPolicy, LoadedPlugin, PluginConfig, PluginHost, PluginLimits,
    PluginLoadError, PluginProvider, PluginRunError, SystemPluginHost,
    check_plugin_source_with_origin, eval_config_json, test_plugin_source,
    test_plugin_source_with_origin,
};
use zdeck_providers::pool::ProviderPool;
use zdeck_providers::{CancelToken, Provider};

/// Full reference `git` completer plugin matching Morrow's `examples/zdeck_completer.mr`.
const GIT_COMPLETER_PLUGIN: &str = r#"
import zdeck

const MAX_ROWS = 12

fn candidate(value: String, description: String, kind: zdeck.Kind) -> zdeck.Candidate {
    zdeck.Candidate(
        value: value,
        description: if description.is_empty() { None } else { Some(description) },
        kind: kind,
    )
}

fn subcommands() -> Map<String, String> {
    [
        "checkout": "switch branches or restore files",
        "commit": "record changes to the repository",
        "fetch": "download objects from a remote",
        "push": "update a remote branch",
        "status": "show the working tree status",
        "switch": "switch branches",
    ]
}

fn flags_for(sub: String) -> List<String> {
    match sub {
        "commit" => ["--all", "--amend", "--message", "--no-verify"],
        "push" => ["--force-with-lease", "--set-upstream", "--tags"],
        "switch" | "checkout" => ["--create", "--detach"],
        _ => [],
    }
}

fn ranked(rows: List<zdeck.Candidate>) -> List<zdeck.Candidate> {
    rows.sort_by_key(|c| -c.weight).slice(0, MAX_ROWS)
}

fn subcommand_rows(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let about = subcommands()
    let names = about.keys().filter(|name| name.starts_with(ctx.current))
    names.map(|name| candidate(name, about.get(name).unwrap_or(""), zdeck.Kind::Subcommand))
}

fn flag_rows(sub: String, ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let flags = flags_for(sub).filter(|flag| flag.starts_with(ctx.current))
    flags.map(|flag| candidate(flag, "", zdeck.Kind::Flag))
}

fn branch_row(branch: String, default_branch: String) -> zdeck.Candidate {
    let base = candidate(branch, "", zdeck.Kind::Branch)
    if branch == default_branch {
        zdeck.Candidate(..base, description: Some("default branch"), weight: 1000)
    } else {
        zdeck.Candidate(..base, weight: 100 - branch.byte_len())
    }
}

fn branch_rows(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let default_branch = zdeck.env("GIT_DEFAULT_BRANCH").unwrap_or("main")
    let pattern = ctx.current + "**"
    let matching = zdeck.git_branches(ctx.cwd).filter(|branch| branch.matches_glob(pattern))
    matching.map(|branch| branch_row(branch, default_branch)) |> ranked
}

fn remote_rows(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let remotes = zdeck.git_remotes(ctx.cwd).filter(|remote| remote.starts_with(ctx.current))
    remotes.map(|remote| candidate(remote, "remote", zdeck.Kind::Branch))
}

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some("git") = ctx.words.first() else {
        return []
    }
    let Some(sub) = ctx.words.get(1) else {
        return ctx |> subcommand_rows
    }
    if ctx.current.starts_with("-") {
        return flag_rows(sub, ctx)
    }
    match sub {
        "checkout" | "switch" => branch_rows(ctx),
        "push" if ctx.words.len() == 2 => remote_rows(ctx),
        "push" => branch_rows(ctx),
        "fetch" => remote_rows(ctx),
        _ => [],
    }
}

fn at(words: List<String>, current: String) -> zdeck.Context {
    zdeck.Context(words: words, current: current, cwd: "/repo")
}

fn values(rows: List<zdeck.Candidate>) -> List<String> {
    rows.map(|row| row.value)
}

test "subcommands complete from a prefix" {
    assert_eq(complete(at(["git"], "s")) |> values, ["status", "switch"])
}

test "other commands get nothing" {
    assert_eq(complete(at(["hg"], "")), [])
}

test "flags filter by prefix" {
    assert_eq(complete(at(["git", "push"], "--s")) |> values, ["--set-upstream"])
}

test "branches rank the default branch first" {
    mock zdeck.git_branches = |cwd| ["feature/login", "trunk", "fix-typo", "spike"]
    mock zdeck.env = |name| if name == "GIT_DEFAULT_BRANCH" { Some("trunk") } else { None }
    let rows = complete(at(["git", "switch"], ""))
    assert_eq(rows |> values, ["trunk", "spike", "fix-typo", "feature/login"])
    assert_eq(rows[0].description, Some("default branch"))
}

test "branch globs use the typed prefix" {
    mock zdeck.git_branches = |cwd| ["fix-typo", "feature/login", "main"]
    mock zdeck.env = |name| None
    assert_eq(complete(at(["git", "checkout"], "f")) |> values, ["fix-typo", "feature/login"])
}

test "push completes remotes first" {
    mock zdeck.git_remotes = |cwd| ["origin", "upstream"]
    assert_eq(complete(at(["git", "push"], "u")) |> values, ["upstream"])
}
"#;

const PURE_PLUGIN: &str = r#"
import zdeck

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some("deploy") = ctx.words.first() else {
        return []
    }
    ["staging", "production"]
        .filter(|env| env.starts_with(ctx.current))
        .map(|env| zdeck.Candidate(
            value: env,
            description: Some("target environment"),
            kind: zdeck.Kind::Subcommand,
            weight: 50,
        ))
}
"#;

#[derive(Default)]
struct MockHost {
    branches: Vec<String>,
    remotes: Vec<String>,
    env_vars: BTreeMap<String, String>,
    branch_calls: AtomicUsize,
    cancel_on_branch_call: bool,
}

impl PluginHost for MockHost {
    fn git_branches(&self, _cwd: &str, cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        self.branch_calls.fetch_add(1, Ordering::SeqCst);
        if self.cancel_on_branch_call {
            cancel.cancel();
        }
        Ok(self.branches.clone())
    }

    fn git_remotes(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Ok(self.remotes.clone())
    }

    fn env(&self, name: &str) -> Option<String> {
        self.env_vars.get(name).cloned()
    }
}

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
fn git_completer_happy_paths_and_mrb_parity() {
    let policy = CapabilityPolicy::default();
    let limits = PluginLimits::default();
    let from_src =
        LoadedPlugin::from_source("git_completer", GIT_COMPLETER_PLUGIN, &policy, &limits)
            .expect("compile git completer");

    assert_eq!(
        from_src.audit().may_call,
        vec![
            "zdeck.env".to_owned(),
            "zdeck.git_branches".to_owned(),
            "zdeck.git_remotes".to_owned(),
        ]
    );

    // Precompiled `.mrb` bytecode round-trips cleanly and produces identical results.
    let mrb = encode(from_src.program());
    let from_mrb =
        LoadedPlugin::from_bytecode("git_completer", &mrb, &policy).expect("load mrb bytecode");
    assert_eq!(from_mrb.audit().sha256, from_src.audit().sha256);

    let mut env_vars = BTreeMap::new();
    env_vars.insert("GIT_DEFAULT_BRANCH".to_owned(), "trunk".to_owned());
    let host = MockHost {
        branches: vec![
            "feature/login".to_owned(),
            "trunk".to_owned(),
            "fix-typo".to_owned(),
            "spike".to_owned(),
        ],
        remotes: vec!["origin".to_owned(), "upstream".to_owned()],
        env_vars,
        ..MockHost::default()
    };
    let cancel = CancelToken::new();

    // 1. Subcommand completion
    let sub_out = from_src
        .run_complete(
            &make_context(&["git"], "s"),
            "/repo",
            &host,
            &policy,
            &limits,
            &cancel,
        )
        .expect("subcommand run");
    let sub_vals: Vec<&str> = sub_out
        .candidates
        .iter()
        .map(|c| c.value.as_str())
        .collect();
    assert_eq!(sub_vals, vec!["status", "switch"]);
    assert_eq!(sub_out.candidates[0].kind, CandidateKind::Subcommand);
    assert_eq!(sub_out.candidates[0].source, SourceId::Plugin);
    assert_eq!(sub_out.candidates[0].suffix, Suffix::Space);

    // 2. Branch ranking via deferred `git_branches` + `env`
    let branch_ctx = make_context(&["git", "switch"], "");
    let src_branches = from_src
        .run_complete(&branch_ctx, "/repo", &host, &policy, &limits, &cancel)
        .expect("branch run from source");
    let mrb_branches = from_mrb
        .run_complete(&branch_ctx, "/repo", &host, &policy, &limits, &cancel)
        .expect("branch run from mrb");
    assert_eq!(src_branches.candidates, mrb_branches.candidates);
    assert_eq!(src_branches.stats, mrb_branches.stats);
    let branch_vals: Vec<&str> = src_branches
        .candidates
        .iter()
        .map(|c| c.value.as_str())
        .collect();
    assert_eq!(
        branch_vals,
        vec!["trunk", "spike", "fix-typo", "feature/login"]
    );
    assert_eq!(src_branches.candidates[0].weight, Some(1000));
    assert_eq!(
        src_branches.candidates[0].description.as_deref(),
        Some("default branch")
    );
    assert_eq!(src_branches.host_calls, 2);

    // 3. Push remotes vs flags
    let remotes = from_src
        .run_complete(
            &make_context(&["git", "push"], "u"),
            "/repo",
            &host,
            &policy,
            &limits,
            &cancel,
        )
        .expect("remote run");
    assert_eq!(remotes.candidates.len(), 1);
    assert_eq!(remotes.candidates[0].value, "upstream");

    let flags = from_src
        .run_complete(
            &make_context(&["git", "push"], "--s"),
            "/repo",
            &host,
            &policy,
            &limits,
            &cancel,
        )
        .expect("flag run");
    assert_eq!(flags.candidates.len(), 1);
    assert_eq!(flags.candidates[0].value, "--set-upstream");
    assert_eq!(flags.candidates[0].kind, CandidateKind::Flag);
}

#[test]
fn deterministic_across_repeated_invocations() {
    let policy = CapabilityPolicy::default();
    let limits = PluginLimits::default();
    let plugin = LoadedPlugin::from_source("git_completer", GIT_COMPLETER_PLUGIN, &policy, &limits)
        .expect("compile");
    let host = MockHost {
        branches: vec!["zeta".to_owned(), "alpha".to_owned(), "main".to_owned()],
        ..MockHost::default()
    };
    let ctx = make_context(&["git", "checkout"], "");
    let cancel = CancelToken::new();

    let baseline = plugin
        .run_complete(&ctx, "/repo", &host, &policy, &limits, &cancel)
        .expect("baseline run");
    for _ in 0..25 {
        let next = plugin
            .run_complete(&ctx, "/repo", &host, &policy, &limits, &cancel)
            .expect("repeat run");
        assert_eq!(next, baseline);
    }
}

#[test]
fn capability_audit_enforces_export_reaches_before_execution() {
    let limits = PluginLimits::default();

    // Pure policy rejects plugins reaching any host extern.
    let err = LoadedPlugin::from_source(
        "git_completer",
        GIT_COMPLETER_PLUGIN,
        &CapabilityPolicy::pure_only(),
        &limits,
    )
    .expect_err("pure policy must reject git completer");
    match err {
        PluginLoadError::Audit(AuditError::DisallowedCapabilities { denied }) => {
            assert_eq!(
                denied,
                vec![
                    "zdeck.env".to_owned(),
                    "zdeck.git_branches".to_owned(),
                    "zdeck.git_remotes".to_owned(),
                ]
            );
        }
        other => panic!("expected DisallowedCapabilities, got {other:?}"),
    }

    // Partial policy allowing only git_branches still rejects git_remotes + env.
    let mut partial = CapabilityPolicy::pure_only();
    partial.allowed.insert(Capability::GitBranches);
    let err = LoadedPlugin::from_source("git_completer", GIT_COMPLETER_PLUGIN, &partial, &limits)
        .expect_err("partial policy must reject git_remotes and env");
    match err {
        PluginLoadError::Audit(AuditError::DisallowedCapabilities { denied }) => {
            assert_eq!(
                denied,
                vec!["zdeck.env".to_owned(), "zdeck.git_remotes".to_owned()]
            );
        }
        other => panic!("expected DisallowedCapabilities, got {other:?}"),
    }

    // Pure plugin loads and runs under pure_only().
    let pure = LoadedPlugin::from_source(
        "deploy",
        PURE_PLUGIN,
        &CapabilityPolicy::pure_only(),
        &limits,
    )
    .expect("pure plugin passes pure_only audit");
    assert_eq!(pure.audit().may_call, Vec::<String>::new());

    let out = pure
        .run_complete(
            &make_context(&["deploy"], "p"),
            "/tmp",
            &MockHost::default(),
            &CapabilityPolicy::pure_only(),
            &limits,
            &CancelToken::new(),
        )
        .expect("run pure plugin");
    assert_eq!(out.candidates.len(), 1);
    assert_eq!(out.candidates[0].value, "production");
}

#[test]
fn audit_rejects_missing_or_wrong_complete_signature() {
    let policy = CapabilityPolicy::default();
    let limits = PluginLimits::default();

    let missing = LoadedPlugin::from_source(
        "no_export",
        "import zdeck\nfn helper() -> Int { 1 }\n",
        &policy,
        &limits,
    )
    .expect_err("missing complete");
    assert!(matches!(
        missing,
        PluginLoadError::Audit(AuditError::Contract(_))
    ));

    let wrong_sig = LoadedPlugin::from_source(
        "bad_sig",
        "import zdeck\npub fn complete(x: Int) -> Int { x }\n",
        &policy,
        &limits,
    )
    .expect_err("wrong complete signature");
    assert!(matches!(
        wrong_sig,
        PluginLoadError::Audit(AuditError::Contract(_))
    ));

    // Optional `expect pub const COMMANDS?: List<String>` type mismatch is rejected by verify().
    let wrong_const = LoadedPlugin::from_source(
        "bad_const",
        "import zdeck\npub const COMMANDS: Int = 42\npub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> { [] }\n",
        &policy,
        &limits,
    )
    .expect_err("wrong COMMANDS const type");
    assert!(matches!(
        wrong_const,
        PluginLoadError::Audit(AuditError::Contract(_))
    ));
}

#[test]
fn env_allowlist_blocks_unlisted_variables() {
    let source = r#"
import zdeck

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let secret = zdeck.env("AWS_SECRET_ACCESS_KEY").unwrap_or("blocked")
    let allowed = zdeck.env("GIT_DEFAULT_BRANCH").unwrap_or("none")
    [
        zdeck.Candidate(value: secret, description: None, kind: zdeck.Kind::Subcommand),
        zdeck.Candidate(value: allowed, description: None, kind: zdeck.Kind::Branch),
    ]
}
"#;
    let policy = CapabilityPolicy::default();
    let limits = PluginLimits::default();
    let plugin = LoadedPlugin::from_source("env_check", source, &policy, &limits).expect("compile");

    let mut env_vars = BTreeMap::new();
    env_vars.insert(
        "AWS_SECRET_ACCESS_KEY".to_owned(),
        "super-secret".to_owned(),
    );
    env_vars.insert("GIT_DEFAULT_BRANCH".to_owned(), "trunk".to_owned());
    let host = MockHost {
        env_vars,
        ..MockHost::default()
    };

    let out = plugin
        .run_complete(
            &make_context(&["foo"], ""),
            "/repo",
            &host,
            &policy,
            &limits,
            &CancelToken::new(),
        )
        .expect("run");
    assert_eq!(out.candidates[0].value, "blocked");
    assert_eq!(out.candidates[1].value, "trunk");
}

#[test]
fn out_of_fuel_and_out_of_memory_trap_cleanly() {
    let policy = CapabilityPolicy::pure_only();

    // 1. Out of fuel on runaway loop
    let spin_src = r"
import zdeck

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let mut i = 0
    while i < 1000000 {
        i = i + 1
    }
    []
}
";
    let mut fuel_limits = PluginLimits::default();
    fuel_limits.vm.fuel = 5_000;
    fuel_limits.slice_fuel = 200;
    let spin = LoadedPlugin::from_source("spin", spin_src, &policy, &fuel_limits).expect("compile");
    let err = spin
        .run_complete(
            &make_context(&["spin"], ""),
            "/repo",
            &MockHost::default(),
            &policy,
            &fuel_limits,
            &CancelToken::new(),
        )
        .expect_err("must trap out of fuel");
    match err {
        PluginRunError::Trap(trap) => assert_eq!(trap.kind, TrapKind::OutOfFuel),
        other => panic!("expected OutOfFuel trap, got {other:?}"),
    }

    // 2. Out of memory on exponential string growth
    let oom_src = r#"
import zdeck

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let mut s = "0123456789abcdef"
    let mut i = 0
    while i < 30 {
        s = s + s
        i = i + 1
    }
    [zdeck.Candidate(value: s, description: None, kind: zdeck.Kind::Subcommand)]
}
"#;
    let mut mem_limits = PluginLimits::default();
    mem_limits.vm.fuel = 500_000;
    mem_limits.vm.memory_bytes = 64 * 1024;
    let oom = LoadedPlugin::from_source("oom", oom_src, &policy, &mem_limits).expect("compile");
    let err = oom
        .run_complete(
            &make_context(&["oom"], ""),
            "/repo",
            &MockHost::default(),
            &policy,
            &mem_limits,
            &CancelToken::new(),
        )
        .expect_err("must trap out of memory");
    match err {
        PluginRunError::Trap(trap) => assert_eq!(trap.kind, TrapKind::OutOfMemory),
        other => panic!("expected OutOfMemory trap, got {other:?}"),
    }
}

#[test]
fn cancellation_preempts_before_start_mid_slice_and_at_host_call() {
    let policy = CapabilityPolicy::default();
    let limits = PluginLimits::default();

    // 1. Pre-cancelled token executes zero host calls
    let git_plugin =
        LoadedPlugin::from_source("git_completer", GIT_COMPLETER_PLUGIN, &policy, &limits)
            .expect("compile");
    let host = MockHost {
        branches: vec!["main".to_owned()],
        ..MockHost::default()
    };
    let pre_cancelled = CancelToken::new();
    pre_cancelled.cancel();
    let err = git_plugin
        .run_complete(
            &make_context(&["git", "switch"], ""),
            "/repo",
            &host,
            &policy,
            &limits,
            &pre_cancelled,
        )
        .expect_err("pre-cancelled must cancel");
    assert_eq!(err, PluginRunError::Cancelled);
    assert_eq!(host.branch_calls.load(Ordering::SeqCst), 0);

    // 2. Cancelled during a deferred host call preempts before providing reply
    let host_cancel = MockHost {
        branches: vec!["main".to_owned()],
        cancel_on_branch_call: true,
        ..MockHost::default()
    };
    let err = git_plugin
        .run_complete(
            &make_context(&["git", "switch"], ""),
            "/repo",
            &host_cancel,
            &policy,
            &limits,
            &CancelToken::new(),
        )
        .expect_err("host-call cancel must abort cleanly");
    assert_eq!(err, PluginRunError::Cancelled);
    assert_eq!(host_cancel.branch_calls.load(Ordering::SeqCst), 1);

    // 3. Cancelled mid-slice from another thread while running a long loop
    let heavy_src = r"
import zdeck

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let mut i = 0
    while i < 50000000 {
        i = i + 1
    }
    []
}
";
    let mut heavy_limits = PluginLimits::default();
    heavy_limits.vm.fuel = 200_000_000;
    heavy_limits.slice_fuel = 200;
    let heavy = Arc::new(
        LoadedPlugin::from_source("heavy", heavy_src, &policy, &heavy_limits).expect("compile"),
    );
    let cancel = CancelToken::new();
    let cancel_bg = cancel.clone();
    let heavy_bg = Arc::clone(&heavy);

    let start = Instant::now();
    let handle = thread::spawn(move || {
        heavy_bg.run_complete(
            &make_context(&["heavy"], ""),
            "/repo",
            &MockHost::default(),
            &policy,
            &heavy_limits,
            &cancel_bg,
        )
    });
    thread::sleep(Duration::from_millis(5));
    cancel.cancel();
    let result = handle.join().expect("worker joined");
    let elapsed = start.elapsed();

    assert_eq!(result, Err(PluginRunError::Cancelled));
    assert!(
        elapsed < Duration::from_secs(2),
        "mid-slice cancellation should return promptly, took {elapsed:?}"
    );
}

#[test]
fn provider_pool_preempts_stale_generation_and_isolates_plugin_traps() {
    struct GatedHost {
        entered_tx: mpsc::SyncSender<()>,
    }

    impl PluginHost for GatedHost {
        fn git_branches(&self, cwd: &str, cancel: &CancelToken) -> Result<Vec<String>, HostError> {
            if cwd == "/slow-gen1" {
                let _ = self.entered_tx.try_send(());
                let deadline = Instant::now() + Duration::from_secs(5);
                while !cancel.is_cancelled() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            Ok(vec!["main".to_owned()])
        }

        fn git_remotes(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
            Ok(Vec::new())
        }

        fn env(&self, _name: &str) -> Option<String> {
            None
        }
    }

    let policy = CapabilityPolicy::default();
    let mut limits = PluginLimits::default();
    limits.vm.fuel = 5_000;
    limits.slice_fuel = 200;

    let broken = LoadedPlugin::from_source(
        "broken",
        r"
import zdeck
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let mut i = 0
    while i < 100000 { i = i + 1 }
    []
}
",
        &policy,
        &limits,
    )
    .expect("compile broken");
    let gated_git = LoadedPlugin::from_source(
        "gated_git",
        r#"
import zdeck
pub const COMMANDS: List<String> = ["git"]
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    zdeck.git_branches(ctx.cwd)
        .map(|b| zdeck.Candidate(value: b, description: None, kind: zdeck.Kind::Branch))
}
"#,
        &policy,
        &limits,
    )
    .expect("compile gated_git");
    let healthy =
        LoadedPlugin::from_source("deploy", PURE_PLUGIN, &policy, &limits).expect("compile pure");

    let (entered_tx, entered_rx) = mpsc::sync_channel(1);
    let provider = Arc::new(PluginProvider::from_loaded(
        vec![broken, gated_git, healthy],
        Arc::new(GatedHost { entered_tx }),
        policy,
        limits,
    ));

    let (tx, rx) = mpsc::channel();
    let mut pool = ProviderPool::new(2, tx);
    pool.register(provider);

    // Submit gen 1 and wait until it is actively inside the deferred host call.
    pool.submit(QueryRequest {
        generation: Generation(1),
        source: SourceId::Plugin,
        kind: QueryKind::Complete {
            context: make_context(&["git"], ""),
            cwd: "/slow-gen1".to_owned(),
            explicit: false,
        },
    });
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("gen 1 entered host call");

    // Preempt gen 1 cleanly via cancel_before(gen 2), then run gen 2.
    pool.cancel_before(Generation(2));
    pool.submit(QueryRequest {
        generation: Generation(2),
        source: SourceId::Plugin,
        kind: QueryKind::Complete {
            context: make_context(&["deploy"], "p"),
            cwd: "/repo".to_owned(),
            explicit: true,
        },
    });

    let reply = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("received gen 2 reply");
    assert_eq!(reply.generation, Generation(2));
    assert_eq!(reply.source, SourceId::Plugin);
    match reply.outcome {
        Ok(QueryData::Candidates(items)) => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].value, "production");
        }
        other => panic!("expected healthy plugin candidate, got {other:?}"),
    }
}

#[test]
fn sandboxed_test_runner_and_diagnostics() {
    let limits = PluginLimits::default();
    let report =
        test_plugin_source("git_completer", GIT_COMPLETER_PLUGIN, &limits).expect("run tests");
    assert!(report.all_passed());
    assert_eq!(report.passed, 6);
    assert_eq!(report.failed, 0);
    let json_val: serde_json::Value =
        serde_json::from_str(&report.to_json()).expect("valid JSON test report");
    assert_eq!(json_val["ok"], true);
    assert_eq!(json_val["passed"], 6);

    // Failing test case reports failure cleanly without panicking.
    let failing = r#"
import zdeck
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> { [] }
test "intentional failure" {
    assert_eq(1, 2)
}
"#;
    let fail_run = test_plugin_source_with_origin(
        "failing",
        failing,
        Some(std::path::Path::new("plugins/failing.mr")),
        &limits,
    )
    .expect("compile failing");
    assert!(!fail_run.report.all_passed());
    assert_eq!(fail_run.report.failed, 1);
    assert!(fail_run.report.results[0].trap.is_some());

    // Invalid script produces rich multi-span CompileError::render output and schema_version: 1 JSON.
    let broken_src =
        "import zdeck\npub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> { 42 }\n";
    let err = check_plugin_source_with_origin(
        "broken",
        broken_src,
        Some(std::path::Path::new("plugins/broken.mr")),
        &CapabilityPolicy::default(),
        &limits,
    )
    .expect_err("type error must fail check");
    let human = err.render_human(false);
    assert!(
        human.contains("plugins/broken.mr:2:"),
        "rendered diagnostic should include origin path:line:col, got:\n{human}"
    );
    assert!(
        human.contains("-->") && human.contains('^'),
        "rendered diagnostic should include source snippet caret, got:\n{human}"
    );
    let diag_json = err
        .diagnostics_json()
        .expect("compile error emits JSON diagnostics");
    let parsed: serde_json::Value =
        serde_json::from_str(&diag_json).expect("diagnostics_json is valid JSON");
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["ok"], false);
    let diags = parsed["diagnostics"].as_array().expect("diagnostics array");
    assert_ne!(diags.len(), 0);
    assert!(diags[0]["code"].is_string());
    assert!(diags[0]["line"].is_u64());

    // Rich Trap::render via PluginTestRun includes trap kind, source snippet, and origin path.
    let rendered_trap = fail_run.render_trap(
        fail_run.report.results[0].trap.as_ref().expect("trap"),
        false,
    );
    assert!(
        rendered_trap.contains("trap [") && rendered_trap.contains("plugins/failing.mr:"),
        "rendered trap should include trap kind and origin path, got:\n{rendered_trap}"
    );
}

#[test]
fn pub_const_commands_routes_plugins_in_o1_without_running_unrelated_vms() {
    let git_only = r#"
import zdeck

pub const COMMANDS: List<String> = ["git"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    zdeck.git_branches(ctx.cwd)
        .filter(|b| b.starts_with(ctx.current))
        .map(|b| zdeck.Candidate(value: b, description: None, kind: zdeck.Kind::Branch))
}
"#;
    // Unrelated plugin targeting "cargo": if invoked for "git", it would trap/spin.
    let cargo_only = r#"
import zdeck

pub const COMMANDS: List<String> = ["cargo"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let mut i = 0
    while i < 1000000 {
        i = i + 1
    }
    [zdeck.Candidate(value: "build", description: None, kind: zdeck.Kind::Subcommand)]
}
"#;

    let policy = CapabilityPolicy::default();
    let limits = PluginLimits::default();
    let git_plugin =
        LoadedPlugin::from_source("git_routed", git_only, &policy, &limits).expect("compile git");
    let cargo_plugin = LoadedPlugin::from_source("cargo_routed", cargo_only, &policy, &limits)
        .expect("compile cargo");

    assert_eq!(git_plugin.commands(), Some(&["git".to_owned()][..]));
    assert!(git_plugin.matches_command(Some("git")));
    assert!(!git_plugin.matches_command(Some("cargo")));
    assert_eq!(cargo_plugin.commands(), Some(&["cargo".to_owned()][..]));

    // MRBC v3 preserves `pub const COMMANDS` across bytecode round-trip.
    let mrb = encode(git_plugin.program());
    let from_mrb = LoadedPlugin::from_bytecode("git_routed", &mrb, &policy).expect("load mrb");
    assert_eq!(from_mrb.commands(), Some(&["git".to_owned()][..]));

    let host = Arc::new(MockHost {
        branches: vec!["main".to_owned(), "feature/v3".to_owned()],
        ..MockHost::default()
    });
    let cloned = Arc::clone(&host);
    let dyn_host: Arc<dyn PluginHost> = cloned;
    let provider =
        PluginProvider::from_loaded(vec![git_plugin, cargo_plugin], dyn_host, policy, limits);

    // Querying "git" runs only git_plugin (cargo_plugin is skipped without launching VM).
    let rows = provider
        .complete(&make_context(&["git"], "f"), "/repo", &CancelToken::new())
        .expect("complete git");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].value, "feature/v3");
    assert_eq!(host.branch_calls.load(Ordering::SeqCst), 1);

    // Querying "hg" skips BOTH routed plugins and makes zero host calls.
    let empty = provider
        .complete(&make_context(&["hg"], ""), "/repo", &CancelToken::new())
        .expect("complete hg");
    assert_eq!(empty.len(), 0);
    assert_eq!(host.branch_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn plugins_can_use_std_regex_toml_and_ini_under_pure_policy() {
    let source = r#"
import zdeck
import std.regex as regex
import std.toml as toml
import std.ini as ini

pub const COMMANDS: List<String> = ["proj"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let cargo_toml = "[package]\nname = \"zdeck\"\nversion = \"0.3.1\"\n"
    let git_cfg = "[remote \"origin\"]\n\turl = https://github.com/niklas-heer/zdeck.git\n"
    let pkg = match toml.parse(cargo_toml) {
        Ok(doc) => toml.get_string(doc, "package.name").unwrap_or("unknown"),
        Err(_) => "err",
    }
    let remote = match ini.parse_git(git_cfg) {
        Ok(entries) => ini.get_last_sub(entries, "remote", Some("origin"), "url").unwrap_or("none"),
        Err(_) => "err",
    }
    let tags = ["v0.2.0", "v0.3.0", "draft-wip"].filter(|t| {
        match regex.is_match("^v[0-9]+\\.[0-9]+\\.[0-9]+$", t) {
            Ok(matched) => matched && t.starts_with(ctx.current),
            Err(_) => false,
        }
    })
    tags.map(|t| zdeck.Candidate(
        value: t,
        description: Some(pkg + " @ " + remote),
        kind: zdeck.Kind::Branch,
    ))
}
"#;
    let policy = CapabilityPolicy::pure_only();
    let limits = PluginLimits::default();
    let plugin = LoadedPlugin::from_source("proj_meta", source, &policy, &limits)
        .expect("std.regex/toml/ini plugin compiles and passes pure_only");
    assert_eq!(plugin.audit().may_call, Vec::<String>::new());
    assert_eq!(plugin.commands(), Some(&["proj".to_owned()][..]));

    let out = plugin
        .run_complete(
            &make_context(&["proj"], "v0."),
            "/repo",
            &MockHost::default(),
            &policy,
            &limits,
            &CancelToken::new(),
        )
        .expect("run std.regex/toml/ini plugin");
    let vals: Vec<&str> = out.candidates.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(vals, vec!["v0.2.0", "v0.3.0"]);
    assert_eq!(
        out.candidates[0].description.as_deref(),
        Some("zdeck @ https://github.com/niklas-heer/zdeck.git")
    );
}

#[test]
fn plugins_can_import_bundled_std_modules_under_pure_policy() {
    let std_plugin = r#"
import zdeck
import std.path as path
import std.semver as semver

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some("release") = ctx.words.first() else {
        return []
    }
    let repo = path.basename(ctx.cwd).unwrap_or("app")
    let Ok(v) = semver.parse("0.3.1") else {
        return []
    }
    let next = "v" + semver.to_string(semver.bump_minor(v))
    if next.starts_with(ctx.current) {
        [zdeck.Candidate(
            value: next,
            description: Some("next minor for " + repo),
            kind: zdeck.Kind::Subcommand,
            weight: 100,
        )]
    } else {
        []
    }
}

test "bumps minor version with std.path and std.semver" {
    let ctx = zdeck.Context(words: ["release"], current: "v0", cwd: "/work/zdeck")
    let rows = complete(ctx)
    assert_eq(rows.len(), 1)
    assert_eq(rows[0].value, "v0.4.0")
    assert_eq(rows[0].description, Some("next minor for zdeck"))
}
"#;
    let limits = PluginLimits::default();
    let policy = CapabilityPolicy::pure_only();
    let loaded = LoadedPlugin::from_source("release_helper", std_plugin, &policy, &limits)
        .expect("std.* plugin passes pure_only audit");
    assert_eq!(loaded.audit().may_call, Vec::<String>::new());

    let out = loaded
        .run_complete(
            &make_context(&["release"], "v0"),
            "/home/me/projects/zdeck",
            &MockHost::default(),
            &policy,
            &limits,
            &CancelToken::new(),
        )
        .expect("run std.* plugin");
    assert_eq!(out.candidates.len(), 1);
    assert_eq!(out.candidates[0].value, "v0.4.0");
    assert_eq!(
        out.candidates[0].description.as_deref(),
        Some("next minor for zdeck")
    );

    let report = test_plugin_source("release_helper", std_plugin, &limits).expect("run tests");
    assert!(report.all_passed());
    assert_eq!(report.passed, 1);
}

#[test]
fn cache_envelope_hits_on_unchanged_source_and_invalidates_on_edit_or_corruption() {
    let plugin_dir = TempDir::new().expect("temp plugin dir");
    let cache_dir = TempDir::new().expect("temp cache dir");
    let plugin_path = plugin_dir.path().join("deploy.mr");
    fs::write(&plugin_path, PURE_PLUGIN).expect("write v1 plugin");

    let cfg = PluginConfig {
        enabled: true,
        dir: Some(plugin_dir.path().to_path_buf()),
        cache_dir: Some(cache_dir.path().to_path_buf()),
        policy: CapabilityPolicy::pure_only(),
        limits: PluginLimits::default(),
        builtins_enabled: false,
    };

    // 1. Cold load compiles from .mr and populates the CacheEnvelope file.
    let first = PluginProvider::from_config_with_host(&cfg, Arc::new(MockHost::default()));
    assert_eq!(first.len(), 1);
    assert!(!first.plugins()[0].from_cache());
    let cache_file = cache_dir.path().join("deploy.mrbc");
    assert!(cache_file.exists(), "expected cache envelope file on disk");
    let first_sha = first.plugins()[0].audit().sha256.clone();

    // 2. Second load hits CacheEnvelope directly with identical sha256 and output.
    let second = PluginProvider::from_config_with_host(&cfg, Arc::new(MockHost::default()));
    assert_eq!(second.len(), 1);
    assert!(second.plugins()[0].from_cache());
    assert_eq!(second.plugins()[0].audit().sha256, first_sha);
    let rows = second
        .complete(
            &make_context(&["deploy"], "p"),
            "/repo",
            &CancelToken::new(),
        )
        .expect("run cached plugin");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].value, "production");

    // 3. Editing source changes source_fingerprint -> automatic recompile.
    let updated = PURE_PLUGIN.replace("\"production\"", "\"canary\"");
    fs::write(&plugin_path, updated).expect("write v2 plugin");
    let third = PluginProvider::from_config_with_host(&cfg, Arc::new(MockHost::default()));
    assert_eq!(third.len(), 1);
    assert!(!third.plugins()[0].from_cache());
    let rows = third
        .complete(
            &make_context(&["deploy"], "c"),
            "/repo",
            &CancelToken::new(),
        )
        .expect("run updated plugin");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].value, "canary");

    // 4. Corrupt cache file falls back cleanly to recompile without failing.
    fs::write(&cache_file, b"NOT_A_VALID_ENVELOPE").expect("corrupt cache");
    let fourth = PluginProvider::from_config_with_host(&cfg, Arc::new(MockHost::default()));
    assert_eq!(fourth.len(), 1);
    assert!(!fourth.plugins()[0].from_cache());
}

#[test]
fn plugins_can_use_std_yaml_and_std_json_under_pure_policy() {
    let source = r#"
import zdeck
import std.yaml as yaml
import std.json as json

pub const COMMANDS: List<String> = ["compose"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let doc = "services:\n  web:\n    image: nginx:1.27\n  api:\n    image: rust:1.97\n"
    let Ok(as_json) = yaml.to_json(doc) else {
        return []
    }
    let web_img = match json.get(as_json, "/services/web/image") {
        Ok(Some(v)) => v,
        _ => "unknown",
    }
    [zdeck.Candidate(
        value: "web",
        description: Some(web_img),
        kind: zdeck.Kind::Subcommand,
    )]
}
"#;
    let policy = CapabilityPolicy::pure_only();
    let limits = PluginLimits::default();
    let plugin = LoadedPlugin::from_source("compose", source, &policy, &limits)
        .expect("std.yaml + std.json plugin compiles under pure_only");
    assert_eq!(plugin.audit().may_call, Vec::<String>::new());
    assert_eq!(plugin.audit().capabilities, Vec::<Capability>::new());

    let out = plugin
        .run_complete(
            &make_context(&["compose"], ""),
            "/repo",
            &MockHost::default(),
            &policy,
            &limits,
            &CancelToken::new(),
        )
        .expect("run compose plugin");
    assert_eq!(out.candidates.len(), 1);
    assert_eq!(out.candidates[0].value, "web");
    assert_eq!(
        out.candidates[0].description.as_deref(),
        Some("\"nginx:1.27\"")
    );
}

#[test]
fn plugins_can_use_v0_7_std_glob_args_and_unique_builtin() {
    let source = r#"
import zdeck
import std.glob as glob
import std.args as args

pub const COMMANDS: List<String> = ["deploy"]

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let specs = [
        args.FlagSpec(name: "env", short: "e", takes_value: true, default_value: "staging"),
    ]
    let env_name = match args.parse(specs, ctx.words.slice(1, ctx.words.len())) {
        Ok(parsed) => args.get(parsed, "env").unwrap_or("staging"),
        Err(_) => "staging",
    }
    let rules = glob.parse_rules("target/\n*.tmp\n")
    let raw = ["src/app.rs", "target/debug", "scratch.tmp", "src/app.rs", "Cargo.toml"]
    let visible = glob.filter_paths(rules, raw).unique()
    let mut out: List<zdeck.Candidate> = []
    for path in visible {
        out.push(zdeck.Candidate(
            value: path,
            description: Some("env: " + env_name),
            kind: zdeck.Kind::File,
            weight: 10,
        ))
    }
    out
}
"#;
    let policy = CapabilityPolicy::default();
    let limits = PluginLimits::default();
    let plugin = LoadedPlugin::from_source("deploy", source, &policy, &limits)
        .expect("compile deploy plugin using std.glob, std.args, and List.unique");
    assert_eq!(plugin.audit().may_call, Vec::<String>::new());
    assert_eq!(
        plugin.audit().commands.as_deref(),
        Some(&["deploy".to_owned()][..])
    );

    let out = plugin
        .run_complete(
            &make_context(&["deploy", "--env", "prod"], ""),
            "/repo",
            &MockHost::default(),
            &policy,
            &limits,
            &CancelToken::new(),
        )
        .expect("run deploy plugin");
    let vals: Vec<&str> = out.candidates.iter().map(|c| c.value.as_str()).collect();
    assert_eq!(vals, vec!["src/app.rs", "Cargo.toml"]);
    assert_eq!(out.candidates[0].description.as_deref(), Some("env: prod"));
}

#[test]
fn eval_config_json_evaluates_pure_config_and_rejects_impure_or_err() {
    // Rich v0.5.0 record field defaults: List, Map, Option, and nested Plugins()
    // allow writing `Config(theme: "tokyo-night")` with zero boilerplate!
    let valid = r#"
pub record Plugins {
    enabled: Bool = true,
    allow_env: List<String> = ["GIT_DEFAULT_BRANCH"],
}

pub record Config {
    theme: String = "auto",
    icons: Bool = true,
    max_menu_rows: Int = 12,
    shell: Option<String> = None,
    abbr: Map<String, String> = ["g": "git", "gs": "git status"],
    plugins: Plugins = Plugins(),
}

pub fn config() -> Config {
    Config(theme: "tokyo-night")
}
"#;
    let json = eval_config_json(valid, Some(std::path::Path::new("config.mr")))
        .expect("pure config evaluates");
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid json");
    assert_eq!(parsed["theme"], "tokyo-night");
    assert_eq!(parsed["icons"], true);
    assert_eq!(parsed["max_menu_rows"], 12);
    assert_eq!(parsed["abbr"]["gs"], "git status");
    assert_eq!(parsed["plugins"]["allow_env"][0], "GIT_DEFAULT_BRANCH");

    // Domain validation via Result::Err surfaces the domain error string cleanly.
    let domain_err = r#"
pub fn config() -> Result<Map<String, String>, String> {
    Err("theme must not be empty")
}
"#;
    let err = eval_config_json(domain_err, Some(std::path::Path::new("bad.mr")))
        .expect_err("domain err fails");
    assert!(
        err.contains("theme must not be empty"),
        "expected domain error message, got: {err}"
    );

    // Impure config calling an extern is statically rejected before execution.
    let impure = r#"
extern fn leak(name: String) -> String

pub fn config() -> Map<String, String> {
    ["theme": leak("HOME")]
}
"#;
    let err = eval_config_json(impure, Some(std::path::Path::new("impure.mr")))
        .expect_err("impure config must be rejected");
    assert!(
        err.contains("leak"),
        "expected impure extern name in error, got: {err}"
    );
}

#[test]
fn system_host_completes_real_git_repository() {
    let repo_dir = TempDir::new().expect("temp git repo");
    let plugin_dir = TempDir::new().expect("temp plugin dir");
    fs::write(plugin_dir.path().join("git.mr"), GIT_COMPLETER_PLUGIN).expect("write git.mr");

    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo_dir.path())
            .args(args)
            .env("GIT_AUTHOR_NAME", "zdeck-test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "zdeck-test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run_git(&["init", "-b", "main"]);
    fs::write(repo_dir.path().join("README.md"), "hello\n").expect("write readme");
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "initial"]);
    run_git(&["branch", "feature/morrow"]);
    run_git(&[
        "remote",
        "add",
        "origin",
        "https://example.invalid/repo.git",
    ]);

    let cfg = PluginConfig {
        enabled: true,
        dir: Some(plugin_dir.path().to_path_buf()),
        cache_dir: None,
        policy: CapabilityPolicy {
            allowed: Capability::ALL.iter().copied().collect(),
            allowed_env: BTreeSet::from(["GIT_DEFAULT_BRANCH".to_owned()]),
            require_declared_reads: false,
        },
        limits: PluginLimits::default(),
        builtins_enabled: false,
    };
    let provider = PluginProvider::from_config_with_host(&cfg, Arc::new(SystemPluginHost::new()));
    assert_eq!(provider.len(), 1);
    assert!(provider.failures().is_empty());

    let cwd = repo_dir.path().to_str().expect("utf8 path");
    let branches = provider
        .complete(
            &make_context(&["git", "switch"], ""),
            cwd,
            &CancelToken::new(),
        )
        .expect("complete branches");
    let vals: Vec<&str> = branches.iter().map(|c| c.value.as_str()).collect();
    assert!(vals.contains(&"main"), "expected main in {vals:?}");
    assert!(
        vals.contains(&"feature/morrow"),
        "expected feature/morrow in {vals:?}"
    );

    let remotes = provider
        .complete(
            &make_context(&["git", "fetch"], "o"),
            cwd,
            &CancelToken::new(),
        )
        .expect("complete remotes");
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].value, "origin");

    // Pre-cancelled query on Provider::run returns QueryError::Cancelled.
    let cancel = CancelToken::new();
    cancel.cancel();
    let reply = provider.run(
        &QueryRequest {
            generation: Generation(7),
            source: SourceId::Plugin,
            kind: QueryKind::Complete {
                context: make_context(&["git", "switch"], ""),
                cwd: cwd.to_owned(),
                explicit: true,
            },
        },
        &cancel,
    );
    assert_eq!(reply.outcome, Err(QueryError::Cancelled));
}

#[test]
fn measure_plugin_completion_latency() {
    let policy = CapabilityPolicy::default();
    let limits = PluginLimits::default();
    let mut env_vars = BTreeMap::new();
    env_vars.insert("GIT_DEFAULT_BRANCH".to_owned(), "trunk".to_owned());
    let host = MockHost {
        branches: vec![
            "feature/login".to_owned(),
            "trunk".to_owned(),
            "fix-typo".to_owned(),
            "spike".to_owned(),
            "release/14".to_owned(),
        ],
        remotes: vec!["origin".to_owned(), "upstream".to_owned()],
        env_vars,
        ..MockHost::default()
    };
    let ctx = make_context(&["git", "switch"], "");
    let cancel = CancelToken::new();

    // Cold compile + audit + link from .mr source
    let mut compile_samples = Vec::with_capacity(20);
    for _ in 0..20 {
        let t0 = Instant::now();
        let _ = LoadedPlugin::from_source("git_completer", GIT_COMPLETER_PLUGIN, &policy, &limits)
            .expect("compile");
        compile_samples.push(t0.elapsed().as_nanos());
    }

    let plugin = LoadedPlugin::from_source("git_completer", GIT_COMPLETER_PLUGIN, &policy, &limits)
        .expect("compile");
    let mrb = encode(plugin.program());

    // Cold .mrb decode + audit + link
    let mut mrb_samples = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let _ = LoadedPlugin::from_bytecode("git_completer", &mrb, &policy).expect("load mrb");
        mrb_samples.push(t0.elapsed().as_nanos());
    }

    // Warm stepped completion with deferred git_branches + env host calls
    let mut warm_samples = Vec::with_capacity(500);
    for _ in 0..500 {
        let t0 = Instant::now();
        let out = plugin
            .run_complete(&ctx, "/repo", &host, &policy, &limits, &cancel)
            .expect("run");
        assert_eq!(out.candidates.len(), 5);
        warm_samples.push(t0.elapsed().as_nanos());
    }

    let percentile = |samples: &mut Vec<u128>, p: usize| -> f64 {
        samples.sort_unstable();
        let idx = samples.len().saturating_mul(p) / 100;
        let ns = samples
            .get(idx.min(samples.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0);
        f64::from(u32::try_from(ns).unwrap_or(u32::MAX)) / 1_000.0
    };

    eprintln!(
        "morrow plugin latency (us): compile_mr p50={:.1} p95={:.1} | load_mrb p50={:.1} p95={:.1} | warm_stepped p50={:.1} p95={:.1}",
        percentile(&mut compile_samples, 50),
        percentile(&mut compile_samples, 95),
        percentile(&mut mrb_samples, 50),
        percentile(&mut mrb_samples, 95),
        percentile(&mut warm_samples, 50),
        percentile(&mut warm_samples, 95),
    );
}
