//! `zdeck plugins` subcommands: `check`, `test`, `list`, and `iface`.
//!
//! Exposes Morrow's static typechecker, `export_reaches` capability audit,
//! canonical JSON diagnostics, and sandboxed `test`/`mock` runner directly from
//! the `zdeck` CLI.

use std::fmt::Write as _;
use std::fs;
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde::Serialize;
use zdeck_providers::plugin::{
    PluginConfig, PluginLoadError, PluginProvider, ZDECK_INTERFACE,
    check_plugin_source_with_origin, plugin_module_name, test_plugin_source_with_origin,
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
    /// Compile and execute sandboxed `test "..." { mock ... }` blocks in a `.mr` file.
    Test {
        /// Path to the `.mr` plugin file.
        path: PathBuf,
        /// Emit machine-readable JSON output.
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
        } => {
            let cfg = load_plugin_config(config_path.as_deref());
            run_test(path, *json, &cfg)
        }
        PluginsCommand::List { json, config_path } => {
            let cfg = load_plugin_config(config_path.as_deref());
            run_list(*json, &cfg)
        }
        PluginsCommand::Iface => {
            print!("{ZDECK_INTERFACE}");
            ExitCode::SUCCESS
        }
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

fn run_test(path: &Path, json: bool, cfg: &PluginConfig) -> ExitCode {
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
    match test_plugin_source_with_origin(&name, &source, Some(path), &cfg.limits) {
        Ok(run) => {
            if json {
                println!("{}", run.report.to_json());
            } else {
                let use_color = std::io::stdout().is_terminal() && !no_color_requested();
                let mut out = String::new();
                for case in &run.report.results {
                    let status = if case.passed { "pass" } else { "FAIL" };
                    let _ = writeln!(
                        out,
                        "  [{status}] {} (fuel: {}, peak mem: {} B)",
                        case.name, case.stats.fuel_used, case.stats.mem_peak
                    );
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
