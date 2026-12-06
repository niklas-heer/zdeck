//! Up-key history recall list drawn below the editor.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType};
use zdeck_core::{RecallView, Role};

use crate::theme::Theme;

/// Renders the recall list into `area` inside a rounded bordered block, one
/// row per line, highlighting the selected row.
pub fn render_recall(frame: &mut Frame<'_>, area: Rect, recall: &RecallView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(Role::MenuBorder));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let buf = frame.buffer_mut();
    for (row, y) in recall.rows.iter().zip(inner.y..inner.bottom()) {
        let role = if row.selected {
            Role::MenuItemSelected
        } else {
            Role::MenuItem
        };
        let line = Line::from(Span::styled(row.primary.as_str(), theme.style(role)));
        buf.set_line(inner.x, y, &line, inner.width);
    }
}
