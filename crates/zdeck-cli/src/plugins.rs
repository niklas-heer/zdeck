//! `zdeck plugins` subcommands: `new`, `check`, `test`, `try`, `diff`, `list`,
//! `trust`, `iface`, and the offline registry commands `browse`, `install`,
//! and `diagnose` ([`registry`]).
//!
//! Exposes Morrow's static typechecker, `export_reaches` capability audit,
//! `reach_diff` permission diffs, canonical JSON diagnostics, and sandboxed
//! unit/property-fuzz `test`/`mock` runner directly from the `zdeck` CLI, plus
//! a `new` scaffold that writes a working starter plugin and a `try` preview
//! that runs `complete` once against a deterministic mock host.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io::IsTerminal as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;

use serde::Serialize;
use zdeck_core::syntax::cursor_context;
use zdeck_core::{Candidate, CandidateKind, CursorContext, QuoteState, Suffix, TrustDecision};
use zdeck_providers::CancelToken;
use zdeck_providers::diagnostics::{DiagnosticParser, test_parser_run};
use zdeck_providers::plugin::{
    AuditError, Capability, CapabilityPolicy, FuzzOptions, HostError, LoadedPlugin, PluginConfig,
    PluginHost, PluginLimits, PluginLoadError, PluginProvider, PluginRunError, REACH_DIFF_NOTE,
    TrustStore, ZDECK_INTERFACE, check_plugin_source_with_origin, diff_plugin_files,
    plugin_module_name, test_plugin_source_with_options,
};
use zdeck_providers::plugin::{PluginTestRun, active_command, fs_safe};
use zdeck_providers::registry::ComponentKind;
use zdeck_providers::widgets::{Widget, test_widget_run};

use crate::config::{FileConfig, no_color_requested};
use crate::report;

mod registry;

pub use self::registry::{BrowseOptions, DiagnoseOptions, InstallOptions};

/// Exit status when plugin checking, capability auditing, or tests fail.
const CHECK_FAILURE: u8 = 1;

/// Parsed `zdeck plugins` subcommand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginsCommand {
    /// Typecheck and statically audit a `.mr` plugin file.
    Check {
        /// Path to the `.mr` plugin file.
        path: PathBuf,
        /// Kind to check as; `None` detects it from the file's export.
        kind: Option<ComponentKind>,
        /// Emit machine-readable JSON output.
        json: bool,
        /// Optional explicit config file path.
        config_path: Option<PathBuf>,
    },
    /// Compile and execute sandboxed `test "..." { mock ... }` unit and property blocks.
    Test {
        /// Path to the `.mr` plugin file.
        path: PathBuf,
        /// Kind to test as; `None` detects it from the file's export.
        kind: Option<ComponentKind>,
        /// Emit machine-readable JSON output.
        json: bool,
        /// Optional explicit config file path.
        config_path: Option<PathBuf>,
        /// Property-test fuzzing budget (`sample` by default, `fuzz` with `--fuzz`).
        fuzz: FuzzOptions,
    },
    /// Run `complete` once for a command line against a mock host and show the menu.
    Try(TryOptions),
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
    /// List or search the bundled offline registry, or preview one entry.
    Browse(BrowseOptions),
    /// Install a bundled registry entry after a capability preview and consent.
    Install(InstallOptions),
    /// Run sandboxed diagnostic parsers over command output read from stdin.
    Diagnose(DiagnoseOptions),
}

/// Options for `zdeck plugins try`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TryOptions {
    /// Path to the `.mr` or `.mrb` plugin file.
    pub path: PathBuf,
    /// Command line typed at the prompt.
    pub line: String,
    /// Cursor position in characters (defaults to the end of `line`).
    pub cursor: Option<usize>,
    /// Working directory string passed to the plugin (defaults to [`MOCK_CWD`]).
    pub cwd: Option<String>,
    /// Canned answers for host functions.
    pub mock: MockHostData,
    /// Emit machine-readable JSON output.
    pub json: bool,
    /// Optional explicit config file path.
    pub config_path: Option<PathBuf>,
}

/// Canned host answers for `zdeck plugins try`. `None` lists use the defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MockHostData {
    /// Answer for `zdeck.git_branches` (defaults to [`MOCK_BRANCHES`]).
    pub branches: Option<Vec<String>>,
    /// Answer for `zdeck.git_remotes` (defaults to [`MOCK_REMOTES`]).
    pub remotes: Option<Vec<String>>,
    /// Answer for `zdeck.ssh_hosts` (defaults to [`MOCK_SSH_HOSTS`]).
    pub ssh_hosts: Option<Vec<String>>,
    /// `NAME=VALUE` answers for `zdeck.env` (still filtered by `[plugins] allow_env`).
    pub env: Vec<(String, String)>,
    /// `NAME=PATH` fixtures: `zdeck.read_project_file(NAME)` returns the text at `PATH`.
    pub files: Vec<(String, PathBuf)>,
}

