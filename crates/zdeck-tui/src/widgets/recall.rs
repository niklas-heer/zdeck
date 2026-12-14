//! Up-key history recall drawer drawn below the editor.
//!
//! The selected entry is pinned at row 0, right below the live prompt, with
//! older matches beneath it. Rows reuse the overlay anatomy: accent-barred
//! selection, fuzzy highlights of the seed, and right-aligned exit, duration,
//! age, and cwd pills that drop away as the terminal narrows.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType};
use zdeck_core::{OverlayRowView, RecallView, Role, StyledSpan};

use super::row::{RowSpec, clean, head_fit, meta_pills, paint_row};
use super::text::{spans_width, text_width, to_line};
use crate::icons::Glyph;
use crate::theme::Theme;

/// Full key hint fitted dynamically to the recall box width.
const FOOTER_HINT: &str = "Enter run · Up/Down browse · Right edit · Ctrl-R search · Esc restore";
/// Widest seed shown in the title's filter badge, in cells.
const MAX_SEED_CELLS: u16 = 16;
/// Separator between title parts.
const SEPARATOR: &str = " · ";

/// Renders the recall drawer into `area` inside a rounded bordered block.
pub fn render_recall(frame: &mut Frame<'_>, area: Rect, recall: &RecallView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let title = title_spans(recall, area.width, theme);
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(Role::MenuBorder));
    if !title.is_empty() {
        block = block.title(to_line(&title, theme));
    }
    if let Some(footer) = super::footer::footer_line(FOOTER_HINT, area.width, theme) {
        block = block.title_bottom(footer.right_aligned());
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let buf = frame.buffer_mut();
    if recall.rows.is_empty() {
        let message = if recall.loading {
            "Syncing history…"
        } else {
            "No history matches"
        };
        let line = Line::from(Span::styled(
            head_fit(message, inner.width),
            theme.style(Role::Dimmed),
        ));
        buf.set_line(inner.x.saturating_add(1), inner.y, &line, inner.width);
        return;
    }
    let visible = window_recall_rows(&recall.rows, usize::from(inner.height));
    for (row, y) in visible.iter().zip(inner.y..inner.bottom()) {
        let base = if row.selected {
            Role::MenuItemSelected
        } else {
            Role::MenuItem
        };
        let spec = RowSpec {
            lead: Vec::new(),
            text: &row.primary,
            match_indices: &row.match_indices,
            base,
            pills: meta_pills(&row.meta, theme),
            selected: row.selected,
        };
        paint_row(buf, inner.x, y, inner.width, &spec, theme);
    }
}

fn window_recall_rows(rows: &[OverlayRowView], max_rows: usize) -> &[OverlayRowView] {
    if max_rows == 0 || rows.is_empty() {
        return &[];
    }
    let selected = rows.iter().position(|row| row.selected);
    let start = match selected {
        Some(index) if index >= max_rows => index.saturating_add(1).saturating_sub(max_rows),
        _ => 0,
    };
    let end = start.saturating_add(max_rows).min(rows.len());
    rows.get(start..end).unwrap_or(&[])
}

/// Builds the title: icon and name, the filter seed, the position, and a sync badge.
///
/// When the box is too narrow, the sync badge goes first, then the filter, then
/// the position, so the name and position survive longest.
fn title_spans(recall: &RecallView, width: u16, theme: &Theme) -> Vec<StyledSpan> {
    let engaged = recall.rows.iter().any(|row| row.selected);
    let position = if engaged {
        format!(
            "{}/{}",
            recall.selected.saturating_add(1),
            recall.total_count
        )
    } else {
        recall.total_count.to_string()
    };
    let filter = (!recall.seed.is_empty()).then(|| {
        let seed = head_fit(&clean(&recall.seed), MAX_SEED_CELLS);
        StyledSpan::new(format!("filter: \"{seed}\""), Role::OverlayPrompt)
    });
    let syncing = recall
        .loading
        .then(|| StyledSpan::new("syncing…", Role::Dimmed));
    let position = Some(StyledSpan::new(position, Role::MenuDescription));

    let glyph = theme.glyph(Glyph::History);
    let head = vec![
        StyledSpan::new(" ", Role::MenuBorder),
        StyledSpan::new(glyph, Role::SelectionAccent),
        StyledSpan::new(" History Recall", Role::MenuHeader),
    ];
    let room = width.saturating_sub(4);
    // Each candidate drops the next least important part.
    let candidates = [
        [filter.clone(), position.clone(), syncing],
        [filter, position.clone(), None],
        [None, position.clone(), None],
        [None, None, None],
    ];
    if let Some(fitted) = candidates
        .into_iter()
        .map(|parts| with_parts(&head, parts))
        .find(|spans| spans_width(spans) <= room)
    {
        return fitted;
    }
    // Narrow fallback: truncate the label or show just the position so borders never clip.
    let prefix_cells = text_width(glyph).saturating_add(3);
    if let Some(label_room) = room.checked_sub(prefix_cells)
        && label_room >= 2
    {
        return vec![
            StyledSpan::new(" ", Role::MenuBorder),
            StyledSpan::new(glyph, Role::SelectionAccent),
            StyledSpan::new(
                format!(" {}", head_fit("History Recall", label_room)),
                Role::MenuHeader,
            ),
            StyledSpan::new(" ", Role::MenuBorder),
        ];
    }
    if let Some(pos) = position
        && text_width(&pos.text).saturating_add(2) <= room
    {
        return vec![
            StyledSpan::new(" ", Role::MenuBorder),
            pos,
            StyledSpan::new(" ", Role::MenuBorder),
        ];
    }
    Vec::new()
}

/// Joins `head` and the present `parts` with separators and a closing blank.
fn with_parts(head: &[StyledSpan], parts: [Option<StyledSpan>; 3]) -> Vec<StyledSpan> {
    let mut spans = head.to_vec();
    for part in parts.into_iter().flatten() {
        spans.push(StyledSpan::new(SEPARATOR, Role::MenuBorder));
        spans.push(part);
    }
    spans.push(StyledSpan::new(" ", Role::MenuBorder));
    spans
}
