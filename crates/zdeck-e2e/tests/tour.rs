//! `zdeck tour` driven through a real outer PTY with the keystrokes it teaches.
//!
//! The tour must start no shell and run nothing, so these tests never wait for
//! a prompt. They check that every lesson advances on its real key, that a
//! resize redraws cleanly, and that leaving restores the main screen.
// This whole file is test code; clippy.toml's test allowances only reach `#[test]`
// functions, so extend them to the shared helpers.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use zdeck_e2e::{Session, SessionBuilder};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);

const ENTER: &[u8] = b"\r";
const DOWN: &[u8] = b"\x1b[B";
const ALT_T: &[u8] = b"\x1bt";
const CTRL_O: &[u8] = b"\x0f";
const CTRL_E: &[u8] = b"\x05";
const CTRL_R: &[u8] = b"\x12";
const F1: &[u8] = b"\x1bOP";

fn fixture_bin(names: &[&str], inherit_path: bool) -> (tempfile::TempDir, OsString) {
    let dir = tempfile::tempdir().unwrap();
    for name in names {
        let stub = dir.path().join(name);
        std::fs::write(&stub, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut dirs = vec![dir.path().to_path_buf()];
    if inherit_path && let Some(existing) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&existing));
    }
    let joined = std::env::join_paths(dirs).unwrap();
    (dir, joined)
}

fn start_with(builder: SessionBuilder) -> Session {
    let session = builder.arg("tour").spawn().unwrap();
    session.wait_for_screen_contains("zdeck tour", T).unwrap();
    assert!(
        session.alternate_screen(),
        "the tour uses the alternate screen"
    );
    session
}

fn start() -> Session {
    start_with(SessionBuilder::default())
}

/// Sends `keys` and waits for `needle` to appear.
fn press(session: &Session, keys: &[u8], needle: &str) {
    session.send_bytes(keys).unwrap();
    session.wait_for_screen_contains(needle, T).unwrap();
}

#[test]
fn every_lesson_advances_on_its_real_key() {
    let (_bin_dir, path) = fixture_bin(&["vim"], true);
    let mut s = start_with(
        SessionBuilder::default()
            .env("PATH", path)
            .env("EDITOR", "vim"),
    );
    press(&s, ENTER, "Lesson 1 of 4");
    press(&s, ALT_T, "Project tasks");
    press(&s, DOWN, "Project tasks");
    press(&s, ENTER, "Nothing has run yet");
    assert!(s.screen_text().contains("mise run lint"));
    press(&s, ENTER, "Lesson 2 of 4");
    press(&s, CTRL_O, "Last output");
    press(&s, CTRL_E, "vim +42 -- src/cart.rs");
    press(&s, ENTER, "Lesson 3 of 4");
    press(&s, CTRL_R, "History");
    press(&s, b"@failed", "only failed commands");
    s.wait_for_screen_lacks("git status", T).unwrap();
    press(&s, ENTER, "Staged the failed command");

    // A resize mid-tour redraws the current step at the new size.
    s.resize(60, 20).unwrap();
    s.wait_for_screen_contains("3/4 Find what failed", T)
        .unwrap();

    press(&s, ENTER, "4/4 Read examples while typing");
    press(&s, F1, "F1 opened the info panel");
    press(&s, ENTER, "You practiced 4 of 4");
    s.send_bytes(ENTER).unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);
    assert!(!s.alternate_screen(), "leaving restores the main screen");
    s.wait_for_history_contains("zdeck tour: done. You practiced 4 of 4", T)
        .unwrap();
}

#[test]
fn quitting_early_restores_the_terminal() {
    let mut s = start();
    press(&s, ENTER, "Lesson 1 of 4");
    // A wrong key explains itself and keeps the step.
    press(&s, b"\x14", "file picker");
    s.send_bytes(b"q").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);
    assert!(!s.alternate_screen());
    s.wait_for_history_contains("stopped at step 2 of 13", T)
        .unwrap();
}

#[test]
fn tour_uses_omarchy_nvim_when_vim_absent_and_hints_when_no_editor_exists() {
    let (_nvim_dir, nvim_path) = fixture_bin(&["nvim"], false);
    let mut s = start_with(
        SessionBuilder::default()
            .env("PATH", nvim_path)
            .env("EDITOR", "omarchy-launch-editor --inline"),
    );
    press(&s, ENTER, "Lesson 1 of 4");
    press(&s, ALT_T, "Project tasks");
    press(&s, ENTER, "Nothing has run yet");
    press(&s, ENTER, "Lesson 2 of 4");
    press(&s, CTRL_O, "nvim +42 -- src/cart.rs");
    press(&s, CTRL_E, "nvim +42 -- src/cart.rs");
    s.send_bytes(b"q").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);

    let (_empty_dir, empty_path) = fixture_bin(&[], false);
    let mut s = start_with(
        SessionBuilder::default()
            .env("PATH", empty_path)
            .env("EDITOR", "vim"),
    );
    press(&s, ENTER, "Lesson 1 of 4");
    press(&s, ALT_T, "Project tasks");
    press(&s, ENTER, "Nothing has run yet");
    press(&s, ENTER, "Lesson 2 of 4");
    press(&s, CTRL_O, "Ctrl-E needs an editor");
    press(&s, CTRL_E, "No supported editor");
    s.send_bytes(b"\x03").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);
}
