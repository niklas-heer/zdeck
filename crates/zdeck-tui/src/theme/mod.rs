//! Semantic theme mapping [`zdeck_core::Role`] to Ratatui [`ratatui::style::Style`].
//!
//! A [`Theme`] is one of three bases (16-color ANSI, `NO_COLOR` monochrome, or a
//! truecolor preset) plus optional per-role overrides from TOML.

mod derive;
mod error;
mod loader;
mod omarchy;
mod palette;
mod presets;
mod roles;

use std::path::Path;

use ratatui::style::Style;
use zdeck_core::Role;

pub use error::ThemeError;
use palette::Palette;

/// Semantic UI theme supporting 16-ANSI default, `NO_COLOR`, and truecolor presets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    mode: Mode,
    /// Overrides applied on top of the base mode, in the order they were parsed.
    overrides: Vec<(Role, Style)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mode {
    Colored(Palette),
    NoColor,
}

impl Default for Theme {
    fn default() -> Self {
        Self::default_ansi()
    }
}

impl Theme {
    /// Creates the default theme, which uses the 16 standard ANSI colors so the
    /// terminal's own palette applies.
    #[must_use]
    pub const fn default_ansi() -> Self {
        Self {
            mode: Mode::Colored(palette::ANSI),
            overrides: Vec::new(),
        }
    }

    /// Creates a monochrome theme that sets no foreground or background color on any role.
    /// Only modifiers such as bold, dim, and reversed are used.
    #[must_use]
    pub const fn no_color() -> Self {
        Self {
            mode: Mode::NoColor,
            overrides: Vec::new(),
        }
    }

    /// Returns the built-in theme named `name`, or `None` if no preset has that name.
    ///
    /// `"default"` and `"ansi"` both return [`Theme::default_ansi`].
    #[must_use]
    pub fn preset(name: &str) -> Option<Self> {
        let palette = match name {
            "default" | "ansi" => return Some(Self::default_ansi()),
            "catppuccin-mocha" => palette::CATPPUCCIN_MOCHA,
            "tokyo-night" => palette::TOKYO_NIGHT,
            "gruvbox-dark" => palette::GRUVBOX_DARK,
            _ => return None,
        };
        Some(Self {
            mode: Mode::Colored(palette),
            overrides: Vec::new(),
        })
    }

    /// Lists every name accepted by [`Theme::preset`].
    #[must_use]
    pub const fn available_presets() -> &'static [&'static str] {
        &[
            "default",
            "ansi",
            "catppuccin-mocha",
            "tokyo-night",
            "gruvbox-dark",
        ]
    }

    /// Returns `true` for a theme built by [`Theme::no_color`].
    #[must_use]
    pub const fn is_no_color(&self) -> bool {
        matches!(self.mode, Mode::NoColor)
    }

    /// Resolves a semantic [`Role`] into a Ratatui [`Style`].
    #[must_use]
    pub fn style(&self, role: Role) -> Style {
        let base = match &self.mode {
            Mode::Colored(palette) => palette::palette_style(palette, role),
            Mode::NoColor => palette::no_color_style(role),
        };
        self.overrides
            .iter()
            .find(|(overridden, _)| *overridden == role)
            .map_or(base, |(_, style)| base.patch(*style))
    }

    /// Parses a theme from TOML.
    ///
    /// An optional top-level `preset` string chooses the base theme (default: ANSI).
    /// Every other top-level key names a [`Role`] in `snake_case`, such as
    /// `prompt_symbol`. Its value is either a color string or a table with
    /// optional `fg`, `bg`, and boolean modifier fields (`bold`, `dim`, `italic`,
    /// `underlined`, `reversed`). Fields left out keep the base style.
    ///
    /// Colors are `#rrggbb`, an indexed color from `0` to `255`, or a name such as
    /// `cyan`, `dark_gray`, or `light red`.
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError`] when the TOML is malformed, a role or preset is unknown,
    /// or a color or style field is invalid.
    pub fn from_toml(source: &str) -> Result<Self, ThemeError> {
        loader::from_toml(source)
    }

    /// Chooses a theme from a preset name or a TOML file path, honoring `NO_COLOR` first.
    ///
    /// The caller reads the environment and passes `no_color_env` as `true` when
    /// `NO_COLOR` is set. Resolution order:
    ///
    /// 1. `no_color_env` set: [`Theme::no_color`].
    /// 2. `None`: [`Theme::default_ansi`].
    /// 3. A known preset name from [`Theme::available_presets`].
    /// 4. Otherwise `preset_or_path` is read as a TOML file.
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError`] when the path cannot be read or its contents are invalid.
    pub fn try_resolve(
        preset_or_path: Option<&str>,
        no_color_env: bool,
    ) -> Result<Self, ThemeError> {
        if no_color_env {
            return Ok(Self::no_color());
        }
        let Some(spec) = preset_or_path else {
            return Ok(Self::default_ansi());
        };
        if let Some(theme) = Self::preset(spec) {
            return Ok(theme);
        }
        let source = std::fs::read_to_string(Path::new(spec)).map_err(|err| ThemeError::Io {
            path: spec.to_owned(),
            message: err.to_string(),
        })?;
        Self::from_toml(&source)
    }

    /// Like [`Theme::try_resolve`], but falls back to [`Theme::default_ansi`] on any error.
    ///
    /// Use [`Theme::try_resolve`] when a bad theme setting should be reported to the user.
    #[must_use]
    pub fn resolve(preset_or_path: Option<&str>, no_color_env: bool) -> Self {
        Self::try_resolve(preset_or_path, no_color_env).unwrap_or_else(|_| Self::default_ansi())
    }
}
