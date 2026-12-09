//! `zdeck plugins` subcommands: `new`, `check`, `test`, `diff`, `list`, `trust`, and `iface`.
//!
//! Exposes Morrow's static typechecker, `export_reaches` capability audit,
//! `reach_diff` permission diffs, canonical JSON diagnostics, and sandboxed
//! unit/property-fuzz `test`/`mock` runner directly from the `zdeck` CLI, plus
//! a `new` scaffold that writes a working starter plugin.

use std::fmt::Write as _;
use std::fs;
use std::io::IsTerminal as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serialize;
use zdeck_core::TrustDecision;
use zdeck_providers::plugin::{
    FuzzOptions, PluginConfig, PluginLoadError, PluginProvider, REACH_DIFF_NOTE, TrustStore,
    ZDECK_INTERFACE, check_plugin_source_with_origin, diff_plugin_files, plugin_module_name,
    test_plugin_source_with_options,
};

use crate::config::{FileConfig, no_color_requested};

/// Exit status when plugin checking, capability auditing, or tests fail.
const CHECK_FAILURE: u8 = 1;

/// Parsed `zdeck plugins` subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginsCommand {
    /// Typecheck and statically audit a `.mr` plugin file.
    Check {
        /// Path to the `.mr` plugin file.
        path: PathBuf,
        /// Emit machine-readable JSON output.
        json: bool,
        /// Optional explicit config file path.
        config_path: Option<PathBuf>,
    },
    /// Compile and execute sandboxed `test "..." { mock ... }` unit and property blocks.
    Test {
        /// Path to the `.mr` plugin file.
        path: PathBuf,
        /// Emit machine-readable JSON output.
        json: bool,
        /// Optional explicit config file path.
        config_path: Option<PathBuf>,
        /// Property-test fuzzing budget (`sample` by default, `fuzz` with `--fuzz`).
        fuzz: FuzzOptions,
    },
    /// Compare static capability reachability between two plugin revisions or reach snapshots.
    Diff {
        /// Older `.mr`, `.mrb`, or `morrow reach --json` snapshot file.
        old: PathBuf,
        /// Newer `.mr`, `.mrb`, or `morrow reach --json` snapshot file.
        new: PathBuf,
        /// Exit non-zero if `new` widens host capabilities or changes an extern signature.
        fail_on_added: bool,
        /// Emit machine-readable JSON output (`ReachDiff::to_json`).
        json: bool,
        /// Optional explicit config file path.
        config_path: Option<PathBuf>,
    },
    /// List loaded plugins and load errors from the configured plugin directory.
    List {
        /// Emit machine-readable JSON output.
        json: bool,
        /// Optional explicit config file path.
        config_path: Option<PathBuf>,
    },
    /// Print the embedded `zdeck.mr` host interface module.
    Iface,
    /// Write a starter completer plugin that passes `check` and `test` as-is.
    New {
        /// Plugin name; also the file stem (`<name>.mr`).
        name: String,
        /// Output directory (defaults to the configured plugin directory).
        dir: Option<PathBuf>,
        /// Commands the plugin completes (defaults to `[name]`).
        commands: Vec<String>,
        /// Overwrite an existing file.
        force: bool,
        /// Optional explicit config file path.
        config_path: Option<PathBuf>,
    },
    /// Inspect or forget persisted repository plugin trust decisions.
    Trust {
        /// Action: `List` or `Forget`.
        action: TrustSubcommand,
    },
}

/// Action for `zdeck plugins trust`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustSubcommand {
    /// Print all persisted trust decisions.
    List {
        /// Emit JSON output.
        json: bool,
    },
    /// Remove persisted decisions matching `filter` (`None` removes all).
    Forget {
        /// Optional substring or hash prefix filter (`None` for `--all`).
        filter: Option<String>,
    },
}

