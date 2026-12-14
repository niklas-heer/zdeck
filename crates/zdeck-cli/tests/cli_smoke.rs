//! Smoke tests for the compiled `zdeck` binary and the session nonce generator.

#![allow(clippy::expect_used)]

// `zdeck-cli` is a binary crate, so the reactor (and the modules it uses) are
// compiled into this test crate directly from their source files.
#[allow(dead_code)]
#[path = "../src/config.rs"]
mod config;
#[allow(dead_code)]
#[path = "../src/daily.rs"]
mod daily;
#[allow(dead_code)]
#[path = "../src/editor.rs"]
mod editor;
#[allow(dead_code)]
#[path = "../src/jobs/mod.rs"]
mod jobs;
#[allow(dead_code)]
#[path = "../src/terminal.rs"]
mod terminal;

#[allow(dead_code)]
#[path = "../src/history.rs"]
mod history;
#[allow(dead_code)]
#[path = "../src/history_store.rs"]
mod history_store;
#[allow(dead_code)]
#[path = "../src/inspect.rs"]
mod inspect;
#[allow(dead_code)]
#[path = "../src/problems.rs"]
mod problems;
#[allow(dead_code)]
#[path = "../src/project.rs"]
mod project;
#[allow(dead_code)]
#[path = "../src/report.rs"]
mod report;
#[allow(dead_code)]
#[path = "../src/snapshots.rs"]
mod snapshots;
#[allow(dead_code)]
#[path = "../src/workflows/mod.rs"]
mod workflows;

#[allow(dead_code)]
#[path = "../src/config_write.rs"]
mod config_write;

#[allow(dead_code)]
#[path = "../src/shell.rs"]
mod shell;

#[allow(dead_code)]
#[path = "../src/theme_watch.rs"]
mod theme_watch;

