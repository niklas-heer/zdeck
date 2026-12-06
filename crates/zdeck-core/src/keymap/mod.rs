//! Keybinding resolution mapping `(InputEvent, KeymapContext)` to semantic [`Action`]s.

use crate::proto::{Action, InputEvent, KeyCode, Modifiers};

/// Context flags consulted when resolving a key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct KeymapContext {
    /// Whether an overlay (history or directory jump) is currently open.
    pub overlay_open: bool,
    /// Whether the completion menu is currently open.
    pub menu_open: bool,
    /// Whether a specific completion row is highlighted.
    pub menu_has_selection: bool,
    /// Whether cursor is at the end of the editor buffer with ghost text visible.
    pub has_ghost_at_eol: bool,
    /// Whether the editor buffer is empty.
    pub buffer_empty: bool,
    /// Whether the editor buffer spans multiple lines.
    pub multiline: bool,
}

/// Resolves an input event into a semantic action.
#[must_use]
pub fn resolve(event: &InputEvent, ctx: KeymapContext) -> Action {
    match event {
        InputEvent::Key(key) if key.modifiers == Modifiers::NONE => match key.code {
            KeyCode::Char(ch) => Action::InsertChar(ch),
            KeyCode::Enter => {
                if ctx.menu_open && ctx.menu_has_selection {
                    Action::MenuAccept
                } else {
                    Action::Submit
                }
            }
            KeyCode::Tab => Action::TabComplete,
            KeyCode::Escape => Action::Dismiss,
            KeyCode::Backspace => Action::DeleteBackward,
            _ => Action::Noop,
        },
        InputEvent::Paste(text) => Action::Paste(text.clone()),
        _ => Action::Noop,
    }
}
