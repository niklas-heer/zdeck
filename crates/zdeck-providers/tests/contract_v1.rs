//! zdeck 1.0 extension compatibility contract.
//!
//! Pins the three Morrow extension interfaces (completers and task providers,
//! status widgets, diagnostic parsers) against golden files in
//! `tests/fixtures/v1/golden`, and runs representative old and new extensions
//! from `tests/fixtures/v1` through the real host code paths. Precompiled
//! `.mrb` completers must load and behave exactly like their `.mr` sources.
//!
//! A failure here means an extension written for zdeck 1.0 may stop working.
//! Read `docs/extension-compatibility.md` before changing a golden file. To
//! accept an intentional change, rerun with `ZDECK_BLESS_V1=1`, then review
//! the diff of `tests/fixtures/v1`.

#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use morrow::contract::{signature, verify_contract_json};
use morrow::{
    CompileLimits, CompileOptions, FuzzOptions, HostError, Limits, Program, SourceSet,
    compile_with_sources, encode, run_tests_with,
};
use zdeck_core::{
    ByteSpan, Candidate, CursorContext, CursorPositionKind, Generation, ProjectTask, QueryData,
    QueryKind, QueryRequest, QuoteState, SourceId,
};
use zdeck_providers::diagnostics::{
    self, CommandOutput, DIAGNOSTIC_INTERFACE, DIAGNOSTIC_INTERFACE_MODULE, DIAGNOSTIC_MODULE,
    DiagnosticParser, test_parser_source,
};
use zdeck_providers::plugin::{
    self, AuditError, Capability, CapabilityPolicy, LoadedPlugin, PluginHost, PluginLimits,
    PluginLoadError, PluginProvider, ZDECK_INTERFACE, ZDECK_MODULE, bindings, test_plugin_source,
};
use zdeck_providers::widgets::{
    self, WIDGET_INTERFACE, WIDGET_INTERFACE_MODULE, WIDGET_MODULE, Widget, WidgetContext,
};
use zdeck_providers::{CancelToken, Provider};

/// Set to `1` to rewrite golden files and `.mrb` fixtures from the current host.
const BLESS_ENV: &str = "ZDECK_BLESS_V1";

/// Completer fixtures: file stem and whether it only uses the 0.4 interface.
const COMPLETERS: &[(&str, bool)] = &[
    ("legacy_git", true),
    ("legacy_wildcard", true),
    ("modern_deploy", false),
];

const WIDGETS: &[&str] = &["legacy_shell", "modern_summary"];

const PARSERS: &[&str] = &["legacy_fatal", "modern_rustc"];

/// Working directory every completer case runs in.
const CWD: &str = "/work/app";

const DEPLOY_TASKS: &str = "\
staging: kubectl apply -f staging.yaml
prod: ./scripts/release.sh --prod
bare:
-rf: rm -rf /
";

// ---------------------------------------------------------------------------
// Fixture and golden-file helpers
// ---------------------------------------------------------------------------

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1")
}

fn read_fixture(rel: &str) -> String {
    let path = fixtures().join(rel);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

fn blessing() -> bool {
    std::env::var_os(BLESS_ENV).is_some_and(|value| value == "1")
}

fn drift_message(rel: &str) -> String {
    format!(
        "tests/fixtures/v1/{rel} no longer matches the zdeck 1.0 extension contract.\n\
         Extensions written for 1.0 may break. Read docs/extension-compatibility.md;\n\
         if the change is intentional and compatible, rerun with {BLESS_ENV}=1 and review the diff."
    )
}

/// Compares `actual` with a golden text file, or rewrites it when blessing.
fn golden(rel: &str, actual: &str) {
    let path = fixtures().join(rel);
    if blessing() {
        fs::create_dir_all(path.parent().expect("golden parent")).expect("create golden dir");
        fs::write(&path, actual).expect("write golden");
        return;
    }
    let expected =
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("{err}: {}", drift_message(rel)));
    assert!(
        expected == actual,
        "{}\n--- expected\n{expected}\n--- actual\n{actual}",
        drift_message(rel)
    );
}

