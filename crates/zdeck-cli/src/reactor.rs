//! Synchronous multi-threaded runtime reactor bridging OS I/O and [`zdeck_core::Deck`].

use std::process::ExitCode;
use zdeck_core::DeckConfig;

use crate::config::FileConfig;

/// Runs an interactive `zdeck` session.
pub fn run_interactive(_native: bool) -> ExitCode {
    let mut cfg = DeckConfig::default();
    let file_cfg = FileConfig::default();
    file_cfg.apply_to(&mut cfg);
    eprintln!(
        "zdeck: interactive reactor wiring pending Wave 2 integration (show_info_panel={}, theme={:?})",
        cfg.show_info_panel, file_cfg.theme
    );
    ExitCode::FAILURE
}
