//! Navigation for guided setup. Only an explicit save on the review page
//! can commit choices. The host owns the settings, preview and storage.
use crate::{Key, KeyCode};

/// The pages in the order a new user sees them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    /// Select a login shell or follow the detected shell.
    #[default]
    Shell,
    /// Preview colors and glyphs.
    Appearance,
    /// Choose a layout and position.
    Status,
    /// Command help and Up key behavior.
    Editing,
    /// Permission to save local runs.
    History,
    /// Confirm the complete selection.
    Review,
}

impl Page {
    /// Pages before confirmation, also displayed on the review screen.
    pub const QUESTIONS: [Self; 5] = [
        Self::Shell,
        Self::Appearance,
        Self::Status,
        Self::Editing,
        Self::History,
    ];

    /// One-based position in the guide.
    #[must_use]
    pub const fn number(self) -> usize {
        match self {
            Self::Shell => 1,
            Self::Appearance => 2,
            Self::Status => 3,
            Self::Editing => 4,
            Self::History => 5,
            Self::Review => 6,
        }
    }

    /// Whether this question has a second setting.
    #[must_use]
    pub const fn pair(self) -> bool {
        matches!(self, Self::Appearance | Self::Status | Self::Editing)
    }
}

/// A request for the host. A change only affects the preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Continue the guide.
    Stay,
    /// Cycle the focused value forward or backward.
    Change(bool),
    /// Try the editor with sample data.
    Practice,
    /// Confirm the reviewed settings.
    Save,
    /// Discard edits and dismiss the guide.
    Skip,
    /// End the process without remembering a decision.
    Cancel,
}

/// Current question and focus.
#[derive(Clone, Copy, Debug, Default)]
pub struct Guide {
    page: Page,
    second: bool,
    revising: bool,
}

impl Guide {
    /// Active page.
    #[must_use]
    pub const fn page(self) -> Page {
        self.page
    }

    /// Whether the second control is focused.
    #[must_use]
    pub const fn second(self) -> bool {
        self.second
    }

    /// A numbered shortcut returns directly to review after editing.
    #[must_use]
    pub const fn revising(self) -> bool {
        self.revising
    }

    /// Handle one decoded key. Pasted text must never be treated as keys.
    #[must_use]
    pub fn key(&mut self, key: Key) -> Action {
        if key == Key::ctrl('c') {
            return Action::Cancel;
        }
        if key.modifiers.ctrl || key.modifiers.alt {
            return Action::Stay;
        }
        match key.code {
            KeyCode::Escape => return Action::Skip,
            KeyCode::Char('p' | 'P') | KeyCode::F(5) => return Action::Practice,
            KeyCode::Char(digit @ '1'..='8') if self.page == Page::Review => {
                let mut row = digit.to_digit(10).unwrap_or_default();
                for page in Page::QUESTIONS {
                    let count = if page.pair() { 2 } else { 1 };
                    if row <= count {
                        self.page = page;
                        self.second = row == 2;
                        self.revising = true;
                        break;
                    }
                    row = row.saturating_sub(count);
                }
            }
            KeyCode::Enter | KeyCode::Backspace if self.revising => {
                self.page = Page::Review;
                self.second = false;
                self.revising = false;
            }
            KeyCode::Char('s' | 'S') if self.page == Page::Review => return Action::Save,
            KeyCode::Enter if self.page != Page::Review => {
                self.page = Page::QUESTIONS
                    .get(self.page.number())
                    .copied()
                    .unwrap_or(Page::Review);
                self.second = false;
            }
            KeyCode::Backspace if self.page != Page::Shell => {
                self.page = Page::QUESTIONS
                    .get(self.page.number().saturating_sub(2))
                    .copied()
                    .unwrap_or_default();
                self.second = false;
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down if self.page.pair() => {
                self.second = !self.second;
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if self.page != Page::Review => {
                return Action::Change(key.code != KeyCode::Left);
            }
            _ => {}
        }
        Action::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn jump_to_each_setting_and_return_to_review() {
        let mut guide = Guide::default();
        for _ in Page::QUESTIONS {
            assert_eq!(guide.key(Key::plain(KeyCode::Enter)), Action::Stay);
        }
        for (digit, (page, second)) in ('1'..='8').zip([
            (Page::Shell, false),
            (Page::Appearance, false),
            (Page::Appearance, true),
            (Page::Status, false),
            (Page::Status, true),
            (Page::Editing, false),
            (Page::Editing, true),
            (Page::History, false),
        ]) {
            assert_eq!(guide.key(Key::char(digit)), Action::Stay);
            assert_eq!((guide.page(), guide.second()), (page, second));
            assert!(guide.revising());
            assert_eq!(guide.key(Key::char('p')), Action::Practice);
            assert_eq!(guide.key(Key::plain(KeyCode::Enter)), Action::Stay);
            assert_eq!(guide.page(), Page::Review);
            assert!(!guide.revising());
        }
    }

    #[test]
    fn only_a_deliberate_confirmation_can_save() {
        let mut guide = Guide::default();
        for page in Page::QUESTIONS {
            assert_eq!(guide.page(), page);
            assert_eq!(guide.key(Key::char('s')), Action::Stay);
            assert_eq!(guide.key(Key::plain(KeyCode::Down)), Action::Stay);
            assert_eq!(guide.second(), page.pair());
            assert_eq!(guide.key(Key::plain(KeyCode::Enter)), Action::Stay);
            assert!(!guide.second());
        }
        assert_eq!(guide.page(), Page::Review);
        assert_eq!(guide.key(Key::plain(KeyCode::Enter)), Action::Stay);
        assert_eq!(guide.key(Key::char('s')), Action::Save);
        for page in Page::QUESTIONS.into_iter().rev() {
            assert_eq!(guide.key(Key::plain(KeyCode::Backspace)), Action::Stay);
            assert_eq!(guide.page(), page);
            assert_eq!(guide.key(Key::plain(KeyCode::Escape)), Action::Skip);
            assert_eq!(guide.key(Key::ctrl('c')), Action::Cancel);
        }
    }
}
