//! Result rows: selection marker, truncated primary text, and an optional right-aligned secondary.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use zdeck_core::{OverlayRowView, OverlayView, Role};

use super::text::{clean, fit_text, text_width};
use crate::theme::Theme;

/// Marker drawn before the selected row.
const SELECTED_MARKER: &str = "▸ ";
/// Blank marker that keeps unselected rows aligned with the selected one.
const UNSELECTED_MARKER: &str = "  ";
/// Blank cells between the primary text and the secondary text.
const GAP: u16 = 2;
/// Narrowest primary text that still justifies showing the secondary text.
const MIN_PRIMARY_WIDTH: u16 = 4;

/// Renders the visible rows, one per line, from the top of `area` down.
pub(super) fn render_rows(buf: &mut Buffer, area: Rect, overlay: &OverlayView, theme: &Theme) {
    for (offset, row) in overlay
        .rows
        .iter()
        .take(usize::from(area.height))
        .enumerate()
    {
        let y = area
            .y
            .saturating_add(u16::try_from(offset).unwrap_or(u16::MAX));
        let line = row_line(row, area.width, theme);
        buf.set_line(area.x, y, &line, area.width);
    }
}

/// Lays out one row across `width` cells.
///
/// The secondary text is dropped when it would leave the primary text less than
/// `MIN_PRIMARY_WIDTH` cells. A selected row is padded to the full width so its
/// highlight spans the whole line.
fn row_line(row: &OverlayRowView, width: u16, theme: &Theme) -> Line<'static> {
    let (marker, base) = if row.selected {
        (SELECTED_MARKER, Role::MenuItemSelected)
    } else {
        (UNSELECTED_MARKER, Role::MenuItem)
    };
    let marker_width = text_width(marker);
    let room = width.saturating_sub(marker_width);

    let secondary = row.secondary.as_deref().map(clean).filter(|text| {
        text_width(text)
            .saturating_add(GAP)
            .saturating_add(MIN_PRIMARY_WIDTH)
            <= room
    });
    let secondary_width = secondary.as_deref().map_or(0, text_width);
    let primary_budget = if secondary.is_some() {
        room.saturating_sub(secondary_width).saturating_sub(GAP)
    } else {
        room
    };

    let primary = fit_text(&clean(&row.primary), primary_budget);
    let used = marker_width
        .saturating_add(text_width(&primary))
        .saturating_add(secondary_width);
    let padding = " ".repeat(usize::from(width.saturating_sub(used)));

    let mut spans = vec![
        Span::styled(marker, theme.style(base)),
        Span::styled(primary, theme.style(base)),
        Span::styled(padding, theme.style(base)),
    ];
    if let Some(text) = secondary {
        spans.push(Span::styled(text, theme.style(Role::MenuDescription)));
    }
    Line::from(spans)
}
