//! Configuration file loading and user preferences for `zdeck`.
//!
//! The file lives at `$XDG_CONFIG_HOME/zdeck/config.toml`, or
//! `$HOME/.config/zdeck/config.toml` when `XDG_CONFIG_HOME` is unset or empty.
//! A missing file means defaults. A broken file also means defaults, plus a
//! warning string the caller can show.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use zdeck_core::keymap::{KeyAliasIssue, KeyAliases};
use zdeck_core::{DeckConfig, Micros, UpKeyMode};
use zdeck_providers::cobra::CobraMode;
use zdeck_providers::plugin::{
    Capability, CapabilityPolicy, DEFAULT_ALLOWED_ENV, DEFAULT_FUEL_LIMIT,
    DEFAULT_MEMORY_LIMIT_BYTES, DEFAULT_SLICE_FUEL, PluginConfig, PluginLimits,
    default_plugins_cache_dir, default_plugins_dir, eval_config_json,
};
use zdeck_tui::Theme;
use zdeck_tui::icons::IconMode;
use zdeck_tui::theme::ThemeError;

/// Theme setting used when `theme` is left out: Omarchy when present, else terminal ANSI.
pub const AUTO_THEME: &str = "auto";
/// Theme setting that follows the active Omarchy desktop theme.
pub const OMARCHY_THEME: &str = "omarchy";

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
/// Inclusive bounds for `[plugins] fuel_limit`.
const PLUGIN_FUEL_BOUNDS: (u64, u64) = (1_000, 5_000_000);
/// Inclusive bounds for `[plugins] memory_limit_bytes` (64 KiB ..= 32 MiB).
const PLUGIN_MEMORY_BOUNDS: (u64, u64) = (64 * 1024, 32 * 1024 * 1024);
/// Inclusive bounds for `[plugins] slice_fuel`.
const PLUGIN_SLICE_BOUNDS: (u64, u64) = (50, 50_000);
/// Inclusive bounds for `output_capture_bytes` (4 KiB ..= 4 MiB).
const OUTPUT_CAPTURE_BYTES_BOUNDS: (usize, usize) = (4 * 1024, 4 * 1024 * 1024);

/// Status line settings. Empty lanes retain the original layout.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)] // Independent, opt-in permissions in the TOML schema.
pub struct StatusBarConfig {
    #[serde(deserialize_with = "parse_position")]
    pub position: String,
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
    pub separator: String,
    pub icons: bool,
    pub allow_kubernetes: bool,
    pub allow_resources: bool,
    pub allow_starship: bool,
}

fn parse_position<'de, D: serde::Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    let value = String::deserialize(input)?;
    match value.as_str() {
        "top" | "bottom" | "both" | "hidden" => Ok(value),
        _ => Err(serde::de::Error::custom(
            "statusbar.position must be top, bottom, both or hidden",
        )),
    }
}

impl Default for StatusBarConfig {
    fn default() -> Self {
        Self {
            position: "top".into(),
            left: Vec::new(),
            center: Vec::new(),
            right: Vec::new(),
            separator: " · ".into(),
            icons: true,
            allow_kubernetes: false,
            allow_resources: false,
            allow_starship: false,
        }
    }
}

impl StatusBarConfig {
    pub fn to_bar(&self, shell: &str) -> zdeck_core::StatusBar {
        use zdeck_core::{StatusBar, StatusPosition};
        let position = match self.position.as_str() {
            "bottom" => StatusPosition::Bottom,
            "both" => StatusPosition::Both,
            "hidden" => StatusPosition::Hidden,
            _ => StatusPosition::Top,
        };
        let mut seen = BTreeSet::new();
        let mut lane = |keys: &[String]| {
            keys.iter()
                .filter(|key| {
                    key.len() <= 64
                        && !key.is_empty()
                        && key
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                        && seen.insert((*key).clone())
                })
                .take(16)
                .cloned()
                .collect::<Vec<_>>()
        };
        StatusBar {
            position,
            left: lane(&self.left),
            center: lane(&self.center),
            right: lane(&self.right),
            separator: self
                .separator
                .chars()
                .filter(|ch| !ch.is_control() && !zdeck_core::output::is_invisible(*ch))
                .take(8)
                .collect(),
            icons: self.icons,
            shell: shell.to_owned(),
            segments: Vec::new(),
        }
    }
}

