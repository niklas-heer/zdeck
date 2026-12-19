//! Keybinding resolution mapping `(InputEvent, KeymapContext)` to semantic [`Action`]s.
//!
//! [`resolve`] is a pure function. Rules are applied in a fixed precedence
//! order so the core invariants hold for every context:
//!
//! 1. Bracketed paste always yields [`Action::Paste`] and never submits.
//! 2. An open overlay (history, directory jump, files, or themes) captures
//!    the keyboard. `Tab` toggles the multi-select mark there.
//! 3. `Enter` accepts the highlighted completion only when the menu is open
//!    *and* a row is selected; otherwise it always submits. It is never dropped.
//! 4. `Tab` / `Shift-Tab` drive completion.
//! 5. An open completion menu captures vertical navigation. While the menu is
//!    only speculative (no row highlighted), `Up` / `Ctrl-P` keep their editor
//!    meaning so history stays reachable, and `Down` / `Ctrl-N` enter the menu.
//! 6. Visible ghost text at the end of the line captures the accept keys.
//! 7. Everything else is the regular line-editor contract. `Ctrl-D` on an
//!    empty buffer is [`Action::Eof`]; otherwise it deletes forward.
//!
//! ```
//! use zdeck_core::keymap::{KeymapContext, resolve};
//! use zdeck_core::{Action, InputEvent, Key, KeyCode};
//!
//! let enter = InputEvent::Key(Key::plain(KeyCode::Enter));
//! let speculative = KeymapContext { menu_open: true, ..KeymapContext::default() };
//! assert_eq!(resolve(&enter, speculative), Action::Submit);
//!
//! let highlighted = KeymapContext { menu_has_selection: true, ..speculative };
//! assert_eq!(resolve(&enter, highlighted), Action::MenuAccept);
//! ```
//!
//! [`resolve_with`] adds the user's validated [`KeyAliases`] on top. An alias is
//! consulted only at the prompt and only when the built-in result is
//! [`Action::Noop`], so it can never shadow `Enter`, paste, or any other binding.

mod aliases;

pub use aliases::{
    KeyAliasIssue, KeyAliasProblem, KeyAliases, MAX_KEY_ALIASES, Shortcut, key_label, parse_key,
};

use crate::proto::{Action, InputEvent, Key, KeyCode, Modifiers};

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

/// Modifier combination of a key, reduced to the cases the keymap distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mods {
    /// No modifier (Shift is folded in for printable characters).
    Plain,
    /// Control only.
    Ctrl,
    /// Alt/Meta only.
    Alt,
    /// Shift only (non-character keys).
    Shift,
    /// Any other combination.
    Other,
}

impl Mods {
    const fn of(key: &Key) -> Self {
        let Modifiers { ctrl, alt, shift } = key.modifiers;
        match (ctrl, alt, shift) {
            (false, false, false) => Self::Plain,
            // Shifted printable characters are ordinary text input.
            (false, false, true) if matches!(key.code, KeyCode::Char(_)) => Self::Plain,
            (false, false, true) => Self::Shift,
            (true, false, false) => Self::Ctrl,
            (false, true, false) => Self::Alt,
            _ => Self::Other,
        }
    }
}

/// Key classes shared between several rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nav {
    Enter,
    NewlineEnter,
    Up,
    Down,
    PageUp,
    PageDown,
    Escape,
    Interrupt,
    Backspace,
    KillToStart,
    Printable(char),
    Other,
}

impl Nav {
    const fn of(key: &Key) -> Self {
        match (key.code, Mods::of(key)) {
            // Ctrl-M / Ctrl-J are the C0 spellings of Return and line feed.
            (KeyCode::Enter, Mods::Plain | Mods::Ctrl) | (KeyCode::Char('m' | 'j'), Mods::Ctrl) => {
                Self::Enter
            }
            (KeyCode::Enter, Mods::Alt | Mods::Shift) => Self::NewlineEnter,
            (KeyCode::Up, Mods::Plain) | (KeyCode::Char('p'), Mods::Ctrl) => Self::Up,
            (KeyCode::Down, Mods::Plain) | (KeyCode::Char('n'), Mods::Ctrl) => Self::Down,
            (KeyCode::PageUp, Mods::Plain) => Self::PageUp,
            (KeyCode::PageDown, Mods::Plain) => Self::PageDown,
            (KeyCode::Escape, Mods::Plain) => Self::Escape,
            (KeyCode::Char('c'), Mods::Ctrl) => Self::Interrupt,
            (KeyCode::Backspace, Mods::Plain) | (KeyCode::Char('h'), Mods::Ctrl) => Self::Backspace,
            (KeyCode::Char('u'), Mods::Ctrl) => Self::KillToStart,
            (KeyCode::Char(ch), Mods::Plain) if !ch.is_control() => Self::Printable(ch),
            _ => Self::Other,
        }
    }
}

