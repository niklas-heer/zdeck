//! `zdeck doctor` environment diagnostics for the hosted shell, optional
//! helpers, terminal variables, the user config file, and the theme and settings
//! it selects.
//!
//! The selected shell (Zsh, or Bash 3.2+) is required. If it is missing or
//! unusable, the report is unhealthy and the exit code is non-zero. Every other
//! check is advisory: `ok`, `warn`, or `missing`.

use std::ffi::{OsStr, OsString};
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use zdeck_core::keymap::key_label;
use zdeck_core::{DeckConfig, QueryError};
use zdeck_providers::CancelToken;
use zdeck_providers::cobra::cache::default_cache_dir;
use zdeck_providers::discovery::cache::CACHE_SUBDIR;
use zdeck_providers::discovery::{SandboxStatus, sandbox_status};
use zdeck_providers::knowledge::CommandKnowledgeIndex;
use zdeck_providers::plugin::PluginProvider;
use zdeck_providers::pool::BoundedCommand;
use zdeck_shell::{
    BashCapabilities, BashTier, BashVersion, ResolvedShell, ShellKind, ShellSelector, ShellSource,
    resolve_shell,
};
use zdeck_tui::icons::IconMode;
use zdeck_tui::theme::default_omarchy_colors_path;

use crate::config::{
    AUTO_THEME, CobraSetting, FileConfig, OMARCHY_THEME, ThemeEnv, no_color_requested,
};
use crate::editor::{EditorHost, EditorResolution, SystemEditorHost, find_on_path, resolve_editor};
use crate::terminal::{
    DesktopEnv, FontProbe, IconReason, IconResolution, Multiplexer, TerminalCapabilities,
    TerminalEnv, resolve_icons, theme_env_for,
};

/// Outcome of one diagnostic check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// The check passed.
    Ok,
    /// The item is present but misconfigured or unusable as configured.
    Warn,
    /// The item is absent.
    Missing,
}

impl Status {
    /// Returns the lowercase label used in both text and JSON output.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Missing => "missing",
        }
    }
}

/// One line of the doctor report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// Tool, variable, or config item name.
    pub name: &'static str,
    /// Outcome of the check.
    pub status: Status,
    /// Whether `zdeck` cannot run without this item.
    pub required: bool,
    /// Version, value, or explanation shown next to the status.
    pub detail: String,
}

/// The config a report describes, and where it came from.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    /// Settings, or the defaults when the file is missing or broken.
    pub file: FileConfig,
    /// Why the file could not be used as written.
    pub warning: Option<String>,
    /// File the settings were looked up in.
    pub path: Option<PathBuf>,
}

impl LoadedConfig {
    /// Loads `path`, or the default config file without one, as a session would.
    #[must_use]
    pub fn load(path: Option<&Path>) -> Self {
        let (file, warning) = path.map_or_else(FileConfig::load_default, FileConfig::load_from);
        Self {
            file,
            warning,
            path: path
                .map(Path::to_path_buf)
                .or_else(FileConfig::default_path),
        }
    }
}

/// A full doctor report, built by [`DoctorReport::collect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    /// Checks in display order.
    pub checks: Vec<Check>,
}

impl DoctorReport {
    /// Reports on the local system with the default config file.
    ///
    /// See [`Self::collect_with_config`].
    #[must_use]
    pub fn collect(shell: &ResolvedShell) -> Self {
        Self::collect_with_config(shell, &LoadedConfig::load(None))
    }

    /// Probes the local system and environment and returns the report.
    ///
    /// `shell` is the shell the session would host; it is the one required
    /// check. Runs `--version` on each shell and external tool, reads
    /// environment variables, and reads the startup files `zdeck daily` uses.
    /// A program that does not answer in time is reported instead of waited for.
    /// Never fails: problems appear as `warn` or `missing` checks.
    #[must_use]
    pub fn collect_with_config(shell: &ResolvedShell, loaded: &LoadedConfig) -> Self {
        let config = &loaded.file;
        let home = env_value("HOME").map(PathBuf::from);
        let host = SystemEditorHost::from_env();
        let editor = resolve_editor();
        let term_env = TerminalEnv::from_env();
        let caps = TerminalCapabilities::from_env(&term_env);
        let fonts = FontProbe::detect(&term_env);
        let desktop = DesktopEnv::from_env(&term_env);

        let mut checks = shell_checks(shell, home.as_deref());
        if let Ok(daily_env) = crate::daily::DailyEnv::from_env() {
            checks.extend(daily_checks(&daily_env, shell.kind));
        }
        checks.push(editor_check(&editor));

        let brew_dirs = homebrew_bin_dirs(std::env::var_os("HOMEBREW_PREFIX").as_deref());
        let tool = |name| {
            let check = probe_tool(name, first_line_version);
            if check.status == Status::Missing {
                homebrew_hint(check, &brew_dirs)
            } else {
                check
            }
        };
        let carapace = tool("carapace");
        let atuin = tool("atuin");
        let zoxide = tool("zoxide");
        let git = probe_tool("git", first_line_version);
        // Installing a tool again does not help when only `PATH` misses it.
        let installed = |check: &Check| {
            check.status == Status::Ok || outside_path(check.name, &brew_dirs).is_some()
        };
        let carapace_ok = installed(&carapace);
        let atuin_ok = installed(&atuin);
        let zoxide_ok = installed(&zoxide);
        checks.extend([carapace, atuin, zoxide, git]);

        let starship = find_on_path("starship", &host);
        let starship_row = starship_check(config, starship.as_deref());
        checks.push(if starship.is_none() {
            homebrew_hint(starship_row, &brew_dirs)
        } else {
            starship_row
        });
        checks.push(task_runners_check(&host));
        checks.push(command_knowledge_check(home.as_deref()));

        checks.push(terminal_check(&caps));
        checks.push(term_check());
        checks.push(colorterm_check());
        checks.push(no_color_check());
        checks.push(runtime_dir_check());
        checks.push(fonts_check(&fonts, &caps, config.icons));
        checks.push(desktop_check(&desktop, term_env.omarchy_colors));

        checks.extend(config_checks(shell, loaded, &term_env, &caps));
        checks.push(recommendations_check(&RecommendationInput {
            editor: &editor,
            config,
            caps: &caps,
            fonts: &fonts,
            desktop: &desktop,
            omarchy_colors: term_env.omarchy_colors,
            carapace_ok,
            atuin_ok,
            zoxide_ok,
        }));
        Self { checks }
    }

