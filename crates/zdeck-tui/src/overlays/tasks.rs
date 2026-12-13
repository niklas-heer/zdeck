//! Project task rows: the full command in an aligned column, its description
//! muted beside it, and fuzzy highlights in both.
//!
//! The command always wins space. Descriptions start at one shared column so
//! the commands read as a list; a command wider than that column pushes its own
//! description right, and a description that no longer has
//! [`MIN_DESCRIPTION_CELLS`] is dropped before the command is ever cut.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use zdeck_core::{OverlayRowView, Role, StyledSpan};

use crate::theme::Theme;
use crate::widgets::row::{
    clean_width, content_frame, draw_row_spans, fill_bar, highlighted, paint_accent,
};

/// Blank cells between a command and its description.
const GAP: u16 = 2;
/// Narrowest description worth showing; anything less is dropped.
const MIN_DESCRIPTION_CELLS: u16 = 8;

/// Shared layout of every visible task row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Columns {
    /// Cells between the gutter and the right pad.
    content: u16,
    /// Width of the aligned command column, when descriptions are shown.
    command: Option<u16>,
}

impl Columns {
    /// Aligns descriptions after the widest described command, capped at two
    /// thirds of the row so outliers do not starve every other description.
    fn new(rows: &[OverlayRowView], width: u16) -> Self {
        let (_, content) = content_frame(width);
        let command = rows
            .iter()
            .filter(|row| description(row).is_some())
            .map(|row| clean_width(&row.primary))
            .max()
            .map(|widest| widest.min(content.saturating_sub(content / 3)))
            .filter(|column| {
                content.saturating_sub(*column).saturating_sub(GAP) >= MIN_DESCRIPTION_CELLS
            });
        Self { content, command }
    }
}

/// Renders the visible task rows, one per line, from the top of `area` down.
pub(super) fn render_rows(buf: &mut Buffer, area: Rect, rows: &[OverlayRowView], theme: &Theme) {
    let columns = Columns::new(rows, area.width);
    for (row, y) in rows.iter().zip(area.y..area.bottom()) {
        paint_task(buf, area, y, row, columns, theme);
    }
}

fn paint_task(
    buf: &mut Buffer,
    area: Rect,
    y: u16,
    row: &OverlayRowView,
    columns: Columns,
    theme: &Theme,
) {
    if area.width == 0 {
        return;
    }
    let (gutter, _) = content_frame(area.width);
    if row.selected {
        fill_bar(buf, area.x, y, area.width, theme);
        if gutter > 0 {
            paint_accent(buf, area.x, y, theme);
        }
    }
    let (base, description_role) = if row.selected {
        (Role::MenuItemSelected, Role::MenuItemSelected)
    } else {
        (Role::MenuItem, Role::MenuDescription)
    };
    let (command_matches, description_matches) =
        split_matches(&row.match_indices, row.primary.chars().count());

    let natural = clean_width(&row.primary);
    let mut spans = highlighted(&row.primary, &command_matches, columns.content, base);
    if let (Some(column), Some(text)) = (columns.command, description(row)) {
        let start = natural.max(column).saturating_add(GAP);
        let room = columns.content.saturating_sub(start);
        if natural <= columns.content && room >= MIN_DESCRIPTION_CELLS {
            let padding = start.saturating_sub(natural);
            spans.push(StyledSpan::new(
                " ".repeat(usize::from(padding)),
                description_role,
            ));
            spans.extend(highlighted(
                text,
                &description_matches,
                room,
                description_role,
            ));
        }
    }
    let x = area.x.saturating_add(gutter);
    draw_row_spans(buf, x, y, &spans, columns.content, row.selected, theme);
}

/// The row's description, unless it is missing or blank.
fn description(row: &OverlayRowView) -> Option<&str> {
    row.secondary
        .as_deref()
        .filter(|text| !text.trim().is_empty())
}

/// Splits indices into the searched `command description` text into command
/// indices and description indices.
///
/// The searched text joins the two with a single space, so index
/// `command_chars` is the separator and description indices start one after it.
fn split_matches(indices: &[usize], command_chars: usize) -> (Vec<usize>, Vec<usize>) {
    let command = indices
        .iter()
        .copied()
        .filter(|index| *index < command_chars)
        .collect();
    let description = indices
        .iter()
        .filter_map(|index| index.checked_sub(command_chars.saturating_add(1)))
        .collect();
    (command, description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_split_around_the_separator() {
        // "just test Run tests": command "just test" has 9 chars, separator at 9.
        let (command, description) = split_matches(&[0, 5, 9, 10, 14], 9);
        assert_eq!(command, vec![0, 5]);
        assert_eq!(description, vec![0, 4]);
    }

    #[test]
    fn matches_count_chars_not_bytes() {
        // "ünï x": command has 3 chars even though it is 5 bytes.
        let (command, description) = split_matches(&[2, 4], 3);
        assert_eq!(command, vec![2]);
        assert_eq!(description, vec![0]);
    }
}
