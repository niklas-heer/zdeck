//! Pure sans-I/O state machine, parsers, editor, syntax analyzer, and completion
//! engine for `zdeck`.
//!
//! All input bytes, PTY chunks, shell RPC frames, timers, and provider replies
//! flow through deterministic state transitions with zero wall-clock or OS I/O.

#![forbid(unsafe_code)]

pub mod assistant;
pub mod complete;
pub mod deck;
pub mod editor;
pub mod info;
pub mod input;
pub mod keymap;
pub mod menu;
pub mod output;
pub mod overlay;
pub mod proto;
pub mod recall;
pub mod session;
pub mod setup;
pub mod syntax;
pub mod term;
pub mod tour;
pub mod view;
pub mod xray;

pub use deck::Deck;
pub use proto::*;

/// Legacy bootstrap session mode retained for compatibility with initial tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionMode {
    /// Interactive prompt owned by `zdeck`'s inline editor.
    #[default]
    Prompt,
    /// Raw passthrough while Zsh executes a foreground command.
    Running,
}

/// Legacy bootstrap key event retained for compatibility with initial tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    /// Printable character inserted at the end of the buffer.
    Char(char),
    /// Accept the highlighted suggestion or submit the prompt.
    Enter,
    /// Accept the highlighted suggestion without submitting.
    Tab,
    /// Close the completion menu without changing the buffer.
    Escape,
}

/// Legacy bootstrap effect retained for compatibility with initial tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootstrapEffect {
    /// Submit the finalized command line to the persistent Zsh PTY.
    SubmitToZsh(String),
}

/// Legacy bootstrap state machine preserved alongside the full `Deck` state machine.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeckState {
    mode: SessionMode,
    buffer: String,
    menu_open: bool,
    selected_suggestion: Option<String>,
}

impl DeckState {
    /// Creates a new state starting at an empty interactive prompt.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the current session mode.
    #[must_use]
    pub const fn mode(&self) -> SessionMode {
        self.mode
    }

    /// Returns the current prompt buffer.
    #[must_use]
    pub fn buffer(&self) -> &str {
        &self.buffer
    }

    /// Returns whether the completion menu is currently open.
    #[must_use]
    pub const fn is_menu_open(&self) -> bool {
        self.menu_open
    }

    /// Opens the completion menu with a highlighted suggestion.
    pub fn open_menu(&mut self, suggestion: impl Into<String>) {
        if self.mode == SessionMode::Prompt {
            self.menu_open = true;
            self.selected_suggestion = Some(suggestion.into());
        }
    }

    /// Marks the foreground Zsh command as finished and returns to prompt mode.
    pub fn command_finished(&mut self) {
        self.mode = SessionMode::Prompt;
        self.buffer.clear();
        self.menu_open = false;
        self.selected_suggestion = None;
    }

    /// Handles a normalized key event and returns any resulting side effects.
    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<BootstrapEffect> {
        if self.mode != SessionMode::Prompt {
            return Vec::new();
        }

        match key {
            KeyEvent::Char(ch) => {
                self.buffer.push(ch);
                Vec::new()
            }
            KeyEvent::Escape => {
                self.menu_open = false;
                self.selected_suggestion = None;
                Vec::new()
            }
            KeyEvent::Tab => {
                if self.menu_open
                    && let Some(suggestion) = self.selected_suggestion.take()
                {
                    self.buffer = suggestion;
                    self.menu_open = false;
                }
                Vec::new()
            }
            KeyEvent::Enter => {
                if self.menu_open
                    && let Some(suggestion) = self.selected_suggestion.take()
                {
                    self.buffer = suggestion;
                    self.menu_open = false;
                    return Vec::new();
                }

                let command = std::mem::take(&mut self.buffer);
                self.mode = SessionMode::Running;
                self.menu_open = false;
                self.selected_suggestion = None;
                vec![BootstrapEffect::SubmitToZsh(command)]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BootstrapEffect, DeckState, KeyEvent, SessionMode};

    #[test]
    fn enter_inserts_suggestion_when_menu_is_open_then_submits_when_closed() {
        let mut state = DeckState::new();
        state.handle_key(KeyEvent::Char('g'));
        state.open_menu("git status");

        let first_enter = state.handle_key(KeyEvent::Enter);
        assert_eq!(first_enter, Vec::new());
        assert_eq!(state.mode(), SessionMode::Prompt);
        assert!(!state.is_menu_open());
        assert_eq!(state.buffer(), "git status");

        let second_enter = state.handle_key(KeyEvent::Enter);
        assert_eq!(
            second_enter,
            vec![BootstrapEffect::SubmitToZsh("git status".into())]
        );
        assert_eq!(state.mode(), SessionMode::Running);

        state.command_finished();
        assert_eq!(state.mode(), SessionMode::Prompt);
        assert_eq!(state.buffer(), "");
    }

    #[test]
    fn enter_always_submits_when_menu_is_closed() {
        let mut state = DeckState::new();
        for ch in "ls".chars() {
            state.handle_key(KeyEvent::Char(ch));
        }

        let effects = state.handle_key(KeyEvent::Enter);
        assert_eq!(effects, vec![BootstrapEffect::SubmitToZsh("ls".into())]);
        assert_eq!(state.mode(), SessionMode::Running);
    }
}
