//! Completion menu: group headers, selection marker, match highlights, and aligned descriptions.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType};
use zdeck_core::{MenuRowView, MenuView, Role, StyledSpan};

use super::text::{draw_spans, fit_spans, span, spans_width, text_width};
use crate::theme::Theme;

/// Marker drawn before the selected candidate.
const SELECTED_MARKER: &str = "▸ ";
/// Blank marker that keeps unselected rows aligned with the selected one.
const UNSELECTED_MARKER: &str = "  ";
/// Minimum width of a description column before it is dropped.
const MIN_DESCRIPTION_WIDTH: u16 = 4;

/// One laid-out row inside the completion menu.
struct MenuLine {
    spans: Vec<StyledSpan>,
    selected: bool,
}

/// Renders the completion menu into `area` inside a rounded bordered block.
///
/// The border title shows the selection position as `selected/total`, or only the total
/// while nothing is selected.
pub fn render_menu(frame: &mut Frame<'_>, area: Rect, menu: &MenuView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let title = Line::from(Span::styled(
        menu_title(menu),
        theme.style(Role::MenuBorder),
    ));
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(Role::MenuBorder))
        .title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let rows = menu_rows(menu, inner.width);
    let selected_style = theme.style(Role::MenuItemSelected);
    let buf = frame.buffer_mut();
    for (offset, row) in rows.iter().take(usize::from(inner.height)).enumerate() {
        let y = inner
            .y
            .saturating_add(u16::try_from(offset).unwrap_or(u16::MAX));
        if row.selected {
            // Paint the full selection bar first, then preserve its background
            // underneath match highlights and descriptions.
            for col in inner.x..inner.x.saturating_add(inner.width) {
                if let Some(cell) = buf.cell_mut((col, y)) {
                    cell.set_style(selected_style);
                }
            }
        }
        draw_spans(buf, inner.x, y, &row.spans, inner.width, theme);
        if row.selected
            && let Some(bg) = selected_style.bg
        {
            for col in inner.x..inner.x.saturating_add(inner.width) {
                if let Some(cell) = buf.cell_mut((col, y)) {
                    cell.set_bg(bg);
                }
            }
        }
    }
}

/// Builds the border title: ` selected/total ` when a row is selected, else ` total `.
fn menu_title(menu: &MenuView) -> String {
    menu.selected.map_or_else(
        || format!(" {} ", menu.total_count),
        |index| format!(" {}/{} ", index.saturating_add(1), menu.total_count),
    )
}

/// Lays out every menu line (headers and candidates) as styled spans, clipped to `width`.
fn menu_rows(menu: &MenuView, width: u16) -> Vec<MenuLine> {
    let has_description = menu.rows.iter().any(|row| row.description.is_some());
    let widest_name = menu
        .rows
        .iter()
        .map(|row| text_width(SELECTED_MARKER).saturating_add(text_width(&row.display)))
        .max()
        .unwrap_or(0);

    // Names may take at most two thirds of the width; the rest holds descriptions.
    let description_start = widest_name
        .saturating_add(2)
        .min(width.saturating_sub(width / 3));
    let description_room = width.saturating_sub(description_start);
    let show_description = has_description && description_room >= MIN_DESCRIPTION_WIDTH;
    let name_budget = if show_description {
        description_start.saturating_sub(1)
    } else {
        width
    };

    let mut lines = Vec::new();
    let mut last_group: Option<&str> = None;
    for row in &menu.rows {
        if let Some(group) = row.group.as_deref()
            && last_group != Some(group)
        {
            lines.push(MenuLine {
                spans: fit_spans(vec![span(group, Role::MenuHeader)], width),
                selected: false,
            });
            last_group = Some(group);
        }

        let mut spans = fit_spans(name_spans(row), name_budget);
        if show_description {
            let used = spans_width(&spans);
            let padding = description_start.saturating_sub(used);
            let pad_role = if row.selected {
                Role::MenuItemSelected
            } else {
                Role::Default
            };
            spans.push(span(" ".repeat(usize::from(padding)), pad_role));
            if let Some(description) = &row.description {
                spans.extend(fit_spans(
                    vec![span(description.clone(), Role::MenuDescription)],
                    description_room,
                ));
            }
        }
        lines.push(MenuLine {
            spans,
            selected: row.selected,
        });
    }
    lines
}

/// The marker and display text of a candidate, with fuzzy-matched characters highlighted.
fn name_spans(row: &MenuRowView) -> Vec<StyledSpan> {
    let base = if row.selected {
        Role::MenuItemSelected
    } else {
        Role::MenuItem
    };
    let marker = if row.selected {
        SELECTED_MARKER
    } else {
        UNSELECTED_MARKER
    };

    let mut spans = vec![span(marker, base)];
    let mut run = String::new();
    let mut run_matched = false;
    for (index, c) in row.display.chars().enumerate() {
        let matched = row.match_indices.contains(&index);
        if matched != run_matched && !run.is_empty() {
            spans.push(span(std::mem::take(&mut run), role_for(run_matched, base)));
        }
        run_matched = matched;
        run.push(c);
    }
    if !run.is_empty() {
        spans.push(span(run, role_for(run_matched, base)));
    }
    spans
}

const fn role_for(matched: bool, base: Role) -> Role {
    if matched {
        Role::MenuMatchHighlight
    } else {
        base
    }
}