#[allow(dead_code)]
#[path = "../src/statusbar/mod.rs"]
mod statusbar;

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
            "Usage:",
            "doctor",
            "themes",
            "settings",
            "--login",
            "--native",
            "--theme <name|path>",
            "--zsh",
            "--config",
            "NO_COLOR",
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
fn settings_without_a_terminal_fails_cleanly() {
    let output = zdeck(&["settings"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let err = stderr(&output);
    assert!(err.contains("zdeck settings"), "stderr: {err}");
    assert!(err.contains("interactive terminal"), "stderr: {err}");
    assert!(stdout(&output).is_empty(), "wrote to stdout");
}

#[test]
fn settings_rejects_unknown_arguments() {
    let output = zdeck(&["settings", "--bogus"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains("--bogus"));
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
fn theme_flag_parses_in_both_spellings() {
    // Without a terminal the session cannot start, but the arguments must parse and
    // the theme must validate first, so the failure is the terminal check, not usage.
    for args in [
        &["--theme", "tokyo-night"][..],
        &["--theme=catppuccin-mocha"][..],
        &["--theme", "gruvbox-dark", "--login"][..],
        &["--theme=default"][..],
    ] {
        let output = zdeck(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        assert!(
            stderr(&output).contains("not a terminal"),
            "{args:?} stderr: {}",
            stderr(&output)
        );
    }
}

#[test]
fn theme_flag_without_a_value_is_a_usage_error() {
    for args in [
        &["--theme"][..],
        &["--theme="][..],
        &["--login", "--theme"][..],
    ] {
        let output = zdeck(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let err = stderr(&output);
        assert!(err.contains("--theme requires"), "{args:?} stderr: {err}");
        assert!(stdout(&output).is_empty(), "{args:?} wrote to stdout");
    }
}

#[test]
fn unknown_theme_is_rejected_before_the_session_starts() {
    let output = zdeck(&["--theme", "no-such-theme-xyz"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let err = stderr(&output);
    assert!(
        err.contains("unknown theme 'no-such-theme-xyz'"),
        "stderr: {err}"
    );
    assert!(err.contains("zdeck themes"), "stderr: {err}");
    assert!(!err.contains("not a terminal"), "stderr: {err}");
}

#[test]
fn theme_flag_accepts_a_theme_file() {
    let dir = tempfile::tempdir().expect("create temp dir");
    let path = dir.path().join("custom.toml");
    std::fs::write(
        &path,
        "preset = \"tokyo-night\"\nprompt_symbol = \"#ff0000\"\n",
    )
    .expect("write theme file");
    let arg = format!("--theme={}", path.display());
    let output = zdeck(&[arg.as_str()]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr(&output).contains("not a terminal"), "{output:?}");
}

#[test]
fn invalid_theme_file_is_rejected_with_the_parse_error() {
    let dir = tempfile::tempdir().expect("create temp dir");
    let path = dir.path().join("broken.toml");
    std::fs::write(&path, "prompt_symbol = \"not-a-color\"\n").expect("write theme file");
    let path_arg = path.display().to_string();
    let output = zdeck(&["--theme", path_arg.as_str()]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let err = stderr(&output);
    assert!(err.contains(&path_arg), "stderr: {err}");
    assert!(!err.contains("not a terminal"), "stderr: {err}");
}

#[test]
fn themes_lists_every_builtin_preset_one_per_line_when_piped() {
    let output = zdeck(&["themes"]);
    assert!(output.status.success(), "{output:?}");
    let text = stdout(&output);
    let names: Vec<&str> = text.lines().collect();
    assert_eq!(names.first(), Some(&"auto"), "{text}");
    for name in zdeck_tui::Theme::available_presets() {
        assert!(
            names.contains(name),
            "themes output is missing {name}: {text}"
        );
    }
    assert!(
        names.iter().all(|name| !name.contains(' ')),
        "piped output is plain names: {text}"
    );
    assert!(!text.contains('\x1b'), "no escape codes when piped: {text}");
    assert!(stderr(&output).is_empty(), "stderr: {}", stderr(&output));
}

#[test]
fn themes_rejects_extra_arguments() {
    let output = zdeck(&["themes", "extra"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(stderr(&output).contains("extra"));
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

#[test]
fn widget_cli_exposes_the_contract_and_previews_guide_examples_offline() {
    let iface = zdeck(&["widgets", "iface"]);
    assert!(iface.status.success());
    assert_eq!(
        stdout(&iface),
        include_str!("../../zdeck-providers/status.mr")
    );
    let dir = tempfile::tempdir().expect("widget dir");
    let file = dir.path().join("session.mr");
    let args = ["widgets", "check", file.to_str().expect("path")];
    let guide = include_str!("../../../docs/status-bar.md");
    let mut examples = guide.split("```morrow\n").skip(1);
    for expected in ["zsh", "project on main"] {
        let source = examples
            .next()
            .expect("widget example")
            .split_once("```")
            .expect("closing fence")
            .0;
        std::fs::write(&file, source).expect("write guide example");
        let preview = zdeck(&args);
        assert!(preview.status.success(), "{}", stderr(&preview));
        assert!(stdout(&preview).contains(expected));
        assert!(stdout(&preview).contains("priority"));
    }
    std::fs::write(&file, "bad widget\x1b[2J").expect("broken edit");
    let invalid = zdeck(&args);
    assert_eq!(invalid.status.code(), Some(1));
    assert!(!stderr(&invalid).contains('\x1b'));
    assert_eq!(zdeck(&["widgets", "check"]).status.code(), Some(2));
}

#[test]
fn setup_reports_noninteractive_use_and_argument_errors() {
    let output = zdeck(&["setup"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("interactive terminal"));
    assert_eq!(stdout(&output), "");
    for flag in ["--unknown", "--config", "--config="] {
        let output = zdeck(&["setup", flag]);
        assert_eq!(output.status.code(), Some(2));
    }
    assert!(stdout(&zdeck(&["--help"])).contains("zdeck setup"));
}

#[test]
fn report_commands_accept_a_pipe_whose_reader_has_already_exited() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        &["ask", "list hidden files"][..],
        &["project", "--json"],
        &["plugins", "browse"],
        &["workflow", "list"],
        &["--help"],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = Command::new(env!("CARGO_BIN_EXE_zdeck"))
            .args(args)
            .current_dir(home.path())
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .stdout(writer)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
        assert!(!stderr(&output).contains("panicked"));
    }
}
