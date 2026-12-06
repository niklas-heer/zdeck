//! Embedded Bash 3.2+ integration: the Readline `bind -x` bridge script and
//! its completion helpers.
//!
//! The bridge reads NUL-terminated requests (see
//! [`crate::codec::encode_bash_request`]), is woken by
//! [`crate::BASH_RPC_TRIGGER`] and [`crate::BASH_SUBMIT_TRIGGER`], and answers
//! with the same length-prefixed response frames as the Zsh bridge. It picks
//! one of four tiers from `BASH_VERSINFO` (see [`script`]).

pub mod complete;
pub mod script;

pub use script::{MAX_TIER_ENV, render_bashrc};
