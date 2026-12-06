//! v0.2 end-to-end scenarios: Up-key history recall, the `Ctrl-T` file picker,
//! the `F2` theme picker, Space-only abbreviations, `Alt-.`, live command
//! validity, and the `zdeck themes` / `zdeck doctor` subcommands, all driven
//! through the real `zdeck` binary wrapping the real local Zsh.
// This whole file is test code; clippy.toml's test allowances only reach `#[test]`
// functions, so extend them to the shared helpers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::time::Duration;

use zdeck_e2e::{Session, SessionBuilder, zdeck_binary};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);
/// `OSC 133;A`: zdeck marks the start of every prompt with it.
const PROMPT_MARK: &[u8] = b"\x1b]133;A";
/// `OSC 133;C`: zdeck marks the start of command output with it.
const EXEC_MARK: &[u8] = b"\x1b]133;C";

const UP: &[u8] = b"\x1b[A";
const DOWN: &[u8] = b"\x1b[B";
const ESC: &[u8] = b"\x1b";
const ENTER: &[u8] = b"\r";
const CTRL_T: &[u8] = b"\x14";
const CTRL_U: &[u8] = b"\x15";
const F2: &[u8] = b"\x1bOQ";
const ALT_DOT: &[u8] = b"\x1b.";

/// Where zdeck reads its configuration inside the temporary home.
const CONFIG: &str = ".config/zdeck/config.toml";

/// Spawns `builder` and waits for the first idle prompt.
fn boot(builder: SessionBuilder) -> Session {
    let session = builder.spawn().unwrap();
    session.wait_for_prompt(T).unwrap();
    session
}

/// Waits for a fresh prompt drawn after raw offset `mark`.
fn wait_new_prompt(s: &Session, mark: usize) {
    s.wait_for_raw_since(mark, PROMPT_MARK, T).unwrap();
    s.wait_for_prompt(T).unwrap();
}

/// Runs `cmd` at the prompt and waits for the next idle prompt.
fn run(s: &Session, cmd: &str) {
    let mark = s.raw_len();
    s.send_line(cmd).unwrap();
    wait_new_prompt(s, mark);
}

/// Presses Enter on the current buffer and waits for the next idle prompt.
fn enter(s: &Session) {
    let mark = s.raw_len();
    s.send_bytes(ENTER).unwrap();
    wait_new_prompt(s, mark);
}

/// Waits until the text left of the cursor ends with `text` (the prompt buffer).
fn wait_buffer(s: &Session, text: &str) {
    s.wait_until(&format!("prompt buffer ending in {text:?}"), T, |s| {
        s.cursor_after(text)
    })
    .unwrap();
}

/// How many scrollback-or-screen lines equal `text` exactly.
fn line_count(s: &Session, text: &str) -> usize {
    s.history_text()
        .lines()
        .filter(|line| *line == text)
        .count()
}

/// Asserts that nothing was executed since raw offset `mark`.
fn assert_not_executed(s: &Session, mark: usize, what: &str) {
    // Give a wrongly submitted command time to start before checking.
    std::thread::sleep(Duration::from_millis(300));
    let since = s.raw_since(mark);
    assert!(
        !since.windows(EXEC_MARK.len()).any(|w| w == EXEC_MARK),
        "{what} executed a command:\n{}",
        s.screen_text()
    );
}

/// The `(row, col)` of the prompt glyph on the cursor row.
fn prompt_glyph(s: &Session) -> (u16, u16) {
    let (row, _) = s.cursor_position();
    let line = s.screen_rows()[usize::from(row)].clone();
    let col = line.chars().position(|c| c == '\u{276f}').unwrap();
    (row, u16::try_from(col).unwrap())
}

