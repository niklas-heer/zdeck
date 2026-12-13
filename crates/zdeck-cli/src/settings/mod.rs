//! Interactive `zdeck settings` screen.
//!
//! Split into a pure model ([`model`]) with its status bar catalog
//! ([`statusbar`]), its Ratatui rendering ([`view`]), and the terminal event
//! loop ([`run`]). Saving goes through
//! [`crate::config_write::save_config_updates`], like the `F2` theme picker.

mod model;
mod run;
mod setup;
mod statusbar;
mod view;

pub use run::run;
pub use setup::{first_run, run as setup};
