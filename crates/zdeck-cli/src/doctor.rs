//! `zdeck doctor` environment diagnostics for Zsh, optional helpers, terminal
//! variables, and the user config file.
//!
//! `zsh` is required. Its absence makes the report unhealthy and the exit code
//! non-zero. Every other check is advisory: `ok`, `warn`, or `missing`.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::process::{Command, ExitCode, Stdio};

use zdeck_core::DeckConfig;

use crate::config::{FileConfig, no_color_requested};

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
    /// Runs `--version` on each external tool. Reads environment variables and the
    /// user config file. Never fails: problems appear as `warn` or `missing` checks.
    #[must_use]
    pub fn collect() -> Self {
        let mut checks = vec![probe_tool("zsh", true, zsh_version)];
        for name in ["carapace", "atuin", "zoxide", "git"] {
            checks.push(probe_tool(name, false, first_line_version));
        }
        checks.push(term_check());
        checks.push(colorterm_check());
        checks.push(no_color_check());
        checks.push(runtime_dir_check());
        checks.extend(config_checks());
        Self { checks }
    }

    /// Returns `true` when every required check is present.
    #[must_use]
    pub fn is_healthy(&self) -> bool {
        self.checks
            .iter()
            .all(|check| !(check.required && check.status == Status::Missing))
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
            "result: required dependency missing".to_owned()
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
/// Passing `--json` as any argument switches to JSON output. Exits successfully
/// when `zsh` is present, and with failure otherwise.
pub fn run_doctor() -> ExitCode {
    run_doctor_with_args(std::env::args_os().any(|arg| arg == "--json"))
}

/// Runs diagnostics and prints either the text table or JSON.
///
/// Returns [`ExitCode::SUCCESS`] when all required dependencies are present,
/// and [`ExitCode::FAILURE`] otherwise.
pub fn run_doctor_with_args(json: bool) -> ExitCode {
    let report = DoctorReport::collect();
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

/// Runs `<name> --version` and turns the result into a check.
fn probe_tool(name: &'static str, required: bool, version_of: fn(&str) -> Option<String>) -> Check {
    let output = Command::new(name)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let (status, detail) = match output {
        Err(_) if required => (
            Status::Missing,
            "not found on PATH (zdeck requires zsh)".to_owned(),
        ),
        Err(_) => (Status::Missing, "not found on PATH (optional)".to_owned()),
        Ok(output) if !output.status.success() => {
            (Status::Warn, format!("exited with {}", output.status))
        }
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            let first = text.lines().next().unwrap_or_default();
            version_of(first).map_or_else(
                || {
                    (
                        Status::Warn,
                        format!("unrecognized version output: {first}"),
                    )
                },
                |version| (Status::Ok, version),
            )
        }
    };
    Check {
        name,
        status,
        required,
        detail,
    }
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

/// Reports the user config file, its theme, and the effective settings it produces.
fn config_checks() -> [Check; 3] {
    let path = FileConfig::default_path();
    let (config, warning) = FileConfig::load_default();

    let file = match (warning, path) {
        (Some(warning), _) => Check {
            name: "config",
            status: Status::Warn,
            required: false,
            detail: warning,
        },
        (None, None) => Check {
            name: "config",
            status: Status::Missing,
            required: false,
            detail: "no $XDG_CONFIG_HOME or $HOME; using defaults".to_owned(),
        },
        (None, Some(path)) if path.exists() => Check {
            name: "config",
            status: Status::Ok,
            required: false,
            detail: path.display().to_string(),
        },
        (None, Some(path)) => Check {
            name: "config",
            status: Status::Missing,
            required: false,
            detail: format!("{} not found; using defaults", path.display()),
        },
    };

    let theme = match config.try_resolve_theme() {
        Ok(_) => Check {
            name: "theme",
            status: Status::Ok,
            required: false,
            detail: config.theme.clone().unwrap_or_else(|| "default".to_owned()),
        },
        Err(err) => Check {
            name: "theme",
            status: Status::Warn,
            required: false,
            detail: format!("{err}; using default theme"),
        },
    };

    let mut deck = DeckConfig::default();
    config.apply_to(&mut deck);
    let settings = Check {
        name: "settings",
        status: Status::Ok,
        required: false,
        detail: format!(
            "menu rows {}, editor lines {}, boot timeout {} ms, debounce {} ms, info panel {}",
            deck.max_menu_rows,
            deck.max_editor_lines,
            deck.boot_timeout.as_millis(),
            deck.completion_debounce.as_millis(),
            if deck.show_info_panel { "on" } else { "off" },
        ),
    };

    [file, theme, settings]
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