/// Working directory the preview reports to the plugin unless `--cwd` is given.
pub const MOCK_CWD: &str = "/mock/project";
/// Branches the mock host returns unless `--branch` is given.
pub const MOCK_BRANCHES: &[&str] = &["main", "develop", "feature/login"];
/// Remotes the mock host returns unless `--remote` is given.
pub const MOCK_REMOTES: &[&str] = &["origin", "upstream"];
/// SSH aliases the mock host returns unless `--ssh-host` is given.
pub const MOCK_SSH_HOSTS: &[&str] = &["devbox", "staging"];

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
            kind,
            json,
            config_path,
        } => {
            let cfg = load_plugin_config(config_path.as_deref());
            run_check(path, *kind, *json, &cfg)
        }
        PluginsCommand::Test {
            path,
            kind,
            json,
            config_path,
            fuzz,
        } => {
            let cfg = load_plugin_config(config_path.as_deref());
            run_test(path, *kind, *json, &cfg, fuzz)
        }
        PluginsCommand::Try(options) => {
            let cfg = load_plugin_config(options.config_path.as_deref());
            run_try(options, &cfg)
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
        PluginsCommand::Iface => report::write(ZDECK_INTERFACE),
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
        PluginsCommand::Browse(options) => {
            let cfg = load_plugin_config(options.config_path.as_deref());
            registry::run_browse(options, &cfg)
        }
        PluginsCommand::Install(options) => {
            let cfg = load_plugin_config(options.config_path.as_deref());
            registry::run_install(options, &cfg)
        }
        PluginsCommand::Diagnose(options) => {
            let cfg = load_plugin_config(options.config_path.as_deref());
            registry::run_diagnose(options, &cfg)
        }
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
                    Ok(text) => report::write(&format!("{text}\n")),
                    Err(err) => {
                        eprintln!("zdeck plugins trust: {err}");
                        ExitCode::from(CHECK_FAILURE)
                    }
                }
            } else if entries.is_empty() {
                report::write("no persisted repository plugin trust decisions\n")
            } else {
                let mut out = String::new();
                for (key, decision) in entries {
                    let label = match decision {
                        TrustDecision::AllowAlways => "allow",
                        TrustDecision::AllowSession => "session",
                        TrustDecision::Deny => "deny",
                    };
                    let short = key.source_sha256.get(..12).unwrap_or(&key.source_sha256);
                    let _ = writeln!(
                        out,
                        "{label:<6} {short}  {}  ({})",
                        key.rel_path, key.git_common_dir
                    );
                }
                report::write(&out)
            }
        }
        TrustSubcommand::Forget { filter } => match store.forget(filter.as_deref()) {
            Ok(removed) => report::write(&format!("forgot {removed} trust decision(s)\n")),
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
// Preview the menu for a typed line with `zdeck plugins try <file> --line '{{FIRST}} b'`.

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
    let project = write_morrow_project(&out_dir, &cfg.limits);
    let mut out = format!(
        "created {shown}\n\
         \x20 completes: {}\n\
         {project}\
         \n\
         Next steps:\n\
         \x20 Typecheck it and list the host functions it calls:\n\
         \x20   zdeck plugins check {shown}\n\
         \x20 Run its test blocks:\n\
         \x20   zdeck plugins test {shown}\n\
         \x20 Preview the menu for a command line (mock host, nothing runs):\n\
         \x20   zdeck plugins try {shown} --line '{} b'\n",
        commands.join(", "),
        commands.first().map_or(name, String::as_str)
    );
    match cfg.dir.as_deref() {
        Some(plugin_dir) if same_dir(plugin_dir, &out_dir) => {
            out.push_str("  Confirm zdeck loads it:\n    zdeck plugins list\n");
        }
        Some(plugin_dir) => {
            let _ = writeln!(
                out,
                "  zdeck loads plugins from {}; move the file there to use it.",
                plugin_dir.display()
            );
        }
        None => {}
    }
    report::write(&out)
}

/// Returns `true` when `a` and `b` name the same directory.
/// Folder in a plugin directory that holds a copy of the `zdeck` interface.
/// zdeck loads plugins only from the directory itself, never from this folder.
pub const INTERFACE_DIR: &str = "interface";

/// File name of a Morrow project manifest.
const MORROW_MANIFEST: &str = "morrow.toml";