    /// Returns `true` when every required check passed.
    #[must_use]
    pub fn is_healthy(&self) -> bool {
        self.checks
            .iter()
            .all(|check| !check.required || check.status == Status::Ok)
    }

    /// Renders the report as an aligned, human-readable table.
    #[must_use]
    pub fn render_text(&self) -> String {
        let mut lines = vec![
            "zdeck doctor".to_owned(),
            String::new(),
            format!("{:<18} {:<8} DETAIL", "NAME", "STATUS"),
        ];
        for check in &self.checks {
            lines.push(format!(
                "{:<18} {:<8} {}",
                check.name,
                check.status.label(),
                check.detail
            ));
        }
        lines.push(String::new());
        lines.push(if self.is_healthy() {
            "result: ok".to_owned()
        } else {
            "result: required dependency missing or unsupported".to_owned()
        });
        lines.join("\n")
    }

    /// Renders the report as a single line of JSON.
    ///
    /// Shape: `{"healthy":bool,"checks":[{"name","status","required","detail"}]}`.
    #[must_use]
    pub fn render_json(&self) -> String {
        let checks: Vec<String> = self
            .checks
            .iter()
            .map(|check| {
                format!(
                    "{{\"name\":{},\"status\":{},\"required\":{},\"detail\":{}}}",
                    json_string(check.name),
                    json_string(check.status.label()),
                    check.required,
                    json_string(&check.detail),
                )
            })
            .collect();
        format!(
            "{{\"healthy\":{},\"checks\":[{}]}}",
            self.is_healthy(),
            checks.join(",")
        )
    }
}

/// Runs environment diagnostics and prints a concise report.
///
/// Passing `--json` as any argument switches to JSON output. Checks the shell
/// plain `zdeck` would pick without a config file (see [`crate::shell`]).
/// Exits successfully when it is usable, and with failure otherwise.
pub fn run_doctor() -> ExitCode {
    let env_shell = std::env::var("SHELL").ok();
    let shell =
        crate::shell::detect_shell(env_shell.as_deref(), &crate::shell::SystemHost::from_env())
            .unwrap_or_else(ResolvedShell::default_zsh);
    run_doctor_with_args(std::env::args_os().any(|arg| arg == "--json"), &shell)
}

/// Runs diagnostics and prints either the text table or JSON.
///
/// `shell` is the shell the session would host, and the one required check.
///
/// Returns [`ExitCode::SUCCESS`] when all required dependencies are usable,
/// and [`ExitCode::FAILURE`] otherwise.
pub fn run_doctor_with_args(json: bool, shell: &ResolvedShell) -> ExitCode {
    run_doctor_with_config(json, shell, &LoadedConfig::load(None))
}

/// [`run_doctor_with_args`] for an explicitly loaded config.
pub fn run_doctor_with_config(
    json: bool,
    shell: &ResolvedShell,
    loaded: &LoadedConfig,
) -> ExitCode {
    let report = DoctorReport::collect_with_config(shell, loaded);
    let text = if json {
        report.render_json()
    } else {
        report.render_text()
    };
    let written = crate::report::write(&format!("{text}\n"));
    if report.is_healthy() {
        written
    } else {
        ExitCode::FAILURE
    }
}

/// Homebrew prefixes checked besides `$HOMEBREW_PREFIX`.
const HOMEBREW_BIN_DIRS: [&str; 3] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

/// Directories where Homebrew links commands, starting with `$HOMEBREW_PREFIX`.
fn homebrew_bin_dirs(prefix: Option<&OsStr>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = prefix
        .map(Path::new)
        .filter(|prefix| prefix.is_absolute())
        .map(|prefix| prefix.join("bin"))
        .into_iter()
        .collect();
    for dir in HOMEBREW_BIN_DIRS.map(PathBuf::from) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Finds an executable `name` in `dirs`.
fn outside_path(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let host = SystemEditorHost::default();
    dirs.iter()
        .map(|dir| dir.join(name))
        .find(|path| host.is_executable(path))
}

/// Points the check of a tool that `PATH` does not have at a copy in `dirs`, the
/// Homebrew directories. Without such a copy the check is returned unchanged.
#[must_use]
pub fn homebrew_hint(check: Check, dirs: &[PathBuf]) -> Check {
    match outside_path(check.name, dirs) {
        Some(path) => advisory(
            check.name,
            Status::Warn,
            format!(
                "installed at {}, but that directory is not on PATH; make sure your shell startup file runs `brew shellenv`",
                path.display()
            ),
        ),
        None => check,
    }
}

/// Runs `<name> --version` for an optional tool and turns the result into a check.
fn probe_tool(name: &'static str, version_of: fn(&str) -> Option<String>) -> Check {
    let (status, detail) = match run_version(Path::new(name)) {
        VersionRun::NotFound => (Status::Missing, "not found on PATH (optional)".to_owned()),
        VersionRun::Failed(code) => (Status::Warn, format!("exited with {code}")),
        VersionRun::TimedOut => (Status::Warn, timed_out()),
        VersionRun::Output(first) => version_of(&first).map_or_else(
            || {
                (
                    Status::Warn,
                    format!("unrecognized version output: {first}"),
                )
            },
            |version| (Status::Ok, version),
        ),
    };
    advisory(name, status, detail)
}

/// Result of running `<program> --version`.
enum VersionRun {
    /// The program could not be started.
    NotFound,
    /// It ran but exited unsuccessfully; holds the exit status text.
    Failed(String),
    /// It did not finish within [`VERSION_TIMEOUT`] and was stopped.
    TimedOut,
    /// It succeeded; holds the first line of standard output.
    Output(String),
}

/// Longest wait for one `--version` run.
const VERSION_TIMEOUT: Duration = Duration::from_secs(2);
/// Most `--version` output read.
const VERSION_OUTPUT_LIMIT: usize = 64 * 1024;

fn timed_out() -> String {
    format!(
        "--version gave no answer within {} s",
        VERSION_TIMEOUT.as_secs()
    )
}

/// Runs `<program> --version` without input, for at most [`VERSION_TIMEOUT`].
fn run_version(program: &Path) -> VersionRun {
    let run = BoundedCommand::new(
        program.as_os_str(),
        &["--version"],
        VERSION_TIMEOUT,
        VERSION_OUTPUT_LIMIT,
    )
    .output(&CancelToken::new());
    match run {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            VersionRun::Output(text.lines().next().unwrap_or_default().trim().to_owned())
        }
        Ok(output) => VersionRun::Failed(output.status.to_string()),
        Err(QueryError::Timeout) => VersionRun::TimedOut,
        Err(QueryError::OutputLimit) => VersionRun::Failed("too much output".to_owned()),
        Err(_) => VersionRun::NotFound,
    }
}

