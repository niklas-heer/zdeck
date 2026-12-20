//! Command-line entrypoint for `zdeck`.

mod completions;
mod config;
mod config_write;
mod daily;
mod jobs;
mod recovery;
// `doctor::run_doctor` scans `std::env::args` itself; the CLI parses arguments up front
// and calls `run_doctor_with_args`, leaving that wrapper unused in this binary.
#[allow(dead_code)]
mod doctor;
mod editor;
mod history;
mod history_store;
mod inspect;
mod plugins;
mod problems;
mod project;
mod reactor;
mod report;
mod settings;
mod shell;
mod snapshots;
mod statusbar;
mod terminal;
mod theme_watch;
mod tour;
mod workflows;

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use reactor::Options;
use shell::{ShellFlag, parse_shell_value};
use zdeck_providers::registry::ComponentKind;
use zdeck_shell::ShellKind;
use zdeck_shell::script::BOOTSTRAP_GUARD_ENV;
use zdeck_tui::theme::ThemeError;

/// Usage text printed by `zdeck --help`.
const USAGE: &str = "\
zdeck - one install for Bash and Zsh

Usage:
  zdeck [options]             Start an interactive Bash or Zsh session
  zdeck daily [status|preview|enable|disable|pause|resume|restore] [--shell bash|zsh]
                              Guide or manage automatic startup in local terminals
  zdeck jobs <run|list|logs|stop|clear> [options]
  zdeck config <check|backup|restore|migrate> [options]
  zdeck ask <question>        Match a request to commands with the offline model
  zdeck output clear          Delete saved output snapshots
  zdeck history [status|clear|forget <command>]
                              Inspect or delete saved zdeck history
  zdeck doctor [--json] [--shell <auto|zsh|bash|path>] [--config <path>]
                              Check the environment and optional integrations
  zdeck plugins <check|test|diff|list|trust|iface> [options]
                              Check, test/fuzz, diff capabilities, list, or manage plugin trust
  zdeck plugins <check|test> <file> [--kind completer|widget|diagnostics]
                              Check or test a completer, widget, or diagnostic parser
  zdeck plugins editor [--dir <path>] [--kind <kind>]
                              Let editors and the morrow CLI resolve `import zdeck` in plugin folders
  zdeck plugins new <name> [--dir <path>] [--commands <a,b>] [--force]
                              Write a starter completer plugin that passes check and test
  zdeck plugins try <file> --line <text> [--cursor <n>] [--json]
                              Preview a plugin's menu for a typed line with a mock host
  zdeck plugins browse [<name>|<search>] [--json]
                              List the bundled offline registry or preview one entry
  zdeck plugins install <name> [--yes] [--root <dir>]
                              Install a registry entry after a capability preview
  zdeck plugins diagnose [<parser>] [--command <line>] [--exit-code <n>] [--json]
                              Find problems in command output piped into stdin
  zdeck workflow <list|show|fill|save|set|forget> [options]
                              Keep named commands with safely quoted {parameters}
  zdeck session <list|show|save|update|pin|unpin|note|unnote|forget|resume> [options]
                              Save a project's directory, draft and pins, then resume it
  zdeck project [--json]      Show this project's setup steps, tools, Git state and tasks
  zdeck widgets check <file>  Preview a status widget with sample data
  zdeck widgets iface         Print the Morrow status widget interface
  zdeck setup [--config <path>]
                              Walk through shell, appearance and history choices
  zdeck settings              Edit themes, keys, abbreviations and the status bar
  zdeck themes                List color themes with swatches (plain names when piped)
  zdeck tour                  Practice the time-saving keys on sample data (nothing runs)
  zdeck completions <bash|zsh|fish>
                              Print a shell completion script for the zdeck command
  zdeck version               Print the version
  zdeck help [<command>]      Print this help, or the help of one command

Options:
  -l, --login                 Start the selected shell as a login shell
      --private               Skip saved history and recent output for this session
      --native                Run the plain shell with no zdeck hooks (raw passthrough)
      --theme <name|path>     Use a built-in theme or a TOML theme file for this session
      --shell <auto|zsh|bash|path>
                              Host this shell (auto checks $SHELL, then PATH)
      --zsh <path>            Use this Zsh executable instead of `zsh` from PATH
      --bash <path>           Host Bash from this executable
      --config <path>         Read this config file instead of the default
  -V, --version               Print the version
  -h, --help                  Print this help

Examples:
  zdeck tour                  Learn Alt-T, Alt-O, Ctrl-R @failed, and F1 in two minutes
  zdeck settings              Pick a theme with a live preview and save it
  zdeck --theme tokyo-night   Try a built-in theme without editing the config
  zdeck --theme ./mine.toml   Use a custom theme file
  zdeck doctor --json         Print a machine-readable environment report

Config lives in $XDG_CONFIG_HOME/zdeck/config.toml (default ~/.config/zdeck/config.toml).
The default theme, auto, follows Omarchy's colors.toml when present, else your terminal.
Press F4 to find actions. Press F2 to preview themes and Tab to move the status bar. Set NO_COLOR to turn colors off.
";

/// Exit status for command-line usage errors.
const USAGE_ERROR: u8 = 2;

/// Parsed top-level command.
#[derive(Debug, PartialEq, Eq)]
enum Command {
    /// Interactive (or `--native`) session.
    Run(Options),
    /// Manage saved runs.
    History(history::Command),
    Daily(Vec<String>),
    /// Session started by the daily block of a startup file.
    DailyStart {
        /// Shell family whose startup file holds the block.
        kind: ShellKind,
        /// Shell that is running the startup file.
        invoking: Option<PathBuf>,
    },
    Jobs(Vec<String>),
    Recovery(Vec<String>),
    Ask(String),
    ClearOutput,
    /// Environment diagnostics.
    Doctor {
        /// Emit JSON instead of a text table.
        json: bool,
        /// Shell to check instead of the configured one.
        shell: Option<ShellFlag>,
        /// Config file to check instead of the default.
        config_path: Option<PathBuf>,
    },
    /// Print a shell completion script.
    Completions(completions::CompletionShell),
    /// List the built-in themes.
    Themes,
    /// Guided setup for a new or existing configuration.
    Setup(Option<PathBuf>),
    /// Interactive settings screen.
    Settings {
        /// Config file to edit instead of the default.
        config_path: Option<PathBuf>,
    },
    /// Sandboxed Morrow plugin management (`check`, `test`, `list`, `iface`).
    Plugins(plugins::PluginsCommand),
    /// Preview a status widget, or print the interface.
    Widgets(Option<PathBuf>),
    /// Interactive keyboard tutorial on sample data.
    Tour,
    /// Read-only project overview.
    Project {
        /// Emit JSON instead of text.
        json: bool,
    },
    /// Saved named workflows.
    Workflow(workflows::WorkflowCommand),
    /// Saved project sessions.
    Session(workflows::SessionCommand),
    /// Print the version.
    Version,
    /// Print usage help.
    Help,
    /// Print the help of one command.
    HelpFor(completions::Topic),
}

fn ask(question: &str) -> ExitCode {
    let rows = zdeck_core::assistant::suggest(question);
    if rows.is_empty() {
        eprintln!("No confident local match. Try describing the task in different words.");
        return ExitCode::FAILURE;
    }
    let mut out = String::new();
    for row in rows {
        let _ = writeln!(
            out,
            "{}  {}",
            row.command,
            row.description.as_deref().unwrap_or_default()
        );
    }
    report::write(&out)
}

