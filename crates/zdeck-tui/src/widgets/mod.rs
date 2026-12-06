//! Ratatui widgets for the status line, multiline syntax editor, completion menu, and info panel.

use ratatui::Frame;
use ratatui::layout::Rect;
use zdeck_core::ViewModel;

use crate::theme::Theme;

/// Renders the full inline deck (`ViewModel`) into `area` using `theme`.
#[allow(clippy::missing_const_for_fn)]
pub fn render_deck(_frame: &mut Frame<'_>, _area: Rect, _view: &ViewModel, _theme: &Theme) {}