/// Top-level TOML configuration loaded from `$XDG_CONFIG_HOME/zdeck/config.toml`.
///
/// Every field is optional. A field left out keeps the built-in default.
/// Numeric fields are clamped to their documented ranges when parsed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct FileConfig {
    /// Status bar layout and explicit data permissions.
    pub statusbar: StatusBarConfig,
    /// `auto` (the default), `omarchy`, a preset name, or a path to a TOML theme file.
    pub theme: Option<String>,
    /// Save completed runs across sessions. Off by default.
    pub local_history: bool,
    /// Number of completed runs to keep (1 to 1000).
    pub history_limit: Option<usize>,
    /// Literal substrings excluded from the local run log.
    pub history_exclude: Vec<String>,
    /// Hosted shell: automatic detection (default), `zsh`, `bash`, or a path.
    pub shell: Option<String>,
    /// Behavior of `Up` on a single-line prompt: `search` (default) or `cycle`.
    pub up_key_mode: Option<UpKeySetting>,
    /// Use Nerd Font icons (`true`) instead of portable Unicode symbols (default `false`).
    pub icons: Option<bool>,
    /// Cobra `__complete` probing: `explicit` (default), `off`, or `allowlist`.
    pub cobra_complete: Option<CobraSetting>,
    /// Command names that may be probed when `cobra_complete` is `allowlist` (or unset).
    pub cobra_allowlist: Option<Vec<String>>,
    /// Fish-style abbreviations expanded on `Space`, keyed by the typed word.
    pub abbr: BTreeMap<String, String>,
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
    /// Capture bounded output of the last foreground command for `Alt-O` / `Ctrl-O` (default `true`).
    pub output_capture: Option<bool>,
    /// Maximum raw bytes kept for `Alt-O` / `Ctrl-O`, clamped to `4 KiB..=4 MiB`.
    pub output_capture_bytes: Option<usize>,
    /// Enable advisory X-Ray footgun guardrails in the info panel and status bar (default `true`).
    pub guardrails: Option<bool>,
    /// Enable live X-Ray glob and shell variable existence previews (default `true`).
    pub xray_preview: Option<bool>,
    /// Enable local command knowledge (`whatis`/man, local `tldr`, binary provenance; default `true`).
    pub command_knowledge: Option<bool>,
    /// Learn subcommands and flags of installed commands without a built-in spec
    /// from their sandboxed `--help` output (default `true`).
    pub command_discovery: Option<bool>,
    /// Sandboxed Morrow completer plugin settings (`[plugins]`).
    pub plugins: PluginsSetting,
    /// Extra keys for picker shortcuts (`[keys]`), such as `history = "F5"` or
    /// `tasks = ["Ctrl-G", "Alt-1"]`. Keys with a built-in meaning are refused.
    pub keys: BTreeMap<String, KeySpecs>,
    /// Accessibility preferences (`[accessibility]`).
    pub accessibility: AccessibilitySetting,
}

/// One key or a list of keys in the `[keys]` table.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum KeySpecs {
    /// A single key, such as `"F5"`.
    One(String),
    /// Several keys for the same shortcut.
    Many(Vec<String>),
}

impl KeySpecs {
    /// Returns the key spellings in order.
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        match self {
            Self::One(spec) => std::slice::from_ref(spec),
            Self::Many(specs) => specs,
        }
    }
}

/// `[accessibility]` table accepted in `config.toml`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AccessibilitySetting {
    /// `default` or `low-distraction`.
    pub preset: Option<AccessibilityPreset>,
    /// Use the monochrome `NO_COLOR` theme. Defaults to on with `low-distraction`.
    pub monochrome: Option<bool>,
}