/// What `<shell> --version` revealed about a shell executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellProbe {
    /// The executable could not be started.
    NotFound,
    /// It ran but exited unsuccessfully; holds the exit status text.
    Failed(String),
    /// It did not answer in time and was stopped.
    TimedOut,
    /// It ran, but the version line was not recognized; holds that line.
    Unrecognized(String),
    /// Zsh with this version string.
    Zsh(String),
    /// Bash with these capabilities.
    Bash(BashCapabilities),
}

impl ShellProbe {
    /// Runs `<path> --version` and interprets it as a `kind` shell.
    #[must_use]
    pub fn run(kind: ShellKind, path: &Path) -> Self {
        match run_version(path) {
            VersionRun::NotFound => Self::NotFound,
            VersionRun::Failed(code) => Self::Failed(code),
            VersionRun::TimedOut => Self::TimedOut,
            VersionRun::Output(first) => Self::from_version_line(kind, &first),
        }
    }

    /// Interprets the first line of `--version` output as a `kind` shell.
    #[must_use]
    pub fn from_version_line(kind: ShellKind, line: &str) -> Self {
        let parsed = match kind {
            ShellKind::Zsh => zsh_version(line).map(Self::Zsh),
            ShellKind::Bash => BashVersion::parse_version(line)
                .map(|version| Self::Bash(BashCapabilities::for_version(version))),
        };
        parsed.unwrap_or_else(|| Self::Unrecognized(line.to_owned()))
    }

    /// Returns the status and a version description such as
    /// `GNU bash 5.3.0 (tier 4: full)`.
    fn describe(&self) -> (Status, String) {
        match self {
            Self::NotFound => (Status::Missing, "not found".to_owned()),
            Self::Failed(code) => (Status::Warn, format!("--version exited with {code}")),
            Self::TimedOut => (Status::Warn, timed_out()),
            Self::Unrecognized(line) => {
                (Status::Warn, format!("unrecognized version output: {line}"))
            }
            Self::Zsh(version) => (Status::Ok, format!("zsh {version}")),
            Self::Bash(caps) => {
                let text = bash_summary(caps);
                if caps.version.at_least(3, 2) {
                    (Status::Ok, text)
                } else {
                    (
                        Status::Warn,
                        format!("{text}, too old: zdeck needs bash 3.2+"),
                    )
                }
            }
        }
    }
}

/// Formats Bash capabilities as `GNU bash 5.3.0 (tier 4: full)`.
#[must_use]
pub fn bash_summary(caps: &BashCapabilities) -> String {
    let label = match caps.tier {
        BashTier::Tier4ArrayPrompt => "full",
        tier => tier.label(),
    };
    format!(
        "GNU bash {} (tier {}: {label})",
        caps.version,
        caps.tier.number()
    )
}

/// Lowercase label for where the shell choice came from.
#[must_use]
pub const fn source_label(source: ShellSource) -> &'static str {
    match source {
        ShellSource::Flag => "flag",
        ShellSource::Config => "config",
        ShellSource::EnvShell => "$SHELL",
        ShellSource::Path => "PATH",
        ShellSource::Default => "default",
    }
}

/// Builds the shell checks: the required active shell, its Bash tier notes and
/// `ble.sh` warning, and the optional other shell.
fn shell_checks(shell: &ResolvedShell, home: Option<&Path>) -> Vec<Check> {
    let probe = ShellProbe::run(shell.kind, &shell.path);
    let mut checks = vec![active_shell_check(shell, &probe)];
    if let ShellProbe::Bash(caps) = &probe {
        let hint = newer_bash_hint(&shell.path, caps.version, Path::is_file);
        checks.extend(bash_features_check(caps, hint));
    }
    if shell.kind == ShellKind::Bash {
        checks.extend(home.and_then(blesh_check));
    }
    let other = other_kind(shell.kind);
    checks.push(alternate_shell_check(
        other,
        &ShellProbe::run(other, Path::new(other.as_str())),
    ));
    checks
}

/// Reports the selected shell: version, executable, and selection source.
#[must_use]
pub fn active_shell_check(shell: &ResolvedShell, probe: &ShellProbe) -> Check {
    let source = source_label(shell.source);
    let (status, detail) = match probe {
        ShellProbe::NotFound => {
            let place = if is_bare_name(&shell.path) {
                " on PATH"
            } else {
                ""
            };
            (
                Status::Missing,
                format!(
                    "{} not found{place}; zdeck requires the selected shell [source: {source}]",
                    shell.path.display()
                ),
            )
        }
        probe => {
            let (status, text) = probe.describe();
            (
                status,
                format!("{text} at {} [source: {source}]", display_path(&shell.path)),
            )
        }
    };
    Check {
        name: shell.kind.as_str(),
        status,
        required: true,
        detail,
    }
}

/// Reports the shell `zdeck` is not using, as an optional alternative.
#[must_use]
pub fn alternate_shell_check(kind: ShellKind, probe: &ShellProbe) -> Check {
    let (status, detail) = match probe {
        ShellProbe::NotFound => (Status::Missing, "not found on PATH (optional)".to_owned()),
        probe => {
            let (status, text) = probe.describe();
            (
                status,
                format!("{text} (optional; select with --shell {kind})"),
            )
        }
    };
    advisory(kind.as_str(), status, detail)
}

/// Lists what an older Bash lacks, plus an optional upgrade hint.
#[must_use]
pub fn bash_features_check(caps: &BashCapabilities, hint: Option<String>) -> Option<Check> {
    let mut notes = caps.missing_notes();
    notes.extend(hint);
    (!notes.is_empty()).then(|| advisory("bash features", Status::Ok, notes.join("; ")))
}

/// Homebrew Bash locations checked when an old Bash, such as macOS's 3.2, is selected.
const NEWER_BASH_PATHS: [&str; 3] = [
    "/opt/homebrew/bin/bash",
    "/usr/local/bin/bash",
    "/home/linuxbrew/.linuxbrew/bin/bash",
];

