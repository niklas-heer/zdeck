//! Errors returned when a theme cannot be built from TOML or a file.

use std::fmt;

/// Reasons a theme specification or theme file is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeError {
    /// The source is not valid TOML.
    Syntax {
        /// Parser message.
        message: String,
    },
    /// A top-level key or role name does not match any [`zdeck_core::Role`].
    UnknownRole {
        /// The unrecognized key.
        key: String,
    },
    /// The `preset` key names a preset that does not exist.
    UnknownPreset {
        /// The unrecognized preset name.
        name: String,
    },
    /// A color string is neither a `#rrggbb` hex value nor a known color name.
    InvalidColor {
        /// Role key the color was assigned to.
        key: String,
        /// The rejected color string.
        value: String,
    },
    /// A style table or value has the wrong shape, type, or an unknown field.
    InvalidStyle {
        /// Role key the style was assigned to.
        key: String,
        /// Human-readable explanation.
        reason: String,
    },
    /// A required color is missing from an Omarchy `colors.toml`.
    MissingColor {
        /// The missing key.
        key: String,
    },
    /// The `omarchy` theme was requested but no Omarchy theme is installed.
    OmarchyNotFound,
    /// The theme file could not be read.
    Io {
        /// Path that was requested.
        path: String,
        /// OS error message.
        message: String,
    },
}

impl fmt::Display for ThemeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax { message } => write!(f, "invalid theme TOML: {message}"),
            Self::UnknownRole { key } => write!(f, "unknown theme role `{key}`"),
            Self::UnknownPreset { name } => write!(f, "unknown theme preset `{name}`"),
            Self::InvalidColor { key, value } => {
                write!(f, "invalid color `{value}` for theme role `{key}`")
            }
            Self::InvalidStyle { key, reason } => {
                write!(f, "invalid style for theme role `{key}`: {reason}")
            }
            Self::MissingColor { key } => write!(f, "Omarchy colors.toml is missing `{key}`"),
            Self::OmarchyNotFound => write!(
                f,
                "no Omarchy theme found (looked for omarchy/current/theme/colors.toml \
                 under $XDG_STATE_HOME and ~/.local/state)"
            ),
            Self::Io { path, message } => write!(f, "cannot read theme `{path}`: {message}"),
        }
    }
}

impl std::error::Error for ThemeError {}
