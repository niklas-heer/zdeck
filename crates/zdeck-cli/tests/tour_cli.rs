//! `zdeck tour` without a terminal prints a plain guide instead of a TUI.

#![allow(clippy::expect_used)]

use std::process::{Command, Stdio};

#[test]
fn piped_tour_prints_the_plain_guide() {
    let output = Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .arg("tour")
        .stdin(Stdio::null())
        .output()
        .expect("run zdeck tour");
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    for needle in [
        "Alt-T or F3, then Enter",
        "Alt-O or Ctrl-O, then Ctrl-E",
        "Ctrl-R, then type @failed",
        "F1",
        "interactive terminal",
        "never runs commands",
    ] {
        assert!(text.contains(needle), "missing {needle}: {text}");
    }
    assert!(
        !text.contains('\x1b'),
        "no escape sequences when piped: {text}"
    );
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn help_lists_the_tour_and_extra_arguments_fail() {
    let help = Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .arg("--help")
        .output()
        .expect("run zdeck --help");
    assert!(String::from_utf8_lossy(&help.stdout).contains("zdeck tour"));

    let bad = Command::new(env!("CARGO_BIN_EXE_zdeck"))
        .args(["tour", "--now"])
        .stdin(Stdio::null())
        .output()
        .expect("run zdeck tour --now");
    assert_eq!(bad.status.code(), Some(2), "{bad:?}");
}
