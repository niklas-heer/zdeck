//! Simulation world wiring `Deck`, `Presenter`, `VirtualTerminal`, `FakeZsh`, and virtual clock.

use zdeck_core::{Deck, DeckConfig, Size};
use zdeck_tui::{Presenter, Theme};

use crate::fake_zsh::FakeZsh;
use crate::rng::SimRng;
use crate::vterm::VirtualTerminal;

/// Self-contained deterministic simulation environment.
pub struct SimWorld {
    /// Production core state machine.
    pub deck: Deck,
    /// Production inline viewport presenter.
    pub presenter: Presenter,
    /// Virtual terminal oracle.
    pub vterm: VirtualTerminal,
    /// Fake Zsh protocol peer.
    pub zsh: FakeZsh,
    /// Deterministic PRNG.
    pub rng: SimRng,
}

impl SimWorld {
    /// Constructs a fresh simulation world for `seed` and `size`.
    #[must_use]
    pub fn new(seed: u64, size: Size) -> Self {
        let config = DeckConfig::default();
        let nonce = config.session_nonce.clone();
        Self {
            deck: Deck::new(config, size),
            presenter: Presenter::new(Theme::default_ansi(), size),
            vterm: VirtualTerminal::new(size, 1_000),
            zsh: FakeZsh::new(nonce),
            rng: SimRng::new(seed),
        }
    }
}