/// The `morrow.toml` that `plugins new` writes into a plugin directory.
///
/// It binds `import zdeck` to `interface/zdeck.mr` and sets the
/// configured plugin limits, so `morrow check`, `morrow test` and the Morrow
/// language server treat the plugins like zdeck does.
#[must_use]
pub fn plugin_dir_manifest(limits: &PluginLimits) -> String {
    format!(
        "# Lets the morrow CLI and language server check, test and run the plugins\n\
         # in this folder without --lib flags. zdeck itself does not read this file.\n\
         # {INTERFACE_DIR}/zdeck.mr is zdeck's plugin interface. `zdeck plugins new`\n\
         # refreshes it, and so does `zdeck plugins iface > {INTERFACE_DIR}/zdeck.mr`.\n\
         \n\
         [libs]\n\
         zdeck = \"{INTERFACE_DIR}/zdeck.mr\"\n\
         \n\
         [limits]\n\
         fuel = {}\n\
         memory = {}\n\
         depth = {}\n",
        limits.vm.fuel, limits.vm.memory_bytes, limits.vm.call_depth
    )
}

/// Writes the `zdeck` interface into `dir/interface/` and, when `dir` has
/// none, a `morrow.toml` that points at it. Returns report lines; failures
/// only warn, because the plugin itself is already written.
fn write_morrow_project(dir: &Path, limits: &PluginLimits) -> String {
    let mut notes = String::new();
    let iface_dir = dir.join(INTERFACE_DIR);
    let iface = iface_dir.join("zdeck.mr");
    let previous = fs::read_to_string(&iface).ok();
    if previous.as_deref() != Some(ZDECK_INTERFACE) {
        let written =
            fs::create_dir_all(&iface_dir).and_then(|()| fs::write(&iface, ZDECK_INTERFACE));
        match written {
            Ok(()) => {
                let verb = if previous.is_some() {
                    "updated"
                } else {
                    "created"
                };
                let _ = writeln!(notes, "{verb} {}", iface.display());
            }
            Err(err) => {
                eprintln!("zdeck: cannot write {}: {err}", iface.display());
                return notes;
            }
        }
    }
    let manifest = dir.join(MORROW_MANIFEST);
    let wanted = plugin_dir_manifest(limits);
    match fs::File::options()
        .write(true)
        .create_new(true)
        .open(&manifest)
    {
        Ok(mut file) => match file.write_all(wanted.as_bytes()) {
            Ok(()) => {
                let _ = writeln!(
                    notes,
                    "created {} for the morrow CLI and editors",
                    manifest.display()
                );
            }
            Err(err) => eprintln!("zdeck: cannot write {}: {err}", manifest.display()),
        },
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let existing = fs::read_to_string(&manifest).unwrap_or_default();
            if !existing.contains(&format!("\"{INTERFACE_DIR}/zdeck.mr\"")) {
                let _ = writeln!(
                    notes,
                    "kept {}; add `zdeck = \"{INTERFACE_DIR}/zdeck.mr\"` under [libs] so editors find the interface",
                    manifest.display()
                );
            }
        }
        Err(err) => eprintln!("zdeck: cannot write {}: {err}", manifest.display()),
    }
    notes
}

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

/// Kind `source` is checked or tested as: `explicit` when given, else the
/// kind its export names, else a completer.
fn resolve_kind(explicit: Option<ComponentKind>, source: &str) -> ComponentKind {
    explicit
        .or_else(|| ComponentKind::detect(source))
        .unwrap_or(ComponentKind::Completer)
}

fn read_source(path: &Path, json: bool) -> Option<String> {
    match fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(err) => {
            let load_err = PluginLoadError::Io {
                path: path.to_path_buf(),
                message: err.to_string(),
            };
            print_load_error(&load_err, json);
            None
        }
    }
}

fn run_check(path: &Path, kind: Option<ComponentKind>, json: bool, cfg: &PluginConfig) -> ExitCode {
    let Some(source) = read_source(path, json) else {
        return ExitCode::from(CHECK_FAILURE);
    };
    match resolve_kind(kind, &source) {
        ComponentKind::Completer => check_completer(path, &source, json, cfg),
        pure => check_pure(path, &source, pure, json),
    }
}

fn check_completer(path: &Path, source: &str, json: bool, cfg: &PluginConfig) -> ExitCode {
    let name = plugin_module_name(path);
    match check_plugin_source_with_origin(&name, source, Some(path), &cfg.policy, &cfg.limits) {
        Ok(audit) => {
            if json {
                report::write(&format!("{}\n", audit.schema_json))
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
                report::write(&format!(
                    "ok: {} ({name})\n  sha256:   {}\n  commands: {cmds}\n  may_call: {caps}\n",
                    path.display(),
                    audit.sha256
                ))
            }
        }
        Err(err) => {
            print_load_error(&err, json);
            ExitCode::from(CHECK_FAILURE)
        }
    }
}