fn command_result(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("zdeck: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Converts the arguments to text.
///
/// # Errors
/// Names the first argument that is not valid UTF-8.
fn text_args(args: impl Iterator<Item = OsString>) -> Result<Vec<String>, String> {
    args.map(|arg| {
        arg.into_string().map_err(|arg| {
            format!(
                "argument {} is not valid UTF-8",
                arg.display().to_string().escape_debug()
            )
        })
    })
    .collect()
}

/// Explains why a session may not start while a shell is still starting.
///
/// A session sets [`BOOTSTRAP_GUARD_ENV`] for the shell it hosts, and that shell
/// unsets it once the user's startup files have run. If one of those files runs
/// `zdeck` without the checks of the daily block, every session would start
/// another one.
fn startup_recursion(guard: Option<&OsString>) -> Option<&'static str> {
    guard.filter(|value| !value.is_empty()).map(|_| {
        "zdeck: not starting a session: a shell startup file ran zdeck while zdeck was starting that shell\n\
         Remove the plain `zdeck` command from that file. `zdeck daily status` shows it, and\n\
         `zdeck daily enable` adds a startup block that is safe to keep there.\n\
         If no shell is starting, run `unset ZDECK_BOOTSTRAP_GUARD` and try again."
    })
}

/// Runs `start`, which opens an interactive session, unless a session is already
/// starting the shell that asked for it.
fn start_session(start: impl FnOnce() -> ExitCode) -> ExitCode {
    let guard = std::env::var_os(BOOTSTRAP_GUARD_ENV);
    if let Some(message) = startup_recursion(guard.as_ref()) {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }
    start()
}

/// Starts a session for the options of a plain `zdeck` command.
///
/// `first_run` offers the guided setup before the first session.
fn run_session(options: &Options, first_run: bool) -> ExitCode {
    if let Err(message) = check_theme(options.theme.as_deref()) {
        eprintln!("zdeck: {message}");
        return ExitCode::from(USAGE_ERROR);
    }
    if first_run && let Some(exit) = settings::first_run() {
        return exit;
    }
    reactor::run_interactive(options)
}

/// Starts the session requested by the daily block in a startup file of `kind`.
fn run_daily_start(kind: ShellKind, invoking: Option<&Path>) -> ExitCode {
    let (file_config, _) = config::FileConfig::load_default();
    let env_shell = std::env::var("SHELL").ok();
    let Some(path) = shell::daily_shell(
        kind,
        file_config.shell.as_deref(),
        invoking,
        env_shell.as_deref(),
        &shell::SystemHost::from_env(),
    ) else {
        eprintln!(
            "zdeck: cannot find an executable `{kind}` on an absolute PATH for daily startup"
        );
        return ExitCode::FAILURE;
    };
    reactor::run_daily(&Options {
        shell: Some(match kind {
            ShellKind::Bash => ShellFlag::Bash(path),
            ShellKind::Zsh => ShellFlag::Zsh(path),
        }),
        ..Options::default()
    })
}

/// Prints the list of built-in themes.
fn print_themes() -> ExitCode {
    let config_path = config::FileConfig::default_path();
    let (file_config, _) = config::FileConfig::load_default();
    let listing = ThemesListing {
        config_path: config_path.as_deref(),
        style: ListingStyle::detect(
            std::io::stdout().is_terminal(),
            config::no_color_requested(),
        ),
        omarchy_available: config::omarchy_available(),
        active: file_config.theme_spec(),
    };
    report::write(&listing.render())
}

/// Previews the status widget in `path` with sample data.
fn check_widget(path: &Path) -> ExitCode {
    match statusbar::check_widget(path) {
        Ok(segment) => {
            let sample = format!("{} {}", segment.icon, segment.text);
            report::write(&format!(
                "Sample: {} (style {}, priority {})\n",
                sample.trim(),
                segment.style,
                segment.priority
            ))
        }
        Err(error) => {
            let message: String = error
                .chars()
                .filter(|ch| {
                    *ch == '\n' || (!ch.is_control() && !zdeck_core::output::is_invisible(*ch))
                })
                .collect();
            eprintln!("zdeck: {message}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    // The help probe helper sandboxes itself and executes another binary, so
    // it must run before any thread, config read, or terminal change.
    let mut raw_args = std::env::args_os().skip(1);
    if raw_args
        .next()
        .is_some_and(|first| first == zdeck_providers::discovery::HELP_PROBE_ARG)
    {
        let probe_args: Vec<OsString> = raw_args.collect();
        return zdeck_providers::discovery::run_probe_helper(&probe_args);
    }
    let parsed = text_args(std::env::args_os().skip(1))
        .and_then(|args| parse_args(&args).map(|command| (command, args.is_empty())));
    match parsed {
        Ok((command, no_args)) => run_command(command, no_args),
        Err(message) => {
            eprintln!("zdeck: {message} (try `zdeck --help`)");
            ExitCode::from(USAGE_ERROR)
        }
    }
}

/// Runs a parsed command. `no_args` is set for a plain `zdeck`.
fn run_command(command: Command, no_args: bool) -> ExitCode {
    match command {
        Command::Run(options) => start_session(|| run_session(&options, no_args)),
        Command::Doctor {
            json,
            shell,
            config_path,
        } => run_doctor(json, shell.as_ref(), config_path.as_deref()),
        Command::Completions(shell) => completions::run(shell),
        Command::Themes => print_themes(),
        Command::Settings { config_path } => settings::run(config_path),
        Command::Setup(path) => settings::setup(path),
        Command::Plugins(cmd) => plugins::run(&cmd),
        Command::Widgets(None) => report::write(zdeck_providers::widgets::WIDGET_INTERFACE),
        Command::Widgets(Some(path)) => check_widget(&path),
        Command::History(action) => history::manage(action),
        Command::Tour => tour::run(),
        Command::ClearOutput => match snapshots::clear() {
            Ok(()) => {
                report::write("Cleared saved output. Open sessions retain in-memory output.\n")
            }
            Err(error) => {
                eprintln!("zdeck: {error}");
                ExitCode::FAILURE
            }
        },
        Command::DailyStart { kind, invoking } => {
            start_session(|| run_daily_start(kind, invoking.as_deref()))
        }
        Command::Daily(args) => command_result(daily::run(&args)),
        Command::Jobs(args) => command_result(jobs::run(&args)),
        Command::Recovery(args) => command_result(recovery::run(&args)),
        Command::Ask(question) => ask(&question),
        Command::Project { json } => project::run(json),
        Command::Workflow(workflows::WorkflowCommand::Fill {
            name,
            values,
            shell: Some(args),
        }) => start_session(|| fill_shell(&name, &values, &args)),
        Command::Workflow(command) => workflows::run_workflow(command),
        Command::Session(workflows::SessionCommand::Resume { name, args }) => {
            start_session(|| resume_session(&name, &args))
        }
        Command::Session(command) => workflows::run_session(command),
        Command::Version => report::write(concat!("zdeck ", env!("CARGO_PKG_VERSION"), "\n")),
        Command::Help => report::write(USAGE),
        Command::HelpFor(topic) => report::write(&topic.render()),
    }
}

/// Parses the session options that follow `session resume` or
/// `workflow fill --shell`. Prints the problem and returns the usage exit code
/// for `--native` (no editor to hold a draft) or non-session arguments.
fn draft_options(what: &str, args: &[String]) -> Result<Options, ExitCode> {
    let usage = |message: &str| {
        eprintln!("zdeck: {message}");
        ExitCode::from(USAGE_ERROR)
    };
    let options = match parse_args(args) {
        Ok(Command::Run(options)) if !options.native => options,
        Ok(Command::Run(_)) => {
            return Err(usage(&format!(
                "{what} cannot restore a draft with --native"
            )));
        }
        Ok(_) => {
            return Err(usage(&format!(
                "{what} takes only session options such as --private"
            )));
        }
        Err(message) => return Err(usage(&format!("{message} (try `zdeck --help`)"))),
    };
    check_theme(options.theme.as_deref()).map_err(|message| usage(&message))?;
    Ok(options)
}

/// Asks for a workflow's parameters, then starts zdeck with the command in
/// the editor. Options are checked before the form asks anything; nothing is
/// ever submitted.
fn fill_shell(name: &str, values: &[(String, String)], args: &[String]) -> ExitCode {
    let options = match draft_options("workflow fill --shell", args) {
        Ok(options) => options,
        Err(code) => return code,
    };
    match workflows::prepare_fill(name, values) {
        Ok(Some(draft)) => {
            eprintln!("zdeck: '{name}' is in the editor; nothing has run.");
            reactor::run_with_draft(&options, Some(&draft))
        }
        Ok(None) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("zdeck: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Starts zdeck in a saved session's directory with its draft in the editor.
/// `args` are the usual session options; nothing is ever submitted.
fn resume_session(name: &str, args: &[String]) -> ExitCode {
    let options = match draft_options("session resume", args) {
        Ok(options) => options,
        Err(code) => return code,
    };
    let resume = match workflows::prepare_resume(name) {
        Ok(resume) => resume,
        Err(error) => {
            eprintln!("zdeck: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = std::env::set_current_dir(&resume.cwd) {
        eprintln!("zdeck: cannot enter {}: {error}", resume.cwd.display());
        return ExitCode::FAILURE;
    }
    eprintln!("{}", resume.notice);
    reactor::run_with_draft(&options, resume.draft.as_deref())
}

/// Resolves the shell for `zdeck doctor` and runs the diagnostics.
fn run_doctor(json: bool, flag: Option<&ShellFlag>, config_path: Option<&Path>) -> ExitCode {
    let loaded = doctor::LoadedConfig::load(config_path);
    let env_shell = std::env::var("SHELL").ok();
    match shell::resolve_session_shell(flag, loaded.file.shell.as_deref(), env_shell.as_deref()) {
        Ok((shell, _)) => doctor::run_doctor_with_config(json, &shell, &loaded),
        Err(message) => {
            eprintln!("zdeck: {message}");
            ExitCode::from(USAGE_ERROR)
        }
    }
}

/// Records a shell flag, rejecting a second, different shell flag.
fn set_shell(slot: &mut Option<ShellFlag>, flag: ShellFlag) -> Result<(), String> {
    match slot {
        Some(existing) if existing.name() != flag.name() => Err(format!(
            "{} and {} cannot be combined; pick one shell",
            existing.name(),
            flag.name()
        )),
        _ => {
            *slot = Some(flag);
            Ok(())
        }
    }
}

/// Parses a shell flag (`--shell`, `--zsh`, `--bash`, or their `=` forms).
///
/// Returns `Ok(None)` when `arg` is not a shell flag.
fn shell_flag<'a>(
    arg: &str,
    next: &mut impl Iterator<Item = &'a str>,
) -> Result<Option<ShellFlag>, String> {
    let (name, inline) = arg
        .split_once('=')
        .map_or((arg, None), |(name, value)| (name, Some(value)));
    let mut value = || inline.or_else(|| next.next());
    Ok(Some(match name {
        "--shell" => ShellFlag::Select(parse_shell_value(value())?),
        "--zsh" => ShellFlag::Zsh(path_value("--zsh", value())?),
        "--bash" => ShellFlag::Bash(path_value("--bash", value())?),
        _ => return Ok(None),
    }))
}

/// Parses command-line arguments (without the program name).
fn parse_args(args: &[String]) -> Result<Command, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    if let Some(topic) = completions::Topic::requested(&words) {
        return Ok(help_command(topic));
    }
    let mut iter = words.into_iter();
    let mut options = Options::default();
    let mut first = true;
    while let Some(arg) = iter.next() {
        let at_start = std::mem::replace(&mut first, false);
        match arg {
            "--daily-start" if at_start => return parse_daily_start(iter),
            "daily" if at_start => return Ok(Command::Daily(iter.map(str::to_owned).collect())),
            "jobs" if at_start => return Ok(Command::Jobs(iter.map(str::to_owned).collect())),
            "config" if at_start => {
                return Ok(Command::Recovery(iter.map(str::to_owned).collect()));
            }
            "ask" if at_start => {
                let question = iter.as_slice();
                let question = question.strip_prefix(&["--"]).unwrap_or(question);
                let text = question.join(" ");
                if text.trim().is_empty() || text.len() > 4096 {
                    return Err("Use zdeck ask <question> (up to 4096 bytes)".into());
                }
                return Ok(Command::Ask(text));
            }
            "output" if at_start => {
                if iter.next() != Some("clear") {
                    return Err("Use zdeck output clear".into());
                }
                return no_more(iter, Command::ClearOutput);
            }
            "history" if at_start => {
                let command = match iter.next() {
                    None | Some("status") => history::Command::Status,
                    Some("clear") => history::Command::Clear,
                    Some("forget") => history::Command::Forget(
                        iter.next()
                            .ok_or("history forget needs one quoted command")?
                            .to_owned(),
                    ),
                    _ => return Err("use history status, clear or forget <command>".into()),
                };
                return no_more(iter, Command::History(command));
            }
            "--private" => options.private = true,
            "doctor" if at_start => return parse_doctor(iter),
            "plugins" if at_start => return parse_plugins(iter),
            "widgets" if at_start => {
                let path = match iter.next() {
                    Some("iface") => None,
                    Some("check") => Some(path_value("widgets check", iter.next())?),
                    _ => return Err("use widgets check <file> or widgets iface".into()),
                };
                return no_more(iter, Command::Widgets(path));
            }
            "themes" if at_start => return no_more(iter, Command::Themes),
            "settings" | "setup" if at_start => return parse_settings(arg, iter),
            "completions" if at_start => {
                let shell = completions::CompletionShell::parse(iter.next())?;
                return no_more(iter, Command::Completions(shell));
            }
            "tour" if at_start => return no_more(iter, Command::Tour),
            "project" if at_start => {
                let json = match iter.next() {
                    None => false,
                    Some("--json") => true,
                    Some(other) => return Err(format!("unknown project argument '{other}'")),
                };
                return no_more(iter, Command::Project { json });
            }
            "workflow" | "workflows" if at_start => {
                return workflows::parse_workflow(iter).map(Command::Workflow);
            }
            "session" | "sessions" if at_start => {
                return workflows::parse_session(iter).map(Command::Session);
            }
            "version" if at_start => return no_more(iter, Command::Version),
            "help" if at_start => return parse_help(iter.as_slice()),
            "-V" | "--version" => return Ok(Command::Version),
            "-h" | "--help" => return Ok(Command::Help),
            "-l" | "--login" => options.login = true,
            "--native" => options.native = true,
            "--config" => options.config_path = Some(path_value("--config", iter.next())?),
            "--theme" => options.theme = Some(theme_value(iter.next())?),
            other => {
                if let Some(flag) = shell_flag(other, &mut iter)? {
                    set_shell(&mut options.shell, flag)?;
                } else if let Some(value) = other.strip_prefix("--theme=") {
                    options.theme = Some(theme_value(Some(value))?);
                } else if let Some(value) = other.strip_prefix("--config=") {
                    options.config_path = Some(path_value("--config", Some(value))?);
                } else if other.starts_with('-') {
                    return Err(format!("unknown option '{other}'"));
                } else {
                    return Err(format!("unknown command '{other}'"));
                }
            }
        }
    }
    Ok(Command::Run(options))
}

/// The command that prints `topic`. `daily` and `jobs` print their own help.
fn help_command(topic: completions::Topic) -> Command {
    match topic.own_help() {
        Some("daily") => Command::Daily(vec!["help".to_owned()]),
        Some("jobs") => Command::Jobs(vec!["help".to_owned()]),
        _ => Command::HelpFor(topic),
    }
}

/// Parses the arguments after `help`.
fn parse_help(words: &[&str]) -> Result<Command, String> {
    match words {
        [] | ["help" | "-h" | "--help"] => Ok(Command::Help),
        _ => completions::Topic::named(words).map(help_command),
    }
}

/// Parses `--daily-start bash|zsh [--daily-shell <path>]`.
///
/// `--daily-shell` is a hint from the startup file, so a value that cannot be
/// used is skipped later instead of failing the terminal.
fn parse_daily_start<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let kind = match rest.next() {
        Some("bash") => ShellKind::Bash,
        Some("zsh") => ShellKind::Zsh,
        _ => return Err("expected bash or zsh".into()),
    };
    let mut invoking = None;
    while let Some(arg) = rest.next() {
        let ("--daily-shell", value) = split_flag(arg) else {
            return Err(format!("unexpected argument '{arg}'"));
        };
        let value = value
            .or_else(|| rest.next())
            .ok_or("--daily-shell requires a path")?;
        invoking = Some(PathBuf::from(value)).filter(|path| !path.as_os_str().is_empty());
    }
    Ok(Command::DailyStart { kind, invoking })
}

/// Parses the arguments after `doctor`.
fn parse_doctor<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut json = false;
    let mut shell = None;
    let mut config_path = None;
    while let Some(arg) = rest.next() {
        if arg == "--json" {
            json = true;
        } else if let ("--config", inline) = split_flag(arg) {
            config_path = Some(path_value("--config", inline.or_else(|| rest.next()))?);
        } else if let Some(flag) = shell_flag(arg, &mut rest)? {
            set_shell(&mut shell, flag)?;
        } else {
            return Err(format!("unknown doctor argument '{arg}'"));
        }
    }
    Ok(Command::Doctor {
        json,
        shell,
        config_path,
    })
}

/// Parses the arguments after `settings` or `setup`.
fn parse_settings<'a>(
    command: &str,
    mut rest: impl Iterator<Item = &'a str>,
) -> Result<Command, String> {
    let mut config_path = None;
    while let Some(arg) = rest.next() {
        if arg == "--config" {
            config_path = Some(path_value("--config", rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--config=") {
            config_path = Some(path_value("--config", Some(value))?);
        } else {
            return Err(format!("unknown {command} argument '{arg}'"));
        }
    }
    Ok(if command == "setup" {
        Command::Setup(config_path)
    } else {
        Command::Settings { config_path }
    })
}

/// Parses the arguments after `plugins`.
fn parse_plugins<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let Some(sub) = rest.next() else {
        return Err(
            "plugins requires a subcommand (new, check, test, try, diff, list, editor, trust, iface, browse, install, or diagnose)"
                .to_owned(),
        );
    };
    match sub {
        "iface" => no_more(rest, Command::Plugins(plugins::PluginsCommand::Iface)),
        "browse" => parse_plugins_browse(rest),
        "install" => parse_plugins_install(rest),
        "diagnose" => parse_plugins_diagnose(rest),
        "new" => parse_plugins_new(rest),
        "trust" => parse_plugins_trust(rest),
        "diff" => parse_plugins_diff(rest),
        "list" => {
            let mut json = false;
            let mut config_path = None;
            while let Some(arg) = rest.next() {
                if arg == "--json" {
                    json = true;
                } else if arg == "--config" {
                    config_path = Some(path_value("--config", rest.next())?);
                } else if let Some(value) = arg.strip_prefix("--config=") {
                    config_path = Some(path_value("--config", Some(value))?);
                } else {
                    return Err(format!("unknown plugins list argument '{arg}'"));
                }
            }
            Ok(Command::Plugins(plugins::PluginsCommand::List {
                json,
                config_path,
            }))
        }
        "check" => parse_plugins_check(rest),
        "test" => parse_plugins_test(rest),
        "editor" => parse_plugins_editor(rest),
        "try" => parse_plugins_try(rest),
        other => Err(format!(
            "unknown plugins subcommand '{other}' (expected new, check, test, try, diff, list, editor, trust, iface, browse, install, or diagnose)"
        )),
    }
}

/// Splits `--flag=value` into `("--flag", Some("value"))`.
fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
        _ => (arg, None),
    }
}

/// Parses `zdeck plugins browse [<name>|<search>] [--json] [--root <dir>] [--config <path>]`.
fn parse_plugins_browse<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut options = plugins::BrowseOptions::default();
    while let Some(arg) = rest.next() {
        match split_flag(arg) {
            ("--json", None) => options.json = true,
            ("--root", inline) => {
                options.root = Some(path_value("--root", inline.or_else(|| rest.next()))?);
            }
            ("--config", inline) => {
                options.config_path = Some(path_value("--config", inline.or_else(|| rest.next()))?);
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown plugins browse option '{arg}'"));
            }
            _ if options.query.is_some() => {
                return Err(format!("unexpected extra argument '{arg}'"));
            }
            _ => options.query = Some(arg.to_owned()),
        }
    }
    Ok(Command::Plugins(plugins::PluginsCommand::Browse(options)))
}

/// Parses `zdeck plugins install <name> [--yes] [--root <dir>] [--config <path>]`.
fn parse_plugins_install<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut options = plugins::InstallOptions::default();
    let mut name: Option<String> = None;
    while let Some(arg) = rest.next() {
        match split_flag(arg) {
            ("--yes" | "-y", None) => options.yes = true,
            ("--root", inline) => {
                options.root = Some(path_value("--root", inline.or_else(|| rest.next()))?);
            }
            ("--config", inline) => {
                options.config_path = Some(path_value("--config", inline.or_else(|| rest.next()))?);
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown plugins install option '{arg}'"));
            }
            _ if name.is_some() => return Err(format!("unexpected extra argument '{arg}'")),
            _ => name = Some(arg.to_owned()),
        }
    }
    let Some(name) = name else {
        return Err(
            "plugins install requires a registry entry name (see `zdeck plugins browse`)"
                .to_owned(),
        );
    };
    options.name = name;
    Ok(Command::Plugins(plugins::PluginsCommand::Install(options)))
}

/// Parses `zdeck plugins diagnose [<parser>] [--command <line>] [--exit-code <n>]
/// [--json] [--root <dir>] [--config <path>]`.
fn parse_plugins_diagnose<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut options = plugins::DiagnoseOptions::default();
    while let Some(arg) = rest.next() {
        match split_flag(arg) {
            ("--json", None) => options.json = true,
            ("--command", inline) => {
                let value = inline
                    .or_else(|| rest.next())
                    .ok_or("--command requires the command line that produced the output")?;
                options.command = Some(value.to_owned());
            }
            ("--exit-code", inline) => {
                let value = inline.or_else(|| rest.next()).unwrap_or("");
                options.exit_code = value
                    .parse()
                    .map_err(|_| format!("--exit-code requires an integer, got '{value}'"))?;
            }
            ("--root", inline) => {
                options.root = Some(path_value("--root", inline.or_else(|| rest.next()))?);
            }
            ("--config", inline) => {
                options.config_path = Some(path_value("--config", inline.or_else(|| rest.next()))?);
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown plugins diagnose option '{arg}'"));
            }
            _ if options.parser.is_some() => {
                return Err(format!("unexpected extra argument '{arg}'"));
            }
            _ => options.parser = Some(arg.to_owned()),
        }
    }
    Ok(Command::Plugins(plugins::PluginsCommand::Diagnose(options)))
}

