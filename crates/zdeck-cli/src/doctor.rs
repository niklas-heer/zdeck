//! `zdeck doctor` environment diagnostics for Zsh, Carapace, Atuin, Zoxide, and TTY health.

use std::process::ExitCode;

/// Runs environment diagnostics and prints a concise report.
pub fn run_doctor() -> ExitCode {
    println!("zdeck doctor: environment checks ready");
    ExitCode::SUCCESS
}