/// JSON report of `zdeck plugins check` for a widget or diagnostic parser.
#[derive(Serialize)]
struct PureCheckJson<'a> {
    ok: bool,
    kind: &'static str,
    name: &'a str,
    /// Declared `COMMANDS` of a diagnostic parser; `None` means every command.
    commands: Option<Vec<String>>,
}

/// Checks a widget or diagnostic parser. Both kinds are pure, so the report
/// has no capabilities; a parser also lists the commands it runs for.
fn check_pure(path: &Path, source: &str, kind: ComponentKind, json: bool) -> ExitCode {
    let name = plugin_module_name(path);
    let compiled = match kind {
        ComponentKind::DiagnosticParser => {
            DiagnosticParser::compile_from(&name, source, Some(path))
                .map(|parser| parser.commands().map(<[String]>::to_vec))
        }
        _ => Widget::compile_from(source, Some(path)).map(|_| None),
    };
    let commands = match compiled {
        Ok(commands) => commands,
        Err(message) => {
            print_error("check", &message, json);
            return ExitCode::from(CHECK_FAILURE);
        }
    };
    if json {
        let out = PureCheckJson {
            ok: true,
            kind: kind.label(),
            name: &name,
            commands,
        };
        return serde_json::to_string(&out).map_or_else(
            |err| {
                print_error("check", &err.to_string(), true);
                ExitCode::from(CHECK_FAILURE)
            },
            |text| report::write(&format!("{text}\n")),
        );
    }
    let mut out = format!("ok: {} ({name}, {})\n", path.display(), kind.label());
    if kind == ComponentKind::DiagnosticParser {
        let cmds = commands.map_or_else(|| String::from("(all)"), |list| list.join(", "));
        let _ = writeln!(out, "  commands: {cmds}");
    }
    out.push_str("  may_call: (none)\n");
    report::write(&out)
}

fn run_test(
    path: &Path,
    kind: Option<ComponentKind>,
    json: bool,
    cfg: &PluginConfig,
    fuzz: &FuzzOptions,
) -> ExitCode {
    let Some(source) = read_source(path, json) else {
        return ExitCode::from(CHECK_FAILURE);
    };
    let run = match resolve_kind(kind, &source) {
        ComponentKind::Completer => {
            let name = plugin_module_name(path);
            match test_plugin_source_with_options(&name, &source, Some(path), &cfg.limits, fuzz) {
                Ok(run) => run,
                Err(err) => {
                    print_load_error(&err, json);
                    return ExitCode::from(CHECK_FAILURE);
                }
            }
        }
        pure => {
            let run = if pure == ComponentKind::Widget {
                test_widget_run(&source, Some(path), fuzz)
            } else {
                test_parser_run(&source, Some(path), fuzz)
            };
            match run {
                Ok(run) => run,
                Err(message) => {
                    print_error("test", &message, json);
                    return ExitCode::from(CHECK_FAILURE);
                }
            }
        }
    };
    let written = if json {
        report::write(&format!("{}\n", run.report.to_json()))
    } else {
        report::write(&render_test_run(&run))
    };
    if run.report.all_passed() {
        written
    } else {
        ExitCode::from(CHECK_FAILURE)
    }
}

