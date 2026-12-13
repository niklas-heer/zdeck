//! Interactive `zdeck tour`: a voluntary keyboard tutorial on sample data.
//!
//! The pure state machine lives in [`zdeck_core::tour`]. This module renders
//! it ([`view`]) and drives it from the terminal ([`run`]). The tour never runs
//! commands, starts a shell, or writes files.

mod run;
mod view;

pub use run::run;