/// Resolves an input event into a semantic action.
#[must_use]
pub fn resolve(event: &InputEvent, ctx: KeymapContext) -> Action {
    match event {
        InputEvent::Paste(text) => Action::Paste(text.clone()),
        InputEvent::Key(key) if ctx.overlay_open => resolve_overlay(key),
        InputEvent::Key(key) => resolve_prompt(key, ctx),
        InputEvent::CursorPosition(_)
        | InputEvent::FocusGained
        | InputEvent::FocusLost
        | InputEvent::Raw(_) => Action::Noop,
    }
}

/// Resolves an input event, then falls back to the user's key aliases.
///
/// Aliases apply only while the prompt owns the keyboard and only to keys the
/// built-in keymap leaves unbound, so `resolve_with` agrees with [`resolve`]
/// for every event that [`resolve`] maps to something other than
/// [`Action::Noop`].
#[must_use]
pub fn resolve_with(event: &InputEvent, ctx: KeymapContext, aliases: &KeyAliases) -> Action {
    let action = resolve(event, ctx);
    match event {
        InputEvent::Key(key) if !ctx.overlay_open && action == Action::Noop => {
            aliases.lookup(key).map_or_else(
                || {
                    // Alt-X was free in 1.0, Alt-A and Alt-W in 1.2. A user
                    // binding for any of them takes precedence.
                    match (key.code, Mods::of(key)) {
                        (KeyCode::Char('x'), Mods::Alt) => Action::OpenExamples,
                        (KeyCode::Char('w'), Mods::Alt) => Action::CopyLine,
                        (KeyCode::Char('a'), Mods::Alt) => Action::ExpandAlias,
                        _ => Action::Noop,
                    }
                },
                aliases::Shortcut::action,
            )
        }
        _ => action,
    }
}

/// Keys while an overlay owns the keyboard. Unlisted keys are swallowed.
const fn resolve_overlay(key: &Key) -> Action {
    match Nav::of(key) {
        Nav::Escape | Nav::Interrupt => Action::Dismiss,
        Nav::Enter => Action::MenuAccept,
        Nav::Up => Action::MenuPrev,
        Nav::Down => Action::MenuNext,
        Nav::PageUp => Action::MenuPageUp,
        Nav::PageDown => Action::MenuPageDown,
        Nav::Backspace => Action::DeleteBackward,
        Nav::KillToStart => Action::KillToStart,
        Nav::Printable(ch) => Action::InsertChar(ch),
        Nav::NewlineEnter | Nav::Other => resolve_overlay_special(key),
    }
}

/// Overlay keys outside the shared navigation classes. Overlays that do not
/// support marking ignore [`Action::OverlayToggleMark`].
const fn resolve_overlay_special(key: &Key) -> Action {
    match (key.code, Mods::of(key)) {
        (KeyCode::Tab, Mods::Plain) => Action::OverlayToggleMark,
        (KeyCode::Char('e'), Mods::Ctrl) => Action::PrepareOutputCommand,
        (KeyCode::Char('b'), Mods::Ctrl) => Action::BrowseOutput,
        (KeyCode::Char('d'), Mods::Ctrl) => Action::VisitOutput,
        (KeyCode::Char('y'), Mods::Ctrl) => Action::CopyOutput,
        (KeyCode::BackTab, _) | (KeyCode::Tab, Mods::Shift) => Action::TabCompletePrev,
        (KeyCode::Char('r'), Mods::Alt) => Action::Retry,
        (KeyCode::Char('p'), Mods::Alt) => Action::PinOutput,
        (KeyCode::Char('s'), Mods::Alt) => Action::SaveOutput,
        _ => Action::Noop,
    }
}