/// Suggests a newer Bash when a pre-4.0 Bash is selected and one is installed.
#[must_use]
pub fn newer_bash_hint(
    selected: &Path,
    version: BashVersion,
    exists: impl Fn(&Path) -> bool,
) -> Option<String> {
    if version.at_least(4, 0) {
        return None;
    }
    NEWER_BASH_PATHS
        .iter()
        .map(Path::new)
        .find(|candidate| *candidate != selected && exists(candidate))
        .map(|candidate| {
            let path = candidate.display();
            format!(
                "a newer bash is installed at {path}; use it with --shell {path} or shell = \"{path}\""
            )
        })
}

/// Largest prefix of `~/.bashrc` read when looking for `ble.sh`.
const BASHRC_READ_LIMIT: u64 = 256 * 1024;

/// Warns when `<home>/.bashrc` loads `ble.sh`. Missing or unreadable files are skipped.
#[must_use]
pub fn blesh_check(home: &Path) -> Option<Check> {
    let path = home.join(".bashrc");
    let mut bytes = Vec::new();
    File::open(&path)
        .ok()?
        .take(BASHRC_READ_LIMIT)
        .read_to_end(&mut bytes)
        .ok()?;
    bashrc_loads_blesh(&String::from_utf8_lossy(&bytes)).then(|| {
        advisory(
            "ble.sh",
            Status::Warn,
            format!(
                "{} loads ble.sh, which replaces Readline; zdeck's bind -x bridge may not work under it",
                path.display()
            ),
        )
    })
}

/// Returns `true` when an uncommented line of a bashrc mentions `ble.sh` or `blesh`.
#[must_use]
pub fn bashrc_loads_blesh(text: &str) -> bool {
    text.lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with('#'))
        .any(|line| line.contains("ble.sh") || line.contains("blesh"))
}

/// Returns the shell family `zdeck` is not hosting.
const fn other_kind(kind: ShellKind) -> ShellKind {
    match kind {
        ShellKind::Zsh => ShellKind::Bash,
        ShellKind::Bash => ShellKind::Zsh,
    }
}

/// Whether `path` is a bare program name looked up on `PATH`.
fn is_bare_name(path: &Path) -> bool {
    path.parent()
        .is_some_and(|parent| parent.as_os_str().is_empty())
}

/// Shows where a bare program name resolves on `PATH`; other paths are shown as is.
fn display_path(path: &Path) -> String {
    if !is_bare_name(path) {
        return path.display().to_string();
    }
    std::env::var_os("PATH")
        .and_then(|dirs| {
            std::env::split_paths(&dirs)
                .map(|dir| dir.join(path))
                .find(|candidate| candidate.is_file())
        })
        .unwrap_or_else(|| path.to_path_buf())
        .display()
        .to_string()
}

/// Parses `zsh 5.9.2 (x86_64-pc-linux-gnu)` into `5.9.2`.
fn zsh_version(line: &str) -> Option<String> {
    line.split_whitespace().nth(1).map(str::to_owned)
}