#[test]
fn up_key_opens_history_recall_and_enter_runs() {
    let s = boot(Session::builder().file(CONFIG, "up_key_mode = \"search\"\n"));
    run(&s, "echo alpha_one");
    run(&s, "echo beta_two");
    assert_eq!(line_count(&s, "alpha_one"), 1);

    s.send_bytes(UP).unwrap();
    s.wait_for_screen_contains("History Recall", T).unwrap();
    wait_buffer(&s, "echo beta_two");
    s.send_bytes(UP).unwrap();
    wait_buffer(&s, "echo alpha_one");
    enter(&s);
    s.wait_until("alpha_one to run again", T, |s| {
        line_count(s, "alpha_one") == 2
    })
    .unwrap();
    s.wait_for_screen_lacks("History Recall", T).unwrap();

    // Esc closes recall and restores the draft typed before Up.
    s.send_bytes(b"echo").unwrap();
    wait_buffer(&s, "echo");
    s.send_bytes(UP).unwrap();
    s.wait_for_screen_contains("History Recall", T).unwrap();
    wait_buffer(&s, "echo alpha_one");
    s.send_bytes(ESC).unwrap();
    s.wait_for_screen_lacks("History Recall", T).unwrap();
    wait_buffer(&s, "\u{276f} echo");
    s.send_bytes(CTRL_U).unwrap();
    s.wait_for_prompt(T).unwrap();
}

#[test]
fn ctrl_t_fuzzy_file_picker_inserts_quoted_path() {
    let s = boot(
        Session::builder()
            .file("proj/src/deep/target_file.rs", "TARGET_CONTENT_OK\n")
            .file("proj/-weird.txt", "WEIRD_CONTENT_OK\n")
            .file("proj/README.md", "readme\n")
            .cwd("proj"),
    );

    s.send_bytes(b"cat ").unwrap();
    wait_buffer(&s, "cat ");
    let mark = s.raw_len();
    s.send_bytes(CTRL_T).unwrap();
    s.wait_for_screen_contains("Files", T).unwrap();
    s.send_bytes(b"target").unwrap();
    s.wait_for_screen_contains("target_file.rs", T).unwrap();
    s.send_bytes(ENTER).unwrap();
    wait_buffer(&s, "cat src/deep/target_file.rs ");
    assert_not_executed(&s, mark, "accepting a Ctrl-T path");
    enter(&s);
    assert_eq!(line_count(&s, "TARGET_CONTENT_OK"), 1);

    // A hyphen-leading name is inserted as `./-weird.txt`, never as a flag.
    s.send_bytes(b"cat ").unwrap();
    wait_buffer(&s, "cat ");
    let mark = s.raw_len();
    s.send_bytes(CTRL_T).unwrap();
    s.wait_for_screen_contains("Files", T).unwrap();
    s.send_bytes(b"weird").unwrap();
    s.wait_for_screen_contains("-weird.txt", T).unwrap();
    s.send_bytes(ENTER).unwrap();
    wait_buffer(&s, "cat ./-weird.txt ");
    assert_not_executed(&s, mark, "accepting a hyphen-leading path");
    enter(&s);
    assert_eq!(line_count(&s, "WEIRD_CONTENT_OK"), 1);
}

#[test]
fn f2_theme_picker_previews_and_reverts_on_esc() {
    let s = boot(Session::builder().file(CONFIG, "theme = \"catppuccin-mocha\"\n"));
    let (row, glyph) = prompt_glyph(&s);
    let original = s.fg_color_at(row, glyph);

    s.send_bytes(F2).unwrap();
    s.wait_for_screen_contains("Themes", T).unwrap();
    for preset in ["catppuccin-mocha", "tokyo-night"] {
        s.wait_for_screen_contains(preset, T).unwrap();
    }
    // Moving the selection previews the highlighted theme live.
    s.send_bytes(DOWN).unwrap();
    s.send_bytes(DOWN).unwrap();
    s.wait_until("the preview to recolor the prompt", T, |s| {
        s.fg_color_at(row, glyph) != original
    })
    .unwrap();
    s.send_bytes(ESC).unwrap();
    s.wait_for_screen_lacks("Themes", T).unwrap();
    s.wait_for_prompt(T).unwrap();
    s.wait_until("Esc to restore the original colors", T, |s| {
        let (row, glyph) = prompt_glyph(s);
        s.fg_color_at(row, glyph) == original
    })
    .unwrap();
    run(&s, "echo theme_picker_closed_ok");
    assert_eq!(line_count(&s, "theme_picker_closed_ok"), 1);

    // Esc reverted the preview, so nothing was persisted to the config.
    let config = std::fs::read_to_string(s.home().join(CONFIG)).unwrap();
    assert!(
        config.contains("theme = \"catppuccin-mocha\""),
        "config changed by a cancelled preview:\n{config}"
    );
}

