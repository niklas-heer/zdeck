//! Embedded headless-ZLE Zsh and Readline Bash integrations, runtime directory
//! setup, and the FIFO control frame codec.

#![forbid(unsafe_code)]

pub mod bash;
pub mod codec;
pub mod kind;
pub mod path;
pub mod runtime;
pub mod script;

pub use kind::{
    BashCapabilities, BashTier, BashVersion, ResolvedShell, ShellKind, ShellSelector, ShellSource,
    infer_kind_from_path, resolve_shell,
};
pub use path::{PATH_COMMANDS_PREFIX, scan_path_commands};

/// Trigger escape sequence written to the PTY to invoke the Zsh RPC widget (`ESC [ 7734 ~`).
pub const RPC_TRIGGER: &[u8] = b"\x1b[7734~";

/// Two-byte `bind -x` sequence that wakes the Bash RPC handler (`US r`).
///
/// It contains no `ESC`, so a lone typed-ahead `Escape` can never combine with
/// it, and Bash 3.2 accepts `bind -x` sequences this short.
pub const BASH_RPC_TRIGGER: &[u8] = b"\x1fr";

/// Two-byte `bind -x` sequence that makes the Bash bridge submit the line
/// read from the request FIFO (`US s`).
pub const BASH_SUBMIT_TRIGGER: &[u8] = b"\x1fs";
