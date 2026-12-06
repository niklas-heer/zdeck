//! Real-Zsh outer PTY end-to-end test kit for `zdeck`.

#![forbid(unsafe_code)]

/// Default outer PTY dimensions used by end-to-end tests.
pub const DEFAULT_E2E_COLS: u16 = 100;
/// Default outer PTY height used by end-to-end tests.
pub const DEFAULT_E2E_ROWS: u16 = 30;
