//! Interactive search overlay widgets for Atuin history (`Ctrl-R`) and Zoxide directories (`Alt-C`).

use ratatui::Frame;
use ratatui::layout::Rect;
use zdeck_core::OverlayView;

use crate::theme::Theme;

/// Renders an active history or directory search overlay into `area`.
#[allow(clippy::missing_const_for_fn)]
pub fn render_overlay(_frame: &mut Frame<'_>, _area: Rect, _overlay: &OverlayView, _theme: &Theme) {
}