/// Accessibility presets accepted in `[accessibility] preset`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccessibilityPreset {
    /// Regular zdeck behavior.
    #[default]
    Default,
    /// No ghost text, no picker transitions, ASCII glyphs and, unless
    /// `monochrome = false`, the monochrome theme.
    LowDistraction,
}

impl AccessibilityPreset {
    /// Returns the spelling used in `config.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::LowDistraction => "low-distraction",
        }
    }
}

impl AccessibilitySetting {
    /// Returns whether the low-distraction preset is active.
    #[must_use]
    pub fn low_distraction(self) -> bool {
        self.preset == Some(AccessibilityPreset::LowDistraction)
    }

    /// Returns whether the monochrome theme is requested.
    #[must_use]
    pub fn monochrome(self) -> bool {
        self.monochrome.unwrap_or_else(|| self.low_distraction())
    }

    /// Applies these preferences to a theme environment: monochrome reuses the
    /// `NO_COLOR` path, and low-distraction drops icons to ASCII glyphs.
    #[must_use]
    pub fn apply_env(self, env: ThemeEnv) -> ThemeEnv {
        ThemeEnv {
            no_color: env.no_color || self.monochrome(),
            icons: if self.low_distraction() {
                IconMode::Ascii
            } else {
                env.icons
            },
            ..env
        }
    }

    /// One-line summary of the effective preferences for `zdeck doctor`.
    #[must_use]
    pub fn summary(self) -> String {
        let preset = self.preset.unwrap_or_default().as_str();
        let mut parts = vec![preset.to_owned()];
        if self.low_distraction() {
            parts.push("no ghost text, no transitions, ASCII glyphs".to_owned());
        }
        if self.monochrome() {
            parts.push("monochrome theme (as with NO_COLOR)".to_owned());
        }
        parts.join("; ")
    }
}

/// `[plugins]` table accepted in `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PluginsSetting {
    /// Whether Morrow completer plugins are enabled (default `true`).
    pub enabled: Option<bool>,
    /// Directory scanned for `.mr` / `.mrb` plugins (default `$XDG_CONFIG_HOME/zdeck/plugins`).
    pub dir: Option<PathBuf>,
    /// Permitted host capabilities (`git_branches`, `git_remotes`, `env`).
    pub allow_capabilities: Option<Vec<String>>,
    /// Explicit environment variable names readable via `zdeck.env`.
    pub allow_env: Option<Vec<String>>,
    /// Per-call instruction fuel budget (clamped to `1_000..=5_000_000`).
    pub fuel_limit: Option<u64>,
    /// Per-call peak VM memory budget in bytes (clamped to `64 KiB..=32 MiB`).
    pub memory_limit_bytes: Option<u64>,
    /// Fuel executed per cooperative preemption slice (clamped to `50..=50_000`).
    pub slice_fuel: Option<u64>,
    /// Whether the zero-config built-in project completers (`mise`, `just`,
    /// `make`, `npm`, `cargo`, `docker compose`, `ssh`) run (default `true`).
    pub builtins: Option<bool>,
}

/// `up_key_mode` values accepted in `config.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpKeySetting {
    /// `Up` opens the recall list filtered by the current buffer.
    #[default]
    Search,
    /// `Up` cycles through prefix-matching history entries in place.
    Cycle,
}

impl UpKeySetting {
    /// Returns the spelling used in `config.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Cycle => "cycle",
        }
    }

    /// Maps the setting onto the deck's [`UpKeyMode`].
    #[must_use]
    pub const fn to_mode(self) -> UpKeyMode {
        match self {
            Self::Search => UpKeyMode::Search,
            Self::Cycle => UpKeyMode::Cycle,
        }
    }
}

/// `cobra_complete` values accepted in `config.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CobraSetting {
    /// Probe any trusted Cobra binary, on explicit `Tab` only.
    #[default]
    Explicit,
    /// Never probe.
    Off,
    /// Probe only the commands listed in `cobra_allowlist`.
    Allowlist,
}