fn render_test_run(run: &PluginTestRun) -> String {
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
    out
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
    let written = if json {
        report::write(&format!("{}\n", diff.to_json()))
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
        report::write(&out)
    };
    if fail_on_added && diff.widens() {
        ExitCode::from(CHECK_FAILURE)
    } else {
        written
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
    let finish = |text: &str| {
        let written = report::write(text);
        if provider.failures().is_empty() {
            written
        } else {
            ExitCode::from(CHECK_FAILURE)
        }
    };
    if json {
        let listing = ListReport {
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
        let text = match serde_json::to_string_pretty(&listing) {
            Ok(text) => text,
            Err(err) => {
                eprintln!("zdeck plugins list: {err}");
                return ExitCode::from(CHECK_FAILURE);
            }
        };
        return finish(&format!("{text}\n"));
    }

    let dir_display = cfg
        .dir
        .as_ref()
        .map_or_else(|| String::from("(none)"), |p| p.display().to_string());
    if !cfg.enabled {
        return report::write(&format!("plugins: disabled (dir: {dir_display})\n"));
    }
    let mut out = format!("plugins dir: {dir_display}\n");
    if provider.is_empty() && provider.failures().is_empty() {
        out.push_str("  (no .mr or .mrb plugins found)\n");
    }
    for plugin in provider.plugins() {
        let caps = if plugin.audit().may_call.is_empty() {
            String::from("pure")
        } else {
            plugin.audit().may_call.join(", ")
        };
        let _ = writeln!(out, "  [ok]    {}  capabilities: {caps}", plugin.name());
    }
    for failure in provider.failures() {
        let _ = writeln!(
            out,
            "  [error] {}  {}",
            failure.path.display(),
            failure.error.human_message()
        );
    }
    finish(&out)
}

/// One host function call answered by [`MockHost`].
#[derive(Debug, Clone, Serialize)]
struct HostCallLog {
    /// The call as the plugin made it, for example `zdeck.git_branches("/mock/project")`.
    call: String,
    /// What the mock host answered.
    answer: String,
}

/// Deterministic [`PluginHost`] for `zdeck plugins try`.
///
/// It never runs `git`, never reads the environment, and never opens project
/// files: every answer comes from [`MockHostData`] or the documented defaults.
struct MockHost {
    branches: Vec<String>,
    remotes: Vec<String>,
    ssh_hosts: Vec<String>,
    env: Vec<(String, String)>,
    /// Fixture text keyed by the name the plugin passes to `read_project_file`.
    files: Vec<(String, String)>,
    calls: Mutex<Vec<HostCallLog>>,
}

/// Only the user supplies fixture paths. A plugin sees just the registered
/// name and cannot choose a path, follow a symlink, or block on a FIFO.
fn read_fixture(path: &Path) -> Option<String> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base = fs_safe::open_dir(dir)?;
    let name = path.file_name()?.to_str()?;
    let fs_safe::Probe::Found(file) = fs_safe::open_confined_regular(&base, &[name]) else {
        return None;
    };
    fs_safe::read_capped_text(&file, fs_safe::MAX_PROJECT_FILE_BYTES)
}

impl MockHost {
    /// Builds the mock host, reading every `--file` fixture up front.
    fn new(data: &MockHostData) -> Result<Self, String> {
        let defaults = |given: &Option<Vec<String>>, fallback: &[&str]| {
            given
                .clone()
                .unwrap_or_else(|| fallback.iter().map(|item| (*item).to_owned()).collect())
        };
        let mut files = Vec::with_capacity(data.files.len());
        for (name, path) in &data.files {
            let text = read_fixture(path).ok_or_else(|| {
                format!("cannot read fixture for --file {name}={}. Use a regular UTF-8 file up to 128 KiB.", path.display())
            })?;
            files.push((name.clone(), text));
        }
        Ok(Self {
            branches: defaults(&data.branches, MOCK_BRANCHES),
            remotes: defaults(&data.remotes, MOCK_REMOTES),
            ssh_hosts: defaults(&data.ssh_hosts, MOCK_SSH_HOSTS),
            env: data.env.clone(),
            files,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn record(&self, call: String, answer: String) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(HostCallLog { call, answer });
        }
    }

    fn take_calls(&self) -> Vec<HostCallLog> {
        self.calls
            .lock()
            .map(|mut calls| std::mem::take(&mut *calls))
            .unwrap_or_default()
    }

    fn file(&self, name: &str) -> Option<&str> {
        self.files
            .iter()
            .find(|(fixture, _)| fixture == name)
            .map(|(_, text)| text.as_str())
    }
}

impl PluginHost for MockHost {
    fn git_branches(&self, cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        self.record(
            format!("zdeck.git_branches({cwd:?})"),
            format!("{:?}", self.branches),
        );
        Ok(self.branches.clone())
    }

    fn git_remotes(&self, cwd: &str, _cancel: &CancelToken) -> Result<Vec<String>, HostError> {
        self.record(
            format!("zdeck.git_remotes({cwd:?})"),
            format!("{:?}", self.remotes),
        );
        Ok(self.remotes.clone())
    }

    fn env(&self, name: &str) -> Option<String> {
        let value = self
            .env
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone());
        let answer = value.as_ref().map_or_else(
            || format!("None (pass --env {name}=VALUE)"),
            |value| format!("Some({value:?})"),
        );
        self.record(format!("zdeck.env({name:?})"), answer);
        value
    }

    fn read_project_file(
        &self,
        _host_cwd: &str,
        name: &str,
        _cancel: &CancelToken,
    ) -> Option<String> {
        let text = self.file(name).map(str::to_owned);
        let answer = text.as_ref().map_or_else(
            || format!("None (pass --file {name}=PATH)"),
            |text| format!("Some(<{} bytes>)", text.len()),
        );
        self.record(format!("zdeck.read_project_file({name:?})"), answer);
        text
    }

    fn project_file_depth(
        &self,
        _host_cwd: &str,
        name: &str,
        _cancel: &CancelToken,
    ) -> Option<usize> {
        self.file(name).map(|_| 0)
    }

    fn ssh_hosts(&self, _cancel: &CancelToken) -> Vec<String> {
        self.record(
            "zdeck.ssh_hosts()".to_owned(),
            format!("{:?}", self.ssh_hosts),
        );
        self.ssh_hosts.clone()
    }
}

#[derive(Serialize)]
struct TryReport {
    ok: bool,
    plugin: String,
    path: String,
    line: String,
    cursor: usize,
    cwd: String,
    host: &'static str,
    context: TryContext,
    commands: Option<Vec<String>>,
    routed: bool,
    candidates: Vec<TryRow>,
    host_calls: Vec<HostCallLog>,
    stats: TryStats,
    notes: Vec<String>,
}

#[derive(Serialize)]
struct TryContext {
    command: Option<String>,
    words: Vec<String>,
    current: String,
    quote: &'static str,
}

#[derive(Serialize)]
struct TryRow {
    /// Value as the plugin returned it (what the menu shows).
    value: String,
    /// Shell-escaped value zdeck inserts.
    insert: String,
    description: Option<String>,
    kind: &'static str,
    weight: Option<u32>,
    /// The whole command line after accepting this candidate.
    line_after: String,
}

#[derive(Serialize)]
struct TryStats {
    fuel_used: u64,
    mem_peak: u64,
    slices: u64,
    host_calls: u64,
}

fn run_try(options: &TryOptions, cfg: &PluginConfig) -> ExitCode {
    let json = options.json;
    let fail = |message: String| {
        print_error("try", &message, json);
        ExitCode::from(CHECK_FAILURE)
    };
    let char_count = options.line.chars().count();
    let cursor = options.cursor.unwrap_or(char_count);
    if cursor > char_count {
        return fail(format!(
            "--cursor {cursor} is past the end of the line ({char_count} characters)"
        ));
    }
    let byte_cursor = options
        .line
        .char_indices()
        .nth(cursor)
        .map_or(options.line.len(), |(idx, _)| idx);
    let host = match MockHost::new(&options.mock) {
        Ok(host) => host,
        Err(message) => return fail(message),
    };
    let plugin = match LoadedPlugin::from_file(&options.path, &cfg.policy, &cfg.limits) {
        Ok(plugin) => plugin,
        Err(err) => {
            print_load_error(&err, json);
            return ExitCode::from(CHECK_FAILURE);
        }
    };
    let cwd = options.cwd.as_deref().unwrap_or(MOCK_CWD);
    let ctx = cursor_context(&options.line, byte_cursor);
    let active = active_command(&ctx);
    let routed = plugin.matches_command(active);

    let mut notes = preflight_notes(&plugin, active, &options.mock, cfg);

    let outcome = match plugin.run_complete(
        &ctx,
        cwd,
        &host,
        &cfg.policy,
        &cfg.limits,
        &CancelToken::new(),
    ) {
        Ok(outcome) => outcome,
        Err(err) => {
            print_run_error(&err, &plugin, &host.take_calls(), json);
            return ExitCode::from(CHECK_FAILURE);
        }
    };
    let host_calls = host.take_calls();
    if outcome.candidates.len() >= cfg.limits.max_candidates {
        notes.push(format!(
            "output was capped at {} candidates ([plugins] max_candidates)",
            cfg.limits.max_candidates
        ));
    }
    let candidates: Vec<TryRow> = outcome
        .candidates
        .iter()
        .map(|candidate| try_row(&options.line, &ctx, candidate))
        .collect();
    let preview = TryReport {
        ok: true,
        plugin: plugin.name().to_owned(),
        path: options.path.display().to_string(),
        line: options.line.clone(),
        cursor,
        cwd: cwd.to_owned(),
        host: "mock",
        context: TryContext {
            command: active.map(str::to_owned),
            words: ctx.words.get(..ctx.word_index).unwrap_or_default().to_vec(),
            current: ctx.current_word.clone(),
            quote: quote_label(ctx.in_quotes),
        },
        commands: plugin.commands().map(<[String]>::to_vec),
        routed,
        candidates,
        host_calls,
        stats: TryStats {
            fuel_used: outcome.stats.fuel_used,
            mem_peak: outcome.stats.mem_peak,
            slices: outcome.slices,
            host_calls: outcome.host_calls,
        },
        notes,
    };
    if json {
        match serde_json::to_string_pretty(&preview) {
            Ok(text) => report::write(&format!("{text}\n")),
            Err(err) => fail(err.to_string()),
        }
    } else {
        report::write(&render_try_report(&preview))
    }
}

/// Warnings known before the plugin runs: routing misses and ignored `--env`.
fn preflight_notes(
    plugin: &LoadedPlugin,
    active: Option<&str>,
    mock: &MockHostData,
    cfg: &PluginConfig,
) -> Vec<String> {
    let mut notes = Vec::new();
    if !plugin.matches_command(active) {
        let listed = plugin.commands().unwrap_or_default().join(", ");
        notes.push(format!(
            "zdeck would not run this plugin here: the command is {} but COMMANDS lists {listed}",
            active.map_or_else(|| "missing".to_owned(), |cmd| format!("`{cmd}`")),
        ));
    }
    for (name, _) in &mock.env {
        if !cfg.policy.permits_env(name) {
            notes.push(format!(
                "--env {name} has no effect: add \"{name}\" to [plugins] allow_env to let plugins read it"
            ));
        }
    }
    notes
}

/// One preview row for `candidate`, including the line after accepting it.
fn try_row(line: &str, ctx: &CursorContext, candidate: &Candidate) -> TryRow {
    TryRow {
        value: candidate.display.clone(),
        insert: candidate.value.clone(),
        description: candidate.description.clone(),
        kind: kind_label(candidate.kind),
        weight: candidate.weight,
        line_after: line_after_accept(line, ctx, &candidate.value, candidate.suffix),
    }
}

const fn quote_label(quote: QuoteState) -> &'static str {
    match quote {
        QuoteState::None => "none",
        QuoteState::Single => "single",
        QuoteState::Double => "double",
        QuoteState::AnsiC => "ansi-c",
    }
}

