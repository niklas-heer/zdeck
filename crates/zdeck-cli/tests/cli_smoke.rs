//! Smoke tests for the compiled `zdeck` binary and the session nonce generator.

#![allow(clippy::expect_used)]

// `zdeck-cli` is a binary crate, so the reactor (and the config module it uses) are
// compiled into this test crate directly from their source files.
#[allow(dead_code)]
#[path = "../src/config.rs"]
mod config;

#[allow(dead_code)]
#[path = "../src/reactor.rs"]
mod reactor;

use std::collections::HashSet;
use std::process::{Command, Output, Stdio};

fn zdeck(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run zdeck binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn version_flags_print_the_crate_version() {
    let expected = format!("zdeck {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V", "version"] {
        let output = zdeck(&[flag]);
        assert!(output.status.success(), "{flag}: {output:?}");
        assert_eq!(stdout(&output), expected, "{flag}");
    }
}

#[test]
fn help_flags_print_usage() {
    for flag in ["--help", "-h", "help"] {
        let output = zdeck(&[flag]);
        assert!(output.status.success(), "{flag}: {output:?}");
        let text = stdout(&output);
        for needle in [
            "Usage:", "doctor", "--login", "--native", "--zsh", "--config",
        ] {
            assert!(
                text.contains(needle),
                "{flag} help is missing {needle}: {text}"
            );
        }
    }
}

#[test]
fn doctor_prints_a_text_report() {
    let output = zdeck(&["doctor"]);
    let text = stdout(&output);
    assert!(text.contains("zsh"), "doctor output: {text}");
    // Exit status follows whether the required `zsh` dependency is present.
    let code = output.status.code().expect("doctor exits normally");
    assert!(code == 0 || code == 1, "unexpected doctor exit code {code}");
}

#[test]
fn doctor_json_prints_json() {
    let output = zdeck(&["doctor", "--json"]);
    let text = stdout(&output);
    let trimmed = text.trim();
    assert!(
        trimmed.starts_with('{') && trimmed.ends_with('}'),
        "doctor --json output: {text}"
    );
    assert!(trimmed.contains("\"zsh\""), "doctor --json output: {text}");
}

#[test]
fn unknown_flag_fails_with_a_hint() {
    let output = zdeck(&["--definitely-not-a-flag"]);
    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
    let err = stderr(&output);
    assert!(err.contains("--definitely-not-a-flag"), "stderr: {err}");
    assert!(err.contains("--help"), "stderr: {err}");
}

#[test]
fn unknown_subcommand_fails() {
    let output = zdeck(&["frobnicate"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("frobnicate"));
}

#[test]
fn interactive_session_without_a_terminal_fails_cleanly() {
    for args in [&[][..], &["--native"][..]] {
        let output = zdeck(args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert!(
            stderr(&output).contains("not a terminal"),
            "{args:?} stderr: {}",
            stderr(&output)
        );
        assert!(stdout(&output).is_empty(), "{args:?} wrote to stdout");
    }
}

#[test]
fn nonce_is_32_lowercase_hex_chars() {
    let nonce = reactor::generate_nonce().expect("read /dev/urandom");
    assert_eq!(nonce.len(), 32, "{nonce}");
    assert!(
        nonce
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
        "{nonce}"
    );
}

#[test]
fn nonces_are_unique() {
    let nonces: HashSet<String> = (0..64)
        .map(|_| reactor::generate_nonce().expect("read /dev/urandom"))
        .collect();
    assert_eq!(nonces.len(), 64);
}