/// Keys while the inline prompt editor owns the keyboard.
const fn resolve_prompt(key: &Key, ctx: KeymapContext) -> Action {
    match Nav::of(key) {
        Nav::Enter if ctx.menu_open && ctx.menu_has_selection => return Action::MenuAccept,
        Nav::Enter => return Action::Submit,
        Nav::NewlineEnter => return Action::InsertNewline,
        Nav::Up if ctx.menu_open && ctx.menu_has_selection => return Action::MenuPrev,
        Nav::Down if ctx.menu_open => return Action::MenuNext,
        Nav::PageUp if ctx.menu_open => return Action::MenuPageUp,
        Nav::PageDown if ctx.menu_open => return Action::MenuPageDown,
        Nav::Up if ctx.multiline => return Action::MoveUp,
        Nav::Up => return Action::HistoryPrev,
        Nav::Down if ctx.multiline => return Action::MoveDown,
        Nav::Down => return Action::HistoryNext,
        Nav::Escape => return Action::Dismiss,
        Nav::Printable(ch) => return Action::InsertChar(ch),
        _ => {}
    }

    match (key.code, Mods::of(key)) {
        (KeyCode::Tab, Mods::Plain) => Action::TabComplete,
        (KeyCode::BackTab, _) | (KeyCode::Tab, Mods::Shift) => Action::TabCompletePrev,
        (KeyCode::Right | KeyCode::End, Mods::Plain) | (KeyCode::Char('e'), Mods::Ctrl)
            if ctx.has_ghost_at_eol =>
        {
            Action::AcceptGhost
        }
        (KeyCode::Char('f'), Mods::Alt) if ctx.has_ghost_at_eol => Action::AcceptGhostWord,
        (KeyCode::Char('d'), Mods::Ctrl) if ctx.buffer_empty => Action::Eof,
        (KeyCode::Char('z'), Mods::Ctrl) if ctx.buffer_empty => Action::SuspendOrFg,
        (KeyCode::Char('z'), Mods::Ctrl) => Action::Noop,
        (KeyCode::Char(ch), Mods::Ctrl) => resolve_ctrl_char(ch),
        (KeyCode::Char(ch), Mods::Alt) => resolve_alt_char(ch),
        (code, Mods::Plain) => resolve_plain_special(code),
        (KeyCode::Left, Mods::Alt) if ctx.buffer_empty => {
            Action::StepDirectory(crate::DirStep::Back)
        }
        (KeyCode::Right, Mods::Alt) if ctx.buffer_empty => {
            Action::StepDirectory(crate::DirStep::Forward)
        }
        (KeyCode::Up, Mods::Alt) if ctx.buffer_empty => {
            Action::StepDirectory(crate::DirStep::Parent)
        }
        (KeyCode::Left, Mods::Ctrl | Mods::Alt) => Action::MoveWordLeft,
        (KeyCode::Right, Mods::Ctrl | Mods::Alt) => Action::MoveWordRight,
        (KeyCode::Backspace, Mods::Alt) => Action::DeletePathSegmentBackward,
        _ => Action::Noop,
    }
}

/// `Ctrl-<char>` bindings of the prompt editor.
const fn resolve_ctrl_char(ch: char) -> Action {
    match ch {
        'c' => Action::CancelLine,
        'r' => Action::OpenHistoryOverlay,
        't' => Action::OpenFilesOverlay,
        'o' => Action::OpenOutputOverlay,
        'l' => Action::ClearScreen,
        'a' => Action::MoveLineStart,
        'e' => Action::MoveLineEnd,
        'b' => Action::MoveLeft,
        'f' => Action::MoveRight,
        'd' => Action::DeleteForward,
        'h' => Action::DeleteBackward,
        'w' => Action::DeleteWordBackward,
        'k' => Action::KillToEnd,
        'u' => Action::KillToStart,
        'y' => Action::Yank,
        '_' | '/' | '7' => Action::Undo,
        _ => Action::Noop,
    }
}

/// `Alt-<char>` bindings of the prompt editor.
const fn resolve_alt_char(ch: char) -> Action {
    match ch {
        'r' => Action::Retry,
        'h' => Action::Workspace(crate::WorkspacePage::Runs),
        'c' => Action::OpenDirectoryOverlay,
        'o' => Action::OpenOutputOverlay,
        'k' => Action::OpenActionsOverlay,
        't' => Action::OpenTasksOverlay,
        'p' => Action::OpenTrustOverlay,
        '.' => Action::InsertLastArg,
        's' => Action::ToggleSudo,
        'b' => Action::MoveWordLeft,
        'f' => Action::MoveWordRight,
        'y' => Action::YankPop,
        '_' => Action::Redo,
        _ => Action::Noop,
    }
}

/// Unmodified special keys of the prompt editor.
const fn resolve_plain_special(code: KeyCode) -> Action {
    match code {
        KeyCode::Home => Action::MoveLineStart,
        KeyCode::End => Action::MoveLineEnd,
        KeyCode::Left => Action::MoveLeft,
        KeyCode::Right => Action::MoveRight,
        KeyCode::Delete => Action::DeleteForward,
        KeyCode::Backspace => Action::DeleteBackward,
        KeyCode::F(1) => Action::ToggleInfoPanel,
        KeyCode::F(2) => Action::OpenThemeOverlay,
        KeyCode::F(3) => Action::OpenTasksOverlay,
        KeyCode::F(4) => Action::OpenActionsOverlay,
        _ => Action::Noop,
    }
}