/// Renders the human `zdeck plugins try` report.
fn render_try_report(report: &TryReport) -> String {
    let mut out = String::new();
    let ctx = &report.context;
    let _ = writeln!(out, "plugin:  {} ({})", report.plugin, report.path);
    let _ = writeln!(
        out,
        "line:    {:?} (cursor {}, cwd {}, mock host)",
        report.line, report.cursor, report.cwd
    );
    let _ = writeln!(
        out,
        "context: words {:?}, current {:?}",
        ctx.words, ctx.current
    );
    let _ = writeln!(out);
    if report.candidates.is_empty() {
        let _ = writeln!(out, "  (no candidates)");
    } else {
        let value_width = report
            .candidates
            .iter()
            .map(|row| row.value.chars().count())
            .max()
            .unwrap_or(0);
        let desc_width = report
            .candidates
            .iter()
            .map(|row| row.description.as_deref().map_or(0, |d| d.chars().count()))
            .max()
            .unwrap_or(0);
        for row in &report.candidates {
            let _ = write!(out, "  {:<value_width$}  ", row.value);
            if desc_width > 0 {
                let desc = row.description.as_deref().unwrap_or("");
                let _ = write!(out, "{desc:<desc_width$}  ");
            }
            let _ = writeln!(out, "{:<10}  -> {:?}", row.kind, row.line_after);
        }
    }
    let _ = writeln!(out);
    let count = report.candidates.len();
    let _ = writeln!(
        out,
        "{count} candidate{} · fuel {} · peak mem {} B · {} host call{}",
        if count == 1 { "" } else { "s" },
        report.stats.fuel_used,
        report.stats.mem_peak,
        report.stats.host_calls,
        if report.stats.host_calls == 1 {
            ""
        } else {
            "s"
        },
    );
    if !report.host_calls.is_empty() {
        let _ = writeln!(out, "host calls (mock answers):");
        for call in &report.host_calls {
            let _ = writeln!(out, "  {} -> {}", call.call, call.answer);
        }
    }
    for note in &report.notes {
        let _ = writeln!(out, "note: {note}");
    }
    // Metadata such as paths and COMMANDS can include terminal escapes.
    out.retain(|c| c == '\n' || (!c.is_control() && !zdeck_core::output::is_invisible(c)));
    out
}

