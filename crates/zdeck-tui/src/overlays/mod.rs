//! Interactive search overlays for Atuin history (`Ctrl-R`), Zoxide directories
//! (`Alt-C`), files (`Ctrl-T`), themes (`F2`), and project tasks (`Alt-T` / `F3`).
//!
//! An overlay is a rounded box. Its top border carries the kind's icon, name, and
//! live count plus status badges (`scanning…`, `capped`, `3 marked`); its bottom
//! border carries the key hints. The first inner row holds the query with the
//! cursor at its end, and the result rows follow. Every part clamps to the
//! rectangle it receives, so the overlay stays readable in very small viewports.
//!
//! The border uses the theme's focus color, since an open overlay owns the
//! keyboard. When the view carries preview lines and the overlay is wide
//! enough, a side pane shows them right of the rows (see [`preview`]). Title
//! badges that do not fit the top border move to the right end of the query
//! row while the query leaves room, and give way to it as it grows.

mod preview;
mod rows;
mod tasks;
mod text;

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType};
use zdeck_core::{OverlayKind, OverlayView, Role, StyledSpan};

use crate::icons::Glyph;
use crate::theme::Theme;
use text::{clean, tail_fit, text_width};

/// Prompt glyph drawn before the query in the history overlay.
const HISTORY_PROMPT: &str = "? ";
/// Prompt glyph drawn before the query in the directory overlay.
const DIRECTORY_PROMPT: &str = "> ";
/// Message shown in place of the rows when nothing matches.
const EMPTY_MESSAGE: &str = "No matches";
/// Separator between title badges.
const BADGE_SEPARATOR: &str = " · ";
/// Blank cells kept between the query and the status badges on the query row.
const QUERY_STATUS_GAP: u16 = 2;
/// Widest box rendered for compact pickers (`Actions`, `Themes`) on ultrawide terminals.
const MAX_COMPACT_OVERLAY_WIDTH: u16 = 104;
/// Widest box rendered for list and preview pickers on ultrawide terminals.
const MAX_WIDE_OVERLAY_WIDTH: u16 = 160;

/// Maximum box width for `kind`, keeping ultrawide layouts scannable without
/// shifting width when an asynchronous preview arrives.
const fn max_overlay_width(kind: OverlayKind) -> u16 {
    match kind {
        OverlayKind::Actions | OverlayKind::Themes => MAX_COMPACT_OVERLAY_WIDTH,
        OverlayKind::History
        | OverlayKind::Directory
        | OverlayKind::Files
        | OverlayKind::Output
        | OverlayKind::Suggestions
        | OverlayKind::Tasks
        | OverlayKind::Trust => MAX_WIDE_OVERLAY_WIDTH,
    }
}

/// Renders an active search overlay into `area`.
pub fn render_overlay(frame: &mut Frame<'_>, area: Rect, overlay: &OverlayView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let area = Rect {
        width: area.width.min(max_overlay_width(overlay.kind)),
        ..area
    };

    let (title, overflow) = title_spans(overlay, area.width, theme);
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.picker_border(overlay.accent_steps));
    if !title.is_empty() {
        block = block.title(styled_line(title, theme));
    }
    if let Some(footer) = footer_line(overlay, area.width, theme) {
        block = block.title_bottom(footer.right_aligned());
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let search_area = Rect { height: 1, ..inner };
    let list_area = Rect {
        y: inner.y.saturating_add(1),
        height: inner.height.saturating_sub(1),
        ..inner
    };

    render_search(frame, search_area, overlay, &overflow, theme);
    if list_area.height == 0 {
        return;
    }
    let split = preview::split(list_area, !overlay.preview.is_empty());
    if let Some(pane) = split.pane {
        preview::render_pane(frame.buffer_mut(), pane, &overlay.preview, theme);
    }
    let list_area = split.list;
    if overlay.rows.is_empty() {
        let message = if overlay.loading && overlay.empty_hint.is_none() {
            "Scanning…"
        } else {
            overlay.empty_hint.as_deref().unwrap_or(EMPTY_MESSAGE)
        };
        render_empty(frame, list_area, message, theme);
    } else {
        rows::render_rows(frame.buffer_mut(), list_area, overlay, theme);
    }
}

