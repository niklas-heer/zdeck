//! Top-level sans-I/O `Deck` state machine orchestrating all core subsystems.

use crate::proto::{DeckConfig, Effect, Event, Mode, Size, ViewModel};
use crate::session::Session;
use crate::view;

/// Complete deterministic sans-I/O state machine for `zdeck`.
#[derive(Debug, Clone)]
pub struct Deck {
    config: DeckConfig,
    size: Size,
    session: Session,
    view_cache: ViewModel,
}

impl Deck {
    /// Creates a new `Deck` instance starting in [`Mode::Booting`].
    #[must_use]
    pub fn new(config: DeckConfig, size: Size) -> Self {
        let session = Session::new();
        let view_cache = view::empty_view(session.mode(), size, &config);
        Self {
            config,
            size,
            session,
            view_cache,
        }
    }

    /// Returns the current session lifecycle mode.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.session.mode()
    }

    /// Returns the current outer terminal size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Returns the active deck configuration.
    #[must_use]
    pub const fn config(&self) -> &DeckConfig {
        &self.config
    }

    /// Processes an external event and appends resulting side effects to `effects`.
    #[allow(clippy::needless_pass_by_value)]
    pub fn handle(&mut self, event: Event, effects: &mut Vec<Effect>) {
        match event {
            Event::Resize(size) => {
                self.size = size;
                self.view_cache = view::empty_view(self.session.mode(), size, &self.config);
                effects.push(Effect::ResizePty(size));
            }
            Event::PtyClosed { exit_code } => {
                effects.push(Effect::Exit {
                    code: exit_code.unwrap_or(0),
                });
            }
            _ => {}
        }
    }

    /// Returns the current render-ready [`ViewModel`] snapshot.
    #[must_use]
    pub const fn view(&self) -> &ViewModel {
        &self.view_cache
    }
}
