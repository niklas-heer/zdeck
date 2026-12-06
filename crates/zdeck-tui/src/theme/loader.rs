//! Parses theme TOML into a [`Theme`] built on a base preset.

use ratatui::style::{Color, Modifier, Style};
use toml::{Table, Value};

use super::Theme;
use super::error::ThemeError;
use super::roles::role_from_name;

/// Top-level key naming the base preset that overrides apply to.
const PRESET_KEY: &str = "preset";

/// Boolean modifier fields accepted in a style table.
const MODIFIER_FIELDS: [(&str, Modifier); 5] = [
    ("bold", Modifier::BOLD),
    ("dim", Modifier::DIM),
    ("italic", Modifier::ITALIC),
    ("underlined", Modifier::UNDERLINED),
    ("reversed", Modifier::REVERSED),
];

/// Builds a theme from TOML: an optional `preset` plus per-role overrides.
pub(super) fn from_toml(source: &str) -> Result<Theme, ThemeError> {
    let table: Table = source
        .parse()
        .map_err(|err: toml::de::Error| ThemeError::Syntax {
            message: err.to_string(),
        })?;

    let mut theme = match table.get(PRESET_KEY) {
        None => Theme::default_ansi(),
        Some(Value::String(name)) => {
            Theme::preset(name).ok_or_else(|| ThemeError::UnknownPreset { name: name.clone() })?
        }
        Some(_) => {
            return Err(ThemeError::InvalidStyle {
                key: PRESET_KEY.to_owned(),
                reason: "expected a preset name string".to_owned(),
            });
        }
    };

    for (key, value) in &table {
        if key == PRESET_KEY {
            continue;
        }
        let role =
            role_from_name(key).ok_or_else(|| ThemeError::UnknownRole { key: key.clone() })?;
        let style = parse_style(key, value)?;
        theme.overrides.push((role, style));
    }
    Ok(theme)
}

fn parse_style(key: &str, value: &Value) -> Result<Style, ThemeError> {
    match value {
        Value::String(color) => Ok(Style::new().fg(parse_color(key, color)?)),
        Value::Table(fields) => parse_fields(key, fields),
        _ => Err(ThemeError::InvalidStyle {
            key: key.to_owned(),
            reason: "expected a color string or a style table".to_owned(),
        }),
    }
}

fn parse_fields(key: &str, fields: &Table) -> Result<Style, ThemeError> {
    let mut style = Style::new();
    for (name, value) in fields {
        style = match name.as_str() {
            "fg" => style.fg(parse_color_value(key, value)?),
            "bg" => style.bg(parse_color_value(key, value)?),
            field => {
                let (_, modifier) = MODIFIER_FIELDS
                    .iter()
                    .find(|(known, _)| *known == field)
                    .ok_or_else(|| ThemeError::InvalidStyle {
                        key: key.to_owned(),
                        reason: format!("unknown field `{field}`"),
                    })?;
                let Value::Boolean(on) = value else {
                    return Err(ThemeError::InvalidStyle {
                        key: key.to_owned(),
                        reason: format!("`{field}` expects true or false"),
                    });
                };
                if *on {
                    style.add_modifier(*modifier)
                } else {
                    style.remove_modifier(*modifier)
                }
            }
        };
    }
    Ok(style)
}

fn parse_color_value(key: &str, value: &Value) -> Result<Color, ThemeError> {
    match value {
        Value::String(color) => parse_color(key, color),
        _ => Err(ThemeError::InvalidStyle {
            key: key.to_owned(),
            reason: "color must be a string".to_owned(),
        }),
    }
}

/// Parses `#rrggbb`, an indexed color (`0`-`255`), or a color name such as `cyan`,
/// `dark_gray`, or `light red`. Names are case-insensitive.
fn parse_color(key: &str, value: &str) -> Result<Color, ThemeError> {
    let normalized = value.trim().to_ascii_lowercase().replace('_', " ");
    normalized
        .parse::<Color>()
        .map_err(|_| ThemeError::InvalidColor {
            key: key.to_owned(),
            value: value.to_owned(),
        })
}
