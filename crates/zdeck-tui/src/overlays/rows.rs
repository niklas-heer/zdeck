//! Result rows: accent-barred selection, kind-specific lead (marks and icons),
//! fuzzy-highlighted primary text, and right-aligned metadata pills.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use zdeck_core::{OverlayKind, OverlayRowView, OverlayView, Role, StyledSpan};

use crate::icons::Glyph;
use crate::theme::Theme;
use crate::widgets::row::{RowSpec, paint_row, row_pills};

/// Renders the visible rows, one per line, from the top of `area` down.
pub(super) fn render_rows(buf: &mut Buffer, area: Rect, overlay: &OverlayView, theme: &Theme) {
    if matches!(overlay.kind, OverlayKind::Tasks | OverlayKind::Suggestions) {
        super::tasks::render_rows(buf, area, &overlay.rows, theme);
        return;
    }
    for (row, y) in overlay.rows.iter().zip(area.y..area.bottom()) {
        render_row(buf, area, y, overlay, row, theme);
    }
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
        pills: if overlay.kind == OverlayKind::Trust {
            Vec::new()
        } else {
            row_pills(&row.meta, row.secondary.as_deref(), theme)
        },
        selected: row.selected,
    };
    paint_row(buf, area.x, y, area.width, &spec, theme);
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
