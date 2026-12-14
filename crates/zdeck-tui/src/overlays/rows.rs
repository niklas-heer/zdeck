//! Result rows: accent-barred selection, kind-specific lead (marks and icons),
//! fuzzy-highlighted primary text, and right-aligned metadata pills.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use zdeck_core::{OverlayKind, OverlayRowView, OverlayView, Role, StyledSpan};

use crate::icons::Glyph;
use crate::theme::Theme;
use crate::widgets::row::{Pill, RowSpec, paint_row, row_pills};

/// Renders the visible rows, one per line, from the top of `area` down, keeping
/// the selected row inside `area` even when the viewport is shorter than the slice.
pub(super) fn render_rows(buf: &mut Buffer, area: Rect, overlay: &OverlayView, theme: &Theme) {
    if matches!(overlay.kind, OverlayKind::Tasks | OverlayKind::Suggestions) {
        super::tasks::render_rows(buf, area, &overlay.rows, theme);
        return;
    }
    let visible = window_rows(&overlay.rows, usize::from(area.height));
    for (row, y) in visible.iter().zip(area.y..area.bottom()) {
        render_row(buf, area, y, overlay, row, theme);
    }
}

/// Keeps at most `max_rows` rows while guaranteeing the selected row stays visible.
fn window_rows(rows: &[OverlayRowView], max_rows: usize) -> &[OverlayRowView] {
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

fn render_row(
    buf: &mut Buffer,
    area: Rect,
    y: u16,
    overlay: &OverlayView,
    row: &OverlayRowView,
    theme: &Theme,
) {
    let base = if row.selected {
        Role::MenuItemSelected
    } else {
        Role::MenuItem
    };
    let (lead, text, base) = match overlay.kind {
        // Tasks render through their own column layout; the arm keeps the match exhaustive.
        OverlayKind::History
        | OverlayKind::Directory
        | OverlayKind::Actions
        | OverlayKind::Tasks
        | OverlayKind::Suggestions => (Vec::new(), row.primary.clone(), base),
        // Audit details stay inline so a narrow drawer never hides them as a dropped pill.
        OverlayKind::Trust => {
            let text = match row.secondary.as_deref() {
                Some(details) if !details.is_empty() => format!("{}  {details}", row.primary),
                _ => row.primary.clone(),
            };
            (Vec::new(), text, base)
        }
        OverlayKind::Files => file_parts(overlay, row, base, theme),
        OverlayKind::Output => {
            let lead = if row.marked {
                vec![
                    StyledSpan::new(theme.glyph(Glyph::Marked), Role::OverlayMark),
                    StyledSpan::new(" ", base),
                ]
            } else if overlay.marked_count > 0 {
                vec![
                    StyledSpan::new(theme.glyph(Glyph::Unmarked), Role::Dimmed),
                    StyledSpan::new(" ", base),
                ]
            } else {
                Vec::new()
            };
            (lead, row.primary.clone(), base)
        }
        OverlayKind::Themes => (
            vec![
                StyledSpan::new(theme.glyph(Glyph::Theme), Role::SelectionAccent),
                StyledSpan::new(" ", base),
            ],
            row.primary.clone(),
            base,
        ),
    };
    let spec = RowSpec {
        lead,
        text: &text,
        match_indices: &row.match_indices,
        base,
        pills: match overlay.kind {
            OverlayKind::Trust => Vec::new(),
            OverlayKind::Actions => action_pills(row, theme),
            _ => row_pills(&row.meta, row.secondary.as_deref(), theme),
        },
        selected: row.selected,
    };
    paint_row(buf, area.x, y, area.width, &spec, theme);
}

/// Builds pills for an Actions row, giving keyboard shortcuts a distinct tag role
/// so direct keybinds stand apart from descriptive labels.
fn action_pills(row: &OverlayRowView, theme: &Theme) -> Vec<Pill> {
    let mut pills = row_pills(&row.meta, row.secondary.as_deref(), theme);
    for pill in &mut pills {
        if looks_like_shortcut(&pill.text) {
            pill.role = Role::MenuTagUser;
        }
    }
    pills
}

/// Returns `true` when an action's label names a keybind such as `F2`, `Ctrl-R`,
/// `Alt-C`, or `F3 / Alt-T`.
fn looks_like_shortcut(label: &str) -> bool {
    let Some(first) = label.split_whitespace().next() else {
        return false;
    };
    if let Some(rest) = first.strip_prefix('F')
        && !rest.is_empty()
        && rest.len() <= 2
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    ["Ctrl-", "Alt-", "Shift-"].iter().any(|prefix| {
        first
            .strip_prefix(prefix)
            .is_some_and(|rest| !rest.is_empty())
    })
}

/// Lead and text of a file picker row: mark, then dir/file icon, then the path.
///
/// Directories get a trailing `/` and the path tint so they stand apart even in
/// `NO_COLOR`. Unmarked rows show the hollow mark only once something is marked,
/// keeping the plain picker uncluttered.
fn file_parts(
    overlay: &OverlayView,
    row: &OverlayRowView,
    base: Role,
    theme: &Theme,
) -> (Vec<StyledSpan>, String, Role) {
    let mark = if row.marked {
        StyledSpan::new(theme.glyph(Glyph::Marked), Role::OverlayMark)
    } else if overlay.marked_count > 0 {
        StyledSpan::new(theme.glyph(Glyph::Unmarked), Role::Dimmed)
    } else {
        StyledSpan::new(" ", base)
    };
    let (icon, icon_role) = if row.is_dir {
        (Glyph::Dir, Role::SyntaxPath)
    } else {
        (Glyph::File, Role::Dimmed)
    };
    let lead = vec![
        mark,
        StyledSpan::new(" ", base),
        StyledSpan::new(theme.glyph(icon), icon_role),
        StyledSpan::new(" ", base),
    ];
    let mut text = row.primary.clone();
    let text_base = if row.is_dir {
        if !text.ends_with('/') {
            text.push('/');
        }
        if row.selected { base } else { Role::SyntaxPath }
    } else {
        base
    };
    (lead, text, text_base)
}