/// Executes a `zdeck plugins` subcommand and returns the process exit code.
pub fn run(command: &PluginsCommand) -> ExitCode {
    match command {
        PluginsCommand::Check {
            path,
            json,
            config_path,
        } => {
            let cfg = load_plugin_config(config_path.as_deref());
            run_check(path, *json, &cfg)
        }
        PluginsCommand::Test {
            path,
            json,
            config_path,
            fuzz,
        } => {
            let cfg = load_plugin_config(config_path.as_deref());
            run_test(path, *json, &cfg, fuzz)
        }
        PluginsCommand::Diff {
            old,
            new,
            fail_on_added,
            json,
            config_path,
        } => {
            let cfg = load_plugin_config(config_path.as_deref());
            run_diff(old, new, *fail_on_added, *json, &cfg)
        }
        PluginsCommand::List { json, config_path } => {
            let cfg = load_plugin_config(config_path.as_deref());
            run_list(*json, &cfg)
        }
        PluginsCommand::Iface => {
            print!("{ZDECK_INTERFACE}");
            ExitCode::SUCCESS
        }
        PluginsCommand::New {
            name,
            dir,
            commands,
            force,
            config_path,
        } => {
            let cfg = load_plugin_config(config_path.as_deref());
            run_new(name, dir.as_deref(), commands, *force, &cfg)
        }
        PluginsCommand::Trust { action } => run_trust(action),
    }
}

#[derive(Serialize)]
struct TrustEntryJson {
    git_common_dir: String,
    rel_path: String,
    source_sha256: String,
    decision: &'static str,
}

fn run_trust(action: &TrustSubcommand) -> ExitCode {
    let mut store = TrustStore::open_default();
    match action {
        TrustSubcommand::List { json } => {
            let entries = store.list_persisted();
            if *json {
                let rows: Vec<TrustEntryJson> = entries
                    .into_iter()
                    .map(|(key, decision)| TrustEntryJson {
                        git_common_dir: key.git_common_dir,
                        rel_path: key.rel_path,
                        source_sha256: key.source_sha256,
                        decision: match decision {
                            TrustDecision::AllowAlways => "allow_always",
                            TrustDecision::AllowSession => "allow_session",
                            TrustDecision::Deny => "deny",
                        },
                    })
                    .collect();
                match serde_json::to_string_pretty(&rows) {
                    Ok(text) => println!("{text}"),
                    Err(err) => {
                        eprintln!("zdeck plugins trust: {err}");
                        return ExitCode::from(CHECK_FAILURE);
                    }
                }
            } else if entries.is_empty() {
                println!("no persisted repository plugin trust decisions");
            } else {
                for (key, decision) in entries {
                    let label = match decision {
                        TrustDecision::AllowAlways => "allow",
                        TrustDecision::AllowSession => "session",
                        TrustDecision::Deny => "deny",
                    };
                    let short = key.source_sha256.get(..12).unwrap_or(&key.source_sha256);
                    println!(
                        "{label:<6} {short}  {}  ({})",
                        key.rel_path, key.git_common_dir
                    );
                }
            }
            ExitCode::SUCCESS
        }
        TrustSubcommand::Forget { filter } => match store.forget(filter.as_deref()) {
            Ok(removed) => {
                println!("forgot {removed} trust decision(s)");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("zdeck plugins trust forget: {err}");
                ExitCode::from(CHECK_FAILURE)
            }
        },
    }
}

/// Longest accepted plugin name or command name, in bytes.
const MAX_NAME_LEN: usize = 64;

/// Checks that `name` is a clean plugin name: `[a-z][a-z0-9_-]*`, at most
/// [`MAX_NAME_LEN`] bytes, and not a reserved Morrow module name.
///
/// # Errors
///
/// Returns a message explaining why the name is rejected.
pub fn validate_plugin_name(name: &str) -> Result<(), String> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err("plugin name must not be empty".to_owned());
    };
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(format!(
            "plugin name '{name}' must be a plain name, not a path"
        ));
    }
    if name.len() > MAX_NAME_LEN {
        return Err(format!(
            "plugin name must be at most {MAX_NAME_LEN} characters"
        ));
    }
    let valid = first.is_ascii_lowercase()
        && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_' || ch == '-');
    if !valid {
        return Err(format!(
            "plugin name '{name}' must start with a lowercase letter and use only a-z, 0-9, '_' or '-'"
        ));
    }
    if name == "zdeck" || name == "std" {
        return Err(format!("plugin name '{name}' is reserved"));
    }
    Ok(())
}

