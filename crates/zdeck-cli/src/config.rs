//! Configuration file loading and user preferences for `zdeck`.

use serde::Deserialize;
use zdeck_core::DeckConfig;

/// Top-level TOML configuration loaded from `$XDG_CONFIG_HOME/zdeck/config.toml`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct FileConfig {
    /// Optional theme preset name or path.
    pub theme: Option<String>,
    /// Whether to display the contextual info panel.
    pub show_info_panel: Option<bool>,
}

impl FileConfig {
    /// Applies file configuration overrides onto a [`DeckConfig`].
    pub const fn apply_to(&self, target: &mut DeckConfig) {
        if let Some(show) = self.show_info_panel {
            target.show_info_panel = show;
        }
    }
}
