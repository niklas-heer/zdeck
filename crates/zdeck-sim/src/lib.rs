//! Deterministic Simulation Testing (DST) harness for `zdeck`.
//!
//! Runs the production [`zdeck_core::Deck`] and [`zdeck_tui::Presenter`] against
//! a `vt100` virtual terminal, fake Zsh actor, fake providers, and seeded scheduler.

#![forbid(unsafe_code)]

pub mod fake_zsh;
pub mod invariants;
pub mod minimize;
pub mod rng;
pub mod scenarios;
pub mod vterm;
pub mod world;
