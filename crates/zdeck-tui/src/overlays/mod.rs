//! Interactive search overlays for Atuin history (`Ctrl-R`), Zoxide directories
//! (`Alt-C`), files (`Ctrl-T`), and themes (`F2`).
//!
//! An overlay is a rounded box. Its title shows the selection position, the first
//! inner row holds the query with the cursor at its end, and the result rows follow.
//! Every part clamps to the rectangle it receives, so the overlay stays readable in
//! very small viewports.

mod rows;
mod text;

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType};
use zdeck_core::{OverlayKind, OverlayView, Role};

use crate::theme::Theme;
use text::{clean, tail_fit, text_width};

/// Prompt glyph drawn before the query in the history overlay.
const HISTORY_PROMPT: &str = "? ";
/// Prompt glyph drawn before the query in the directory overlay.
const DIRECTORY_PROMPT: &str = "> ";
/// Message shown in place of the rows when nothing matches.
const EMPTY_MESSAGE: &str = "No matches";

/// Minimum box width required to display the key-hint footer on the bottom border.
const MIN_FOOTER_WIDTH: u16 = 38;
/// Subtle key hint shown on the overlay's bottom border.
const OVERLAY_FOOTER: &str = " ⏎ select · ↑↓ move · Esc cancel ";

/// Renders an active history or directory search overlay into `area`.
pub fn render_overlay(frame: &mut Frame<'_>, area: Rect, overlay: &OverlayView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let title = Line::from(Span::styled(title(overlay), theme.style(Role::MenuBorder)));
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(Role::MenuBorder))
        .title(title);
    if area.width >= MIN_FOOTER_WIDTH {
        block = block.title_bottom(
            Line::from(Span::styled(OVERLAY_FOOTER, theme.style(Role::MenuBorder))).right_aligned(),
        );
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

    render_search(frame, search_area, overlay, theme);
    if list_area.height == 0 {
        return;
    }
    if overlay.rows.is_empty() {
        let message = overlay.empty_hint.as_deref().unwrap_or(EMPTY_MESSAGE);
        render_empty(frame, list_area, message, theme);
    } else {
        rows::render_rows(frame.buffer_mut(), list_area, overlay, theme);
    }
}

/// Builds the border title, such as ` History (Ctrl-R) — 2/9 `.
fn title(overlay: &OverlayView) -> String {
    let (name, shortcut) = match overlay.kind {
        OverlayKind::History => ("History", "Ctrl-R"),
        OverlayKind::Directory => ("Directories", "Alt-C"),
        OverlayKind::Files => ("Files", "Ctrl-T"),
        OverlayKind::Themes => ("Themes", "F2"),
    };
    let position = if overlay.total_count == 0 {
        0
    } else {
        overlay.selected.saturating_add(1)
    };
    format!(" {name} ({shortcut}) — {position}/{} ", overlay.total_count)
}

/// Draws the prompt and query on `area`'s single row and places the cursor after the query.
///
/// A query wider than the bar shows its end, because the cursor sits there.
fn render_search(frame: &mut Frame<'_>, area: Rect, overlay: &OverlayView, theme: &Theme) {
    let prompt = match overlay.kind {
        OverlayKind::History => HISTORY_PROMPT,
        OverlayKind::Directory | OverlayKind::Files | OverlayKind::Themes => DIRECTORY_PROMPT,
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

    let cursor_x = area
        .x
        .saturating_add(prompt_width)
        .saturating_add(text_width(&query))
        .min(area.right().saturating_sub(1));
    frame.set_cursor_position(Position::new(cursor_x, area.y));
}

/// Shows `text` (the empty hint, or "No matches"), centred in `area`.
fn render_empty(frame: &mut Frame<'_>, area: Rect, text: &str, theme: &Theme) {
    let message = text::fit_text(text, area.width);
    let x = area
        .x
        .saturating_add(area.width.saturating_sub(text_width(&message)) / 2);
    let y = area.y.saturating_add(area.height.saturating_sub(1) / 2);
    let line = Line::from(Span::styled(message, theme.style(Role::Dimmed)));
    frame.buffer_mut().set_line(x, y, &line, area.width);
}