/// Display name and icon of each overlay kind.
const fn kind_label(kind: OverlayKind) -> (&'static str, Glyph) {
    match kind {
        OverlayKind::History => ("History", Glyph::History),
        OverlayKind::Directory => ("Directories", Glyph::Dir),
        OverlayKind::Files => ("Files", Glyph::File),
        OverlayKind::Actions => ("Actions", Glyph::Command),
        OverlayKind::Themes => ("Themes", Glyph::Theme),
        OverlayKind::Output => ("Output", Glyph::Command),
        OverlayKind::Suggestions => ("Suggested commands", Glyph::Command),
        OverlayKind::Tasks => ("Project tasks", Glyph::Command),
        OverlayKind::Trust => ("Repo Plugins", Glyph::Info),
    }
}

fn styled_line(spans: Vec<StyledSpan>, theme: &Theme) -> Line<'static> {
    Line::from(
        spans
            .into_iter()
            .map(|span| Span::styled(span.text, theme.style(span.role)))
            .collect::<Vec<_>>(),
    )
}

/// Builds the border title, such as ` ↺ History 2/9 · scanning… `.
///
/// The view's `title`, when set and not blank, replaces the kind's name; any
/// name (custom or default) too long for the box is cut so the selection count
/// still shows. Badges that do not fit in a `width`-cell box are returned
/// separately, most important first, for the query row.
fn title_spans(
    overlay: &OverlayView,
    width: u16,
    theme: &Theme,
) -> (Vec<StyledSpan>, Vec<StyledSpan>) {
    let (default_name, glyph) = kind_label(overlay.kind);
    let raw_name = overlay
        .title
        .as_deref()
        .map(|title| clean(title).trim().to_owned())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| default_name.to_owned());
    let position = if overlay.total_count == 0 {
        0
    } else {
        overlay.selected.saturating_add(1)
    };
    let glyph = theme.glyph(glyph);
    let count = format!("{position}/{}", overlay.total_count);

    // Most important first: marks are user state, `capped` explains a short list.
    let mut badges = Vec::new();
    if overlay.marked_count > 0 {
        badges.push(StyledSpan::new(
            format!("{} marked", overlay.marked_count),
            Role::OverlayMark,
        ));
    }
    if overlay.truncated {
        badges.push(StyledSpan::new("capped", Role::StatusBadge));
    }
    if overlay.loading {
        badges.push(StyledSpan::new("scanning…", Role::Dimmed));
    }

    let room = width.saturating_sub(4);
    // Leading blank, glyph, surrounding name blanks, count, trailing blank.
    let fixed = text_width(glyph)
        .saturating_add(text_width(&count))
        .saturating_add(4);
    let name_room = room.saturating_sub(fixed);
    if name_room < 2 {
        let count_needed = text_width(&count).saturating_add(2);
        let spans = if room >= count_needed {
            vec![
                StyledSpan::new(" ", Role::MenuBorder),
                StyledSpan::new(count, Role::MenuDescription),
                StyledSpan::new(" ", Role::MenuBorder),
            ]
        } else {
            Vec::new()
        };
        return (spans, badges);
    }

    let name = text::fit_text(&raw_name, name_room);
    let mut spans = vec![
        StyledSpan::new(" ", Role::MenuBorder),
        StyledSpan::new(glyph, Role::SelectionAccent),
        StyledSpan::new(format!(" {name} "), Role::MenuHeader),
        StyledSpan::new(count, Role::MenuDescription),
    ];

    let mut used = spans
        .iter()
        .fold(0_u16, |acc, span| {
            acc.saturating_add(text_width(&span.text))
        })
        .saturating_add(1);
    let mut overflow = Vec::new();
    for badge in badges {
        let needed = text_width(BADGE_SEPARATOR).saturating_add(text_width(&badge.text));
        if !overflow.is_empty() || used.saturating_add(needed) > room {
            overflow.push(badge);
            continue;
        }
        used = used.saturating_add(needed);
        spans.push(StyledSpan::new(BADGE_SEPARATOR, Role::MenuBorder));
        spans.push(badge);
    }
    spans.push(StyledSpan::new(" ", Role::MenuBorder));
    (spans, overflow)
}

/// Default key hints per kind, used when the view supplies none.
const fn default_hint(kind: OverlayKind) -> &'static str {
    match kind {
        OverlayKind::History | OverlayKind::Tasks | OverlayKind::Suggestions => {
            "Enter edit · Up/Down navigate · Esc cancel"
        }
        OverlayKind::Directory => "Enter cd · Up/Down navigate · Esc cancel",
        OverlayKind::Files | OverlayKind::Output => "Enter insert · Tab mark · Esc cancel",
        OverlayKind::Actions => "Enter choose · Up/Down navigate · Esc cancel",
        OverlayKind::Themes => "Enter apply · Up/Down preview · Esc revert",
        OverlayKind::Trust => "Enter decide · Up/Down select · Esc dismiss",
    }
}

