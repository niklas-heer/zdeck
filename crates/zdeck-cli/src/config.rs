//! Configuration file loading and user preferences for `zdeck`.
//!
//! The file lives at `$XDG_CONFIG_HOME/zdeck/config.toml`, or
//! `$HOME/.config/zdeck/config.toml` when `XDG_CONFIG_HOME` is unset or empty.
//! A missing file means defaults. A broken file also means defaults, plus a
//! warning string the caller can show.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use zdeck_core::{DeckConfig, Micros};
use zdeck_tui::Theme;
use zdeck_tui::theme::ThemeError;

/// Inclusive bounds for `max_menu_rows`.
const MENU_ROWS_BOUNDS: (u16, u16) = (1, 30);
/// Inclusive bounds for `max_editor_lines`.
const EDITOR_LINES_BOUNDS: (u16, u16) = (1, 24);
/// Inclusive bounds for `boot_timeout_ms`.
const BOOT_TIMEOUT_BOUNDS: (u64, u64) = (500, 30_000);
/// Inclusive bounds for `completion_debounce_ms`.
const COMPLETION_DEBOUNCE_BOUNDS: (u64, u64) = (0, 1_000);
/// Inclusive bounds for `cursor_query_timeout_ms`.
const CURSOR_QUERY_TIMEOUT_BOUNDS: (u64, u64) = (100, 5_000);

/// Top-level TOML configuration loaded from `$XDG_CONFIG_HOME/zdeck/config.toml`.
///
/// Every field is optional. A field left out keeps the built-in default.
/// Numeric fields are clamped to their documented ranges when parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct FileConfig {
    /// Theme preset name, or a path to a TOML theme file.
    pub theme: Option<String>,
    /// Whether to display the contextual info panel.
    pub show_info_panel: Option<bool>,
    /// Maximum visible completion menu rows, clamped to `1..=30`.
    pub max_menu_rows: Option<u16>,
    /// Maximum visible editor lines, clamped to `1..=24`.
    pub max_editor_lines: Option<u16>,
    /// Minimum command duration in milliseconds before the duration badge shows.
    pub duration_threshold_ms: Option<u64>,
    /// Handshake timeout in milliseconds, clamped to `500..=30_000`.
    pub boot_timeout_ms: Option<u64>,
    /// Completion debounce in milliseconds, clamped to `0..=1_000`.
    pub completion_debounce_ms: Option<u64>,
    /// Timeout in milliseconds for the terminal's cursor position reply, clamped to
    /// `100..=5_000`.
    pub cursor_query_timeout_ms: Option<u64>,
}