/// Accepts any non-empty first line as the version string.
fn first_line_version(line: &str) -> Option<String> {
    let trimmed = line.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn command_knowledge_check(home: Option<&Path>) -> Check {
    let diag = CommandKnowledgeIndex::diagnose(home);
    let mut parts = Vec::new();
    match (diag.apropos_path, diag.cached_entries) {
        (Some(path), Some(count)) => parts.push(format!("{path} ({count} cached)")),
        (Some(path), None) => parts.push(format!("{path} (cache cold)")),
        (None, Some(count)) => parts.push(format!("cache only ({count} entries)")),
        (None, None) => {}
    }
    if let Some(root) = diag.tldr_root {
        parts.push(format!("tldr: {}", root.display()));
    }
    if parts.is_empty() {
        Check {
            name: "command-knowledge",
            status: Status::Missing,
            required: false,
            detail: "apropos and local tldr cache not found (using path provenance only)"
                .to_owned(),
        }
    } else {
        Check {
            name: "command-knowledge",
            status: Status::Ok,
            required: false,
            detail: parts.join("; "),
        }
    }
}

fn term_check() -> Check {
    let (status, detail) = match env_value("TERM") {
        None => (
            Status::Warn,
            "not set; interactive rendering may be wrong".to_owned(),
        ),
        Some(term) if term == "dumb" => (
            Status::Warn,
            "dumb terminal; colors and cursor moves are limited".to_owned(),
        ),
        Some(term) => (Status::Ok, term),
    };
    Check {
        name: "TERM",
        status,
        required: false,
        detail,
    }
}

fn colorterm_check() -> Check {
    let (status, detail) = env_value("COLORTERM").map_or_else(
        || {
            (
                Status::Missing,
                "not set (truecolor is not advertised)".to_owned(),
            )
        },
        |value| (Status::Ok, value),
    );
    Check {
        name: "COLORTERM",
        status,
        required: false,
        detail,
    }
}

fn no_color_check() -> Check {
    let (status, detail) = if no_color_requested() {
        (Status::Warn, "set; colors are disabled".to_owned())
    } else {
        (Status::Ok, "not set".to_owned())
    };
    Check {
        name: "NO_COLOR",
        status,
        required: false,
        detail,
    }
}

fn runtime_dir_check() -> Check {
    runtime_dir_check_for(
        env_value("XDG_RUNTIME_DIR").as_deref().map(Path::new),
        cfg!(target_os = "macos"),
    )
}

/// Reports where sessions keep their private files.
///
/// `optional` is set on platforms that never provide `$XDG_RUNTIME_DIR`, such as
/// macOS, where a missing value is normal. Sessions fall back to the temporary
/// directory either way.
#[must_use]
pub fn runtime_dir_check_for(dir: Option<&Path>, optional: bool) -> Check {
    use rustix::fs::{Access, access};
    let (status, detail) = match dir {
        None if optional => (Status::Ok, "not set (using temporary directory)".to_owned()),
        None => (Status::Missing, "not set".to_owned()),
        Some(dir)
            if dir.is_absolute()
                && dir.is_dir()
                && access(dir, Access::WRITE_OK | Access::EXEC_OK).is_ok() =>
        {
            (Status::Ok, dir.display().to_string())
        }
        Some(dir) => (
            Status::Warn,
            format!(
                "{} is not a writable directory; falling back to the temporary directory",
                dir.display()
            ),
        ),
    };
    advisory("XDG_RUNTIME_DIR", status, detail)
}

/// Project task runners recognized by `Alt-T` / `F3`.
const TASK_RUNNERS: &[&str] = &[
    "mise", "just", "make", "npm", "pnpm", "bun", "yarn", "cargo", "task", "mask", "xc",
];

/// Reports the resolved editor for `Alt-O` + `Ctrl-E`, `zdeck tour`, and setup
/// practice.
#[must_use]
pub fn editor_check(resolution: &EditorResolution) -> Check {
    let notes: Vec<String> = resolution
        .notes
        .iter()
        .map(crate::editor::EditorNote::describe)
        .collect();
    match (&resolution.resolved, !resolution.has_warning()) {
        (Some(ed), true) => advisory(
            "editor",
            Status::Ok,
            format!(
                "{} at {} [source: {}]",
                ed.command,
                ed.path.display(),
                ed.source.label()
            ),
        ),
        (Some(ed), false) => advisory(
            "editor",
            Status::Warn,
            format!(
                "{} at {} [source: {}]; {}",
                ed.command,
                ed.path.display(),
                ed.source.label(),
                notes.join("; ")
            ),
        ),
        (None, false) => advisory(
            "editor",
            Status::Warn,
            format!(
                "no supported editor found on PATH ({}); Alt-O Ctrl-E disabled for files (set $EDITOR or install nvim, vim, nano, or hx)",
                notes.join("; ")
            ),
        ),
        (None, true) => advisory(
            "editor",
            Status::Missing,
            "no supported editor found on PATH; Alt-O Ctrl-E disabled for files (set $EDITOR or install nvim, vim, nano, or hx)".to_owned(),
        ),
    }
}

/// Reports optional `starship` status bar integration.
#[must_use]
pub fn starship_check(config: &FileConfig, starship_path: Option<&Path>) -> Check {
    let in_lane = config
        .statusbar
        .left
        .iter()
        .chain(&config.statusbar.center)
        .chain(&config.statusbar.right)
        .any(|name| name == "starship");
    let enabled = config.statusbar.allow_starship && in_lane;
    match (enabled, config.statusbar.allow_starship, starship_path) {
        (true, _, Some(path)) => advisory(
            "starship",
            Status::Ok,
            format!("enabled in [statusbar] at {}", path.display()),
        ),
        (true, _, None) | (false, true, None) => advisory(
            "starship",
            Status::Warn,
            "enabled in [statusbar], but starship not found on PATH".to_owned(),
        ),
        (false, true, Some(path)) => advisory(
            "starship",
            Status::Ok,
            format!(
                "permitted at {} (add \"starship\" to a [statusbar] lane to show it)",
                path.display()
            ),
        ),
        (false, false, Some(path)) => advisory(
            "starship",
            Status::Ok,
            format!(
                "available at {} (optional; enable with [statusbar] allow_starship = true)",
                path.display()
            ),
        ),
        (false, false, None) => advisory(
            "starship",
            Status::Missing,
            "not found on PATH (optional)".to_owned(),
        ),
    }
}

/// Reports installed project task runners used by `Alt-T` / `F3`.
#[must_use]
pub fn task_runners_check(host: &impl EditorHost) -> Check {
    let found: Vec<&str> = TASK_RUNNERS
        .iter()
        .copied()
        .filter(|name| find_on_path(name, host).is_some())
        .collect();
    if found.is_empty() {
        advisory(
            "task-runners",
            Status::Missing,
            "none found on PATH (optional; Alt-T supports mise, just, make, npm, cargo, ...)"
                .to_owned(),
        )
    } else {
        advisory(
            "task-runners",
            Status::Ok,
            format!("{} (for Alt-T / F3 project tasks)", found.join(", ")),
        )
    }
}

/// Summarizes detected terminal capabilities, color depth, UTF-8, and
/// multiplexer/SSH context.
#[must_use]
pub fn terminal_check(caps: &TerminalCapabilities) -> Check {
    let mut parts = Vec::new();
    if let Some(emulator) = caps.emulator {
        parts.push(emulator.to_owned());
    }
    if let Some(mux) = caps.multiplexer {
        parts.push(format!("inside {}", mux.as_str()));
    }
    if caps.is_ssh {
        parts.push("SSH".to_owned());
    }
    parts.push(if caps.utf8 { "UTF-8" } else { "non-UTF-8" }.to_owned());
    let color = if caps.no_color {
        "monochrome (NO_COLOR)"
    } else if caps.ascii_only_term {
        "basic/console"
    } else if caps.truecolor {
        "truecolor"
    } else {
        "256-color fallback"
    };
    parts.push(color.to_owned());
    if caps.builtin_nerd_symbols {
        parts.push("built-in Nerd Font symbols".to_owned());
    }
    let status = if caps.ascii_only_term || !caps.utf8 {
        Status::Warn
    } else {
        Status::Ok
    };
    advisory("terminal", status, parts.join("; "))
}

/// Reports local Nerd Font availability alongside terminal built-in symbols.
#[must_use]
pub fn fonts_check(
    probe: &FontProbe,
    caps: &TerminalCapabilities,
    config_icons: Option<bool>,
) -> Check {
    match probe {
        FontProbe::SkippedSsh => advisory(
            "fonts",
            Status::Ok,
            "skipped over SSH (fonts render in your local terminal)".to_owned(),
        ),
        FontProbe::NerdFonts(families) => {
            let shown: Vec<&str> = families.iter().take(2).map(String::as_str).collect();
            let extra = families.len().saturating_sub(shown.len());
            let mut detail = if extra > 0 {
                format!("Nerd Font detected ({}, +{extra} more)", shown.join(", "))
            } else {
                format!("Nerd Font detected ({})", shown.join(", "))
            };
            if let Some(emulator) = caps.emulator.filter(|_| caps.builtin_nerd_symbols) {
                let _ = write!(detail, "; built-in symbols in {emulator}");
            }
            advisory("fonts", Status::Ok, detail)
        }
        FontProbe::NoneFound | FontProbe::Unavailable if caps.builtin_nerd_symbols => {
            let emulator = caps.emulator.unwrap_or("terminal");
            advisory(
                "fonts",
                Status::Ok,
                format!("built-in Nerd Font symbols in {emulator}"),
            )
        }
        FontProbe::NoneFound if config_icons == Some(true) => advisory(
            "fonts",
            Status::Warn,
            "no local Nerd Font detected, but icons = true is set (install a Nerd Font or set icons = false if boxes appear)".to_owned(),
        ),
        FontProbe::NoneFound => advisory(
            "fonts",
            Status::Missing,
            "no local Nerd Font detected (optional; using portable Unicode icons)".to_owned(),
        ),
        FontProbe::Unavailable => advisory(
            "fonts",
            Status::Ok,
            "unable to probe local fonts (fc-list not found; using portable Unicode icons)"
                .to_owned(),
        ),
    }
}

/// Reports the detected desktop environment and Omarchy live-theme status.
#[must_use]
pub fn desktop_check(desktop: &DesktopEnv, omarchy_colors: bool) -> Check {
    let mut detail = desktop.summary();
    if desktop.is_omarchy {
        if omarchy_colors {
            detail.push_str("; live theme colors.toml present");
        } else {
            detail.push_str("; colors.toml not found");
        }
    }
    advisory("desktop", Status::Ok, detail)
}

/// Inputs used to assemble actionable doctor recommendations.
#[allow(clippy::struct_excessive_bools)]
pub struct RecommendationInput<'a> {
    /// Editor resolution result.
    pub editor: &'a EditorResolution,
    /// Loaded user config.
    pub config: &'a FileConfig,
    /// Detected terminal capabilities.
    pub caps: &'a TerminalCapabilities,
    /// Local Nerd Font probe result.
    pub fonts: &'a FontProbe,
    /// Detected desktop environment.
    pub desktop: &'a DesktopEnv,
    /// Whether Omarchy `colors.toml` is present.
    pub omarchy_colors: bool,
    /// Whether `carapace` was detected.
    pub carapace_ok: bool,
    /// Whether `atuin` was detected.
    pub atuin_ok: bool,
    /// Whether `zoxide` was detected.
    pub zoxide_ok: bool,
}