/// Dynamically fitted key-hint footer with legible key/action styling.
fn footer_line(overlay: &OverlayView, width: u16, theme: &Theme) -> Option<Line<'static>> {
    let hint = overlay
        .footer_hint
        .as_deref()
        .filter(|hint| !hint.is_empty())
        .unwrap_or_else(|| default_hint(overlay.kind));
    crate::widgets::footer::footer_line(hint, width, theme)
}

/// Draws the prompt and query on `area`'s single row and places the cursor after the query.
///
/// A query wider than the bar shows its end, because the cursor sits there.
/// `status` holds title badges that did not fit the border; the ones that fit
/// beside the query, with a gap, sit at the row's right end, most important first.
fn render_search(
    frame: &mut Frame<'_>,
    area: Rect,
    overlay: &OverlayView,
    status: &[StyledSpan],
    theme: &Theme,
) {
    if overlay.kind == OverlayKind::Trust {
        let header = overlay
            .rows
            .iter()
            .find(|row| row.selected)
            .and_then(|row| row.secondary.as_deref())
            .map_or_else(|| "Plugin status".to_owned(), clean);
        let fitted = text::fit_text(&header, area.width);
        let role = if overlay.rows.is_empty() {
            Role::Dimmed
        } else {
            Role::InfoBody
        };
        let line = Line::from(Span::styled(fitted, theme.style(role)));
        frame
            .buffer_mut()
            .set_line(area.x, area.y, &line, area.width);
        return;
    }

    let prompt = match overlay.kind {
        OverlayKind::History => HISTORY_PROMPT,
        OverlayKind::Directory
        | OverlayKind::Files
        | OverlayKind::Actions
        | OverlayKind::Themes
        | OverlayKind::Output
        | OverlayKind::Tasks
        | OverlayKind::Suggestions
        | OverlayKind::Trust => DIRECTORY_PROMPT,
    };
    let prompt_width = text_width(prompt);
    let query = tail_fit(
        &clean(&overlay.query),
        area.width.saturating_sub(prompt_width),
    );

    let line = Line::from(Span::styled(
        format!("{prompt}{query}"),
        theme.style(Role::OverlayPrompt),
    ));
    frame
        .buffer_mut()
        .set_line(area.x, area.y, &line, area.width);

    let used = prompt_width
        .saturating_add(text_width(&query))
        .saturating_add(QUERY_STATUS_GAP);
    let fitted = fit_status(status, area.width.saturating_sub(used));
    if !fitted.is_empty() {
        let width = fitted.iter().fold(0_u16, |acc, span| {
            acc.saturating_add(text_width(&span.text))
        });
        let x = area.right().saturating_sub(width);
        frame
            .buffer_mut()
            .set_line(x, area.y, &styled_line(fitted, theme), width);
    }

    let cursor_x = area
        .x
        .saturating_add(prompt_width)
        .saturating_add(text_width(&query))
        .min(area.right().saturating_sub(1));
    frame.set_cursor_position(Position::new(cursor_x, area.y));
}

/// Joins the leading `badges` that fit in `room` cells with the badge separator.
fn fit_status(badges: &[StyledSpan], room: u16) -> Vec<StyledSpan> {
    let mut out = Vec::new();
    let mut used: u16 = 0;
    for badge in badges {
        let separator = if out.is_empty() {
            0
        } else {
            text_width(BADGE_SEPARATOR)
        };
        let needed = separator.saturating_add(text_width(&badge.text));
        if used.saturating_add(needed) > room {
            break;
        }
        used = used.saturating_add(needed);
        if separator > 0 {
            out.push(StyledSpan::new(BADGE_SEPARATOR, Role::MenuBorder));
        }
        out.push(badge.clone());
    }
    out
}

/// Shows `text` (the empty hint, or "No matches"), centred in `area`.
fn render_empty(frame: &mut Frame<'_>, area: Rect, text: &str, theme: &Theme) {
    let message = text::fit_text(text, area.width);
    let x = area
        .x
        .saturating_add(area.width.saturating_sub(text_width(&message)) / 2);
    let y = area.y.saturating_add(area.height.saturating_sub(1) / 2);
    let line = Line::from(Span::styled(message, theme.style(Role::Dimmed)));
    frame
        .buffer_mut()
        .set_line(x, y, &line, area.right().saturating_sub(x));
}
