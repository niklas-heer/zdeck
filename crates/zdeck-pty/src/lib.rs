//! Unix PTY host, idempotent raw-mode `TerminalGuard`, FIFO transport, and OS signal handling.

pub mod fifo;
pub mod guard;
pub mod host;
pub mod signals;