/// Builds concise, actionable recommendations for detected gaps without
/// overriding user preferences.
#[must_use]
pub fn recommendations_check(input: &RecommendationInput<'_>) -> Check {
    let mut recs = Vec::new();
    if input.editor.resolved.is_none() {
        recs.push(
            "install nvim, vim, nano, or hx (or set $EDITOR) to enable Alt-O Ctrl-E".to_owned(),
        );
    }
    if input.desktop.is_omarchy
        && input.omarchy_colors
        && input.config.theme_spec() != AUTO_THEME
        && input.config.theme_spec() != OMARCHY_THEME
    {
        recs.push(
            "set theme = \"auto\" (or \"omarchy\") to follow Omarchy live theme changes".to_owned(),
        );
    }
    let nerd_available =
        input.caps.builtin_nerd_symbols || matches!(input.fonts, FontProbe::NerdFonts(_));
    if input.config.icons.is_none()
        && input.caps.utf8
        && !input.caps.ascii_only_term
        && nerd_available
    {
        recs.push(
            "Nerd Font available: set icons = true (or run zdeck settings) to enable Nerd Font glyphs"
                .to_owned(),
        );
    } else if input.config.icons == Some(true)
        && !input.caps.builtin_nerd_symbols
        && matches!(input.fonts, FontProbe::NoneFound)
    {
        recs.push("install a Nerd Font or set icons = false if glyphs appear as boxes".to_owned());
    }
    if !input.caps.no_color && !input.caps.truecolor && !input.caps.ascii_only_term {
        if input.caps.multiplexer == Some(Multiplexer::Tmux) {
            recs.push(
                "set COLORTERM=truecolor and enable tmux Tc/RGB for 24-bit themes".to_owned(),
            );
        } else if input.caps.likely_truecolor_capable() {
            recs.push("set COLORTERM=truecolor for 24-bit theme colors".to_owned());
        }
    }
    if !input.carapace_ok {
        recs.push("install carapace for rich subcommand and flag completions".to_owned());
    }
    if !input.atuin_ok && !input.config.local_history {
        recs.push(
            "install atuin or enable local_history in zdeck settings for cross-session history search"
                .to_owned(),
        );
    }
    if !input.zoxide_ok {
        recs.push("install zoxide for Alt-C directory jumping".to_owned());
    }

    let detail = if recs.is_empty() {
        "all set (no changes recommended)".to_owned()
    } else {
        recs.join("; ")
    };
    advisory("recommendations", Status::Ok, detail)
}

/// Reports the user config file, its theme, the shell and v0.2 settings, and the
/// effective numeric settings it produces.
fn config_checks(
    shell: &ResolvedShell,
    loaded: &LoadedConfig,
    term_env: &TerminalEnv,
    caps: &TerminalCapabilities,
) -> Vec<Check> {
    let config = &loaded.file;
    let env = config
        .accessibility
        .apply_env(theme_env_for(config.icons, caps));
    let icon_res = resolve_icons(config.icons, caps);

    let file = match (&loaded.warning, &loaded.path) {
        (Some(warning), _) => advisory("config", Status::Warn, warning.clone()),
        (None, None) => advisory(
            "config",
            Status::Missing,
            "no $XDG_CONFIG_HOME or $HOME; using defaults".to_owned(),
        ),
        (None, Some(path)) if path.exists() => {
            advisory("config", Status::Ok, path.display().to_string())
        }
        (None, Some(path)) => advisory(
            "config",
            Status::Missing,
            format!("{} not found; using defaults", path.display()),
        ),
    };

    let mut deck = DeckConfig::default();
    config.apply_to(&mut deck);
    let settings = advisory(
        "settings",
        Status::Ok,
        format!(
            "menu rows {}, editor lines {}, boot timeout {} ms, debounce {} ms, info panel {}",
            deck.max_menu_rows,
            deck.max_editor_lines,
            deck.boot_timeout.as_millis(),
            deck.completion_debounce.as_millis(),
            if deck.show_info_panel { "on" } else { "off" },
        ),
    );

    vec![
        file,
        theme_check(config, env),
        shell_setting_check(config.shell.as_deref(), shell),
        advisory(
            "up_key_mode",
            Status::Ok,
            config.up_key_setting().as_str().to_owned(),
        ),
        icons_check(config.icons, icon_res, term_env.term.as_deref()),
        advisory("cobra_complete", Status::Ok, cobra_detail(config)),
        command_discovery_check(
            config.command_discovery_enabled(),
            &sandbox_status(),
            crate::daily::probe_helper().is_some(),
            default_cache_dir().as_deref(),
        ),
        plugins_check(config),
        plugin_editor_check(loaded),
        advisory("abbr", Status::Ok, abbr_detail(config.abbr.len())),
        keys_check(config),
        advisory("accessibility", Status::Ok, config.accessibility.summary()),
        settings,
    ]
}

