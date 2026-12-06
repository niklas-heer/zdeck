//! Embedded headless-ZLE Zsh integration, runtime directory setup, and
//! length-prefixed FIFO control frame codec.

#![forbid(unsafe_code)]

pub mod codec;
pub mod runtime;
pub mod script;

/// Trigger escape sequence written to the PTY to invoke the Zsh RPC widget (`ESC [ 7734 ~`).
pub const RPC_TRIGGER: &[u8] = b"\x1b[7734~";
