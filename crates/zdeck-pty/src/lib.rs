//! Unix PTY host, idempotent raw-mode `TerminalGuard`, FIFO transport, and OS signal handling.
//!
//! This crate owns every OS-facing primitive `zdeck` needs to host a persistent Zsh:
//!
//! - [`host::PtyHost`] spawns Zsh on a fresh PTY and exposes its reader, writer, size, and exit status.
//! - [`guard::TerminalGuard`] puts the outer terminal into raw mode and restores it on drop, on panic,
//!   or on demand, exactly once.
//! - [`fifo`] creates and opens the private named pipes used for the Zsh widget protocol.
//! - [`signals::SignalBridge`] forwards `SIGWINCH`, `SIGCONT`, `SIGTERM`, and `SIGHUP` into a channel.

#![forbid(unsafe_code)]

pub mod fifo;
pub mod guard;
pub mod host;
pub mod signals;
