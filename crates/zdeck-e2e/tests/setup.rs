//! Guided setup in the real outer terminal, including the handoff to a shell.
#![allow(clippy::unwrap_used)]
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::{fs, time::Duration};
use zdeck_e2e::{Session, SessionBuilder};

const T: Duration = Duration::from_secs(8);
const CONFIG: &str = ".config/zdeck/config.toml";
const WELCOME: &str = "Welcome to zdeck";

fn fresh() -> SessionBuilder {
    Session::builder().env("ZDECK_NO_SETUP", "0")
}

fn press(s: &Session, bytes: &[u8], text: &str) {
    s.send_bytes(bytes).unwrap();
    s.wait_for_screen_contains(text, T).unwrap();
}

fn finish_shell(mut s: Session) {
    s.wait_for_prompt(T).unwrap();
    assert!(!s.alternate_screen());
    let mark = s.raw_len();
    s.send_line("echo FIRST_\"COMMAND\"").unwrap();
    s.wait_for_raw_since(mark, b"FIRST_COMMAND", T).unwrap();
    s.wait_for_prompt(T).unwrap();
    s.send_bytes(b"\x04").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);
}

#[test]
fn first_run_reviews_before_writing_and_starts_the_selected_shell() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let config = root.join("zdeck/config.toml");
    let s = fresh().env("XDG_CONFIG_HOME", root).spawn().unwrap();
    s.wait_for_screen_contains(WELCOME, T).unwrap();
    assert!(s.alternate_screen());
    press(&s, b"\x1b[D\r", "How should your prompt look?");
    press(&s, b"\x1b[C\r", "What belongs on the status bar?");
    press(&s, b"\x1b[C\x1b[C", "Developer");
    press(&s, b"\x1b[B\x1b[C", "Bottom");
    press(&s, b"\r", "How much help while you type?");
    s.wait_for_screen_contains("Record changes", T).unwrap();
    s.send_bytes(b"\x1b[C").unwrap();
    s.wait_for_screen_lacks("Record changes", T).unwrap();
    press(&s, b"\x1b[B\x1b[C", "Cycle");
    press(&s, b"\r", "Remember runs across sessions?");
    assert!(s.screen_text().contains("Off"));
    press(&s, b"\x1b[C", "plain text");
    press(&s, b"\r", "Review your choices");
    assert!(s.screen_text().contains("bash"));
    press(&s, b"\x7f", "Remember runs across sessions?");
    press(&s, b"\x1b[D\r\r", "Review your choices");
    assert!(!config.exists());
    s.send_bytes(b"s").unwrap();
    s.wait_for_prompt(T).unwrap();
    let saved = fs::read_to_string(&config).unwrap();
    for choice in [
        "shell = \"bash\"",
        "theme =",
        "position = \"bottom\"",
        "languages",
        "up_key_mode = \"cycle\"",
    ] {
        assert!(saved.contains(choice), "{choice} missing in {saved}");
    }
    assert!(!saved.contains("local_history") && !saved.contains("allow_"));
    s.send_line("test -n \"$BASH_VERSION\" && echo running_'bash'")
        .unwrap();
    s.wait_for_history_contains("running_bash", T).unwrap();
    finish_shell(s);
    finish_shell(fresh().env("XDG_CONFIG_HOME", root).spawn().unwrap());
}

#[test]
fn skipping_once_changes_no_config_and_does_not_consume_the_first_command() {
    let state = tempfile::tempdir().unwrap();
    let boot = || fresh().env("XDG_STATE_HOME", state.path()).spawn().unwrap();
    let s = boot();
    s.wait_for_screen_contains(WELCOME, T).unwrap();
    s.send_bytes(b"\r\x1b[C\x1b").unwrap();
    s.wait_for_prompt(T).unwrap();
    assert!(!s.home().join(CONFIG).exists());
    assert!(state.path().join("zdeck/setup-dismissed").is_file());
    finish_shell(s);
    finish_shell(boot());
}

#[test]
fn cancelling_after_resize_or_paste_neither_saves_nor_dismisses() {
    let mut s = fresh().spawn().unwrap();
    s.wait_for_screen_contains(WELCOME, T).unwrap();
    s.resize(48, 17).unwrap();
    press(
        &s,
        b"\x1b[200~\r\r\r\r\rs\x1b[201~\r",
        "How should your prompt look?",
    );
    s.resize(38, 12).unwrap();
    s.wait_for_screen_contains("Resize to 48x17", T).unwrap();
    s.send_bytes(b"\r\r\r\rs\x03").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 130);
    assert!(!s.alternate_screen());
    assert!(!s.home().join(CONFIG).exists());
    assert!(!s.home().join(".local/state/zdeck/setup-dismissed").exists());
}

