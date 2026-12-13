//! `zdeck doctor` environment diagnostics for the hosted shell, optional
//! helpers, terminal variables, the user config file, and the theme and settings
//! it selects.
//!
//! The selected shell (Zsh, or Bash 3.2+) is required. If it is missing or
//! unusable, the report is unhealthy and the exit code is non-zero. Every other
//! check is advisory: `ok`, `warn`, or `missing`.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use zdeck_core::DeckConfig;
use zdeck_providers::knowledge::CommandKnowledgeIndex;
use zdeck_providers::plugin::PluginProvider;
use zdeck_shell::{
    BashCapabilities, BashTier, BashVersion, ResolvedShell, ShellKind, ShellSelector, ShellSource,
    resolve_shell,
};
use zdeck_tui::icons::IconMode;
use zdeck_tui::theme::default_omarchy_colors_path;

use crate::config::{
    AUTO_THEME, CobraSetting, FileConfig, OMARCHY_THEME, ThemeEnv, no_color_requested,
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

/// A full doctor report, built by [`DoctorReport::collect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    /// Checks in display order.
    pub checks: Vec<Check>,
}

impl DoctorReport {
    /// Probes the local system and environment and returns the report.
    ///
    /// `shell` is the shell the session would host; it is the one required
    /// check. Runs `--version` on each shell and external tool, reads
    /// environment variables, the user config file, and (for Bash) `~/.bashrc`.
    /// Never fails: problems appear as `warn` or `missing` checks.
    #[must_use]
    pub fn collect(shell: &ResolvedShell) -> Self {
        let home = env_value("HOME").map(PathBuf::from);
        let mut checks = shell_checks(shell, home.as_deref());
        for name in ["carapace", "atuin", "zoxide", "git"] {
            checks.push(probe_tool(name, first_line_version));
        }
        checks.push(command_knowledge_check(home.as_deref()));
        checks.push(term_check());
        checks.push(colorterm_check());
        checks.push(no_color_check());
        checks.push(runtime_dir_check());
        checks.extend(config_checks(shell));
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
    let report = DoctorReport::collect(shell);
    if json {
        println!("{}", report.render_json());
    } else {
        println!("{}", report.render_text());
    }
    if report.is_healthy() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Runs `<name> --version` for an optional tool and turns the result into a check.
fn probe_tool(name: &'static str, version_of: fn(&str) -> Option<String>) -> Check {
    let (status, detail) = match run_version(Path::new(name)) {
        VersionRun::NotFound => (Status::Missing, "not found on PATH (optional)".to_owned()),
        VersionRun::Failed(code) => (Status::Warn, format!("exited with {code}")),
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
    /// It succeeded; holds the first line of standard output.
    Output(String),
}

/// Runs `<program> --version` with no input and no stderr.
fn run_version(program: &Path) -> VersionRun {
    let output = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match output {
        Err(_) => VersionRun::NotFound,
        Ok(output) if !output.status.success() => VersionRun::Failed(output.status.to_string()),
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            VersionRun::Output(text.lines().next().unwrap_or_default().trim().to_owned())
        }
    }
}

/// What `<shell> --version` revealed about a shell executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellProbe {
    /// The executable could not be started.
    NotFound,
    /// It ran but exited unsuccessfully; holds the exit status text.
    Failed(String),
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
        let hint = if cfg!(target_os = "macos") {
            newer_bash_hint(&shell.path, caps.version, Path::is_file)
        } else {
            None
        };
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

/// Homebrew Bash locations checked when stock macOS Bash 3.2 is selected.
const NEWER_BASH_PATHS: [&str; 2] = ["/opt/homebrew/bin/bash", "/usr/local/bin/bash"];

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
    let (status, detail) = env_value("XDG_RUNTIME_DIR").map_or_else(
        || (Status::Missing, "not set".to_owned()),
        |dir| (Status::Ok, dir),
    );
    Check {
        name: "XDG_RUNTIME_DIR",
        status,
        required: false,
        detail,
    }
}

/// Reports the user config file, its theme, the shell and v0.2 settings, and the
/// effective numeric settings it produces.
fn config_checks(shell: &ResolvedShell) -> Vec<Check> {
    let path = FileConfig::default_path();
    let (config, warning) = FileConfig::load_default();
    let env = ThemeEnv::detect(config.nerd_font_icons());

    let file = match (warning, path) {
        (Some(warning), _) => advisory("config", Status::Warn, warning),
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
        theme_check(&config, env),
        shell_setting_check(config.shell.as_deref(), shell),
        advisory(
            "up_key_mode",
            Status::Ok,
            config.up_key_setting().as_str().to_owned(),
        ),
        advisory("icons", Status::Ok, icons_detail(&config, env)),
        advisory("cobra_complete", Status::Ok, cobra_detail(&config)),
        plugins_check(&config),
        advisory("abbr", Status::Ok, abbr_detail(config.abbr.len())),
        settings,
    ]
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

fn icons_detail(config: &FileConfig, env: ThemeEnv) -> String {
    match (env.icons, config.nerd_font_icons()) {
        (IconMode::Ascii, true) => {
            "ascii (Nerd Font requested, but the locale is not UTF-8)".to_owned()
        }
        (IconMode::Ascii, false) => "ascii (the locale is not UTF-8)".to_owned(),
        (IconMode::NerdFont, _) => "nerd font".to_owned(),
        (IconMode::Unicode, _) => "unicode".to_owned(),
    }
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