/// Reports `zdeck daily` startup integration for `kind`, plus each framework
/// and conflict found in the rc file with concrete guidance.
#[must_use]
pub fn daily_checks(env: &crate::daily::DailyEnv, kind: ShellKind) -> Vec<Check> {
    use crate::daily::{BlockState, FindingKind, block_state, scan_rc, stale_pin_note};
    let rc = env.rc(kind);
    let text = crate::daily::read_startup(&rc).unwrap_or_default();
    let state = block_state(&text);
    let main = match (state, env.paused()) {
        (BlockState::Absent, _) => advisory(
            "daily",
            Status::Ok,
            format!("off; `zdeck daily` sets up startup in {}", rc.display()),
        ),
        (BlockState::Present, false) => advisory(
            "daily",
            Status::Ok,
            format!("on in {}; `zdeck daily disable` removes it", rc.display()),
        ),
        (BlockState::Present, true) => advisory(
            "daily",
            Status::Ok,
            format!("on in {} but paused; `zdeck daily resume`", rc.display()),
        ),
        (BlockState::Malformed, _) => advisory(
            "daily",
            Status::Warn,
            format!(
                "{} has broken zdeck daily markers; remove the leftover lines",
                rc.display()
            ),
        ),
    };
    let mut checks = vec![match stale_pin_note(&text) {
        Some(note) => advisory("daily", Status::Warn, format!("{}; {note}", main.detail)),
        None => main,
    }];
    let findings = scan_rc(kind, &text);
    let frameworks: Vec<&str> = findings
        .iter()
        .filter(|f| f.kind == FindingKind::Framework)
        .map(|f| f.name)
        .collect();
    if !frameworks.is_empty() {
        checks.push(advisory(
            "shell framework",
            Status::Ok,
            format!("{} (works with zdeck)", frameworks.join(", ")),
        ));
    }
    checks.extend(
        findings
            .iter()
            .filter(|f| f.kind == FindingKind::Conflict)
            .map(|f| {
                advisory(
                    "rc conflict",
                    Status::Warn,
                    format!("{} at {}:{}: {}", f.name, rc.display(), f.line, f.guidance),
                )
            }),
    );
    if kind == ShellKind::Bash && state == BlockState::Present {
        checks.extend(
            crate::daily::bash_profile_note(&env.home)
                .map(|note| advisory("bash_profile", Status::Warn, note)),
        );
    }
    checks
}

/// Reports the effective `[keys]` aliases and every entry that was refused.
#[must_use]
pub fn keys_check(config: &FileConfig) -> Check {
    let (aliases, issues) = config.key_aliases();
    let accepted = aliases
        .bindings()
        .iter()
        .map(|(key, shortcut)| format!("{} -> {shortcut}", key_label(key)))
        .collect::<Vec<_>>();
    let mut detail = if accepted.is_empty() {
        "no aliases; built-in keys only".to_owned()
    } else {
        accepted.join(", ")
    };
    if issues.is_empty() {
        return advisory("keys", Status::Ok, detail);
    }
    for issue in &issues {
        detail.push_str("; skipped ");
        detail.push_str(&issue.to_string());
    }
    advisory("keys", Status::Warn, detail)
}

/// Builds an advisory (not required) check.
const fn advisory(name: &'static str, status: Status, detail: String) -> Check {
    Check {
        name,
        status,
        required: false,
        detail,
    }
}

/// Reports the `shell` setting and the shell the session actually uses.
#[must_use]
pub fn shell_setting_check(configured: Option<&str>, shell: &ResolvedShell) -> Check {
    let active = format!(
        "using {} [source: {}]",
        shell.kind,
        source_label(shell.source)
    );
    let Some(value) = configured else {
        return advisory("shell", Status::Ok, format!("not set; {active}"));
    };
    match ShellSelector::parse(value).and_then(|selector| resolve_shell(&selector, None)) {
        Ok(_) => advisory("shell", Status::Ok, format!("{value:?}; {active}")),
        Err(err) => advisory(
            "shell",
            Status::Warn,
            format!("{value:?} is invalid ({err}); {active}"),
        ),
    }
}

/// Reports the status of sandboxed Morrow plugins in the configured directory.
fn plugins_check(config: &FileConfig) -> Check {
    let plugin_cfg = config.plugin_config();
    if !plugin_cfg.enabled {
        return advisory("plugins", Status::Ok, "disabled".to_owned());
    }
    let provider = PluginProvider::from_config(&plugin_cfg);
    let loaded = provider.len();
    let failed = provider.failures().len();
    let dir = plugin_cfg
        .dir
        .as_ref()
        .map_or_else(|| "(none)".to_owned(), |p| p.display().to_string());
    if failed > 0 {
        advisory(
            "plugins",
            Status::Warn,
            format!("{loaded} loaded, {failed} failed in {dir} (run `zdeck plugins list`)"),
        )
    } else if loaded == 0 {
        advisory("plugins", Status::Ok, format!("0 loaded ({dir})"))
    } else {
        advisory("plugins", Status::Ok, format!("{loaded} loaded ({dir})"))
    }
}

/// Reports whether editors and the `morrow` CLI can resolve `import zdeck`
/// in the configured plugin, widget, and diagnostic parser folders.
fn plugin_editor_check(loaded: &LoadedConfig) -> Check {
    use zdeck_providers::registry::ComponentKind;
    let Some(root) = loaded.path.as_deref().and_then(Path::parent) else {
        return advisory(
            "plugin_editor",
            Status::Ok,
            "no config directory".to_owned(),
        );
    };
    let plugins = loaded
        .file
        .plugin_config()
        .dir
        .unwrap_or_else(|| root.join(ComponentKind::Completer.dir_name()));
    let folders = [
        (ComponentKind::Completer, plugins),
        (
            ComponentKind::Widget,
            root.join(ComponentKind::Widget.dir_name()),
        ),
        (
            ComponentKind::DiagnosticParser,
            root.join(ComponentKind::DiagnosticParser.dir_name()),
        ),
    ];
    let (attention, detail) = zdeck_providers::plugin_editor::summary(&folders);
    let status = if attention { Status::Warn } else { Status::Ok };
    advisory("plugin_editor", status, detail)
}

