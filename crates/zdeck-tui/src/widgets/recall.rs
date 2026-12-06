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
use zdeck_core::{RecallView, Role, StyledSpan};

use super::row::{RowSpec, clean, head_fit, meta_pills, paint_row};
use super::text::{spans_width, text_width, to_line};
use crate::icons::Glyph;
use crate::theme::Theme;

/// Key hints, longest first; the widest one that fits is shown.
const FOOTERS: [&str; 3] = [
    " Enter run · Up/Down browse · Right edit · Ctrl-R search · Esc restore ",
    " Enter run · Right edit · Esc restore ",
    " Enter run · Esc restore ",
];
/// Widest seed shown in the title's filter badge, in cells.
const MAX_SEED_CELLS: u16 = 16;
/// Separator between title parts.
const SEPARATOR: &str = " · ";

/// Renders the recall drawer into `area` inside a rounded bordered block.
pub fn render_recall(frame: &mut Frame<'_>, area: Rect, recall: &RecallView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(Role::MenuBorder))
        .title(to_line(&title_spans(recall, area.width, theme), theme));
    if let Some(footer) = FOOTERS
        .iter()
        .find(|hint| text_width(hint).saturating_add(4) <= area.width)
    {
        block = block.title_bottom(
            Line::from(Span::styled(*footer, theme.style(Role::MenuBorder))).right_aligned(),
        );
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
    for (row, y) in recall.rows.iter().zip(inner.y..inner.bottom()) {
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

    let head = vec![
        StyledSpan::new(" ", Role::MenuBorder),
        StyledSpan::new(theme.glyph(Glyph::History), Role::SelectionAccent),
        StyledSpan::new(" History Recall", Role::MenuHeader),
    ];
    let room = width.saturating_sub(4);
    // Each candidate drops the next least important part.
    let candidates = [
        [filter.clone(), position.clone(), syncing],
        [filter, position.clone(), None],
        [None, position, None],
    ];
    candidates
        .into_iter()
        .map(|parts| with_parts(&head, parts))
        .find(|spans| spans_width(spans) <= room)
        .unwrap_or_else(|| with_parts(&head, [None, None, None]))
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