/// Parses `zdeck plugins editor [--dir <path>] [--kind <kind>] [--config <path>]`.
fn parse_plugins_editor<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut dir = None;
    let mut kind = None;
    let mut config_path = None;
    while let Some(arg) = rest.next() {
        match split_flag(arg) {
            ("--dir", value) => dir = Some(path_value("--dir", value.or_else(|| rest.next()))?),
            ("--kind", value) => kind = Some(kind_value(value.or_else(|| rest.next()))?),
            ("--config", value) => {
                config_path = Some(path_value("--config", value.or_else(|| rest.next()))?);
            }
            _ => return Err(format!("unknown plugins editor argument '{arg}'")),
        }
    }
    Ok(Command::Plugins(plugins::PluginsCommand::Editor {
        dir,
        kind,
        config_path,
    }))
}

/// Parses `zdeck plugins check <file> [--kind <kind>] [--json] [--config <path>]`.
fn parse_plugins_check<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut json = false;
    let mut config_path = None;
    let mut path: Option<PathBuf> = None;
    let mut kind = None;
    while let Some(arg) = rest.next() {
        if arg == "--json" {
            json = true;
        } else if arg == "--kind" {
            kind = Some(kind_value(rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--kind=") {
            kind = Some(kind_value(Some(value))?);
        } else if arg == "--config" {
            config_path = Some(path_value("--config", rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--config=") {
            config_path = Some(path_value("--config", Some(value))?);
        } else if arg.starts_with('-') {
            return Err(format!("unknown plugins check option '{arg}'"));
        } else if path.is_some() {
            return Err(format!("unexpected extra argument '{arg}'"));
        } else {
            path = Some(PathBuf::from(arg));
        }
    }
    let Some(path) = path else {
        return Err("plugins check requires a .mr plugin path".to_owned());
    };
    Ok(Command::Plugins(plugins::PluginsCommand::Check {
        path,
        kind,
        json,
        config_path,
    }))
}

/// Parses `zdeck plugins test <file> [--kind <kind>] [--fuzz] [--fuzz-cases <n>] [--fuzz-seed <n>] [--json] [--config <path>]`.
fn parse_plugins_test<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut json = false;
    let mut config_path = None;
    let mut path: Option<PathBuf> = None;
    let mut kind = None;
    let mut fuzz_mode = false;
    let mut cases: Option<u64> = None;
    let mut seed: Option<u64> = None;
    while let Some(arg) = rest.next() {
        if arg == "--json" {
            json = true;
        } else if arg == "--kind" {
            kind = Some(kind_value(rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--kind=") {
            kind = Some(kind_value(Some(value))?);
        } else if arg == "--fuzz" {
            fuzz_mode = true;
        } else if arg == "--fuzz-cases" {
            cases = Some(parse_u64_flag("--fuzz-cases", rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--fuzz-cases=") {
            cases = Some(parse_u64_flag("--fuzz-cases", Some(value))?);
        } else if arg == "--fuzz-seed" {
            seed = Some(parse_u64_flag("--fuzz-seed", rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--fuzz-seed=") {
            seed = Some(parse_u64_flag("--fuzz-seed", Some(value))?);
        } else if arg == "--config" {
            config_path = Some(path_value("--config", rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--config=") {
            config_path = Some(path_value("--config", Some(value))?);
        } else if arg.starts_with('-') {
            return Err(format!("unknown plugins test option '{arg}'"));
        } else if path.is_some() {
            return Err(format!("unexpected extra argument '{arg}'"));
        } else {
            path = Some(PathBuf::from(arg));
        }
    }
    let Some(path) = path else {
        return Err("plugins test requires a .mr plugin path".to_owned());
    };
    let mut fuzz = if fuzz_mode {
        zdeck_providers::plugin::FuzzOptions::fuzz()
    } else {
        zdeck_providers::plugin::FuzzOptions::sample()
    };
    if let Some(n) = cases {
        fuzz.cases = n;
    }
    if let Some(s) = seed {
        fuzz.seed = s;
    }
    Ok(Command::Plugins(plugins::PluginsCommand::Test {
        path,
        kind,
        json,
        config_path,
        fuzz,
    }))
}

/// Parses `zdeck plugins diff <old> <new> [--fail-on-added] [--json] [--config <path>]`.
fn parse_plugins_diff<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut fail_on_added = false;
    let mut json = false;
    let mut config_path = None;
    let mut old: Option<PathBuf> = None;
    let mut new: Option<PathBuf> = None;
    while let Some(arg) = rest.next() {
        if arg == "--fail-on-added" || arg == "--fail-on=added" {
            fail_on_added = true;
        } else if arg == "--json" {
            json = true;
        } else if arg == "--config" {
            config_path = Some(path_value("--config", rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--config=") {
            config_path = Some(path_value("--config", Some(value))?);
        } else if arg.starts_with('-') {
            return Err(format!("unknown plugins diff option '{arg}'"));
        } else if old.is_none() {
            old = Some(PathBuf::from(arg));
        } else if new.is_none() {
            new = Some(PathBuf::from(arg));
        } else {
            return Err(format!("unexpected extra argument '{arg}'"));
        }
    }
    let (Some(old), Some(new)) = (old, new) else {
        return Err(
            "plugins diff requires <old> and <new> plugin or reach-snapshot paths".to_owned(),
        );
    };
    Ok(Command::Plugins(plugins::PluginsCommand::Diff {
        old,
        new,
        fail_on_added,
        json,
        config_path,
    }))
}

/// Parses `zdeck plugins try <file> --line <text> [--cursor <n>] [--cwd <path>]
/// [--branch <name>]... [--remote <name>]... [--ssh-host <alias>]...
/// [--env NAME=VALUE]... [--file NAME=PATH]... [--json] [--config <path>]`.
fn parse_plugins_try<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut options = plugins::TryOptions::default();
    let mut path: Option<PathBuf> = None;
    let mut line: Option<String> = None;
    while let Some(arg) = rest.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (arg, None),
        };
        let mut value = |name: &str| -> Result<&'a str, String> {
            inline
                .or_else(|| rest.next())
                .ok_or_else(|| format!("{name} requires a value"))
        };
        match flag {
            "--json" if inline.is_none() => options.json = true,
            "--line" => line = Some(value("--line")?.to_owned()),
            "--cursor" => {
                let raw = value("--cursor")?;
                options.cursor =
                    Some(raw.parse::<usize>().map_err(|_| {
                        format!("--cursor expects a character position, got '{raw}'")
                    })?);
            }
            "--cwd" => options.cwd = Some(value("--cwd")?.to_owned()),
            "--branch" => push_mock(&mut options.mock.branches, value("--branch")?),
            "--remote" => push_mock(&mut options.mock.remotes, value("--remote")?),
            "--ssh-host" => push_mock(&mut options.mock.ssh_hosts, value("--ssh-host")?),
            "--env" => {
                let (name, val) = key_value("--env", "NAME=VALUE", value("--env")?)?;
                options.mock.env.push((name, val));
            }
            "--file" => {
                let (name, file) = key_value("--file", "NAME=PATH", value("--file")?)?;
                options.mock.files.push((name, PathBuf::from(file)));
            }
            "--config" => {
                options.config_path = Some(path_value("--config", Some(value("--config")?))?);
            }
            _ if arg.starts_with('-') => {
                return Err(format!("unknown plugins try option '{arg}'"));
            }
            _ if path.is_some() => return Err(format!("unexpected extra argument '{arg}'")),
            _ => path = Some(PathBuf::from(arg)),
        }
    }
    let Some(path) = path else {
        return Err("plugins try requires a .mr plugin path".to_owned());
    };
    let Some(line) = line else {
        return Err(
            "plugins try requires --line '<command line>' (for example --line 'git checkout ma')"
                .to_owned(),
        );
    };
    options.path = path;
    options.line = line;
    Ok(Command::Plugins(plugins::PluginsCommand::Try(options)))
}

/// Appends a repeatable mock answer, replacing the defaults on first use.
fn push_mock(list: &mut Option<Vec<String>>, value: &str) {
    list.get_or_insert_with(Vec::new).push(value.to_owned());
}

/// Splits a `NAME=VALUE` flag argument.
fn key_value(flag: &str, shape: &str, raw: &str) -> Result<(String, String), String> {
    match raw.split_once('=') {
        Some((name, value)) if !name.is_empty() => Ok((name.to_owned(), value.to_owned())),
        _ => Err(format!("{flag} expects {shape}, got '{raw}'")),
    }
}

fn parse_u64_flag(flag: &str, value: Option<&str>) -> Result<u64, String> {
    value
        .and_then(|raw| raw.parse::<u64>().ok())
        .ok_or_else(|| format!("{flag} requires a non-negative integer"))
}

/// Parses `zdeck plugins trust [list [--json] | forget <filter|--all>]`.
fn parse_plugins_trust<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let sub = rest.next().unwrap_or("list");
    let action = match sub {
        "list" => {
            let mut json = false;
            for arg in rest {
                if arg == "--json" {
                    json = true;
                } else {
                    return Err(format!("unknown plugins trust list argument '{arg}'"));
                }
            }
            plugins::TrustSubcommand::List { json }
        }
        "forget" => {
            let mut all = false;
            let mut filter: Option<String> = None;
            for arg in rest {
                if arg == "--all" {
                    all = true;
                } else if arg.starts_with('-') {
                    return Err(format!("unknown plugins trust forget option '{arg}'"));
                } else if filter.is_some() {
                    return Err(format!("unexpected extra argument '{arg}'"));
                } else {
                    filter = Some(arg.to_owned());
                }
            }
            if all && filter.is_some() {
                return Err(
                    "plugins trust forget accepts either --all or a filter, not both".to_owned(),
                );
            }
            if !all && filter.is_none() {
                return Err("plugins trust forget requires a path/hash filter or --all".to_owned());
            }
            plugins::TrustSubcommand::Forget {
                filter: if all { None } else { filter },
            }
        }
        other => {
            return Err(format!(
                "unknown plugins trust subcommand '{other}' (expected list or forget)"
            ));
        }
    };
    Ok(Command::Plugins(plugins::PluginsCommand::Trust { action }))
}

/// Parses the arguments after `plugins new`.
fn parse_plugins_new<'a>(mut rest: impl Iterator<Item = &'a str>) -> Result<Command, String> {
    let mut name: Option<String> = None;
    let mut dir = None;
    let mut commands = Vec::new();
    let mut force = false;
    let mut config_path = None;
    while let Some(arg) = rest.next() {
        if arg == "--force" {
            force = true;
        } else if arg == "--dir" {
            dir = Some(path_value("--dir", rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--dir=") {
            dir = Some(path_value("--dir", Some(value))?);
        } else if arg == "--commands" {
            commands = command_list(rest.next())?;
        } else if let Some(value) = arg.strip_prefix("--commands=") {
            commands = command_list(Some(value))?;
        } else if arg == "--config" {
            config_path = Some(path_value("--config", rest.next())?);
        } else if let Some(value) = arg.strip_prefix("--config=") {
            config_path = Some(path_value("--config", Some(value))?);
        } else if arg.starts_with('-') {
            return Err(format!("unknown plugins new option '{arg}'"));
        } else if name.is_some() {
            return Err(format!("unexpected extra argument '{arg}'"));
        } else {
            name = Some(arg.to_owned());
        }
    }
    let Some(name) = name else {
        return Err("plugins new requires a plugin name".to_owned());
    };
    Ok(Command::Plugins(plugins::PluginsCommand::New {
        name,
        dir,
        commands,
        force,
        config_path,
    }))
}

/// Splits a `--commands a,b` value into trimmed, non-empty names.
fn command_list(value: Option<&str>) -> Result<Vec<String>, String> {
    let commands: Vec<String> = value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|cmd| !cmd.is_empty())
        .map(str::to_owned)
        .collect();
    if commands.is_empty() {
        return Err("--commands requires a comma-separated list of command names".to_owned());
    }
    Ok(commands)
}

/// Rejects trailing arguments after a command that takes none.
fn no_more<'a>(
    mut rest: impl Iterator<Item = &'a str>,
    command: Command,
) -> Result<Command, String> {
    rest.next().map_or(Ok(command), |extra| {
        Err(format!("unexpected argument '{extra}'"))
    })
}

/// Validates the value of a path option.
/// Validates the value of `--kind`: `completer`, `widget`, or `diagnostics`.
fn kind_value(value: Option<&str>) -> Result<ComponentKind, String> {
    value
        .and_then(ComponentKind::from_label)
        .ok_or_else(|| "--kind must be completer, widget, or diagnostics".to_owned())
}

fn path_value(flag: &str, value: Option<&str>) -> Result<PathBuf, String> {
    match value {
        Some(value) if !value.is_empty() => Ok(PathBuf::from(value)),
        _ => Err(format!("{flag} requires a path")),
    }
}

/// Validates the value of `--theme`.
fn theme_value(value: Option<&str>) -> Result<String, String> {
    match value {
        Some(value) if !value.is_empty() => Ok(value.to_owned()),
        _ => Err("--theme requires a theme name or a path to a theme file".to_owned()),
    }
}

/// Checks that a `--theme` value names a built-in preset or a readable, valid theme file.
///
/// A bad config-file theme falls back to the default quietly, but a theme typed on the
/// command line is a direct request, so a typo is reported instead of ignored.
fn check_theme(theme: Option<&str>) -> Result<(), String> {
    let Some(spec) = theme else {
        return Ok(());
    };
    match zdeck_tui::Theme::try_resolve(Some(spec), false) {
        Ok(_) => Ok(()),
        // A bare word that is neither a preset nor a file is most likely a typo'd name.
        Err(ThemeError::Io { .. }) if !looks_like_path(spec) => Err(format!(
            "unknown theme '{spec}'; run `zdeck themes` to list the built-in themes"
        )),
        Err(err) => Err(format!("--theme '{spec}': {err}")),
    }
}

/// Returns `true` when a `--theme` value reads as a file path rather than a preset name.
fn looks_like_path(spec: &str) -> bool {
    spec.contains(std::path::MAIN_SEPARATOR)
        || spec.contains('/')
        || Path::new(spec)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
}

/// How `zdeck themes` presents its list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListingStyle {
    /// Stdout is not a terminal: plain names only, one per line.
    Piped,
    /// A terminal with `NO_COLOR` set: names and hints without colors.
    Plain,
    /// A color terminal: swatches, samples, and hints.
    Color,
}

impl ListingStyle {
    /// Chooses the style from whether stdout is a terminal and `NO_COLOR`.
    const fn detect(tty: bool, no_color: bool) -> Self {
        match (tty, no_color) {
            (false, _) => Self::Piped,
            (true, true) => Self::Plain,
            (true, false) => Self::Color,
        }
    }
}

/// Inputs for the `zdeck themes` output.
struct ThemesListing<'a> {
    /// Default config file location, if one can be derived.
    config_path: Option<&'a Path>,
    /// Presentation.
    style: ListingStyle,
    /// Offer the `omarchy` entry.
    omarchy_available: bool,
    /// The configured theme, marked in the list.
    active: &'a str,
}

impl ThemesListing<'_> {
    /// Builds the text printed by `zdeck themes`.
    ///
    /// Piped output is one theme name per line, for scripts and fuzzy finders. A
    /// terminal also gets swatches (unless `NO_COLOR`) and short usage hints.
    fn render(&self) -> String {
        let list = zdeck_tui::theme::format_theme_list(
            self.style == ListingStyle::Color,
            self.omarchy_available,
            Some(self.active),
        );
        if self.style == ListingStyle::Piped {
            return list;
        }
        let config = self.config_path.map_or_else(
            || "~/.config/zdeck/config.toml".to_owned(),
            |path| path.display().to_string(),
        );
        let mut out = String::from("zdeck themes\n\n");
        out.push_str(&list);
        // Writing into a `String` cannot fail.
        let _ = write!(
            out,
            "\n\
Pick one live:          zdeck settings (or F2 in a session)
Try one for a session:  zdeck --theme tokyo-night
Make it the default:    add `theme = \"tokyo-night\"` to {config}
Use your own theme:     zdeck --theme /path/to/theme.toml
"
        );
        if self.style == ListingStyle::Plain {
            out.push_str("\nNO_COLOR is set, so zdeck shows no colors whatever the theme.\n");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        parse_args(&owned)
    }

    #[test]
    fn project_command_parses_json_flag() {
        assert_eq!(parse(&["project"]), Ok(Command::Project { json: false }));
        assert_eq!(
            parse(&["project", "--json"]),
            Ok(Command::Project { json: true })
        );
        assert!(parse(&["project", "--bogus"]).is_err());
        assert!(parse(&["project", "--json", "x"]).is_err());
    }

    #[test]
    fn workflow_and_session_commands_parse_at_start_only() {
        assert_eq!(
            parse(&["workflow"]),
            Ok(Command::Workflow(workflows::WorkflowCommand::List {
                json: false
            }))
        );
        assert_eq!(
            parse(&["session", "forget", "bug"]),
            Ok(Command::Session(workflows::SessionCommand::Forget {
                name: "bug".into()
            }))
        );
        assert!(parse(&["--private", "workflow"]).is_err());
        assert!(parse(&["session", "frob"]).is_err());
    }

    #[test]
    fn no_arguments_runs_the_deck() {
        assert_eq!(parse(&[]), Ok(Command::Run(Options::default())));
    }

    #[test]
    fn session_flags_combine() {
        let expected = Options {
            login: true,
            private: false,
            native: true,
            shell: Some(ShellFlag::Zsh(PathBuf::from("/opt/zsh"))),
            config_path: Some(PathBuf::from("/tmp/zdeck.toml")),
            theme: Some("gruvbox-dark".to_owned()),
        };
        assert_eq!(
            parse(&[
                "-l",
                "--native",
                "--zsh",
                "/opt/zsh",
                "--config=/tmp/zdeck.toml",
                "--theme",
                "gruvbox-dark",
            ]),
            Ok(Command::Run(expected))
        );
        assert_eq!(
            parse(&["--login", "--zsh=/opt/zsh"]),
            Ok(Command::Run(Options {
                login: true,
                shell: Some(ShellFlag::Zsh(PathBuf::from("/opt/zsh"))),
                ..Options::default()
            }))
        );
    }

    fn run_shell(args: &[&str]) -> Result<Option<ShellFlag>, String> {
        match parse(args)? {
            Command::Run(options) => Ok(options.shell),
            other => Err(format!("not a run command: {other:?}")),
        }
    }

    #[test]
    fn shell_flags_parse_in_both_spellings() {
        use zdeck_shell::ShellSelector;
        assert_eq!(
            run_shell(&["--shell", "bash"]),
            Ok(Some(ShellFlag::Select(ShellSelector::Bash)))
        );
        assert_eq!(
            run_shell(&["--shell=auto"]),
            Ok(Some(ShellFlag::Select(ShellSelector::Auto)))
        );
        assert_eq!(
            run_shell(&["--shell", "/usr/local/bin/bash"]),
            Ok(Some(ShellFlag::Select(ShellSelector::Path(PathBuf::from(
                "/usr/local/bin/bash"
            )))))
        );
        assert_eq!(
            run_shell(&["--bash", "/opt/b"]),
            Ok(Some(ShellFlag::Bash(PathBuf::from("/opt/b"))))
        );
        assert_eq!(
            run_shell(&["--bash=/opt/b"]),
            Ok(Some(ShellFlag::Bash(PathBuf::from("/opt/b"))))
        );
        // Repeating the same flag keeps the last value.
        assert_eq!(
            run_shell(&["--zsh", "/a/zsh", "--zsh=/b/zsh"]),
            Ok(Some(ShellFlag::Zsh(PathBuf::from("/b/zsh"))))
        );
        assert_eq!(
            parse(&["doctor", "--shell", "bash", "--json"]),
            Ok(Command::Doctor {
                json: true,
                shell: Some(ShellFlag::Select(ShellSelector::Bash)),
                config_path: None,
            })
        );
    }

    #[test]
    fn conflicting_shell_flags_are_rejected() {
        for args in [
            &["--zsh", "/bin/zsh", "--shell", "bash"][..],
            &["--shell=zsh", "--bash=/bin/bash"],
            &["--bash", "/bin/bash", "--zsh", "/bin/zsh"],
            &["doctor", "--shell", "zsh", "--bash", "/bin/bash"],
        ] {
            let err = parse(args).expect_err("conflict");
            assert!(err.contains("cannot be combined"), "{args:?}: {err}");
        }
        assert!(parse(&["--shell"]).is_err());
        assert!(parse(&["--shell="]).is_err());
        assert!(parse(&["--bash"]).is_err());
        assert!(parse(&["--shell", "/usr/bin/fish"]).is_err());
    }

    #[test]
    fn subcommands_and_info_flags() {
        assert_eq!(
            parse(&["doctor"]),
            Ok(Command::Doctor {
                json: false,
                shell: None,
                config_path: None,
            })
        );
        assert_eq!(
            parse(&["doctor", "--json"]),
            Ok(Command::Doctor {
                json: true,
                shell: None,
                config_path: None,
            })
        );
        for args in [
            &["doctor", "--config", "/tmp/z.toml"][..],
            &["doctor", "--config=/tmp/z.toml"],
        ] {
            assert_eq!(
                parse(args),
                Ok(Command::Doctor {
                    json: false,
                    shell: None,
                    config_path: Some(PathBuf::from("/tmp/z.toml")),
                })
            );
        }
        assert_eq!(parse(&["themes"]), Ok(Command::Themes));
        assert_eq!(parse(&["tour"]), Ok(Command::Tour));
        assert!(parse(&["tour", "--fast"]).is_err());
        assert!(parse(&["--login", "tour"]).is_err());
        assert_eq!(
            parse(&["settings"]),
            Ok(Command::Settings { config_path: None })
        );
        assert_eq!(
            parse(&["settings", "--config", "/tmp/z.toml"]),
            Ok(Command::Settings {
                config_path: Some(PathBuf::from("/tmp/z.toml"))
            })
        );
        assert_eq!(
            parse(&["settings", "--config=/tmp/z.toml"]),
            Ok(Command::Settings {
                config_path: Some(PathBuf::from("/tmp/z.toml"))
            })
        );
        assert_eq!(parse(&["version"]), Ok(Command::Version));
        assert_eq!(parse(&["-V"]), Ok(Command::Version));
        assert_eq!(parse(&["--login", "--version"]), Ok(Command::Version));
        assert_eq!(parse(&["help"]), Ok(Command::Help));
        assert_eq!(parse(&["-h"]), Ok(Command::Help));
    }

    #[test]
    fn daily_start_takes_the_invoking_shell_as_a_hint() {
        let start = |kind, invoking: Option<&str>| {
            Ok(Command::DailyStart {
                kind,
                invoking: invoking.map(PathBuf::from),
            })
        };
        // Startup blocks written by older versions pass only the family.
        assert_eq!(
            parse(&["--daily-start", "zsh"]),
            start(ShellKind::Zsh, None)
        );
        for args in [
            &["--daily-start", "bash", "--daily-shell=/opt/b/bash"][..],
            &["--daily-start", "bash", "--daily-shell", "/opt/b/bash"],
        ] {
            assert_eq!(parse(args), start(ShellKind::Bash, Some("/opt/b/bash")));
        }
        assert_eq!(
            parse(&["--daily-start", "bash", "--daily-shell="]),
            start(ShellKind::Bash, None)
        );
        for args in [
            &["--daily-start"][..],
            &["--daily-start", "fish"],
            &["--daily-start", "bash", "--daily-shell"],
            &["--daily-start", "bash", "--login"],
            &["--login", "--daily-start", "bash"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn every_command_has_help() {
        let topic = |words: &[&str]| completions::Topic::named(words).unwrap();
        for name in [
            "doctor",
            "themes",
            "tour",
            "setup",
            "settings",
            "plugins",
            "project",
            "workflow",
            "session",
            "config",
            "history",
            "output",
            "widgets",
            "completions",
            "version",
            "ask",
        ] {
            let expected = Ok(Command::HelpFor(topic(&[name])));
            assert_eq!(parse(&[name, "--help"]), expected, "{name}");
            assert_eq!(parse(&[name, "-h"]), expected, "{name}");
            assert_eq!(parse(&["help", name]), expected, "{name}");
        }
        assert_eq!(
            parse(&["help", "plugins", "try"]),
            Ok(Command::HelpFor(topic(&["plugins", "try"])))
        );
        let own = vec!["help".to_owned()];
        assert_eq!(parse(&["help", "daily"]), Ok(Command::Daily(own.clone())));
        assert_eq!(parse(&["jobs", "stop", "-h"]), Ok(Command::Jobs(own)));
        assert_eq!(parse(&["help", "help"]), Ok(Command::Help));
        assert_eq!(parse(&["help", "--help"]), Ok(Command::Help));
        assert!(parse(&["help", "nope"]).is_err());
    }

    #[test]
    fn ask_treats_help_as_a_question_after_a_separator() {
        assert_eq!(
            parse(&["ask", "--", "--help"]),
            Ok(Command::Ask("--help".to_owned()))
        );
        assert_eq!(
            parse(&["ask", "what does", "--help", "do"]),
            Ok(Command::Ask("what does --help do".to_owned()))
        );
        assert!(parse(&["ask", "--"]).is_err());
    }

    /// Completions must not offer an option that the parser rejects.
    #[test]
    fn completed_options_are_known_to_the_parser() {
        let known = |line: &Vec<String>| match parse_args(line) {
            Ok(_) => true,
            // Values and missing arguments are not under test here.
            Err(message) => !message.starts_with("unknown") && !message.starts_with("unexpected"),
        };
        let groups = completions::sample_lines();
        for group in &groups {
            assert!(
                group.iter().any(known),
                "{group:?}: {:?}",
                group
                    .iter()
                    .map(|line| parse_args(line))
                    .collect::<Vec<_>>()
            );
        }
        let checked = groups.len();
        assert!(checked > 50, "{checked}");
    }

    #[cfg(unix)]
    #[test]
    fn arguments_that_are_not_utf8_are_rejected_by_name() {
        use std::os::unix::ffi::OsStringExt as _;
        let good = || OsString::from("doctor");
        assert_eq!(
            text_args([good()].into_iter()),
            Ok(vec!["doctor".to_owned()])
        );
        let bad = OsString::from_vec(b"a\xff\x1b[2J".to_vec());
        let err = text_args([good(), bad].into_iter()).expect_err("not UTF-8");
        assert!(err.contains("not valid UTF-8"), "{err}");
        assert!(!err.contains('\u{1b}'), "{err:?}");
    }

    #[test]
    fn sessions_are_refused_only_while_a_shell_starts() {
        assert_eq!(startup_recursion(None), None);
        assert_eq!(startup_recursion(Some(&OsString::new())), None);
        let message = startup_recursion(Some(&OsString::from("1"))).expect("refused");
        for part in [
            "zdeck daily status",
            "zdeck daily enable",
            BOOTSTRAP_GUARD_ENV,
        ] {
            assert!(message.contains(part), "{message}");
        }
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&["--bogus"]).is_err());
        assert!(parse(&["bogus"]).is_err());
        assert!(parse(&["--zsh"]).is_err());
        assert!(parse(&["--config="]).is_err());
        assert!(parse(&["doctor", "--xml"]).is_err());
        assert!(parse(&["doctor", "--config"]).is_err());
        assert!(parse(&["doctor", "--config="]).is_err());
        assert!(parse(&["completions"]).is_err());
        assert!(parse(&["completions", "nu"]).is_err());
        assert!(parse(&["completions", "bash", "zsh"]).is_err());
        assert!(parse(&["version", "extra"]).is_err());
        assert!(parse(&["themes", "--json"]).is_err());
        assert!(parse(&["settings", "--json"]).is_err());
        assert!(parse(&["settings", "--config"]).is_err());
        assert!(parse(&["--login", "settings"]).is_err());
        assert!(parse(&["--theme"]).is_err());
        assert!(parse(&["--theme="]).is_err());
        // Subcommands are only recognized first.
        assert!(parse(&["--login", "doctor"]).is_err());
        assert!(parse(&["--login", "themes"]).is_err());
    }

    #[test]
    fn theme_flag_accepts_both_spellings() {
        let expect = |theme: &str| {
            Ok(Command::Run(Options {
                theme: Some(theme.to_owned()),
                ..Options::default()
            }))
        };
        assert_eq!(parse(&["--theme", "tokyo-night"]), expect("tokyo-night"));
        assert_eq!(
            parse(&["--theme=catppuccin-mocha"]),
            expect("catppuccin-mocha")
        );
        assert_eq!(
            parse(&["--theme=/path/to/custom.toml"]),
            expect("/path/to/custom.toml")
        );
        // The last occurrence wins, like the other value options.
        assert_eq!(
            parse(&["--theme", "default", "--theme=gruvbox-dark"]),
            expect("gruvbox-dark")
        );
    }

    #[test]
    fn check_theme_accepts_presets_and_rejects_unknown_names() {
        assert_eq!(check_theme(None), Ok(()));
        for name in zdeck_tui::Theme::available_presets() {
            assert_eq!(check_theme(Some(name)), Ok(()), "{name}");
        }
        let err = check_theme(Some("no-such-theme-xyz")).expect_err("unknown theme");
        assert!(err.contains("unknown theme 'no-such-theme-xyz'"), "{err}");
        assert!(err.contains("zdeck themes"), "{err}");
        let err = check_theme(Some("/no/such/dir/theme.toml")).expect_err("missing file");
        assert!(err.contains("/no/such/dir/theme.toml"), "{err}");
        assert!(!err.contains("unknown theme"), "{err}");
    }

    fn listing(tty: bool, no_color: bool) -> String {
        ThemesListing {
            config_path: Some(Path::new("/cfg/zdeck/config.toml")),
            style: ListingStyle::detect(tty, no_color),
            omarchy_available: false,
            active: "nord",
        }
        .render()
    }

    #[test]
    fn piped_themes_listing_is_one_name_per_line() {
        let text = listing(false, false);
        let names: Vec<&str> = text.lines().collect();
        assert_eq!(names.first(), Some(&"auto"));
        for name in zdeck_tui::Theme::available_presets() {
            assert!(names.contains(name), "missing {name}: {text}");
        }
        assert!(!text.contains('\x1b'), "{text}");
        assert!(!text.contains("--theme"), "{text}");
    }

    #[test]
    fn terminal_themes_listing_adds_swatches_and_hints() {
        let text = listing(true, false);
        for name in zdeck_tui::Theme::available_presets() {
            assert!(text.contains(name), "missing {name}: {text}");
        }
        assert!(text.contains("\x1b[38;2;"), "truecolor swatches: {text}");
        assert!(text.contains("██"), "{text}");
        assert!(text.contains("zdeck settings"), "{text}");
        assert!(text.contains("/cfg/zdeck/config.toml"), "{text}");
        assert!(!text.contains("NO_COLOR"), "{text}");

        let plain = listing(true, true);
        assert!(!plain.contains('\x1b'), "{plain}");
        assert!(plain.contains("NO_COLOR is set"), "{plain}");
    }

    #[test]
    fn plugins_diff_and_fuzz_flags_parse() {
        assert_eq!(
            parse(&[
                "plugins",
                "diff",
                "old.mr",
                "new.mr",
                "--fail-on-added",
                "--json"
            ]),
            Ok(Command::Plugins(plugins::PluginsCommand::Diff {
                old: PathBuf::from("old.mr"),
                new: PathBuf::from("new.mr"),
                fail_on_added: true,
                json: true,
                config_path: None,
            }))
        );
        assert!(parse(&["plugins", "diff", "only-one.mr"]).is_err());

        // Order of `--fuzz` relative to `--fuzz-cases` and `--fuzz-seed` must not matter.
        let expected_fuzz = zdeck_providers::plugin::FuzzOptions {
            cases: 32,
            seed: 99,
            ..zdeck_providers::plugin::FuzzOptions::fuzz()
        };
        assert_eq!(
            parse(&[
                "plugins",
                "test",
                "foo.mr",
                "--fuzz-cases=32",
                "--fuzz",
                "--fuzz-seed",
                "99"
            ]),
            Ok(Command::Plugins(plugins::PluginsCommand::Test {
                path: PathBuf::from("foo.mr"),
                kind: None,
                json: false,
                config_path: None,
                fuzz: expected_fuzz,
            }))
        );
        assert!(parse(&["plugins", "test", "foo.mr", "--fuzz-cases", "nope"]).is_err());

        assert_eq!(
            parse(&["plugins", "check", "--kind", "widget", "w.mr"]),
            Ok(Command::Plugins(plugins::PluginsCommand::Check {
                path: PathBuf::from("w.mr"),
                kind: Some(ComponentKind::Widget),
                json: false,
                config_path: None,
            }))
        );
        assert!(matches!(
            parse(&["plugins", "test", "p.mr", "--kind=diagnostics"]),
            Ok(Command::Plugins(plugins::PluginsCommand::Test {
                kind: Some(ComponentKind::DiagnosticParser),
                ..
            }))
        ));
        assert!(parse(&["plugins", "check", "--kind", "parser", "p.mr"]).is_err());
        assert_eq!(
            parse(&["plugins", "editor"]),
            Ok(Command::Plugins(plugins::PluginsCommand::Editor {
                dir: None,
                kind: None,
                config_path: None,
            }))
        );
        assert_eq!(
            parse(&["plugins", "editor", "--dir=w", "--kind", "widget"]),
            Ok(Command::Plugins(plugins::PluginsCommand::Editor {
                dir: Some(PathBuf::from("w")),
                kind: Some(ComponentKind::Widget),
                config_path: None,
            }))
        );
        assert!(parse(&["plugins", "editor", "extra"]).is_err());
        assert!(parse(&["plugins", "test", "p.mr", "--kind"]).is_err());
    }
}