/// Checks that `command` is safe to embed in a Morrow string literal and
/// looks like a command name: ASCII letters, digits, `.`, `_`, `+`, `:` or
/// `-`, not starting with `-`.
///
/// # Errors
///
/// Returns a message explaining why the command is rejected.
pub fn validate_command_name(command: &str) -> Result<(), String> {
    let allowed =
        |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | ':' | '-');
    if command.is_empty()
        || command.len() > MAX_NAME_LEN
        || command.starts_with('-')
        || !command.chars().all(allowed)
    {
        return Err(format!(
            "invalid command name '{command}' (use letters, digits, '.', '_', '+', ':' or '-')"
        ));
    }
    Ok(())
}

/// Renders the starter plugin for `name` completing `commands`.
///
/// `commands` must be non-empty and already validated.
#[must_use]
pub fn scaffold_plugin_source(name: &str, commands: &[String]) -> String {
    let command_list = commands
        .iter()
        .map(|cmd| format!("\"{cmd}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let first = commands.first().map_or(name, String::as_str);
    PLUGIN_TEMPLATE
        .replace("{{NAME}}", name)
        .replace("{{COMMANDS}}", &command_list)
        .replace("{{FIRST}}", first)
}

/// Starter plugin. `{{NAME}}`, `{{COMMANDS}}`, and `{{FIRST}}` are filled in by
/// [`scaffold_plugin_source`].
const PLUGIN_TEMPLATE: &str = r#"// {{NAME}}: a zdeck completer plugin written in Morrow.
//
// zdeck compiles this file, checks it against the host interface
// (`zdeck plugins iface` prints it), and calls `complete` while you type.
// The plugin runs sandboxed: it can only reach the host functions it calls,
// and `zdeck plugins check` lists them.

import zdeck

/// Commands this plugin completes. zdeck only runs `complete` when the
/// command line starts with one of these, so other commands never pay for it.
pub const COMMANDS: List<String> = [{{COMMANDS}}]

/// Subcommands with a short description shown in the menu.
fn subcommands() -> Map<String, String> {
    [
        "build": "compile the project",
        "help": "show help for a subcommand",
        "run": "run the project",
    ]
}

/// Flags offered when the current word starts with `-`.
fn flags() -> Map<String, String> {
    [
        "--help": "show help",
        "--verbose": "print more output",
    ]
}

/// Menu rows for every entry in `about` that starts with `prefix`.
fn rows(about: Map<String, String>, prefix: String, kind: zdeck.Kind) -> List<zdeck.Candidate> {
    about
        .keys()
        .filter(|name| name.starts_with(prefix))
        .map(|name| zdeck.Candidate(value: name, description: about.get(name), kind: kind))
}

/// Completion candidates for the current command line.
///
/// `ctx.words` holds the words before the cursor, `ctx.current` the word
/// being typed, and `ctx.cwd` the shell's working directory.
pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    if ctx.current.starts_with("-") {
        return rows(flags(), ctx.current, zdeck.Kind::Flag)
    }
    if ctx.words.len() == 1 {
        return rows(subcommands(), ctx.current, zdeck.Kind::Subcommand)
    }
    // Add more cases here, for example branch names from
    // `zdeck.git_branches(ctx.cwd)` with `zdeck.Kind::Branch`.
    []
}

// Tests run with `zdeck plugins test <file>`. Use `mock` to fake host calls,
// for example: `mock zdeck.git_branches = |cwd| ["main"]`.

fn at(words: List<String>, current: String) -> zdeck.Context {
    zdeck.Context(words: words, current: current, cwd: "/tmp")
}

fn values(rows: List<zdeck.Candidate>) -> List<String> {
    rows.map(|row| row.value)
}

test "subcommands complete from a prefix" {
    assert_eq(complete(at(["{{FIRST}}"], "b")) |> values, ["build"])
}

test "flags complete after a dash" {
    let out = complete(at(["{{FIRST}}", "build"], "--v"))
    assert_eq(out |> values, ["--verbose"])
    assert_eq(out[0].description, Some("print more output"))
}

test "later arguments get nothing yet" {
    assert_eq(complete(at(["{{FIRST}}", "build"], "x")), [])
}

// Parameterized property test: run with `zdeck plugins test --fuzz <file>`.
test "every returned candidate matches the typed prefix"(prefix: String) {
    let rows = complete(at(["{{FIRST}}"], prefix))
    assert(rows.all(|row| row.value.starts_with(prefix)))
}
"#;

fn run_new(
    name: &str,
    dir: Option<&Path>,
    commands: &[String],
    force: bool,
    cfg: &PluginConfig,
) -> ExitCode {
    if let Err(message) = validate_plugin_name(name) {
        eprintln!("zdeck: {message}");
        return ExitCode::from(CHECK_FAILURE);
    }
    let commands = if commands.is_empty() {
        vec![name.to_owned()]
    } else {
        commands.to_vec()
    };
    if let Some(message) = commands
        .iter()
        .find_map(|cmd| validate_command_name(cmd).err())
    {
        eprintln!("zdeck: {message}");
        return ExitCode::from(CHECK_FAILURE);
    }
    let Some(out_dir) = dir.map(Path::to_path_buf).or_else(|| cfg.dir.clone()) else {
        eprintln!("zdeck: no plugin directory configured; pass --dir <path>");
        return ExitCode::from(CHECK_FAILURE);
    };
    if let Err(err) = fs::create_dir_all(&out_dir) {
        eprintln!("zdeck: cannot create {}: {err}", out_dir.display());
        return ExitCode::from(CHECK_FAILURE);
    }
    let path = out_dir.join(format!("{name}.mr"));
    let source = scaffold_plugin_source(name, &commands);
    // `create_new` refuses an existing file atomically, without a stat race.
    let opened = if force {
        fs::File::create(&path)
    } else {
        fs::File::options().write(true).create_new(true).open(&path)
    };
    let written = match opened {
        Ok(mut file) => file.write_all(source.as_bytes()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            eprintln!(
                "zdeck: {} already exists; pass --force to overwrite it",
                path.display()
            );
            return ExitCode::from(CHECK_FAILURE);
        }
        Err(err) => Err(err),
    };
    if let Err(err) = written {
        eprintln!("zdeck: cannot write {}: {err}", path.display());
        return ExitCode::from(CHECK_FAILURE);
    }

    let shown = path.display();
    println!("created {shown}");
    println!("  completes: {}", commands.join(", "));
    println!();
    println!("Next steps:");
    println!("  Typecheck it and list the host functions it calls:");
    println!("    zdeck plugins check {shown}");
    println!("  Run its test blocks:");
    println!("    zdeck plugins test {shown}");
    match cfg.dir.as_deref() {
        Some(plugin_dir) if same_dir(plugin_dir, &out_dir) => {
            println!("  Confirm zdeck loads it:");
            println!("    zdeck plugins list");
        }
        Some(plugin_dir) => println!(
            "  zdeck loads plugins from {}; move the file there to use it.",
            plugin_dir.display()
        ),
        None => {}
    }
    ExitCode::SUCCESS
}

/// Returns `true` when `a` and `b` name the same directory.
fn same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn load_plugin_config(config_path: Option<&Path>) -> PluginConfig {
    let (file_cfg, _) = config_path.map_or_else(FileConfig::load_default, FileConfig::load_from);
    file_cfg.plugin_config()
}

fn run_check(path: &Path, json: bool, cfg: &PluginConfig) -> ExitCode {
    let source = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            let load_err = PluginLoadError::Io {
                path: path.to_path_buf(),
                message: err.to_string(),
            };
            print_load_error(&load_err, json);
            return ExitCode::from(CHECK_FAILURE);
        }
    };
    let name = plugin_module_name(path);
    match check_plugin_source_with_origin(&name, &source, Some(path), &cfg.policy, &cfg.limits) {
        Ok(audit) => {
            if json {
                println!("{}", audit.schema_json);
            } else {
                let caps = if audit.may_call.is_empty() {
                    String::from("(none)")
                } else {
                    audit.may_call.join(", ")
                };
                let cmds = audit
                    .commands
                    .as_deref()
                    .map_or_else(|| String::from("(all)"), |list| list.join(", "));
                println!("ok: {} ({})", path.display(), name);
                println!("  sha256:   {}", audit.sha256);
                println!("  commands: {cmds}");
                println!("  may_call: {caps}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            print_load_error(&err, json);
            ExitCode::from(CHECK_FAILURE)
        }
    }
}

fn run_test(path: &Path, json: bool, cfg: &PluginConfig, fuzz: &FuzzOptions) -> ExitCode {
    let source = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            let load_err = PluginLoadError::Io {
                path: path.to_path_buf(),
                message: err.to_string(),
            };
            print_load_error(&load_err, json);
            return ExitCode::from(CHECK_FAILURE);
        }
    };
    let name = plugin_module_name(path);
    match test_plugin_source_with_options(&name, &source, Some(path), &cfg.limits, fuzz) {
        Ok(run) => {
            if json {
                println!("{}", run.report.to_json());
            } else {
                let use_color = std::io::stdout().is_terminal() && !no_color_requested();
                let mut out = String::new();
                for case in &run.report.results {
                    let status = if case.passed { "pass" } else { "FAIL" };
                    if let Some(fuzz_report) = &case.fuzz {
                        let _ = writeln!(
                            out,
                            "  [{status}] {} ({} fuzz cases, seed {}, peak fuel: {}, peak mem: {} B)",
                            case.name,
                            fuzz_report.cases_run,
                            fuzz_report.seed,
                            case.stats.fuel_used,
                            case.stats.mem_peak,
                        );
                        if let Some(failure) = &fuzz_report.failure {
                            let _ = writeln!(
                                out,
                                "         counterexample (case {}, {} shrink steps): {}",
                                failure.case_index, failure.shrink_steps, failure.minimized_json,
                            );
                        }
                    } else {
                        let _ = writeln!(
                            out,
                            "  [{status}] {} (fuel: {}, peak mem: {} B)",
                            case.name, case.stats.fuel_used, case.stats.mem_peak
                        );
                    }
                    if let Some(trap) = &case.trap {
                        let rendered = run.render_trap(trap, use_color);
                        for line in rendered.lines() {
                            let _ = writeln!(out, "         {line}");
                        }
                    }
                }
                let _ = writeln!(
                    out,
                    "result: {} passed, {} failed",
                    run.report.passed, run.report.failed
                );
                print!("{out}");
            }
            if run.report.all_passed() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(CHECK_FAILURE)
            }
        }
        Err(err) => {
            print_load_error(&err, json);
            ExitCode::from(CHECK_FAILURE)
        }
    }
}