#[test]
fn explicit_setup_keeps_custom_settings_and_permissions_and_starts_no_shell() {
    let src = "# my colors\ntheme = 'auto'\n[statusbar]\nallow_starship = true\nleft = ['mine']\n";
    let mut s = fresh()
        .arg("setup")
        .arg("--config")
        .arg("mine.toml")
        .file("mine.toml", src)
        .spawn()
        .unwrap();
    s.wait_for_screen_contains("zdeck setup", T).unwrap();
    press(&s, b"\r\r\r\r\x1b[C\r", "Review your choices");
    s.send_bytes(b"S").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);
    assert!(!s.alternate_screen());
    let saved = fs::read_to_string(s.home().join("mine.toml")).unwrap();
    assert!(saved.contains("local_history = true"));
    for line in src.lines() {
        assert!(saved.contains(line), "{saved}");
    }
    assert!(!s.home().join(CONFIG).exists());
}

#[test]
fn a_concurrent_first_save_keeps_the_other_config() {
    let mut s = fresh().arg("setup").spawn().unwrap();
    s.wait_for_screen_contains("zdeck setup", T).unwrap();
    let file = s.home().join(CONFIG);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, "# concurrent change").unwrap();
    press(&s, b"\r\r\r\r\rs", "Config appeared");
    s.send_bytes(b"\x1b").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);
    assert_eq!(fs::read_to_string(file).unwrap(), "# concurrent change");
}

#[test]
fn settings_editor_still_saves_and_exits() {
    let mut s = Session::builder().arg("settings").spawn().unwrap();
    s.wait_for_screen_contains("Appearance", T).unwrap();
    press(&s, b"\x1b[Cs", "Saved to");
    s.send_bytes(b"q").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);
    assert!(!s.alternate_screen());
    assert!(
        fs::read_to_string(s.home().join(CONFIG))
            .unwrap()
            .contains("theme =")
    );
}

#[test]
fn existing_configs_and_explicit_flags_go_straight_to_the_prompt() {
    for builder in [
        fresh().file(CONFIG,"# use defaults"),
        fresh().file(".config/zdeck/config.mr", "pub record Config { theme: String = \"auto\" }\npub fn config() -> Config { Config() }"),
        fresh().arg("--private"),
        fresh().env("CI", "true"),
        fresh().env("ZDECK_NO_SETUP","1"),
    ] {
        let s = builder.spawn().unwrap();
        s.wait_for_prompt(T).unwrap();
        assert!(!s.history_text().contains(WELCOME));
        assert!(!s.home().join(".local/state/zdeck/setup-dismissed").exists());
        finish_shell(s);
    }
}

#[test]
fn explicit_setup_refuses_invalid_or_morrow_configs() {
    for (name, body) in [
        (CONFIG, "theme = ["),
        (".config/zdeck/config.mr", "// untouched"),
    ] {
        let mut s = fresh().file(name, body).arg("setup").spawn().unwrap();
        assert_eq!(s.wait_exit(T).unwrap(), 1);
        assert_eq!(fs::read_to_string(s.home().join(name)).unwrap(), body);
        if name != CONFIG {
            assert!(!s.home().join(CONFIG).exists());
        }
        assert!(!s.alternate_screen());
    }
}

#[test]
fn review_at_the_minimum_size_can_save_all_defaults() {
    let s = fresh().env("NO_COLOR", "1").spawn().unwrap();
    s.wait_for_screen_contains(WELCOME, T).unwrap();
    s.resize(48, 17).unwrap();
    press(&s, b"\r\r\r\r\r", "Review your choices");
    for label in [
        "Shell",
        "Icons",
        "Up key",
        "Save history",
        "Off",
        "S save and start shell",
        "Esc skip to shell",
    ] {
        assert!(
            s.screen_text().contains(label),
            "missing {label} in {}",
            s.screen_text()
        );
    }
    s.send_bytes(b"s").unwrap();
    s.wait_for_prompt(T).unwrap();
    assert_eq!(
        fs::read_to_string(s.home().join(CONFIG)).unwrap().trim(),
        "shell = \"auto\""
    );
    finish_shell(s);
}

