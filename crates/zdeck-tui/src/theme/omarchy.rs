//! Omarchy `colors.toml` palette parsing and default file locations.
//!
//! Omarchy writes the active desktop theme as flat TOML keys such as
//! `background = "#1e1e2e"`. Unknown and non-color keys (for example
//! `hyprland_active_border = "rgba(...) 45deg"`) are ignored. The resulting
//! theme runs through the same contrast floors as the built-in presets and
//! never paints the terminal background, so Omarchy's translucent terminals
//! keep their look.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use ratatui::style::Color;
use toml::{Table, Value};

use super::Theme;
use super::derive::blend_rgb;
use super::error::ThemeError;
use super::palette::{BaseColors, Palette};

/// Path of the palette file below an Omarchy state directory's `current` link.
const COLORS_FILE: &str = "theme/colors.toml";

/// Parses an Omarchy `colors.toml` into a [`Theme`].
///
/// `foreground` and the six hues `red`, `green`, `yellow`, `blue`, `magenta`, and
/// `cyan` are required (each hue may come from its `bright_` variant instead).
/// Optional keys fall back: `background` to `dark_background` or the `mode`
/// (`"light"` or `"dark"`), `accent` to `blue`, `muted` to `dark_foreground` or a
/// foreground/background blend, `orange` to `yellow`, and `selection` to an
/// accent/background blend.
///
/// # Errors
///
/// Returns [`ThemeError::Syntax`] for malformed TOML, [`ThemeError::InvalidColor`]
/// for a known color key that is not `#rrggbb`, and [`ThemeError::MissingColor`]
/// when a required color is absent.
pub fn parse_omarchy_toml(source: &str) -> Result<Theme, ThemeError> {
    let table: Table = source
        .parse()
        .map_err(|err: toml::de::Error| ThemeError::Syntax {
            message: err.to_string(),
        })?;
    let base = base_colors(&table)?;
    Ok(Theme::from_palette(Palette::derive(&base)))
}

/// Reads and parses the active Omarchy theme from its default location.
///
/// # Errors
///
/// Returns [`ThemeError::OmarchyNotFound`] when no Omarchy theme is installed,
/// [`ThemeError::Io`] when the file cannot be read, and any error from
/// [`parse_omarchy_toml`].
pub fn load_omarchy_theme() -> Result<Theme, ThemeError> {
    let path = default_omarchy_colors_path().ok_or(ThemeError::OmarchyNotFound)?;
    load_omarchy_theme_from(&path)
}

/// Reads and parses an Omarchy `colors.toml` at `path`.
///
/// # Errors
///
/// Returns [`ThemeError::Io`] when the file cannot be read, and any error from
/// [`parse_omarchy_toml`].
pub fn load_omarchy_theme_from(path: &Path) -> Result<Theme, ThemeError> {
    let source = std::fs::read_to_string(path).map_err(|err| ThemeError::Io {
        path: path.display().to_string(),
        message: err.to_string(),
    })?;
    parse_omarchy_toml(&source)
}

/// Returns the active Omarchy `colors.toml`, if one exists.
///
/// Checks `$XDG_STATE_HOME/omarchy/current/theme/colors.toml`, then
/// `$HOME/.local/state/omarchy/current/theme/colors.toml`.
#[must_use]
pub fn default_omarchy_colors_path() -> Option<PathBuf> {
    env_state_dirs()
        .into_iter()
        .map(|dir| dir.join("current").join(COLORS_FILE))
        .find(|path| path.is_file())
}

/// Returns the Omarchy `.../omarchy/current` directory, if one exists.
///
/// Omarchy replaces `current/theme` on every theme switch and then writes
/// `current/theme.generation`, so a live watcher observes this directory rather
/// than `colors.toml` itself.
#[must_use]
pub fn default_omarchy_current_dir() -> Option<PathBuf> {
    env_state_dirs()
        .into_iter()
        .map(|dir| dir.join("current"))
        .find(|path| path.is_dir())
}