fn run_diff(
    old: &Path,
    new: &Path,
    fail_on_added: bool,
    json: bool,
    cfg: &PluginConfig,
) -> ExitCode {
    let diff = match diff_plugin_files(old, new, &cfg.limits) {
        Ok(diff) => diff,
        Err(err) => {
            print_load_error(&err, json);
            return ExitCode::from(CHECK_FAILURE);
        }
    };
    if json {
        println!("{}", diff.to_json());
    } else {
        let mut out = String::new();
        let _ = writeln!(out, "diff {} -> {}", old.display(), new.display());
        if diff.has_any_change() {
            for edge in &diff.added_edges {
                let _ = writeln!(out, "  + {} -> {}", edge.export, edge.extern_name);
            }
            for edge in &diff.removed_edges {
                let _ = writeln!(out, "  - {} -> {}", edge.export, edge.extern_name);
            }
            for change in &diff.signature_changes {
                let _ = writeln!(
                    out,
                    "  ~ {} signature changed: {} -> {}",
                    change.extern_name, change.old, change.new
                );
            }
        } else {
            let _ = writeln!(out, "  no capability changes");
        }
        let _ = writeln!(
            out,
            "widened: {} ({REACH_DIFF_NOTE})",
            if diff.widens() { "yes" } else { "no" }
        );
        print!("{out}");
    }
    if fail_on_added && diff.widens() {
        ExitCode::from(CHECK_FAILURE)
    } else {
        ExitCode::SUCCESS
    }
}