impl CobraSetting {
    /// Returns the spelling used in `config.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Off => "off",
            Self::Allowlist => "allowlist",
        }
    }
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

    /// Evaluates a pure Morrow config file (`pub fn config() -> ...`) and clamps
    /// numeric fields to their ranges.
    ///
    /// # Errors
    ///
    /// Returns [`ConfigError::Syntax`] when the script fails to compile, reaches
    /// any host extern, traps, returns `Result::Err`, or produces an invalid config shape.
    pub fn from_morrow(input: &str, origin: Option<&Path>) -> Result<Self, ConfigError> {
        let json =
            eval_config_json(input, origin).map_err(|message| ConfigError::Syntax { message })?;
        serde_json::from_str::<Self>(&json)
            .map(Self::clamped)
            .map_err(|err| ConfigError::Syntax {
                message: format!("invalid Morrow config value: {err}"),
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

    /// Loads the default config file (`config.toml`, falling back to `config.mr`
    /// in the same directory when `config.toml` does not exist).
    ///
    /// Returns defaults when neither file exists or no path can be derived.
    /// When a file exists but cannot be read or parsed, returns defaults and a
    /// warning that names the file. This never fails.
    #[must_use]
    pub fn load_default() -> (Self, Option<String>) {
        let Some(toml_path) = Self::default_path() else {
            return (Self::default(), None);
        };
        if toml_path.exists() {
            return Self::load_from(&toml_path);
        }
        let mr_path = toml_path.with_extension("mr");
        if mr_path.exists() {
            return Self::load_from(&mr_path);
        }
        (Self::default(), None)
    }

    /// Loads a config file (`.toml` or pure Morrow `.mr`) from `path` with the
    /// same fallback rules as [`FileConfig::load_default`].
    #[must_use]
    pub fn load_from(path: &Path) -> (Self, Option<String>) {
        let is_morrow = path
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mr"));
        match std::fs::read_to_string(path) {
            Ok(source) => {
                let parsed = if is_morrow {
                    Self::from_morrow(&source, Some(path))
                } else {
                    Self::from_toml(&source)
                };
                match parsed {
                    Ok(config) => (config, None),
                    Err(err) => {
                        // A typo in the bar, keys or accessibility tables must not
                        // reset the hosted shell, abbreviations or plugin permissions.
                        let restored = (!is_morrow)
                            .then(|| {
                                let mut table = toml::from_str::<toml::Table>(&source).ok()?;
                                // Check each section independently so a bad key binding cannot
                                // discard a working status bar or accessibility preference.
                                for name in ["statusbar", "keys", "accessibility"] {
                                    let Some(value) = table.get(name) else {
                                        continue;
                                    };
                                    let mut probe = toml::Table::new();
                                    probe.insert(name.to_owned(), value.clone());
                                    if toml::Value::Table(probe).try_into::<Self>().is_err() {
                                        table.remove(name);
                                    }
                                }
                                toml::Value::Table(table)
                                    .try_into::<Self>()
                                    .ok()
                                    .map(Self::clamped)
                            })
                            .flatten();
                        (
                            restored.unwrap_or_default(),
                            Some(format!("{}: {err}", path.display())),
                        )
                    }
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => (Self::default(), None),
            Err(err) => (
                Self::default(),
                Some(format!("cannot read {}: {err}", path.display())),
            ),
        }
    }

    /// Returns the effective theme setting: the configured value, or [`AUTO_THEME`].
    #[must_use]
    pub fn theme_spec(&self) -> &str {
        self.theme
            .as_deref()
            .filter(|spec| !spec.is_empty())
            .unwrap_or(AUTO_THEME)
    }

    /// Returns the effective `up_key_mode` setting (default `search`).
    #[must_use]
    pub fn up_key_setting(&self) -> UpKeySetting {
        self.up_key_mode.unwrap_or_default()
    }

    /// Returns whether `--help` command discovery is on (default `true`).
    #[must_use]
    pub fn command_discovery_enabled(&self) -> bool {
        self.command_discovery.unwrap_or(true)
    }

    /// Returns the effective `cobra_complete` setting.
    ///
    /// Left unset, a non-empty `cobra_allowlist` selects `allowlist`; otherwise `explicit`.
    #[must_use]
    pub fn cobra_setting(&self) -> CobraSetting {
        self.cobra_complete.unwrap_or_else(|| {
            if self.allowlist().is_empty() {
                CobraSetting::Explicit
            } else {
                CobraSetting::Allowlist
            }
        })
    }

    /// Maps the Cobra settings onto the provider's [`CobraMode`].
    #[must_use]
    pub fn cobra_mode(&self) -> CobraMode {
        match self.cobra_setting() {
            CobraSetting::Explicit => CobraMode::Explicit,
            CobraSetting::Off => CobraMode::Off,
            CobraSetting::Allowlist => CobraMode::Allowlist(self.allowlist().to_vec()),
        }
    }

    /// Returns the configured Cobra allowlist (empty when unset).
    #[must_use]
    pub fn allowlist(&self) -> &[String] {
        self.cobra_allowlist.as_deref().unwrap_or_default()
    }

    /// Validates the `[keys]` table into aliases plus one issue per skipped entry.
    #[must_use]
    pub fn key_aliases(&self) -> (KeyAliases, Vec<KeyAliasIssue>) {
        KeyAliases::build(self.keys.iter().flat_map(|(name, specs)| {
            specs
                .as_slice()
                .iter()
                .map(move |spec| (name.as_str(), spec.as_str()))
        }))
    }

    /// Returns whether Nerd Font icons were requested.
    #[must_use]
    pub fn nerd_font_icons(&self) -> bool {
        self.icons.unwrap_or(false)
    }

    /// Builds the [`PluginConfig`] from `[plugins]` settings and safe defaults.
    #[must_use]
    pub fn plugin_config(&self) -> PluginConfig {
        let enabled = self.plugins.enabled.unwrap_or(true);
        let dir = self
            .plugins
            .dir
            .clone()
            .map(|path| expand_tilde(&path))
            .or_else(default_plugins_dir);
        let allowed = self.plugins.allow_capabilities.as_deref().map_or_else(
            || CapabilityPolicy::default().allowed,
            |list| {
                list.iter()
                    .filter_map(|name| {
                        Capability::from_short_name(name).or_else(|| Capability::from_name(name))
                    })
                    .collect::<BTreeSet<_>>()
            },
        );
        let allowed_env = self.plugins.allow_env.as_deref().map_or_else(
            || {
                DEFAULT_ALLOWED_ENV
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect()
            },
            |list| list.iter().cloned().collect::<BTreeSet<_>>(),
        );
        let mut limits = PluginLimits::default();
        limits.vm.fuel = self
            .plugins
            .fuel_limit
            .unwrap_or(DEFAULT_FUEL_LIMIT)
            .clamp(PLUGIN_FUEL_BOUNDS.0, PLUGIN_FUEL_BOUNDS.1);
        limits.vm.memory_bytes = self
            .plugins
            .memory_limit_bytes
            .unwrap_or(DEFAULT_MEMORY_LIMIT_BYTES)
            .clamp(PLUGIN_MEMORY_BOUNDS.0, PLUGIN_MEMORY_BOUNDS.1);
        limits.slice_fuel = self
            .plugins
            .slice_fuel
            .unwrap_or(DEFAULT_SLICE_FUEL)
            .clamp(PLUGIN_SLICE_BOUNDS.0, PLUGIN_SLICE_BOUNDS.1);
        PluginConfig {
            enabled,
            dir,
            cache_dir: default_plugins_cache_dir(),
            policy: CapabilityPolicy {
                allowed,
                allowed_env,
                require_declared_reads: true,
            },
            limits,
            builtins_enabled: self.plugins.builtins.unwrap_or(true),
        }
    }
}

/// Expands a leading `~` or `~/...` against `$HOME`, leaving other paths intact.
fn expand_tilde(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) else {
        return path.to_path_buf();
    };
    if text == "~" {
        PathBuf::from(home)
    } else if let Some(rest) = text.strip_prefix("~/") {
        PathBuf::from(home).join(rest)
    } else {
        path.to_path_buf()
    }
}

impl FileConfig {
    /// Builds the session [`DeckConfig`] from built-in defaults and this file.
    ///
    /// Besides [`FileConfig::apply_to`], this fills in the v0.2 defaults (`Up`
    /// searches history), the abbreviations, the `F2` theme list, and the active
    /// theme name. `omarchy_available` adds the `omarchy` entry to the picker.
    #[must_use]
    pub fn to_deck_config(&self, omarchy_available: bool) -> DeckConfig {
        let mut config = DeckConfig::default();
        self.apply_to(&mut config);
        config.up_key_mode = self.up_key_setting().to_mode();
        config.abbrs.clone_from(&self.abbr);
        config.available_themes = Theme::available_theme_entries(omarchy_available);
        self.theme_spec().clone_into(&mut config.active_theme);
        config
    }

    /// Applies file configuration overrides onto a [`DeckConfig`].
    ///
    /// Fields left out keep their current value. Numeric fields are clamped again,
    /// so a `FileConfig` built in code gets the same bounds as one parsed from TOML.
    pub fn apply_to(&self, target: &mut DeckConfig) {
        if self.statusbar != StatusBarConfig::default() {
            target.status_bar = self.statusbar.to_bar(&target.status_bar.shell);
        }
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
        if let Some(mode) = self.up_key_mode {
            target.up_key_mode = mode.to_mode();
        }
        if !self.abbr.is_empty() {
            target.abbrs.clone_from(&self.abbr);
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
        if let Some(capture) = self.output_capture {
            target.output_capture = capture;
        }
        if let Some(bytes) = self.output_capture_bytes {
            target.output_capture_bytes =
                bytes.clamp(OUTPUT_CAPTURE_BYTES_BOUNDS.0, OUTPUT_CAPTURE_BYTES_BOUNDS.1);
        }
        if let Some(guardrails) = self.guardrails {
            target.guardrails = guardrails;
        }
        if let Some(xray_preview) = self.xray_preview {
            target.xray_preview = xray_preview;
        }
        if let Some(command_knowledge) = self.command_knowledge {
            target.command_knowledge = command_knowledge;
        }
        if let Some(command_discovery) = self.command_discovery {
            target.command_discovery = command_discovery;
        }
        if !self.keys.is_empty() {
            target.key_aliases = self.key_aliases().0;
        }
        if self.accessibility.low_distraction() {
            target.low_distraction = true;
            target.status_bar.icons = false;
        }
    }

    /// Resolves the configured theme, returning an error for an unreadable or
    /// invalid theme file or an unknown preset path.
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError`] when the theme setting cannot be read or parsed.
    pub fn try_resolve_theme(&self) -> Result<Theme, ThemeError> {
        Theme::try_resolve(Some(self.theme_spec()), no_color_requested())
    }

    /// Resolves the session theme for `env`: the effective theme setting with
    /// icons applied and truecolor downgraded when the terminal lacks it.
    ///
    /// Falls back to terminal ANSI colors when the setting is invalid.
    #[must_use]
    pub fn session_theme(&self, env: ThemeEnv) -> Theme {
        build_theme(self.theme_spec(), env).unwrap_or_else(|_| env.finish(Theme::default_ansi()))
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
        // A Space-triggered abbreviation must be one non-empty word.
        self.abbr
            .retain(|name, expansion| is_abbr_name(name) && !expansion.is_empty());
        self
    }
}

/// Returns `true` when `name` can be typed as one word and expanded on `Space`.
#[must_use]
pub fn is_abbr_name(name: &str) -> bool {
    !name.is_empty() && !name.chars().any(char::is_whitespace)
}

/// Terminal capabilities and preferences that shape every resolved theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeEnv {
    /// `NO_COLOR` is set: every theme becomes monochrome.
    pub no_color: bool,
    /// The terminal advertises truecolor (`COLORTERM=truecolor` or `24bit`).
    pub truecolor: bool,
    /// Glyph family for prompts, rows, and markers.
    pub icons: IconMode,
}

impl ThemeEnv {
    /// Reads `NO_COLOR`, `COLORTERM`, and the locale from the process environment.
    ///
    /// `nerd_font` is the `icons` setting. A non-UTF-8 locale forces ASCII glyphs.
    #[must_use]
    pub fn detect(nerd_font: bool) -> Self {
        let var = std::env::var_os;
        Self {
            no_color: no_color_requested(),
            truecolor: truecolor_from(var("COLORTERM").as_deref()),
            icons: icon_mode_for(
                nerd_font,
                utf8_locale(
                    var("LC_ALL").as_deref(),
                    var("LC_CTYPE").as_deref(),
                    var("LANG").as_deref(),
                ),
            ),
        }
    }

    /// Applies the glyph family and, without truecolor, the xterm-256 downgrade.
    #[must_use]
    pub fn finish(self, theme: Theme) -> Theme {
        let theme = theme.with_icon_mode(self.icons);
        if self.truecolor || self.no_color {
            theme
        } else {
            theme.downgrade_256()
        }
    }

    /// Returns a copy using `icons` as the glyph family, still honoring the locale.
    ///
    /// Used by previews that toggle the `icons` setting live.
    #[must_use]
    pub const fn with_nerd_font(self, nerd_font: bool) -> Self {
        let icons = match (self.icons, nerd_font) {
            (IconMode::Ascii, _) => IconMode::Ascii,
            (_, true) => IconMode::NerdFont,
            (_, false) => IconMode::Unicode,
        };
        Self { icons, ..self }
    }
}

/// Resolves a theme setting (`auto`, `omarchy`, a preset, or a file) for `env`.
///
/// # Errors
///
/// Returns [`ThemeError`] when the setting names a missing Omarchy theme or an
/// unreadable or invalid theme file.
pub fn build_theme(spec: &str, env: ThemeEnv) -> Result<Theme, ThemeError> {
    Theme::try_resolve(Some(spec), env.no_color).map(|theme| env.finish(theme))
}

/// Chooses the glyph family from the `icons` setting and whether the locale is UTF-8.
#[must_use]
pub const fn icon_mode_for(nerd_font: bool, utf8: bool) -> IconMode {
    match (utf8, nerd_font) {
        (false, _) => IconMode::Ascii,
        (true, true) => IconMode::NerdFont,
        (true, false) => IconMode::Unicode,
    }
}

/// Returns `true` when `COLORTERM` advertises 24-bit color.
#[must_use]
pub fn truecolor_from(colorterm: Option<&OsStr>) -> bool {
    colorterm.and_then(OsStr::to_str).is_some_and(|value| {
        value.eq_ignore_ascii_case("truecolor") || value.eq_ignore_ascii_case("24bit")
    })
}

/// Returns whether the effective locale uses UTF-8.
///
/// The first non-empty of `LC_ALL`, `LC_CTYPE`, and `LANG` decides. With none set,
/// modern terminals are assumed to be UTF-8.
#[must_use]
pub fn utf8_locale(lc_all: Option<&OsStr>, lc_ctype: Option<&OsStr>, lang: Option<&OsStr>) -> bool {
    let Some(locale) = [lc_all, lc_ctype, lang]
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
    else {
        return true;
    };
    let locale = locale.to_string_lossy().to_ascii_lowercase();
    locale.contains("utf-8") || locale.contains("utf8")
}

/// Returns `true` when an Omarchy `colors.toml` is installed.
#[must_use]
pub fn omarchy_available() -> bool {
    zdeck_tui::theme::default_omarchy_colors_path().is_some()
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
