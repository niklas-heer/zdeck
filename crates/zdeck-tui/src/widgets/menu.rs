//! Completion menu: group headers, accent-barred selection, match highlights,
//! descriptions, kind tags, and Nerd Font kind icons.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType};
use zdeck_core::{CandidateKind, MenuRowView, MenuView, Role};

use super::row::{
    clean, content_frame, draw_row_spans, fill_bar, head_fit, highlighted, paint_accent,
};
use super::text::{fit_spans, span, spans_width, text_width};
use crate::icons::{Glyph, IconMode};
use crate::theme::Theme;

/// Minimum width of a description column before it is dropped.
const MIN_DESCRIPTION_WIDTH: u16 = 4;
/// Minimum content width required to display right-aligned kind tags.
const MIN_TAG_MENU_WIDTH: u16 = 28;
/// Content width at which full kind tag labels replace compact labels when descriptions exist.
const FULL_TAG_MENU_WIDTH: u16 = 48;
/// Minimum remaining width for candidate name and description once tags are reserved.
const MIN_CONTENT_WIDTH_WITH_TAGS: u16 = 16;

/// Subtle key hint shown on the bottom border while a row is highlighted.
const FOOTER_SELECTED: &str = "⏎ accept · ↑↓ move · F1 info · Esc close";
/// Subtle key hint shown on the bottom border while suggestions are passive.
const FOOTER_PASSIVE: &str = "⇥ select · ↑↓ move · F1 info · Esc close";
/// Plain ASCII key hint shown while a row is highlighted.
const FOOTER_SELECTED_ASCII: &str = "Enter accept · Up/Down move · F1 info · Esc close";
/// Plain ASCII key hint shown while suggestions are passive.
const FOOTER_PASSIVE_ASCII: &str = "Tab select · Up/Down move · F1 info · Esc close";

/// One line inside the completion menu.
enum MenuLine<'a> {
    /// Group header text.
    Header(&'a str),
    /// A candidate row.
    Candidate(&'a MenuRowView),
}

/// Column layout shared by every candidate row.
struct Columns {
    /// Content cells after the gutter and before the right pad.
    content: u16,
    /// Whether rows start with a Nerd Font kind icon.
    icons: bool,
    /// Cells for the icon and name before the description column.
    name_budget: u16,
    /// Content column where descriptions start, when shown.
    description_start: Option<u16>,
    /// Cells available to descriptions.
    description_room: u16,
    /// Tag style when tags are shown: `Some(compact)`.
    tags: Option<bool>,
}

/// Renders the completion menu into `area` inside a rounded bordered block.
///
/// The border title shows the selection position as `selected/total`, or only the total
/// while nothing is selected.
pub fn render_menu(frame: &mut Frame<'_>, area: Rect, menu: &MenuView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let title_text = menu_title(menu);
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(Role::MenuBorder));
    if text_width(&title_text).saturating_add(2) <= area.width {
        block = block.title(Line::from(Span::styled(
            title_text,
            theme.style(Role::MenuBorder),
        )));
    }
    let hint = menu_footer_hint(menu.selected.is_some(), theme.icon_mode());
    if let Some(footer) = super::footer::footer_line(hint, area.width, theme) {
        block = block.title_bottom(footer.right_aligned());
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let columns = Columns::new(menu, inner.width, theme);
    let lines = menu_lines(menu);
    let visible = window_menu_lines(&lines, usize::from(inner.height));
    let buf = frame.buffer_mut();
    for (line, y) in visible.iter().zip(inner.y..inner.bottom()) {
        match line {
            MenuLine::Header(group) => {
                let x = inner.x.saturating_add(u16::from(inner.width > 2));
                let width = inner.right().saturating_sub(x);
                let header = vec![span(head_fit(group, width), Role::MenuHeader)];
                draw_row_spans(buf, x, y, &header, width, false, theme);
            }
            MenuLine::Candidate(row) => {
                paint_candidate(
                    buf,
                    Rect {
                        y,
                        height: 1,
                        ..inner
                    },
                    row,
                    &columns,
                    theme,
                );
            }
        }
    }
}

const fn menu_footer_hint(selected: bool, mode: IconMode) -> &'static str {
    match (selected, mode) {
        (true, IconMode::Ascii) => FOOTER_SELECTED_ASCII,
        (false, IconMode::Ascii) => FOOTER_PASSIVE_ASCII,
        (true, IconMode::Unicode | IconMode::NerdFont) => FOOTER_SELECTED,
        (false, IconMode::Unicode | IconMode::NerdFont) => FOOTER_PASSIVE,
    }
}

/// Keeps at most `max_lines` menu lines while guaranteeing any selected
/// candidate stays visible and avoiding a dangling group header at the bottom.
fn window_menu_lines<'a>(lines: &'a [MenuLine<'a>], max_lines: usize) -> &'a [MenuLine<'a>] {
    if max_lines == 0 || lines.is_empty() {
        return &[];
    }
    let selected = lines
        .iter()
        .position(|line| matches!(line, MenuLine::Candidate(row) if row.selected));
    let start = match selected {
        Some(index) if index >= max_lines => index.saturating_add(1).saturating_sub(max_lines),
        _ => 0,
    };
    let mut end = start.saturating_add(max_lines).min(lines.len());
    if end > start.saturating_add(1)
        && matches!(lines.get(end.saturating_sub(1)), Some(MenuLine::Header(_)))
    {
        end = end.saturating_sub(1);
    }
    lines.get(start..end).unwrap_or(&[])
}

/// Interleaves group headers with candidate rows.
fn menu_lines(menu: &MenuView) -> Vec<MenuLine<'_>> {
    let mut lines = Vec::new();
    let mut last_group: Option<&str> = None;
    for row in &menu.rows {
        if let Some(group) = row.group.as_deref()
            && last_group != Some(group)
        {
            lines.push(MenuLine::Header(group));
            last_group = Some(group);
        }
        lines.push(MenuLine::Candidate(row));
    }
    lines
}

