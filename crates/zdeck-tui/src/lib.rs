//! Deterministic Ratatui `DeckBackend`, inline presenter, semantic themes,
//! widgets, and search overlays for `zdeck`.

#![forbid(unsafe_code)]

pub mod backend;
pub mod icons;
pub mod overlays;
pub mod presenter;
pub mod preview;
pub mod theme;
pub mod widgets;

pub use presenter::Presenter;
pub use theme::Theme;
