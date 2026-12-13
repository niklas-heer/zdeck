//! Semantic theme mapping [`zdeck_core::Role`] to Ratatui [`ratatui::style::Style`].
//!
//! A [`Theme`] is one of three bases (16-color ANSI, `NO_COLOR` monochrome, or a
//! truecolor [`Palette`] from a preset or Omarchy) plus optional per-role
//! overrides from TOML. Truecolor palettes pass through contrast floors and
//! never paint the terminal background on ordinary roles.

pub mod derive;
mod error;
mod loader;
pub mod omarchy;
mod palette;
mod presets;
mod roles;

use std::path::Path;

use ratatui::style::{Color, Style};
use zdeck_core::Role;

use crate::icons::{Glyph, IconMode};

pub use error::ThemeError;
pub use omarchy::{default_omarchy_colors_path, default_omarchy_current_dir, parse_omarchy_toml};
pub use palette::{BaseColors, Palette};
pub use presets::{PresetInfo, format_theme_list, preset_infos};

/// Semantic UI theme supporting 16-ANSI default, `NO_COLOR`, and truecolor palettes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    mode: Mode,
    /// Overrides applied on top of the base mode, in the order they were parsed.
    overrides: Vec<(Role, Style)>,
    /// Glyph family for prompts, rows, and markers.
    icons: IconMode,
    /// Whether truecolor values are mapped to the xterm-256 palette.
    ansi256: bool,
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
        Self::from_palette(palette::ANSI)
    }

    /// Creates a theme from a palette, with no overrides and Unicode glyphs.
    #[must_use]
    pub const fn from_palette(palette: Palette) -> Self {
        Self {
            mode: Mode::Colored(palette),
            overrides: Vec::new(),
            icons: IconMode::Unicode,
            ansi256: false,
        }
    }

    /// Creates a monochrome theme that sets no foreground or background color on any role.
    /// Only modifiers such as bold, underline, and reverse video are used.
    #[must_use]
    pub const fn no_color() -> Self {
        Self {
            mode: Mode::NoColor,
            overrides: Vec::new(),
            icons: IconMode::Unicode,
            ansi256: false,
        }
    }

    /// Returns the built-in theme named `name`, or `None` if no preset has that name.
    ///
    /// `"default"` and `"ansi"` both return [`Theme::default_ansi`].
    #[must_use]
    pub fn preset(name: &str) -> Option<Self> {
        presets::find_preset(name)
    }

    /// Lists every built-in preset name, `default` first. [`Theme::preset`] also
    /// accepts the `ansi` alias for `default`.
    #[must_use]
    pub fn available_presets() -> &'static [&'static str] {
        presets::preset_names()
    }

    /// Returns name, subtitle, and light/dark flag for every built-in preset.
    #[must_use]
    pub fn preset_infos() -> &'static [PresetInfo] {
        presets::preset_infos()
    }

    /// Returns `(name, subtitle)` pairs for the theme picker and `zdeck settings`:
    /// `auto`, then `omarchy` when `omarchy_available`, then every preset.
    #[must_use]
    pub fn available_theme_entries(omarchy_available: bool) -> Vec<(String, String)> {
        presets::theme_entries(omarchy_available)
    }

    /// Returns `true` for a theme built by [`Theme::no_color`].
    #[must_use]
    pub const fn is_no_color(&self) -> bool {
        matches!(self.mode, Mode::NoColor)
    }

    /// Returns the palette of a colored theme, or `None` for `NO_COLOR`.
    #[must_use]
    pub const fn palette(&self) -> Option<&Palette> {
        match &self.mode {
            Mode::Colored(palette) => Some(palette),
            Mode::NoColor => None,
        }
    }

    /// Returns `true` when the theme is designed for a light terminal background.
    #[must_use]
    pub fn is_light(&self) -> bool {
        self.palette().is_some_and(Palette::is_light)
    }

    /// Returns the glyph family used by [`Theme::glyph`].
    #[must_use]
    pub const fn icon_mode(&self) -> IconMode {
        self.icons
    }

    /// Returns this theme with glyphs drawn from `mode`.
    #[must_use]
    pub const fn with_icon_mode(mut self, mode: IconMode) -> Self {
        self.icons = mode;
        self
    }

    /// Returns the text drawn for `glyph` in this theme's icon mode.
    #[must_use]
    pub const fn glyph(&self, glyph: Glyph) -> &'static str {
        self.icons.glyph(glyph)
    }

    /// Returns this theme with every truecolor value mapped to the nearest
    /// xterm-256 color, for terminals without truecolor support (`COLORTERM` not
    /// `truecolor` or `24bit`).
    #[must_use]
    pub fn downgrade_256(mut self) -> Self {
        if let Mode::Colored(palette) = &self.mode {
            self.mode = Mode::Colored(palette.map_colors(derive::downgrade_to_ansi256));
        }
        // Overrides keep their truecolor values; `style` maps them on the way out.
        self.ansi256 = true;
        self
    }

    /// Returns `true` when [`Theme::downgrade_256`] was applied.
    #[must_use]
    pub const fn is_ansi256(&self) -> bool {
        self.ansi256
    }

    /// Resolves a semantic [`Role`] into a Ratatui [`Style`].
    #[must_use]
    pub fn style(&self, role: Role) -> Style {
        let base = match &self.mode {
            Mode::Colored(palette) => palette::palette_style(palette, role),
            Mode::NoColor => palette::no_color_style(role),
        };
        let style = self
            .overrides
            .iter()
            .find(|(overridden, _)| *overridden == role)
            .map_or(base, |(_, style)| base.patch(*style));
        if self.ansi256 {
            downgrade_style(style)
        } else {
            style
        }
    }

    /// Resolves the border style of the focused surface, such as an open overlay.
    ///
    /// Truecolor palettes soften the accent toward the plain border, then lift it
    /// to the 3:1 floor, so focus reads without shouting. The 16-color theme uses
    /// the accent hue, and `NO_COLOR` keeps the plain border. A user override of
    /// `menu_border` always wins, so a custom border color is never replaced.
    #[must_use]
    pub fn focus_border(&self) -> Style {
        self.picker_border(0)
    }

    pub(crate) fn picker_border(&self, steps: u8) -> Style {
        let overridden = self
            .overrides
            .iter()
            .any(|(role, _)| *role == Role::MenuBorder);
        let style = match &self.mode {
            Mode::Colored(palette) if !overridden => palette::focus_border_style(palette, steps),
            Mode::Colored(_) | Mode::NoColor => return self.style(Role::MenuBorder),
        };
        if self.ansi256 {
            downgrade_style(style)
        } else {
            style
        }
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

    /// Chooses a theme from a setting, honoring `NO_COLOR` first.
    ///
    /// The caller reads the environment and passes `no_color_env` as `true` when
    /// `NO_COLOR` is set. Resolution order:
    ///
    /// 1. `no_color_env` set: [`Theme::no_color`].
    /// 2. `None`: [`Theme::default_ansi`].
    /// 3. `"auto"`: the active Omarchy theme when present and valid, else
    ///    [`Theme::default_ansi`].
    /// 4. `"omarchy"`: the active Omarchy theme.
    /// 5. A known preset name from [`Theme::available_presets`] (or `ansi`).
    /// 6. Otherwise `preset_or_path` is read as a TOML theme file.
    ///
    /// # Errors
    ///
    /// Returns [`ThemeError`] when `omarchy` is requested but missing or invalid,
    /// or when the path cannot be read or its contents are invalid.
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
        match spec {
            presets::AUTO => {
                return Ok(omarchy::load_omarchy_theme().unwrap_or_else(|_| Self::default_ansi()));
            }
            presets::OMARCHY => return omarchy::load_omarchy_theme(),
            _ => {}
        }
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

/// Maps a style's truecolor foreground and background to xterm-256.
fn downgrade_style(style: Style) -> Style {
    let map = |color: Option<Color>| color.map(derive::downgrade_to_ansi256);
    Style {
        fg: map(style.fg),
        bg: map(style.bg),
        ..style
    }
}