/// Candidate Omarchy state directories for the given environment values, in
/// priority order: `$XDG_STATE_HOME/omarchy`, then `$HOME/.local/state/omarchy`.
///
/// Empty or relative values are skipped, as the XDG spec requires.
#[must_use]
pub fn omarchy_state_dirs(xdg_state_home: Option<&OsStr>, home: Option<&OsStr>) -> Vec<PathBuf> {
    let absolute = |value: Option<&OsStr>| {
        value
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .map(Path::to_path_buf)
    };
    let mut dirs = Vec::new();
    if let Some(state) = absolute(xdg_state_home) {
        dirs.push(state.join("omarchy"));
    }
    if let Some(home) = absolute(home) {
        let fallback = home.join(".local").join("state").join("omarchy");
        if !dirs.contains(&fallback) {
            dirs.push(fallback);
        }
    }
    dirs
}

fn env_state_dirs() -> Vec<PathBuf> {
    let xdg = std::env::var_os("XDG_STATE_HOME");
    let home = std::env::var_os("HOME");
    omarchy_state_dirs(xdg.as_deref(), home.as_deref())
}

/// Assembles base colors from the table, applying fallbacks for optional keys.
fn base_colors(table: &Table) -> Result<BaseColors, ThemeError> {
    let get = |key: &str| read_color(table, key);
    let required = |key: &'static str| -> Result<Color, ThemeError> {
        let bright = format!("bright_{key}");
        get(key)?
            .or(get(&bright)?)
            .ok_or_else(|| ThemeError::MissingColor {
                key: key.to_owned(),
            })
    };
    let foreground = get("foreground")?
        .or(get("light_foreground")?)
        .ok_or_else(|| ThemeError::MissingColor {
            key: "foreground".to_owned(),
        })?;
    let background = get("background")?
        .or(get("dark_background")?)
        .unwrap_or_else(|| background_for_mode(table));
    let yellow = required("yellow")?;
    let blue = required("blue")?;
    let accent = get("accent")?.unwrap_or(blue);
    let muted = get("muted")?
        .or(get("dark_foreground")?)
        .unwrap_or_else(|| blend_rgb(foreground, background, 50));
    Ok(BaseColors {
        background,
        foreground,
        muted,
        red: required("red")?,
        green: required("green")?,
        yellow,
        orange: get("orange")?.unwrap_or(yellow),
        blue,
        magenta: required("magenta")?,
        cyan: required("cyan")?,
        accent,
        selection: Some(get("selection")?.unwrap_or_else(|| blend_rgb(accent, background, 25))),
    })
}

/// Contrast reference used when the palette names no background at all.
fn background_for_mode(table: &Table) -> Color {
    match table.get("mode") {
        Some(Value::String(mode)) if mode.eq_ignore_ascii_case("light") => {
            Color::Rgb(0xff, 0xff, 0xff)
        }
        _ => Color::Rgb(0x00, 0x00, 0x00),
    }
}

/// Reads an optional `#rrggbb` color key.
fn read_color(table: &Table, key: &str) -> Result<Option<Color>, ThemeError> {
    let Some(value) = table.get(key) else {
        return Ok(None);
    };
    let invalid = |value: String| ThemeError::InvalidColor {
        key: key.to_owned(),
        value,
    };
    match value {
        Value::String(text) => parse_hex(text)
            .map(Some)
            .ok_or_else(|| invalid(text.clone())),
        other => Err(invalid(other.to_string())),
    }
}

/// Parses `#rrggbb` (the `#` is optional) into a truecolor value.
pub(super) fn parse_hex(text: &str) -> Option<Color> {
    let digits = text.trim();
    let digits = digits.strip_prefix('#').unwrap_or(digits);
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    let [_, r, g, b] = value.to_be_bytes();
    Some(Color::Rgb(r, g, b))
}