/// Prints a trap or call failure from `complete`, with the host calls made before it.
fn print_run_error(err: &PluginRunError, plugin: &LoadedPlugin, calls: &[HostCallLog], json: bool) {
    if json {
        print_error("try", &err.to_string(), true);
        return;
    }
    let use_color = std::io::stderr().is_terminal() && !no_color_requested();
    eprintln!("{}", err.render_human(plugin.sources(), use_color));
    for call in calls {
        eprintln!(
            "  host call before the error: {} -> {}",
            call.call, call.answer
        );
    }
}

fn print_error(subcommand: &str, message: &str, json: bool) {
    if json {
        if let Ok(text) = serde_json::to_string(&ErrorEnvelope {
            ok: false,
            error: message.to_owned(),
        }) {
            // The caller reports a failure either way.
            let _ = report::write(&format!("{text}\n"));
        }
    } else {
        eprintln!("zdeck plugins {subcommand}: {message}");
    }
}

/// Short label for the candidate kinds a plugin can return.
const fn kind_label(kind: CandidateKind) -> &'static str {
    match kind {
        CandidateKind::Subcommand => "subcommand",
        CandidateKind::Flag => "flag",
        CandidateKind::Branch => "branch",
        CandidateKind::File => "file",
        CandidateKind::Directory => "directory",
        _ => "value",
    }
}

