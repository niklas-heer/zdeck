//! Exercise the real history writer and action picker in isolated shell sessions.
#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;
use zdeck_e2e::{Session, zdeck_binary};

const T: Duration = Duration::from_secs(15);
const CONFIG: &str = "local_history = true\nhistory_exclude = ['excluded']\n";

fn boot(shell: &str, root: &Path, config: &str, private: bool) -> Session {
    let mut builder = Session::builder()
        .arg("--shell")
        .arg(shell)
        .env("XDG_STATE_HOME", root)
        .cwd(root)
        .file(".config/zdeck/config.toml", config);
    if private {
        builder = builder.arg("--private");
    }
    let s = builder.spawn().unwrap();
    s.wait_for_prompt(T).unwrap();
    s
}

fn run(s: &Session, line: &str) {
    let mark = s.raw_len();
    s.send_line(line).unwrap();
    s.wait_for_raw_since(mark, b"\x1b]133;A", T).unwrap();
    s.wait_for_prompt(T).unwrap();
}

fn finish(mut s: Session) {
    s.send_bytes(b"\x04").unwrap();
    s.wait_exit(T).unwrap();
}

fn manage(root: &Path, args: &[&str]) {
    let output = Command::new(zdeck_binary().unwrap())
        .env_clear()
        .env("HOME", root)
        .env("XDG_STATE_HOME", root)
        .arg("history")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

fn round_trip(shell: &str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("zdeck/history.jsonl");
    let s = boot(shell, root, "", false);
    run(&s, "false disabled");
    finish(s);
    assert!(!file.exists());

    let s = boot(shell, root, CONFIG, false);
    for cmd in [
        "false retry_me",
        "true retained",
        " echo spaced",
        "echo excluded",
        "TOKEN=test_fixture true",
    ] {
        run(&s, cmd);
    }
    finish(s);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.contains("false retry_me") && text.contains("true retained"),
        "{text}"
    );
    assert_eq!(text.lines().count(), 2, "{text}");

    let s = boot(shell, root, CONFIG, true);
    run(&s, "true private");
    s.send_bytes(b"\x12@failed").unwrap();
    s.wait_for_screen_contains("@failed", T).unwrap();
    assert!(!s.screen_rows().iter().any(|line| line.contains("retry_me")));
    s.send_bytes(b"\x03").unwrap();
    s.wait_for_prompt(T).unwrap();
    finish(s);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);

    let s = boot(shell, root, CONFIG, false);
    s.send_bytes(b"echo draft\x1bOS").unwrap();
    s.wait_for_screen_contains("Find failed commands", T)
        .unwrap();
    let mark = s.raw_len();
    s.send_bytes(b"failed\r").unwrap();
    s.wait_for_screen_contains("false retry_me", T).unwrap();
    s.send_bytes(b"@here").unwrap();
    s.wait_for_screen_contains("@failed @here", T).unwrap();
    assert!(
        s.screen_rows()
            .iter()
            .any(|line| line.contains("false retry_me"))
    );
    s.send_bytes(b"\r").unwrap();
    s.wait_until("history line at prompt", T, |s| {
        s.cursor_after("false retry_me")
    })
    .unwrap();
    assert!(!s.raw_since(mark).windows(7).any(|b| b == b"\x1b]133;C"));
    s.send_bytes(b"\x15").unwrap();
    s.wait_for_prompt(T).unwrap();
    finish(s);
    manage(root, &["forget", "false retry_me"]);
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("retry_me") && text.contains("retained"));
    manage(root, &["clear"]);
    assert!(!file.exists() || std::fs::read(&file).unwrap().is_empty());
}

#[test]
fn bash_history_privacy_and_action_picker() {
    round_trip("bash");
}
#[test]
fn zsh_history_privacy_and_action_picker() {
    round_trip("zsh");
}

fn fix_typo(shell: &str) {
    let dir = tempfile::tempdir().unwrap();
    let s = boot(shell, dir.path(), "", false);
    run(&s, "gti() { return 127; }");
    run(&s, "gti status");
    s.wait_for_screen_contains("F4 help", T).unwrap();
    let mark = s.raw_len();
    s.send_bytes(b"\x1bOS\r").unwrap();
    s.wait_for_screen_contains("Possible typo", T).unwrap();
    s.send_bytes(b"\r").unwrap();
    s.wait_until("corrected command awaiting Enter", T, |s| {
        s.cursor_after("git status")
    })
    .unwrap();
    assert!(!s.raw_since(mark).windows(7).any(|b| b == b"\x1b]133;C"));
    s.send_bytes(b"\x15").unwrap();
    s.wait_for_prompt(T).unwrap();
    finish(s);
}

#[test]
fn bash_review_a_correction_before_running_it() {
    fix_typo("bash");
}
#[test]
fn zsh_review_a_correction_before_running_it() {
    fix_typo("zsh");
}