impl Columns {
    /// Lays out the columns for `menu` in a row `width` cells wide.
    fn new(menu: &MenuView, width: u16, theme: &Theme) -> Self {
        let (_, content) = content_frame(width);
        let icons = theme.icon_mode() == IconMode::NerdFont;
        let has_description = menu.rows.iter().any(|row| row.description.is_some());
        let compact_tags = has_description && content < FULL_TAG_MENU_WIDTH;
        let widest_tag = menu
            .rows
            .iter()
            .map(|row| text_width(tag_label(row.kind, compact_tags)))
            .max()
            .unwrap_or(0);
        // Reserve tag label + 2-cell gap from content.
        let tag_reserved = widest_tag.saturating_add(2);
        let show_tags = content >= MIN_TAG_MENU_WIDTH
            && widest_tag > 0
            && content.saturating_sub(tag_reserved) >= MIN_CONTENT_WIDTH_WITH_TAGS;
        let text_width_avail = if show_tags {
            content.saturating_sub(tag_reserved)
        } else {
            content
        };

        let icon_cells = if icons { 2 } else { 0 };
        let widest_name = menu
            .rows
            .iter()
            .map(|row| icon_cells_plus(icon_cells, &row.display))
            .max()
            .unwrap_or(0);
        // Names may take at most two thirds of the width; the rest holds descriptions.
        let description_start = widest_name
            .saturating_add(2)
            .min(text_width_avail.saturating_sub(text_width_avail / 3));
        let description_room = text_width_avail.saturating_sub(description_start);
        let show_description = has_description && description_room >= MIN_DESCRIPTION_WIDTH;
        Self {
            content,
            icons,
            name_budget: if show_description {
                description_start.saturating_sub(1)
            } else {
                text_width_avail
            },
            description_start: show_description.then_some(description_start),
            description_room,
            tags: show_tags.then_some(compact_tags),
        }
    }
}

fn icon_cells_plus(icon_cells: u16, display: &str) -> u16 {
    icon_cells.saturating_add(text_width(&clean(display)))
}

/// Paints one candidate across `area`'s single row.
fn paint_candidate(
    buf: &mut Buffer,
    area: Rect,
    row: &MenuRowView,
    columns: &Columns,
    theme: &Theme,
) {
    let (gutter, _) = content_frame(area.width);
    if row.selected {
        fill_bar(buf, area.x, area.y, area.width, theme);
        if gutter > 0 {
            paint_accent(buf, area.x, area.y, theme);
        }
    }
    let base = if row.selected {
        Role::MenuItemSelected
    } else {
        Role::MenuItem
    };

    let mut spans = Vec::new();
    if columns.icons {
        spans.push(span(theme.glyph(kind_glyph(row.kind)), tag_role(row.kind)));
        spans.push(span(" ", base));
    }
    let name_room = columns.name_budget.saturating_sub(spans_width(&spans));
    spans.extend(highlighted(
        &row.display,
        &row.match_indices,
        name_room,
        base,
    ));
    if let Some(start) = columns.description_start {
        let padding = start.saturating_sub(spans_width(&spans));
        spans.push(span(" ".repeat(usize::from(padding)), base));
        if let Some(description) = &row.description {
            let role = if row.selected {
                Role::MenuItemSelected
            } else {
                Role::MenuDescription
            };
            spans.extend(fit_spans(
                vec![span(clean(description), role)],
                columns.description_room,
            ));
        }
    }
    if let Some(compact) = columns.tags {
        let label = tag_label(row.kind, compact);
        let gap = columns
            .content
            .saturating_sub(spans_width(&spans))
            .saturating_sub(text_width(label));
        if gap >= 1 {
            spans.push(span(" ".repeat(usize::from(gap)), base));
            spans.push(span(label, tag_role(row.kind)));
        }
    }
    let x = area.x.saturating_add(gutter);
    draw_row_spans(buf, x, area.y, &spans, columns.content, row.selected, theme);
}

/// Builds the border title: ` selected/total ` when a row is selected, else ` total `.
fn menu_title(menu: &MenuView) -> String {
    menu.selected.map_or_else(
        || format!(" {} ", menu.total_count),
        |index| format!(" {}/{} ", index.saturating_add(1), menu.total_count),
    )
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
        CandidateKind::Command | CandidateKind::Package => Role::MenuTagSystem,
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

/// Nerd Font icon for a candidate's kind.
const fn kind_glyph(kind: CandidateKind) -> Glyph {
    match kind {
        CandidateKind::Command | CandidateKind::Subcommand => Glyph::Command,
        CandidateKind::UserCommand => Glyph::UserCommand,
        CandidateKind::Builtin => Glyph::Builtin,
        CandidateKind::Alias => Glyph::Alias,
        CandidateKind::Function | CandidateKind::Variable => Glyph::Function,
        CandidateKind::Flag | CandidateKind::Value => Glyph::Flag,
        CandidateKind::Directory => Glyph::Dir,
        CandidateKind::File => Glyph::File,
        CandidateKind::Branch => Glyph::GitBranch,
        CandidateKind::History => Glyph::History,
        CandidateKind::Package => Glyph::Package,
    }
}
