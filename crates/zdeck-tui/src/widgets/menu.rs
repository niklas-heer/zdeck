//! Completion menu: group headers, selection marker, match highlights, descriptions, and kind tags.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding};
use zdeck_core::{CandidateKind, MenuRowView, MenuView, Role, StyledSpan};

use super::text::{draw_spans, fit_spans, span, spans_width, text_width};
use crate::theme::Theme;

/// Marker drawn before the selected candidate.
const SELECTED_MARKER: &str = "▸ ";
/// Blank marker that keeps unselected rows aligned with the selected one.
const UNSELECTED_MARKER: &str = "  ";
/// Minimum width of a description column before it is dropped.
const MIN_DESCRIPTION_WIDTH: u16 = 4;
/// Minimum inner menu width required to display right-aligned kind tags.
const MIN_TAG_MENU_WIDTH: u16 = 28;
/// Inner menu width at which full kind tag labels replace compact labels when descriptions exist.
const FULL_TAG_MENU_WIDTH: u16 = 48;
/// Minimum remaining width for candidate name and description once tags are reserved.
const MIN_CONTENT_WIDTH_WITH_TAGS: u16 = 16;

/// Minimum box width required to display the key-hint footer on the bottom border.
const MIN_FOOTER_WIDTH: u16 = 46;
/// Subtle key hint shown on the bottom border while a row is highlighted.
const FOOTER_SELECTED: &str = " ⏎ accept · ↑↓ move · F1 info · Esc close ";
/// Subtle key hint shown on the bottom border while suggestions are passive.
const FOOTER_PASSIVE: &str = " ⇥ select · ↑↓ move · F1 info · Esc close ";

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
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(Role::MenuBorder))
        .padding(Padding::horizontal(1))
        .title(title);
    if area.width >= MIN_FOOTER_WIDTH {
        let hint = if menu.selected.is_some() {
            FOOTER_SELECTED
        } else {
            FOOTER_PASSIVE
        };
        block = block.title_bottom(
            Line::from(Span::styled(hint, theme.style(Role::MenuBorder))).right_aligned(),
        );
    }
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
    let compact_tags = has_description && width < FULL_TAG_MENU_WIDTH;
    let widest_tag = menu
        .rows
        .iter()
        .map(|row| text_width(tag_label(row.kind, compact_tags)))
        .max()
        .unwrap_or(0);
    // Reserve tag label + 2-cell gap from content.
    let tag_reserved = widest_tag.saturating_add(2);
    let show_tags = width >= MIN_TAG_MENU_WIDTH
        && widest_tag > 0
        && width.saturating_sub(tag_reserved) >= MIN_CONTENT_WIDTH_WITH_TAGS;
    let content_width = if show_tags {
        width.saturating_sub(tag_reserved)
    } else {
        width
    };

    let widest_name = menu
        .rows
        .iter()
        .map(|row| text_width(SELECTED_MARKER).saturating_add(text_width(&row.display)))
        .max()
        .unwrap_or(0);

    // Names may take at most two thirds of the content width; the rest holds descriptions.
    let description_start = widest_name
        .saturating_add(2)
        .min(content_width.saturating_sub(content_width / 3));
    let description_room = content_width.saturating_sub(description_start);
    let show_description = has_description && description_room >= MIN_DESCRIPTION_WIDTH;
    let name_budget = if show_description {
        description_start.saturating_sub(1)
    } else {
        content_width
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

        let pad_role = if row.selected {
            Role::MenuItemSelected
        } else {
            Role::Default
        };
        let mut spans = fit_spans(name_spans(row), name_budget);
        if show_description {
            let used = spans_width(&spans);
            let padding = description_start.saturating_sub(used);
            spans.push(span(" ".repeat(usize::from(padding)), pad_role));
            if let Some(description) = &row.description {
                let desc_role = if row.selected {
                    Role::MenuItemSelected
                } else {
                    Role::MenuDescription
                };
                spans.extend(fit_spans(
                    vec![span(description.clone(), desc_role)],
                    description_room,
                ));
            }
        }
        if show_tags {
            let label = tag_label(row.kind, compact_tags);
            let label_cells = text_width(label);
            let used = spans_width(&spans);
            let gap = width.saturating_sub(used).saturating_sub(label_cells);
            if gap >= 1 {
                spans.push(span(" ".repeat(usize::from(gap)), pad_role));
                spans.push(span(label, tag_role(row.kind)));
            }
        }
        lines.push(MenuLine {
            spans,
            selected: row.selected,
        });
    }
    lines
}

/// Picks the display label for a candidate's semantic kind tag.
const fn tag_label(kind: CandidateKind, compact: bool) -> &'static str {
    if compact {
        kind.short_label()
    } else {
        kind.label()
    }
}

/// Maps a candidate's semantic kind to its theme tag color role.
const fn tag_role(kind: CandidateKind) -> Role {
    match kind {
        CandidateKind::Command => Role::MenuTagSystem,
        CandidateKind::UserCommand | CandidateKind::Subcommand | CandidateKind::Directory => {
            Role::MenuTagUser
        }
        CandidateKind::Alias | CandidateKind::Branch | CandidateKind::Variable => {
            Role::MenuTagAlias
        }
        CandidateKind::Builtin | CandidateKind::History => Role::MenuTagBuiltin,
        CandidateKind::Function | CandidateKind::Flag => Role::MenuTagFunction,
        CandidateKind::File | CandidateKind::Value => Role::MenuTagMuted,
    }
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
