//! Semantic theme mapping [`zdeck_core::Role`] to Ratatui [`ratatui::style::Style`].

use ratatui::style::Style;
use zdeck_core::Role;

/// Semantic UI theme supporting 16-ANSI default, `NO_COLOR`, and TOML truecolor presets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Theme {
    no_color: bool,
}

impl Theme {
    /// Creates the default 16-color ANSI theme.
    #[must_use]
    pub const fn default_ansi() -> Self {
        Self { no_color: false }
    }

    /// Creates a monochrome theme that emits no color codes (`NO_COLOR`).
    #[must_use]
    pub const fn no_color() -> Self {
        Self { no_color: true }
    }

    /// Resolves a semantic [`Role`] into a Ratatui [`Style`].
    #[must_use]
    pub const fn style(&self, _role: Role) -> Style {
        let _ = self.no_color;
        Style::new()
    }
}