/// The command line after accepting a candidate whose shell-escaped value is
/// `value`, replacing the word under the cursor like the interactive menu does.
fn line_after_accept(line: &str, ctx: &CursorContext, value: &str, suffix: Suffix) -> String {
    let replacement = zdeck_core::deck::completion_insert(ctx.in_quotes, value, suffix);
    let before = line.get(..ctx.replace_span.start).unwrap_or(line);
    let after = line.get(ctx.replace_span.end..).unwrap_or("");
    format!("{before}{replacement}{after}")
}

fn print_load_error(err: &PluginLoadError, json: bool) {
    if json {
        if let Some(diags_json) = err.diagnostics_json() {
            // The caller reports a failure either way.
            let _ = report::write(&format!("{diags_json}\n"));
        } else if let Ok(text) = serde_json::to_string(&ErrorEnvelope {
            ok: false,
            error: err.human_message(),
        }) {
            // The caller reports a failure either way.
            let _ = report::write(&format!("{text}\n"));
        }
    } else {
        let use_color = std::io::stderr().is_terminal() && !no_color_requested();
        eprintln!("{}", err.render_human(use_color));
        if let Some(hint) = capability_hint(err) {
            eprintln!("{hint}");
        }
    }
}

/// Suggests the config change that permits host capabilities a plugin was
/// refused, or `None` when the error is not a fixable capability denial.
fn capability_hint(err: &PluginLoadError) -> Option<String> {
    let PluginLoadError::Audit(AuditError::DisallowedCapabilities { denied }) = err else {
        return None;
    };
    let refused: BTreeSet<Capability> = denied
        .iter()
        .filter_map(|name| Capability::from_name(name))
        .collect();
    if refused.is_empty() {
        return None;
    }
    // `allow_capabilities` replaces the defaults, so the example keeps them.
    let mut example = CapabilityPolicy::default().allowed;
    example.extend(refused.iter().copied());
    let quoted = |caps: &BTreeSet<Capability>| {
        caps.iter()
            .map(|cap| format!("\"{}\"", cap.short_name()))
            .collect::<Vec<_>>()
            .join(", ")
    };
    Some(format!(
        "hint: [plugins] allow_capabilities does not include {}. The list replaces the defaults, for example:\n  [plugins]\n  allow_capabilities = [{}]",
        quoted(&refused),
        quoted(&example),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(line: &str, value: &str, suffix: Suffix) -> String {
        let ctx = cursor_context(line, line.len());
        line_after_accept(line, &ctx, value, suffix)
    }

    #[test]
    fn unquoted_word_is_replaced_with_value_and_suffix() {
        assert_eq!(
            after("git checkout ma", "main", Suffix::Space),
            "git checkout main "
        );
        assert_eq!(after("ls sr", "src/", Suffix::None), "ls src/");
        assert_eq!(after("x --fl", "--flag", Suffix::Equals), "x --flag=");
    }

    #[test]
    fn open_quotes_are_closed_and_escapes_rewritten() {
        assert_eq!(
            after("git checkout 'my", "my\\ branch", Suffix::Space),
            "git checkout 'my branch' "
        );
        assert_eq!(after("echo \"a", "a\\$b", Suffix::Space), "echo \"a\\$b\" ");
        assert_eq!(
            after("echo 'i", "it\\'s", Suffix::Space),
            "echo 'it'\\''s' "
        );
    }

    #[test]
    fn active_command_uses_the_first_word_before_the_cursor() {
        let ctx = cursor_context("FOO=1 deploy b", 14);
        assert_eq!(active_command(&ctx), Some("deploy"));
    }

    #[test]
    fn capability_hint_keeps_defaults_and_adds_refused() {
        let err = PluginLoadError::Audit(AuditError::DisallowedCapabilities {
            denied: vec!["zdeck.read_project_file".to_owned()],
        });
        let hint = capability_hint(&err).unwrap_or_default();
        assert!(hint.contains("\"read_project_file\""), "{hint}");
        assert!(hint.contains("\"git_branches\""), "{hint}");
        let unknown = PluginLoadError::Audit(AuditError::DisallowedCapabilities {
            denied: vec!["other.thing".to_owned()],
        });
        assert_eq!(capability_hint(&unknown), None);
    }
}
