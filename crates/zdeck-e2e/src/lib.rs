//! Real-Zsh outer PTY end-to-end test kit for `zdeck`.
//!
//! The kit spawns the real compiled `zdeck` binary inside an outer pseudo-terminal,
//! feeds everything it writes into a [`vt100::Parser`], and answers `CSI 6n` cursor
//! position queries from the parser's cursor, just like a terminal emulator would.
//!
//! ```no_run
//! use std::time::Duration;
//! use zdeck_e2e::Session;
//!
//! # fn main() -> Result<(), zdeck_e2e::E2eError> {
//! let mut session = Session::builder().spawn()?;
//! session.wait_for_prompt(Duration::from_secs(10))?;
//! session.send_line("echo hi")?;
//! session.wait_for_screen_contains("hi", Duration::from_secs(10))?;
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]

mod binary;
mod error;
mod session;

pub use binary::zdeck_binary;
pub use error::E2eError;
pub use session::{DEFAULT_PROMPT_SUFFIX, Session, SessionBuilder};

/// Default outer PTY dimensions used by end-to-end tests.
pub const DEFAULT_E2E_COLS: u16 = 100;
/// Default outer PTY height used by end-to-end tests.
pub const DEFAULT_E2E_ROWS: u16 = 30;