#[derive(Serialize)]
struct ListReport {
    enabled: bool,
    dir: Option<String>,
    plugins: Vec<ListedPlugin>,
    failures: Vec<ListedFailure>,
}

#[derive(Serialize)]
struct ListedPlugin {
    name: String,
    path: Option<String>,
    sha256: String,
    cached: bool,
    commands: Option<Vec<String>>,
    may_call: Vec<String>,
}

#[derive(Serialize)]
struct ListedFailure {
    path: String,
    error: String,
}

#[derive(Serialize)]
struct ErrorEnvelope {
    ok: bool,
    error: String,
}

fn run_list(json: bool, cfg: &PluginConfig) -> ExitCode {
    let provider = PluginProvider::from_config(cfg);
    if json {
        let report = ListReport {
            enabled: cfg.enabled,
            dir: cfg.dir.as_ref().map(|p| p.display().to_string()),
            plugins: provider
                .plugins()
                .iter()
                .map(|plugin| ListedPlugin {
                    name: plugin.name().to_owned(),
                    path: plugin.path().map(|p| p.display().to_string()),
                    sha256: plugin.audit().sha256.clone(),
                    cached: plugin.from_cache(),
                    commands: plugin.audit().commands.clone(),
                    may_call: plugin.audit().may_call.clone(),
                })
                .collect(),
            failures: provider
                .failures()
                .iter()
                .map(|failure| ListedFailure {
                    path: failure.path.display().to_string(),
                    error: failure.error.human_message(),
                })
                .collect(),
        };
        if let Ok(text) = serde_json::to_string_pretty(&report) {
            println!("{text}");
        }
        return if provider.failures().is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(CHECK_FAILURE)
        };
    }

    let dir_display = cfg
        .dir
        .as_ref()
        .map_or_else(|| String::from("(none)"), |p| p.display().to_string());
    if !cfg.enabled {
        println!("plugins: disabled (dir: {dir_display})");
        return ExitCode::SUCCESS;
    }
    println!("plugins dir: {dir_display}");
    if provider.is_empty() && provider.failures().is_empty() {
        println!("  (no .mr or .mrb plugins found)");
        return ExitCode::SUCCESS;
    }
    for plugin in provider.plugins() {
        let caps = if plugin.audit().may_call.is_empty() {
            String::from("pure")
        } else {
            plugin.audit().may_call.join(", ")
        };
        println!("  [ok]    {}  capabilities: {caps}", plugin.name());
    }
    for failure in provider.failures() {
        println!(
            "  [error] {}  {}",
            failure.path.display(),
            failure.error.human_message()
        );
    }
    if provider.failures().is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(CHECK_FAILURE)
    }
}

fn print_load_error(err: &PluginLoadError, json: bool) {
    if json {
        if let Some(diags_json) = err.diagnostics_json() {
            println!("{diags_json}");
        } else if let Ok(text) = serde_json::to_string(&ErrorEnvelope {
            ok: false,
            error: err.human_message(),
        }) {
            println!("{text}");
        }
    } else {
        let use_color = std::io::stderr().is_terminal() && !no_color_requested();
        eprintln!("{}", err.render_human(use_color));
    }
}