#[test]
fn space_abbr_expands_only_on_space_not_enter() {
    let s = boot(Session::builder().file(CONFIG, "[abbr]\ngitst = \"echo expanded_abbr_ok\"\n"));
    s.send_bytes(b"gitst ").unwrap();
    wait_buffer(&s, "echo expanded_abbr_ok ");
    enter(&s);
    assert_eq!(line_count(&s, "expanded_abbr_ok"), 1);

    // Enter submits the literal word: Zsh reports `gitst` as unknown.
    s.send_bytes(b"gitst").unwrap();
    wait_buffer(&s, "gitst");
    enter(&s);
    s.wait_until("Zsh to reject the literal abbreviation", T, |s| {
        s.history_text()
            .lines()
            .any(|line| line.contains("command not found") && line.contains("gitst"))
    })
    .unwrap();
    assert_eq!(line_count(&s, "expanded_abbr_ok"), 1);
}

#[test]
fn alt_dot_inserts_last_argument() {
    let s = boot(Session::builder());
    run(&s, "echo first_arg unique_last_arg");
    s.send_bytes(b"echo ").unwrap();
    wait_buffer(&s, "echo ");
    s.send_bytes(ALT_DOT).unwrap();
    wait_buffer(&s, "echo unique_last_arg");
    enter(&s);
    assert_eq!(line_count(&s, "unique_last_arg"), 1);
    assert_eq!(line_count(&s, "first_arg unique_last_arg"), 1);
}

#[test]
fn live_command_validity_and_zdeck_themes_cli() {
    // Invoke the binary under test by absolute path: Zsh startup files may put
    // an installed `zdeck` ahead of any directory prepended to `PATH`.
    let binary = zdeck_binary().unwrap();
    let zdeck = binary.display().to_string();
    assert!(
        !zdeck.contains(char::is_whitespace),
        "unquoted path {zdeck}"
    );
    let s = boot(Session::builder().file(
        CONFIG,
        "theme = \"tokyo-night\"\nup_key_mode = \"search\"\n",
    ));

    // Live validity: a known command and an unknown one get different colors.
    let line = "echo ok && nosuchcmd_qq ";
    s.send_bytes(line.as_bytes()).unwrap();
    wait_buffer(&s, line.trim_end());
    let (row, col) = s.cursor_position();
    let start = col - u16::try_from(line.len()).unwrap();
    let valid_col = start;
    let invalid_col = start + u16::try_from(line.find("nosuchcmd").unwrap()).unwrap();
    s.wait_until("valid and invalid commands to differ in color", T, |s| {
        s.fg_color_at(row, valid_col) != s.fg_color_at(row, invalid_col)
    })
    .unwrap();
    s.send_bytes(CTRL_U).unwrap();
    s.wait_for_prompt(T).unwrap();

    // `zdeck themes` lists every built-in preset (plain table when piped). The
    // listing is taller than the screen, so it goes to a file in the home.
    let presets = zdeck_tui::Theme::available_presets();
    assert_eq!(presets.len(), 17, "preset list changed: {presets:?}");
    run(&s, &format!("{zdeck} themes > themes.txt"));
    let themes = std::fs::read_to_string(s.home().join("themes.txt")).unwrap();
    for preset in presets {
        assert!(
            themes
                .lines()
                .any(|line| line.split_whitespace().next() == Some(*preset)),
            "`zdeck themes` did not list {preset}:\n{themes}"
        );
    }

    // `zdeck doctor` reports the Up-key mode and the configured theme.
    run(&s, &format!("{zdeck} doctor > doctor.txt"));
    let doctor = std::fs::read_to_string(s.home().join("doctor.txt")).unwrap();
    assert!(
        doctor
            .lines()
            .any(|line| line.contains("up_key_mode") && line.contains("search")),
        "doctor did not report up_key_mode:\n{doctor}"
    );
    assert!(
        doctor
            .lines()
            .any(|line| line.contains("theme") && line.contains("tokyo-night")),
        "doctor did not report the theme:\n{doctor}"
    );
}