fn fixture_path_with_editor(name: &str) -> (tempfile::TempDir, OsString) {
    let dir = tempfile::tempdir().unwrap();
    let stub = dir.path().join(name);
    fs::write(&stub, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let mut dirs = vec![dir.path().to_path_buf()];
    if let Some(existing) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&existing));
    }
    let joined = std::env::join_paths(dirs).unwrap();
    (dir, joined)
}

#[test]
fn try_a_failure_without_running_commands_or_changing_setup() {
    let (_bin_dir, path) = fixture_path_with_editor("vim");
    let mut s = fresh()
        .file("mise.toml", "[tasks.real_only]\nrun = 'touch real_flag'\n")
        .env("PATH", path)
        .env("EDITOR", "vim")
        .spawn()
        .unwrap();
    s.wait_for_screen_contains(WELCOME, T).unwrap();
    press(&s, b"p", "Nothing runs");
    press(&s, b"\x1bOR", "Project tasks");
    assert!(!s.screen_text().contains("real_only"));
    press(&s, b"\r", "sample test failure");
    press(&s, b"\r", "Test failed at src/cart.rs:42:7");
    press(&s, b"\x0f", "Output");
    press(&s, b"\x05", "vim +42 -- src/cart.rs");
    press(&s, b"\r", "Nothing ran.");
    press(&s, b"touch real_flag", "touch real_flag");
    press(&s, b"\r", "Nothing ran.");
    press(&s, b"\x12@failed", "docker compose");
    s.send_bytes(b"\x1b").unwrap();
    s.wait_for_screen_lacks("docker compose", T).unwrap();
    press(&s, b"\x1b[15~", "Which shell should zdeck use?");
    assert!(!s.home().join("real_flag").exists());
    assert!(!s.home().join(CONFIG).exists());
    assert!(!s.home().join(".local/state/zdeck/history.jsonl").exists());
    assert!(!s.raw_output().windows(7).any(|s| s == b"\x1b]133;C"));
    s.send_bytes(b"\x03").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 130);
}

#[test]
fn review_shortcuts_and_practice_use_the_unsaved_choices() {
    let mut s = fresh().arg("setup").spawn().unwrap();
    s.wait_for_screen_contains("zdeck setup", T).unwrap();
    press(&s, b"\r\r\r\r\r", "Review your choices");
    press(&s, b"7", "Up opens history");
    press(&s, b"\x1b[C", "Cycle");
    press(&s, b"\r", "Review your choices");
    press(&s, b"6\x1b[C\r", "(was On)");
    assert!(s.screen_text().contains("(was Search)"));
    press(&s, b"ptar -\t", "Create a new archive");
    s.resize(48, 17).unwrap();
    press(&s, b"\x03\x1b[A", "mise run test");
    press(&s, b"\x1b[15~", "Review your choices");
    assert!(s.screen_text().contains("Cycle"));
    assert!(!s.home().join(CONFIG).exists());
    s.send_bytes(b"s").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);
    let config = fs::read_to_string(s.home().join(CONFIG)).unwrap();
    assert!(config.contains("up_key_mode = \"cycle\""));
    assert!(config.contains("show_info_panel = false"));
    assert!(!config.contains("local_history"));
}

#[test]
fn practice_resolves_omarchy_editor_to_installed_nvim() {
    let (_bin_dir, path) = fixture_path_with_editor("nvim");
    let mut s = fresh()
        .arg("setup")
        .env("PATH", path)
        .env("EDITOR", "omarchy-launch-editor --inline")
        .spawn()
        .unwrap();
    s.wait_for_screen_contains("zdeck setup", T).unwrap();
    press(&s, b"p", "Nothing runs");
    press(&s, b"\x1bOR", "Project tasks");
    press(&s, b"\r", "sample test failure");
    press(&s, b"\r", "Test failed at src/cart.rs:42:7");
    press(&s, b"\x0f", "Output");
    press(&s, b"\x05", "nvim +42 -- src/cart.rs");
    s.send_bytes(b"\x1b[15~").unwrap();
    s.wait_for_screen_contains("Which shell should zdeck use?", T)
        .unwrap();
    s.send_bytes(b"\x03").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 130);
}