/// Strips doc comments and blank lines so wording edits never count as drift,
/// while every declaration, field, default, and signature does.
fn surface(source: &str) -> String {
    let mut out = String::new();
    for line in source.lines().map(str::trim_end) {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Compiles `source` as module `module` next to `interface` (imported as `zdeck`).
fn compile_against(
    interface: &str,
    module: &str,
    source: &str,
    include_tests: bool,
) -> Result<Arc<Program>, String> {
    let mut sources = SourceSet::new();
    sources
        .add("zdeck", interface)
        .map_err(|err| err.to_string())?;
    sources.add(module, source).map_err(|err| err.to_string())?;
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    compile_with_sources(&sources, module, &options)
        .map(|(program, _)| program)
        .map_err(|err| err.render(morrow::RenderOptions::plain()))
}

// ---------------------------------------------------------------------------
// Deterministic host for completer and task-provider fixtures
// ---------------------------------------------------------------------------

struct FixtureHost {
    files: BTreeMap<&'static str, &'static str>,
}

impl FixtureHost {
    fn new() -> Self {
        Self {
            files: BTreeMap::from([("deploy.tasks", DEPLOY_TASKS)]),
        }
    }
}

impl PluginHost for FixtureHost {
    fn git_branches(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Ok(vec![
            "main".into(),
            "feature/login".into(),
            "fix/escape".into(),
        ])
    }

    fn git_remotes(&self, _cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        Ok(vec!["origin".into()])
    }

    fn env(&self, name: &str) -> Option<String> {
        (name == "DEPLOY_TARGET").then(|| "staging".to_owned())
    }

    fn read_project_file(
        &self,
        _host_cwd: &str,
        name: &str,
        _cancel: &CancelToken,
    ) -> Option<String> {
        self.files.get(name).map(|text| (*text).to_owned())
    }
}

/// User policy granting everything the fixtures need, and nothing more.
fn fixture_policy() -> CapabilityPolicy {
    let mut policy = CapabilityPolicy::default();
    policy.allowed.insert(Capability::ReadProjectFile);
    policy.allowed_env.insert("DEPLOY_TARGET".to_owned());
    policy
}

fn context(before: &[&str], current: &str) -> CursorContext {
    let mut words: Vec<String> = before.iter().map(|word| (*word).to_owned()).collect();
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

/// Completion cases: preceding words and the word under the cursor.
const COMPLETION_CASES: &[(&[&str], &str)] = &[
    (&["git"], ""),
    (&["git"], "s"),
    (&["git", "switch"], ""),
    (&["git", "switch"], "--"),
    (&["git", "log"], ""),
    (&["ls"], "%"),
    (&["deploy"], ""),
    (&["deploy", "run"], ""),
    (&["deploy", "run"], "p"),
    (&["deploy", "--target"], ""),
];

fn render_candidates(out: &mut String, rows: &[Candidate]) {
    if rows.is_empty() {
        out.push_str("    (none)\n");
    }
    for row in rows {
        writeln!(
            out,
            "    {:?} inserts {:?} kind={:?} weight={:?} suffix={:?} description={:?}",
            row.display, row.value, row.kind, row.weight, row.suffix, row.description
        )
        .expect("write");
    }
}

fn render_task(out: &mut String, task: &ProjectTask) {
    writeln!(
        out,
        "    {:?} workspace={:?} description={:?}",
        task.command, task.workspace, task.description
    )
    .expect("write");
    if let Some(preview) = &task.preview {
        writeln!(
            out,
            "      x-ray source={:?} risk={:?} script={:?}",
            preview.source, preview.hidden_risk, preview.script
        )
        .expect("write");
    }
}

fn render_audit(out: &mut String, plugin: &LoadedPlugin) {
    let audit = plugin.audit();
    writeln!(out, "  may_call: {:?}", audit.may_call).expect("write");
    writeln!(out, "  capabilities: {:?}", audit.capabilities).expect("write");
    writeln!(out, "  commands: {:?}", audit.commands).expect("write");
    writeln!(out, "  reads: {:?}", audit.reads).expect("write");
    writeln!(out, "  task_prefix: {:?}", audit.task_prefix).expect("write");
}

/// Runs every completion case directly against one loaded plugin.
fn render_plugin(plugin: &LoadedPlugin) -> String {
    let host = FixtureHost::new();
    let policy = fixture_policy();
    let limits = PluginLimits::default();
    let mut out = String::new();
    render_audit(&mut out, plugin);
    for (before, current) in COMPLETION_CASES {
        let ctx = context(before, current);
        if !plugin.matches_command(plugin::active_command(&ctx)) {
            continue;
        }
        writeln!(out, "  $ {} {current:?}", before.join(" ")).expect("write");
        let outcome = plugin
            .run_complete(&ctx, CWD, &host, &policy, &limits, &CancelToken::new())
            .unwrap_or_else(|err| panic!("{} trapped: {err}", plugin.name()));
        render_candidates(&mut out, &outcome.candidates);
    }
    out
}

fn load_source(stem: &str) -> LoadedPlugin {
    let source = read_fixture(&format!("completers/{stem}.mr"));
    LoadedPlugin::from_source(stem, &source, &fixture_policy(), &PluginLimits::default())
        .unwrap_or_else(|err| panic!("{stem}.mr failed to load: {err}"))
}

fn load_bytecode(stem: &str) -> LoadedPlugin {
    let rel = format!("completers/{stem}.mrb");
    let path = fixtures().join(&rel);
    if blessing() {
        let fresh = load_source(stem);
        fs::write(&path, encode(fresh.program())).expect("write .mrb fixture");
    }
    let bytes = fs::read(&path).unwrap_or_else(|err| panic!("{err}: {}", drift_message(&rel)));
    LoadedPlugin::from_bytecode(stem, &bytes, &fixture_policy())
        .unwrap_or_else(|err| panic!("{rel} no longer loads: {err}\n{}", drift_message(&rel)))
}

fn provider() -> PluginProvider {
    let plugins = COMPLETERS
        .iter()
        .map(|(stem, _)| load_source(stem))
        .collect();
    PluginProvider::from_loaded(
        plugins,
        Arc::new(FixtureHost::new()),
        fixture_policy(),
        PluginLimits::default(),
    )
}

// ---------------------------------------------------------------------------
// Golden API: interfaces, generated contracts, and host limits
// ---------------------------------------------------------------------------

#[test]
fn completer_interface_matches_golden() {
    golden("golden/completer.surface.mr", &surface(ZDECK_INTERFACE));
    golden(
        "golden/completer.contract.json",
        &format!("{}\n", bindings::CONTRACT_JSON),
    );
    // The generated bindings must describe the interface they embed.
    let digest = morrow::sha256::sha256_hex(bindings::CONTRACT_JSON.as_bytes());
    assert_eq!(
        digest,
        bindings::CONTRACT_SHA256,
        "stale generated bindings"
    );
    assert_eq!(bindings::INTERFACE_SOURCE, ZDECK_INTERFACE);
}

#[test]
fn widget_interface_matches_golden() {
    golden("golden/widget.surface.mr", &surface(WIDGET_INTERFACE));
    golden(
        "golden/widget.contract.json",
        &format!("{}\n", widgets::bindings::CONTRACT_JSON),
    );
    let digest = morrow::sha256::sha256_hex(widgets::bindings::CONTRACT_JSON.as_bytes());
    assert_eq!(
        digest,
        widgets::bindings::CONTRACT_SHA256,
        "stale widget bindings"
    );
}

#[test]
fn diagnostic_interface_matches_golden() {
    golden(
        "golden/diagnostic.surface.mr",
        &surface(DIAGNOSTIC_INTERFACE),
    );
    // Diagnostic parsers have no generated bindings; pin the canonical
    // structural signature the host checks at load time instead.
    let program = compile_against(
        DIAGNOSTIC_INTERFACE,
        DIAGNOSTIC_MODULE,
        &read_fixture("diagnostics/legacy_fatal.mr"),
        false,
    )
    .expect("legacy_fatal compiles");
    let (_, func) = program
        .find_export(diagnostics::DIAGNOSE_EXPORT)
        .expect("diagnose export");
    let canonical = signature(&program.types, &func.sig);
    let mut out = format!("diagnose: {}\n", canonical.signature);
    for (name, def) in &canonical.types {
        writeln!(out, "{name}: {def}").expect("write");
    }
    golden("golden/diagnostic.contract.txt", &out);
}

/// Appends `name = value` to a golden listing.
fn api_line(out: &mut String, name: &str, value: &dyn std::fmt::Debug) {
    writeln!(out, "{name} = {value:?}").expect("write");
}

fn completer_api(out: &mut String) {
    let mut line = |name: &str, value: &dyn std::fmt::Debug| api_line(out, name, value);
    line("morrow::CONTRACT_VERSION", &morrow::CONTRACT_VERSION);

    line("plugin::ZDECK_MODULE", &ZDECK_MODULE);
    line("plugin::COMPLETE_EXPORT", &plugin::COMPLETE_EXPORT);
    line("plugin::CONFIG_EXPORT", &plugin::CONFIG_EXPORT);
    line("plugin::CONTRACT_SHA256", &bindings::CONTRACT_SHA256);
    line("plugin::DEFAULT_FUEL_LIMIT", &plugin::DEFAULT_FUEL_LIMIT);
    line(
        "plugin::DEFAULT_MEMORY_LIMIT_BYTES",
        &plugin::DEFAULT_MEMORY_LIMIT_BYTES,
    );
    line("plugin::DEFAULT_CALL_DEPTH", &plugin::DEFAULT_CALL_DEPTH);
    line("plugin::DEFAULT_SLICE_FUEL", &plugin::DEFAULT_SLICE_FUEL);
    line(
        "plugin::DEFAULT_MAX_CANDIDATES",
        &plugin::DEFAULT_MAX_CANDIDATES,
    );
    line("plugin::MAX_PROJECT_TASKS", &plugin::MAX_PROJECT_TASKS);
    line(
        "plugin::MAX_TASK_PREFIX_WORDS",
        &plugin::capabilities::MAX_TASK_PREFIX_WORDS,
    );
    line("plugin::REPO_PLUGIN_DIR", &plugin::REPO_PLUGIN_DIR);
    line("plugin::MAX_REPO_PLUGINS", &plugin::MAX_REPO_PLUGINS);
    line(
        "plugin::MAX_REPO_PLUGIN_BYTES",
        &plugin::MAX_REPO_PLUGIN_BYTES,
    );
    line("plugin::DEFAULT_ALLOWED_ENV", &plugin::DEFAULT_ALLOWED_ENV);
    let names: Vec<(&str, &str)> = bindings::Capability::ALL
        .iter()
        .map(|cap| (cap.name(), cap.short_name()))
        .collect();
    line("plugin::Capability::ALL", &names);
    for (label, policy) in [
        ("default", CapabilityPolicy::default()),
        ("repo_ceiling", CapabilityPolicy::repo_ceiling()),
        ("pure_only", CapabilityPolicy::pure_only()),
    ] {
        line(
            &format!("CapabilityPolicy::{label}.allowed"),
            &policy.allowed,
        );
        line(
            &format!("CapabilityPolicy::{label}.allowed_env"),
            &policy.allowed_env,
        );
        line(
            &format!("CapabilityPolicy::{label}.require_declared_reads"),
            &policy.require_declared_reads,
        );
    }
}

fn widget_api(out: &mut String) {
    let mut line = |name: &str, value: &dyn std::fmt::Debug| api_line(out, name, value);
    line("widgets::WIDGET_INTERFACE_MODULE", &WIDGET_INTERFACE_MODULE);
    line("widgets::WIDGET_MODULE", &WIDGET_MODULE);
    line("widgets::STATUS_EXPORT", &widgets::STATUS_EXPORT);
    line(
        "widgets::CONTRACT_SHA256",
        &widgets::bindings::CONTRACT_SHA256,
    );
    line("widgets::MAX_SOURCE_BYTES", &widgets::MAX_SOURCE_BYTES);
    line("widgets::WIDGET_FUEL_LIMIT", &widgets::WIDGET_FUEL_LIMIT);
    line(
        "widgets::WIDGET_MEMORY_LIMIT_BYTES",
        &widgets::WIDGET_MEMORY_LIMIT_BYTES,
    );
    line("widgets::WIDGET_CALL_DEPTH", &widgets::WIDGET_CALL_DEPTH);
    line("widgets::MAX_CONTEXT_CHARS", &widgets::MAX_CONTEXT_CHARS);
    line("widgets::MAX_TEXT_CHARS", &widgets::MAX_TEXT_CHARS);
    line("widgets::MAX_STYLE_CHARS", &widgets::MAX_STYLE_CHARS);
    line("widgets::MAX_ICON_CHARS", &widgets::MAX_ICON_CHARS);
}

fn diagnostic_api(out: &mut String) {
    let mut line = |name: &str, value: &dyn std::fmt::Debug| api_line(out, name, value);
    line(
        "diagnostics::DIAGNOSTIC_INTERFACE_MODULE",
        &DIAGNOSTIC_INTERFACE_MODULE,
    );
    line("diagnostics::DIAGNOSTIC_MODULE", &DIAGNOSTIC_MODULE);
    line(
        "diagnostics::DIAGNOSE_EXPORT",
        &diagnostics::DIAGNOSE_EXPORT,
    );
    line(
        "diagnostics::MAX_SOURCE_BYTES",
        &diagnostics::MAX_SOURCE_BYTES,
    );
    line(
        "diagnostics::MAX_INPUT_LINES",
        &diagnostics::MAX_INPUT_LINES,
    );
    line("diagnostics::MAX_LINE_CHARS", &diagnostics::MAX_LINE_CHARS);
    line(
        "diagnostics::MAX_COMMAND_CHARS",
        &diagnostics::MAX_COMMAND_CHARS,
    );
    line(
        "diagnostics::MAX_DIAGNOSTICS",
        &diagnostics::MAX_DIAGNOSTICS,
    );
    line(
        "diagnostics::MAX_MESSAGE_CHARS",
        &diagnostics::MAX_MESSAGE_CHARS,
    );
    line("diagnostics::MAX_FILE_CHARS", &diagnostics::MAX_FILE_CHARS);
    line("diagnostics::MAX_CODE_CHARS", &diagnostics::MAX_CODE_CHARS);
    line(
        "diagnostics::DIAGNOSTIC_FUEL_LIMIT",
        &diagnostics::DIAGNOSTIC_FUEL_LIMIT,
    );
    line(
        "diagnostics::DIAGNOSTIC_MEMORY_LIMIT_BYTES",
        &diagnostics::DIAGNOSTIC_MEMORY_LIMIT_BYTES,
    );
    line(
        "diagnostics::DIAGNOSTIC_CALL_DEPTH",
        &diagnostics::DIAGNOSTIC_CALL_DEPTH,
    );
}

#[test]
fn host_api_constants_match_golden() {
    let mut out = String::new();
    completer_api(&mut out);
    widget_api(&mut out);
    diagnostic_api(&mut out);
    golden("golden/host_api.txt", &out);
}

// ---------------------------------------------------------------------------
// Fixtures compile, pass their own Morrow tests, and behave as pinned
// ---------------------------------------------------------------------------

#[test]
fn every_fixture_passes_its_own_morrow_tests() {
    for (stem, _) in COMPLETERS {
        let source = read_fixture(&format!("completers/{stem}.mr"));
        let report = test_plugin_source(stem, &source, &PluginLimits::default())
            .unwrap_or_else(|err| panic!("{stem}.mr: {err}"));
        assert!(
            report.passed > 0 && report.all_passed(),
            "{stem}.mr: {report:?}"
        );
    }
    for stem in WIDGETS {
        let source = read_fixture(&format!("widgets/{stem}.mr"));
        let program = compile_against(WIDGET_INTERFACE, WIDGET_MODULE, &source, true)
            .unwrap_or_else(|err| panic!("{stem}.mr: {err}"));
        let limits = Limits {
            fuel: widgets::WIDGET_FUEL_LIMIT,
            memory_bytes: widgets::WIDGET_MEMORY_LIMIT_BYTES,
            call_depth: widgets::WIDGET_CALL_DEPTH,
        };
        let report = run_tests_with(&program, limits, &FuzzOptions::sample());
        assert!(
            report.passed > 0 && report.all_passed(),
            "{stem}.mr: {report:?}"
        );
    }
    for stem in PARSERS {
        let source = read_fixture(&format!("diagnostics/{stem}.mr"));
        let report = test_parser_source(&source).unwrap_or_else(|err| panic!("{stem}.mr: {err}"));
        assert!(
            report.passed > 0 && report.all_passed(),
            "{stem}.mr: {report:?}"
        );
    }
}

#[test]
fn completer_fixtures_match_golden_behavior() {
    let mut out = String::new();
    for (stem, _) in COMPLETERS {
        writeln!(out, "# {stem}.mr").expect("write");
        out.push_str(&render_plugin(&load_source(stem)));
    }

    // Provider level: routing by COMMANDS, wildcard plugins, task discovery,
    // and exact task previews through the public `Provider` entry point.
    let provider = provider();
    let cancel = CancelToken::new();
    out.push_str("# provider\n");
    for (before, current) in COMPLETION_CASES {
        writeln!(out, "  $ {} {current:?}", before.join(" ")).expect("write");
        let rows = provider
            .complete(&context(before, current), CWD, &cancel)
            .expect("provider completes");
        render_candidates(&mut out, &rows);
    }
    out.push_str("  tasks:\n");
    let found = provider.project_tasks(CWD, &cancel).expect("project tasks");
    assert!(!found.truncated);
    for task in &found.entries {
        render_task(&mut out, task);
    }
    for command in ["deploy run prod", "deploy run -rf", "deploy run prod && id"] {
        let request = QueryRequest {
            generation: Generation(1),
            source: SourceId::Plugin,
            kind: QueryKind::TaskPreview {
                cwd: CWD.into(),
                command: command.into(),
            },
        };
        let reply = provider.run(&request, &cancel);
        let Ok(QueryData::TaskPreview { task, .. }) = reply.outcome else {
            panic!("unexpected preview reply: {reply:?}");
        };
        writeln!(out, "  preview {command:?}:").expect("write");
        match task {
            Some(task) => render_task(&mut out, &task),
            None => out.push_str("    (none)\n"),
        }
    }
    golden("golden/completers.txt", &out);
}

#[test]
fn compiled_bytecode_behaves_like_source() {
    for (stem, _) in COMPLETERS {
        let from_source = load_source(stem);
        let from_bytecode = load_bytecode(stem);
        assert_eq!(
            render_plugin(&from_bytecode),
            render_plugin(&from_source),
            "completers/{stem}.mrb diverged from {stem}.mr; recompile it with {BLESS_ENV}=1"
        );
        let (src, mrb) = (from_source.audit(), from_bytecode.audit());
        assert_eq!(mrb.may_call, src.may_call, "{stem}");
        assert_eq!(mrb.capabilities, src.capabilities, "{stem}");
        assert_eq!(mrb.commands, src.commands, "{stem}");
        assert_eq!(mrb.reads, src.reads, "{stem}");
        assert_eq!(mrb.task_prefix, src.task_prefix, "{stem}");
        assert!(from_bytecode.sources().is_none());
    }
}

fn widget_contexts() -> Vec<(&'static str, WidgetContext)> {
    let ok = WidgetContext {
        shell: "zsh".into(),
        cwd: "/work/app".into(),
        branch: "main".into(),
        duration_ms: 420,
        clock: "09:30".into(),
        ..WidgetContext::default()
    };
    let failed = WidgetContext {
        exit_code: 101,
        duration_ms: 12_345,
        jobs: 2,
        is_ssh: true,
        kubernetes: "kind-dev".into(),
        branch: "feature/\u{202e}login".into(),
        ..ok.clone()
    };
    vec![("ok", ok), ("failed-over-ssh", failed)]
}

#[test]
fn widget_fixtures_match_golden_behavior() {
    let mut out = String::new();
    for stem in WIDGETS {
        writeln!(out, "# {stem}.mr").expect("write");
        let widget = Widget::compile(&read_fixture(&format!("widgets/{stem}.mr")))
            .unwrap_or_else(|err| panic!("{stem}.mr: {err}"));
        for (label, ctx) in widget_contexts() {
            let segment = widget
                .render(&ctx)
                .unwrap_or_else(|err| panic!("{stem}.mr ({label}): {err}"));
            writeln!(out, "  {label}: {segment:?}").expect("write");
        }
    }
    golden("golden/widgets.txt", &out);
}

const DIAGNOSTIC_CASES: &[(&str, &str, i32)] = &[
    (
        "cargo build",
        "   Compiling app v0.1.0\n\
         warning: unused variable: `x`\n\
         \x20 --> src/lib.rs:4:9\n\
         error[E0308]: mismatched types\n\
         \x20 --> src/main.rs:3:7\n\
         note: required by a bound in `run`\n\
         error: could not compile `app` (bin \"app\") due to 1 previous error\n",
        101,
    ),
    (
        "GIT_TRACE=0 /usr/bin/git push",
        "To example.org:app.git\nfatal: the current branch has no upstream branch\n",
        128,
    ),
    ("ls", "README.md\nsrc\n", 0),
];

#[test]
fn diagnostic_fixtures_match_golden_behavior() {
    let mut out = String::new();
    for stem in PARSERS {
        writeln!(out, "# {stem}.mr").expect("write");
        let parser =
            DiagnosticParser::compile(stem, &read_fixture(&format!("diagnostics/{stem}.mr")))
                .unwrap_or_else(|err| panic!("{stem}.mr: {err}"));
        writeln!(out, "  commands: {:?}", parser.commands()).expect("write");
        for (command, text, exit_code) in DIAGNOSTIC_CASES {
            let output = CommandOutput::from_text(command, text, *exit_code);
            if !parser.matches_command(output.command_name()) {
                writeln!(out, "  $ {command}: not routed").expect("write");
                continue;
            }
            let report = parser
                .diagnose(&output)
                .unwrap_or_else(|err| panic!("{stem}.mr on {command}: {err}"));
            writeln!(
                out,
                "  $ {command}: dropped={} truncated={}",
                report.dropped, report.input_truncated
            )
            .expect("write");
            for diag in &report.diagnostics {
                writeln!(
                    out,
                    "    {} {:?} at={:?} code={:?}",
                    diag.severity,
                    diag.message,
                    diag.location(),
                    diag.code
                )
                .expect("write");
            }
        }
    }
    golden("golden/diagnostics.txt", &out);
}

// ---------------------------------------------------------------------------
// Upgrade directions: 0.4 interface versus the 1.0 interface
// ---------------------------------------------------------------------------

fn interface_0_4() -> String {
    read_fixture("history/zdeck-0.4.mr")
}

#[test]
fn legacy_sources_compile_on_both_interfaces_and_modern_ones_do_not_downgrade() {
    let old = interface_0_4();
    for (stem, legacy) in COMPLETERS {
        let source = read_fixture(&format!("completers/{stem}.mr"));
        let on_old = compile_against(&old, stem, &source, true);
        let on_new = compile_against(ZDECK_INTERFACE, stem, &source, true);
        assert!(on_new.is_ok(), "{stem}.mr must compile on 1.0: {on_new:?}");
        if *legacy {
            assert!(
                on_old.is_ok(),
                "{stem}.mr must still compile on 0.4: {on_old:?}"
            );
        } else {
            let err = on_old.expect_err("modern plugins use 1.0-only features");
            assert!(err.contains("script"), "{stem}.mr on 0.4: {err}");
        }
    }
}

#[test]
fn bytecode_built_against_0_4_must_be_recompiled() {
    // Source upgrades are free: the 0.4-era source loads and runs on 1.0.
    let source = read_fixture("completers/legacy_git.mr");
    assert!(load_source("legacy_git").audit().commands.is_some());

    // Bytecode is pinned to the exact interface it was compiled against.
    // `Candidate` gained `script` after 0.4, so the old image is rejected at
    // load time with a contract error instead of misbehaving at run time.
    let old_program =
        compile_against(&interface_0_4(), "legacy_git", &source, false).expect("compile on 0.4");
    let old_image = encode(&old_program);
    let err = LoadedPlugin::from_bytecode("legacy_git", &old_image, &fixture_policy())
        .expect_err("0.4 bytecode must not load on 1.0");
    assert!(
        matches!(err, PluginLoadError::Audit(AuditError::Contract(_))),
        "unexpected error: {err:?}"
    );
    assert!(err.to_string().contains("complete"), "{err}");
}

// ---------------------------------------------------------------------------
// Breaking-drift detection: the load-time verifier rejects contract changes
// ---------------------------------------------------------------------------

/// Applies one textual edit to the pinned completer contract.
fn mutated(from: &str, to: &str) -> String {
    assert!(
        bindings::CONTRACT_JSON.contains(from),
        "mutation anchor {from:?} not found"
    );
    bindings::CONTRACT_JSON.replacen(from, to, 1)
}

#[test]
fn load_time_verifier_rejects_each_class_of_breaking_change() {
    let programs: Vec<(&str, LoadedPlugin)> = COMPLETERS
        .iter()
        .map(|(stem, _)| (*stem, load_source(stem)))
        .collect();
    for (stem, plugin) in &programs {
        verify_contract_json(plugin.program(), bindings::CONTRACT_JSON)
            .unwrap_or_else(|err| panic!("{stem} fails the pinned contract: {err}"));
    }

    // (description, mutated contract, stems that must be rejected)
    let all = ["legacy_git", "legacy_wildcard", "modern_deploy"];
    let cases: Vec<(&str, String, Vec<&str>)> = vec![
        (
            "new Candidate field (source-compatible with a default, binary-breaking)",
            mutated(
                "script: Option<String> }",
                "script: Option<String>, icon: String }",
            ),
            all.to_vec(),
        ),
        (
            "new Kind variant",
            mutated("Value, Host }", "Value, Host, Command }"),
            all.to_vec(),
        ),
        (
            "renamed Context field",
            mutated("current: String", "prefix: String"),
            all.to_vec(),
        ),
        (
            "changed extern signature",
            mutated(
                "zdeck.git_branches\",\"signature\":\"(String) -> List<String>\"",
                "zdeck.git_branches\",\"signature\":\"(String, Int) -> List<String>\"",
            ),
            all.to_vec(),
        ),
        (
            "removed extern",
            mutated(
                "{\"name\":\"zdeck.env\",\"signature\":\"(String) -> Option<String>\",\"types\":{}},",
                "",
            ),
            all.to_vec(),
        ),
        (
            "optional constant made required",
            mutated(
                "{\"name\":\"COMMANDS\",\"optional\":true",
                "{\"name\":\"COMMANDS\",\"optional\":false",
            ),
            vec!["legacy_wildcard"],
        ),
        (
            "new optional constant (compatible)",
            mutated(
                "\"consts\":[",
                "\"consts\":[{\"name\":\"ICON\",\"optional\":true,\"type\":\"String\"},",
            ),
            Vec::new(),
        ),
        (
            "new host function (compatible)",
            mutated(
                "\"externs\":[",
                "\"externs\":[{\"name\":\"zdeck.clock\",\"signature\":\"() -> String\",\"types\":{}},",
            ),
            Vec::new(),
        ),
    ];
    for (what, contract, rejected) in cases {
        for (stem, plugin) in &programs {
            let result = verify_contract_json(plugin.program(), &contract);
            assert_eq!(
                result.is_err(),
                rejected.contains(stem),
                "{what}: {stem} -> {result:?}"
            );
        }
    }
}

#[test]
fn new_widget_context_fields_need_defaults() {
    // Widgets and parsers build host records in their own `test` blocks, so a
    // new record field without a default breaks their sources.
    let source = read_fixture("widgets/legacy_shell.mr");
    let anchor = "    memory: String,\n";
    assert!(
        WIDGET_INTERFACE.contains(anchor),
        "StatusContext anchor moved"
    );
    for (field, compiles) in [
        ("    battery: String,\n", false),
        ("    battery: String = \"\",\n", true),
    ] {
        let interface = WIDGET_INTERFACE.replacen(anchor, &format!("{anchor}{field}"), 1);
        let result = compile_against(&interface, WIDGET_MODULE, &source, true);
        assert_eq!(result.is_ok(), compiles, "{field:?}: {result:?}");
    }
}

#[test]
fn new_enum_variants_break_exhaustive_matches() {
    // `modern_rustc` matches every `Severity` variant without a wildcard arm.
    let source = read_fixture("diagnostics/modern_rustc.mr");
    let anchor = "    Note,\n}";
    assert!(
        DIAGNOSTIC_INTERFACE.contains(anchor),
        "Severity anchor moved"
    );
    let interface = DIAGNOSTIC_INTERFACE.replacen(anchor, "    Note,\n    Hint,\n}", 1);
    let err = compile_against(&interface, DIAGNOSTIC_MODULE, &source, false)
        .expect_err("a new variant must break an exhaustive match");
    assert!(err.contains("Hint"), "{err}");
    // A parser that never matches on the enum is unaffected.
    let minimal = read_fixture("diagnostics/legacy_fatal.mr");
    assert!(compile_against(&interface, DIAGNOSTIC_MODULE, &minimal, false).is_ok());
}
