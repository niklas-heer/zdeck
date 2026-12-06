//! Multiline syntax-highlighted editor with prompt glyphs, ghost text, and cursor placement.
//!
//! The prompt and continuation glyphs come from the theme's icon mode; both are
//! always two cells wide, so the cursor column never shifts between modes.

use ratatui::Frame;
use ratatui::layout::Rect;
use zdeck_core::{EditorView, Role};

use super::text::{draw_spans, span, text_width};
use crate::icons::Glyph;
use crate::theme::Theme;

/// Renders `editor` into `area`, scrolling so the cursor row stays visible.
///
/// Places the terminal cursor at the editor cursor, clamped inside `area`.
pub fn render_editor(frame: &mut Frame<'_>, area: Rect, editor: &EditorView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let line_count = editor.lines.len().max(1);
    let last_index = line_count.saturating_sub(1);
    let cursor_row = usize::from(editor.cursor_row).min(last_index);
    let rows = usize::from(area.height);
    let top = cursor_row.saturating_sub(rows.saturating_sub(1));

    for offset in 0..rows {
        let index = top.saturating_add(offset);
        if index >= line_count {
            break;
        }
        let y = area
            .y
            .saturating_add(u16::try_from(offset).unwrap_or(u16::MAX));
        let (prefix, role) = prefix_for(editor, index, theme);
        let mut spans = vec![span(prefix, role)];
        if let Some(line) = editor.lines.get(index) {
            spans.extend(line.spans.iter().cloned());
        }
        if index == last_index
            && let Some(ghost) = &editor.ghost_suffix
        {
            spans.push(span(ghost.clone(), Role::GhostText));
        }
        draw_spans(frame.buffer_mut(), area.x, y, &spans, area.width, theme);
    }

    let (cursor_prefix, _) = prefix_for(editor, cursor_row, theme);
    let cursor_offset = u16::try_from(cursor_row.saturating_sub(top)).unwrap_or(u16::MAX);
    let cursor_x = area
        .x
        .saturating_add(text_width(&cursor_prefix))
        .saturating_add(editor.cursor_col)
        .min(area.right().saturating_sub(1));
    let cursor_y = area
        .y
        .saturating_add(cursor_offset)
        .min(area.bottom().saturating_sub(1));
    frame.set_cursor_position((cursor_x, cursor_y));
}

/// The prompt or continuation prefix for a line, with its role.
fn prefix_for(editor: &EditorView, index: usize, theme: &Theme) -> (String, Role) {
    if index == 0 {
        let role = if editor.prompt_error {
            Role::PromptSymbolError
        } else {
            Role::PromptSymbol
        };
        return (theme.glyph(Glyph::Prompt).to_owned(), role);
    }
    let prefix = if editor.continuation_prefix.is_empty() {
        theme.glyph(Glyph::Continuation)
    } else {
        editor.continuation_prefix.as_str()
    };
    (prefix.to_owned(), Role::Dimmed)
}