/// Reports what the theme setting resolves to and whether Omarchy was detected.
fn theme_check(config: &FileConfig, env: ThemeEnv) -> Check {
    let spec = config.theme_spec();
    let omarchy = default_omarchy_colors_path();
    let downgrade = if env.truecolor || env.no_color {
        ""
    } else {
        "; 256-color fallback (COLORTERM is not truecolor)"
    };
    if env.no_color {
        return advisory(
            "theme",
            Status::Ok,
            format!("{spec}: monochrome because NO_COLOR is set"),
        );
    }
    let follows_omarchy = spec == AUTO_THEME || spec == OMARCHY_THEME;
    let (status, detail) = match config.try_resolve_theme() {
        Ok(_) if follows_omarchy => omarchy_detail(spec, omarchy.as_deref()),
        Ok(theme) => {
            let flavor = if theme.is_light() { "light" } else { "dark" };
            let kind = if zdeck_tui::Theme::preset(spec).is_some() {
                "built-in"
            } else {
                "theme file"
            };
            (Status::Ok, format!("{spec} ({kind}, {flavor})"))
        }
        Err(err) => (Status::Warn, format!("{err}; using terminal colors")),
    };
    advisory("theme", status, format!("{detail}{downgrade}"))
}

/// Describes an `auto` or `omarchy` setting given the detected `colors.toml`.
fn omarchy_detail(spec: &str, colors: Option<&std::path::Path>) -> (Status, String) {
    let Some(path) = colors else {
        return (
            Status::Ok,
            format!("{spec}: terminal ANSI colors (no Omarchy colors.toml detected)"),
        );
    };
    match zdeck_tui::theme::omarchy::load_omarchy_theme_from(path) {
        Ok(_) => (
            Status::Ok,
            format!(
                "{spec}: Omarchy palette from {}, reloads live",
                path.display()
            ),
        ),
        Err(err) => (
            Status::Warn,
            format!("{spec}: Omarchy colors.toml is invalid ({err}); using terminal colors"),
        ),
    }
}

/// Reports effective icon glyphs and any fallback reason without overriding
/// user preferences.
#[must_use]
pub fn icons_check(
    config_icons: Option<bool>,
    resolution: IconResolution,
    term: Option<&str>,
) -> Check {
    let (status, detail) = match (resolution.mode, resolution.reason) {
        (IconMode::Ascii, IconReason::NonUtf8Locale) if config_icons == Some(true) => (
            Status::Warn,
            "ascii (Nerd Font requested, but the locale is not UTF-8)".to_owned(),
        ),
        (IconMode::Ascii, IconReason::NonUtf8Locale) => (
            Status::Ok,
            "ascii (fallback: locale is not UTF-8)".to_owned(),
        ),
        (IconMode::Ascii, IconReason::BasicTerminal) => {
            let name = term.unwrap_or("basic");
            let status = if config_icons == Some(true) {
                Status::Warn
            } else {
                Status::Ok
            };
            let prefix = if config_icons == Some(true) {
                "Nerd Font requested, but "
            } else {
                ""
            };
            (
                status,
                format!(
                    "ascii (fallback: {prefix}TERM={name} cannot reliably render Unicode/Nerd Font icons)"
                ),
            )
        }
        (IconMode::NerdFont, _) => (
            Status::Ok,
            "nerd font (configured via icons = true)".to_owned(),
        ),
        (IconMode::Unicode, IconReason::ConfiguredUnicode) => (
            Status::Ok,
            "unicode (configured via icons = false)".to_owned(),
        ),
        (IconMode::Unicode | IconMode::Ascii, _) => (Status::Ok, "unicode (default)".to_owned()),
    };
    advisory("icons", status, detail)
}

fn cobra_detail(config: &FileConfig) -> String {
    match config.cobra_setting() {
        CobraSetting::Explicit => "explicit (probe trusted Cobra CLIs on Tab)".to_owned(),
        CobraSetting::Off => "off".to_owned(),
        CobraSetting::Allowlist => {
            let names = config.allowlist();
            if names.is_empty() {
                "allowlist (empty, so nothing is probed)".to_owned()
            } else {
                format!("allowlist ({})", names.join(", "))
            }
        }
    }
}

/// Reports `command_discovery`, the sandbox that guards its `--help` probes and
/// where their results are cached.
///
/// The sandbox reads `Landlock ABI <n> + seccomp` on Linux, where both layers
/// are required, and `sandbox-exec` on macOS. Discovery that is on while no
/// sandbox is available warns: every probe is refused, so nothing is learned.
/// It also warns when `helper_trusted` is false: the probes run through this
/// `zdeck` executable, and the session refuses one that others could replace.
#[must_use]
pub fn command_discovery_check(
    enabled: bool,
    sandbox: &SandboxStatus,
    helper_trusted: bool,
    cache_dir: Option<&Path>,
) -> Check {
    if !enabled {
        return advisory(
            "command_discovery",
            Status::Ok,
            "off (no --help probes)".to_owned(),
        );
    }
    match sandbox {
        SandboxStatus::Unavailable(_) => advisory(
            "command_discovery",
            Status::Warn,
            format!(
                "on; sandbox {sandbox}, so --help probes are refused; \
                 set command_discovery = false to hide this"
            ),
        ),
        SandboxStatus::Landlock { .. } | SandboxStatus::SandboxExec if !helper_trusted => advisory(
            "command_discovery",
            Status::Warn,
            format!(
                "on; sandbox {sandbox}, but this zdeck executable is in a directory \
                 other users can change or in the temporary directory, so --help probes \
                 are refused; install zdeck in a directory only you or root can write"
            ),
        ),
        SandboxStatus::Landlock { .. } | SandboxStatus::SandboxExec => {
            let cache = cache_dir.map_or_else(
                || "memory only".to_owned(),
                |dir| dir.join(CACHE_SUBDIR).display().to_string(),
            );
            advisory(
                "command_discovery",
                Status::Ok,
                format!("on; sandbox {sandbox}; cache {cache}"),
            )
        }
    }
}

fn abbr_detail(count: usize) -> String {
    match count {
        0 => "none configured".to_owned(),
        1 => "1 abbreviation".to_owned(),
        n => format!("{n} abbreviations"),
    }
}

/// Returns a non-empty environment value as UTF-8 text, lossily converted.
fn env_value(name: &str) -> Option<String> {
    std::env::var_os(name)
        .filter(|value: &OsString| !value.is_empty())
        .map(|value| value.to_string_lossy().into_owned())
}

/// Encodes `value` as a JSON string literal.
fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