/// Reasons a config file cannot be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// The source is not valid TOML or has a field of the wrong type.
    Syntax {
        /// Parser message.
        message: String,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { message } => write!(f, "invalid config TOML: {message}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl FileConfig {
    /// Parses a config file from TOML and clamps numeric fields to their ranges.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Syntax`] when the input is not valid TOML or a field
    /// has the wrong type.
    pub fn from_toml(input: &str) -> Result<Self, ConfigError> {
        toml::from_str::<Self>(input)
            .map(Self::clamped)
            .map_err(|err| ConfigError::Syntax {
                message: err.to_string(),
            })
    }

    /// Returns the config path derived from the process environment, if any.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        path_from_env(
            std::env::var_os("XDG_CONFIG_HOME"),
            std::env::var_os("HOME"),
        )
    }

    /// Loads the default config file.
    ///
    /// Returns defaults when the file is missing or no path can be derived.
    /// When the file exists but cannot be read or parsed, returns defaults and a
    /// warning that names the file. This never fails.
    #[must_use]
    pub fn load_default() -> (Self, Option<String>) {
        Self::default_path().map_or_else(|| (Self::default(), None), |path| Self::load_from(&path))
    }

    /// Loads a config file from `path` with the same rules as [`FileConfig::load_default`].
    #[must_use]
    pub fn load_from(path: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(source) => match Self::from_toml(&source) {
                Ok(config) => (config, None),
                Err(err) => (Self::default(), Some(format!("{}: {err}", path.display()))),
            },
            Err(err) if err.kind() == io::ErrorKind::NotFound => (Self::default(), None),
            Err(err) => (
                Self::default(),
                Some(format!("cannot read {}: {err}", path.display())),
            ),
        }
    }

    /// Applies file configuration overrides onto a [`DeckConfig`].
    ///
    /// Fields left out keep their current value. Numeric fields are clamped again,
    /// so a `FileConfig` built in code gets the same bounds as one parsed from TOML.
    pub fn apply_to(&self, target: &mut DeckConfig) {
        if let Some(show) = self.show_info_panel {
            target.show_info_panel = show;
        }
        if let Some(rows) = self.max_menu_rows {
            target.max_menu_rows = rows.clamp(MENU_ROWS_BOUNDS.0, MENU_ROWS_BOUNDS.1);
        }
        if let Some(lines) = self.max_editor_lines {
            target.max_editor_lines = lines.clamp(EDITOR_LINES_BOUNDS.0, EDITOR_LINES_BOUNDS.1);
        }
        if let Some(ms) = self.duration_threshold_ms {
            target.duration_threshold_ms = ms;
        }
        if let Some(ms) = self.boot_timeout_ms {
            target.boot_timeout =
                Micros::from_millis(ms.clamp(BOOT_TIMEOUT_BOUNDS.0, BOOT_TIMEOUT_BOUNDS.1));
        }
        if let Some(ms) = self.completion_debounce_ms {
            target.completion_debounce = Micros::from_millis(
                ms.clamp(COMPLETION_DEBOUNCE_BOUNDS.0, COMPLETION_DEBOUNCE_BOUNDS.1),
            );
        }
        if let Some(ms) = self.cursor_query_timeout_ms {
            target.cursor_query_timeout = Micros::from_millis(
                ms.clamp(CURSOR_QUERY_TIMEOUT_BOUNDS.0, CURSOR_QUERY_TIMEOUT_BOUNDS.1),
            );
        }
    }

    /// Resolves the configured theme, honoring `NO_COLOR` first.
    ///
    /// Falls back to the default theme when the theme setting is invalid. Use
    /// [`FileConfig::try_resolve_theme`] to get the error instead.
    #[must_use]
    pub fn resolve_theme(&self) -> Theme {
        Theme::resolve(self.theme.as_deref(), no_color_requested())
    }

    /// Resolves the configured theme, returning an error for an unreadable or
    /// invalid theme file or an unknown preset path.
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError`] when the theme setting cannot be read or parsed.
    pub fn try_resolve_theme(&self) -> Result<Theme, ThemeError> {
        Theme::try_resolve(self.theme.as_deref(), no_color_requested())
    }

    /// Returns a copy with numeric fields clamped to their documented ranges.
    fn clamped(mut self) -> Self {
        self.max_menu_rows = self
            .max_menu_rows
            .map(|rows| rows.clamp(MENU_ROWS_BOUNDS.0, MENU_ROWS_BOUNDS.1));
        self.max_editor_lines = self
            .max_editor_lines
            .map(|lines| lines.clamp(EDITOR_LINES_BOUNDS.0, EDITOR_LINES_BOUNDS.1));
        self.boot_timeout_ms = self
            .boot_timeout_ms
            .map(|ms| ms.clamp(BOOT_TIMEOUT_BOUNDS.0, BOOT_TIMEOUT_BOUNDS.1));
        self.completion_debounce_ms = self
            .completion_debounce_ms
            .map(|ms| ms.clamp(COMPLETION_DEBOUNCE_BOUNDS.0, COMPLETION_DEBOUNCE_BOUNDS.1));
        self.cursor_query_timeout_ms = self
            .cursor_query_timeout_ms
            .map(|ms| ms.clamp(CURSOR_QUERY_TIMEOUT_BOUNDS.0, CURSOR_QUERY_TIMEOUT_BOUNDS.1));
        self
    }
}

/// Returns `true` when `NO_COLOR` is set to a non-empty value.
#[must_use]
pub fn no_color_requested() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
}

/// Builds the config path from `XDG_CONFIG_HOME` or `HOME`, without reading the environment.
///
/// An empty value counts as unset. Returns `None` when neither variable gives a base directory.
#[must_use]
pub fn path_from_env(xdg_config_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let base = match non_empty(xdg_config_home) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(non_empty(home)?).join(".config"),
    };
    Some(base.join("zdeck").join("config.toml"))
}

fn non_empty(value: Option<OsString>) -> Option<OsString> {
    value.filter(|value| !value.is_empty())
}
