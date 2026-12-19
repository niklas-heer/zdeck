//! End-to-end scenarios E1-E16: the real `zdeck` binary wrapping the real local Zsh,
//! observed through an outer PTY and a `vt100` emulator.
// This whole file is test code; clippy.toml's test allowances only reach `#[test]`
// functions, so extend them to the shared helpers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::fs;
use std::time::Duration;

use zdeck_e2e::{DEFAULT_PROMPT_SUFFIX, Session, SessionBuilder};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);
/// `OSC 133;A`: zdeck marks the start of every prompt with it.
const PROMPT_MARK: &[u8] = b"\x1b]133;A";
/// `OSC 133;C`: zdeck marks the start of command output with it.
const EXEC_MARK: &[u8] = b"\x1b]133;C";

const CTRL_C: &[u8] = b"\x03";
const CTRL_Z: &[u8] = b"\x1a";
const TAB: &[u8] = b"\t";

/// Spawns `builder` and waits for the first idle prompt.
fn boot(builder: SessionBuilder) -> Session {
    let session = builder.spawn().unwrap();
    session.wait_for_prompt(T).unwrap();
    session
}

/// Boots zdeck with an empty home (no rc files).
fn boot_default() -> Session {
    boot(Session::builder())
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

/// Waits until zdeck reports that a submitted command started running.
fn wait_exec(s: &Session, mark: usize) {
    s.wait_for_raw_since(mark, EXEC_MARK, T).unwrap();
}

/// Whether some scrollback-or-screen line equals `text` exactly.
fn has_line(s: &Session, text: &str) -> bool {
    s.history_text().lines().any(|line| line == text)
}

/// The visible row holding the cursor.
fn cursor_row(s: &Session) -> String {
    let (row, _) = s.cursor_position();
    s.screen_rows()[usize::from(row)].clone()
}

/// The status bar: the visible row just above the prompt row.
fn status_row(s: &Session) -> String {
    let (row, _) = s.cursor_position();
    assert!(
        row > 0,
        "prompt on the top row has no status bar:\n{}",
        s.screen_text()
    );
    s.screen_rows()[usize::from(row) - 1].clone()
}

/// The idle prompt line: the prompt glyph and an empty buffer.
fn idle_prompt() -> &'static str {
    DEFAULT_PROMPT_SUFFIX.trim_end()
}

#[test]
fn e01_boots_to_prompt_and_runs_echo() {
    let s = boot_default();
    assert!(
        s.cpr_answered() >= 1,
        "zdeck should query the cursor at boot"
    );
    run(&s, "echo hi_zdeck");
    assert!(
        has_line(&s, "\u{276f} echo hi_zdeck"),
        "{}",
        s.history_text()
    );
    assert!(has_line(&s, "hi_zdeck"), "{}", s.history_text());
    assert_eq!(cursor_row(&s), idle_prompt());
    assert!(!s.alternate_screen());
}

#[test]
fn e02_status_bar_tracks_exit_status() {
    let s = boot_default();
    run(&s, "false");
    let status = status_row(&s);
    assert!(
        status.contains("\u{2718} 1"),
        "status after false: {status:?}"
    );
    run(&s, "echo ok");
    let status = status_row(&s);
    assert!(
        !status.contains('\u{2718}'),
        "status after echo ok: {status:?}"
    );
    assert!(has_line(&s, "ok"));
}

#[test]
fn e03_cd_updates_status_cwd_and_emits_osc7() {
    let s = boot_default();
    let mark = s.raw_len();
    run(&s, "cd /tmp");
    let status = status_row(&s);
    assert!(
        status.starts_with("/tmp") && !status.starts_with("/tmp/"),
        "status after cd: {status:?}"
    );
    let raw = String::from_utf8_lossy(&s.raw_since(mark)).into_owned();
    assert!(
        raw.contains("\x1b]7;file://") && raw.contains("/tmp\x1b\\"),
        "no OSC 7 for /tmp in {raw:?}"
    );
}

#[test]
fn e04_alt_screen_apps_return_to_a_clean_main_screen() {
    let s = boot(
        Session::builder()
            .file(
                "alt_clean.sh",
                "printf '\\033[?1049h\\033[HALT_DRAWN'\nsleep 0.5\nprintf '\\033[?1049l'\n",
            )
            .file(
                "alt_leak.sh",
                "printf '\\033[?1049h\\033[HALT_LEAKED'\nsleep 0.5\n",
            ),
    );
    run(&s, "echo before_alt");

    let mark = s.raw_len();
    s.send_line("sh alt_clean.sh").unwrap();
    s.wait_until("alt screen", T, Session::alternate_screen)
        .unwrap();
    s.wait_for_screen_contains("ALT_DRAWN", T).unwrap();
    wait_new_prompt(&s, mark);
    assert!(!s.alternate_screen());
    assert!(
        !s.screen_text().contains("ALT_DRAWN"),
        "{}",
        s.screen_text()
    );
    assert!(
        has_line(&s, "before_alt"),
        "main screen lost: {}",
        s.history_text()
    );

    let mark = s.raw_len();
    s.send_line("sh alt_leak.sh").unwrap();
    s.wait_for_screen_contains("ALT_LEAKED", T).unwrap();
    wait_new_prompt(&s, mark);
    assert!(
        !s.alternate_screen(),
        "a leaked alt screen must be left before the prompt:\n{}",
        s.screen_text()
    );
    assert!(
        has_line(&s, "before_alt"),
        "main screen lost: {}",
        s.history_text()
    );
    run(&s, "echo after_alt");
    assert!(has_line(&s, "after_alt"));
}

#[test]
fn e05_ctrl_c_interrupts_commands_and_cancels_lines() {
    let mut s = boot_default();
    let mark = s.raw_len();
    s.send_line("sleep 30").unwrap();
    wait_exec(&s, mark);
    std::thread::sleep(Duration::from_millis(200));
    s.send_bytes(CTRL_C).unwrap();
    wait_new_prompt(&s, mark);
    let status = status_row(&s);
    assert!(status.contains("130"), "status after ^C: {status:?}");

    s.send_bytes(b"echo CANCELLED_LINE").unwrap();
    s.wait_for_screen_contains("echo CANCELLED_LINE", T)
        .unwrap();
    s.send_bytes(CTRL_C).unwrap();
    s.wait_until("cleared prompt", T, |s| cursor_row(s) == idle_prompt())
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!has_line(&s, "CANCELLED_LINE"), "{}", s.history_text());
    assert_eq!(
        s.try_exit_code().unwrap(),
        None,
        "zdeck exited on ^C at the prompt"
    );
    run(&s, "echo still_alive");
    assert!(has_line(&s, "still_alive"));
}

#[test]
fn e06_ctrl_z_suspends_and_fg_resumes() {
    let s = boot_default();
    let mark = s.raw_len();
    s.send_line("sleep 30").unwrap();
    wait_exec(&s, mark);
    std::thread::sleep(Duration::from_millis(200));
    s.send_bytes(CTRL_Z).unwrap();
    wait_new_prompt(&s, mark);
    let status = status_row(&s);
    assert!(
        status.contains('1'),
        "status should show one job: {status:?}"
    );
    run(&s, "jobs > jobs.txt");
    let jobs = fs::read_to_string(s.home().join("jobs.txt")).unwrap();
    assert!(
        jobs.contains("suspended") && jobs.contains("sleep 30"),
        "{jobs:?}"
    );

    let mark = s.raw_len();
    s.send_line("fg").unwrap();
    wait_exec(&s, mark);
    std::thread::sleep(Duration::from_millis(300));
    s.send_bytes(CTRL_C).unwrap();
    wait_new_prompt(&s, mark);
    run(&s, "jobs > jobs.txt");
    let jobs = fs::read_to_string(s.home().join("jobs.txt")).unwrap();
    assert_eq!(jobs, "", "no job should survive fg + ^C");
}

#[test]
fn e07_outer_resize_reaches_the_child() {
    let s = boot_default();
    run(&s, "stty size > size1.txt");
    assert_eq!(
        fs::read_to_string(s.home().join("size1.txt"))
            .unwrap()
            .trim(),
        "30 100"
    );
    s.resize(120, 40).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    run(&s, "stty size > size2.txt; tput cols > cols.txt");
    assert_eq!(
        fs::read_to_string(s.home().join("size2.txt"))
            .unwrap()
            .trim(),
        "40 120"
    );
    assert_eq!(
        fs::read_to_string(s.home().join("cols.txt"))
            .unwrap()
            .trim(),
        "120"
    );
    assert_eq!(cursor_row(&s), idle_prompt());
}

#[test]
fn e08_typeahead_lands_in_the_editor_without_executing() {
    let s = boot_default();
    let mark = s.raw_len();
    s.send_line("sleep 0.4").unwrap();
    wait_exec(&s, mark);
    s.send_bytes(b"echo TYPEAHEAD").unwrap();
    s.wait_for_raw_since(mark, PROMPT_MARK, T).unwrap();
    s.wait_until("typeahead in the editor", T, |s| {
        cursor_row(s) == "\u{276f} echo TYPEAHEAD"
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !has_line(&s, "TYPEAHEAD"),
        "typeahead ran:\n{}",
        s.history_text()
    );
    run(&s, "");
    assert!(has_line(&s, "TYPEAHEAD"), "{}", s.history_text());
}

#[test]
fn e09_multiline_for_loop_runs() {
    let s = boot_default();
    let mark = s.raw_len();
    s.send_bytes(b"for x in a b; do\r").unwrap();
    std::thread::sleep(Duration::from_millis(150));
    s.send_bytes(b"echo $x\r").unwrap();
    std::thread::sleep(Duration::from_millis(150));
    s.send_bytes(b"done\r").unwrap();
    wait_new_prompt(&s, mark);
    assert!(has_line(&s, "a"), "{}", s.history_text());
    assert!(has_line(&s, "b"), "{}", s.history_text());
    run(&s, "echo after_loop");
    assert!(has_line(&s, "after_loop"));
}

/// Boots with two files sharing the `alpha_` prefix and requests completion for it.
fn boot_with_completion_menu() -> Session {
    let s = boot(
        Session::builder()
            .file("alpha_one.txt", "")
            .file("alpha_two.txt", ""),
    );
    s.send_bytes(b"ls alpha_").unwrap();
    s.wait_for_screen_contains("ls alpha_", T).unwrap();
    s.send_bytes(TAB).unwrap();
    s
}

#[test]
fn e10_tab_completion_shows_candidates_without_corruption() {
    let s = boot_with_completion_menu();
    s.wait_for_screen_contains("alpha_one.txt", T).unwrap();
    assert!(
        s.screen_rows()
            .iter()
            .any(|row| row.starts_with("\u{276f} ls alpha_")),
        "prompt line corrupted:\n{}",
        s.screen_text()
    );
    s.send_bytes(CTRL_C).unwrap();
    s.wait_until("cleared prompt", T, |s| cursor_row(s) == idle_prompt())
        .unwrap();
    run(&s, "echo after_tab");
    assert!(has_line(&s, "after_tab"), "{}", s.history_text());
}

#[test]
fn e10_completion_menu_shows_every_candidate() {
    let s = boot_with_completion_menu();
    s.wait_for_screen_contains("alpha_one.txt", T).unwrap();
    s.wait_for_screen_contains("alpha_two.txt", T).unwrap();
}

/// A completer only Zsh knows about: no other source can offer these matches,
/// so seeing them proves the Zsh answer arrived.
const QUOTED_LABELS_RC: &str = r#"autoload -Uz compinit && compinit -u -D
_zqlabels() {
  compadd 'spaced one' 'a\b' "it's"
  compadd -Q 'raw\ q'
}
compdef _zqlabels zqlabels
zqlabels() { : }
"#;

#[test]
fn e10_completion_menu_shows_quoted_matches_by_their_plain_name() {
    let s = boot(Session::builder().file(".zshrc", QUOTED_LABELS_RC));
    // Zsh quotes each match for where it is inserted: `spaced\ one` bare,
    // `it'\''s` inside single quotes. The menu shows the plain name. A `-Q`
    // match is inserted exactly as given, so its label keeps the backslash.
    for (typed, labels) in [
        ("zqlabels ", &["spaced one", "a\\b", "it's", "raw\\ q"][..]),
        ("zqlabels '", &["spaced one", "a\\b", "it's"][..]),
    ] {
        s.send_bytes(typed.as_bytes()).unwrap();
        s.wait_for_screen_contains(typed.trim_end(), T).unwrap();
        s.send_bytes(TAB).unwrap();
        s.wait_until(&format!("plain labels after {typed:?}"), T, |s| {
            let screen = s.screen_text();
            labels.iter().all(|label| screen.contains(label))
        })
        .unwrap();
        let screen = s.screen_text();
        for quoted in ["spaced\\ ", "it'\\''s"] {
            assert!(!screen.contains(quoted), "{typed:?}: {screen}");
        }
        s.send_bytes(CTRL_C).unwrap();
        s.wait_until("cleared prompt", T, |s| cursor_row(s) == idle_prompt())
            .unwrap();
    }
}

const CUSTOM_RC: &str = "\
alias zhi='echo alias_ok'
precmd() { PROMPT='custom%# '; PRECMD_RAN=yes }
";

#[test]
fn e11_user_rc_from_zdotdir_set_in_zshenv() {
    let s = boot(
        Session::builder()
            .file(".zshenv", "export ZDOTDIR=\"$HOME/zdot\"\n")
            .file("zdot/.zshrc", CUSTOM_RC),
    );
    run(&s, "zhi");
    assert!(has_line(&s, "alias_ok"), "{}", s.history_text());
    // zdeck draws its own prompt and re-arms `PROMPT` with its marker after user
    // hooks, so only check that the user's `precmd` ran.
    run(&s, "print -r -- \"$ZDOTDIR|$PRECMD_RAN\" > rc.txt");
    let rc = fs::read_to_string(s.home().join("rc.txt")).unwrap();
    let zdot = s.home().join("zdot");
    assert_eq!(rc.trim(), format!("{}|yes", zdot.display()));
}

#[test]
fn e11_user_rc_from_inherited_zdotdir() {
    let s = boot(
        Session::builder()
            .zdotdir("zdot")
            .file("zdot/.zshrc", CUSTOM_RC),
    );
    run(&s, "zhi");
    assert!(has_line(&s, "alias_ok"), "{}", s.history_text());
    run(&s, "print -r -- \"$ZDOTDIR|$PRECMD_RAN\" > rc.txt");
    let rc = fs::read_to_string(s.home().join("rc.txt")).unwrap();
    let zdot = s.home().join("zdot");
    assert_eq!(rc.trim(), format!("{}|yes", zdot.display()));
}

/// Whether `word` is a 32-character lowercase hex string, the shape of a session nonce.
fn looks_like_nonce(word: &str) -> bool {
    word.len() >= 32 && word.chars().all(|c| c.is_ascii_hexdigit())
}

#[test]
fn e12_child_environment_and_fds_are_isolated() {
    let inherited: std::collections::HashMap<String, String> = std::env::vars().collect();
    let s = boot_default();
    run(&s, "env > env.txt; ls -l /proc/self/fd > fds.txt");
    let env = fs::read_to_string(s.home().join("env.txt")).unwrap();
    for line in env.lines() {
        let (key, value) = line.split_once('=').unwrap_or((line, ""));
        assert!(
            !key.contains("NONCE") && !key.starts_with("__zdeck"),
            "nonce variable leaked: {line}"
        );
        // Ignore unchanged env entries inherited from the host test runner (e.g. hex paths in PATH).
        if inherited.get(key).map(String::as_str) == Some(value) {
            continue;
        }
        assert!(
            !value
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(looks_like_nonce),
            "nonce-shaped value leaked in new/modified env var: {line}"
        );
    }
    let fds = fs::read_to_string(s.home().join("fds.txt")).unwrap();
    let runtime = s.home().join("run");
    for line in fds.lines() {
        assert!(
            !line.contains(&*runtime.to_string_lossy()),
            "runtime FIFO fd leaked into child: {line}\n{fds}"
        );
    }
}

#[test]
fn e13_exit_status_propagates() {
    let mut s = boot_default();
    s.send_line("exit 3").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 3);
}

#[test]
fn e14_native_mode_is_plain_passthrough() {
    // An empty `.zshrc` keeps plain Zsh from starting `zsh-newuser-install`,
    // and `skip_global_compinit=1` stops Ubuntu's `/etc/zsh/zshrc` from prompting.
    let mut s = boot(
        Session::builder()
            .arg("--native")
            .prompt_suffix("% ")
            .file(".zshenv", "skip_global_compinit=1\n")
            .file(".zshrc", ""),
    );
    s.send_line("echo native_ok").unwrap();
    s.wait_for_history_contains("native_ok\n", T).unwrap();
    s.wait_for_prompt(T).unwrap();
    let raw = s.raw_output();
    assert!(
        !raw.windows(PROMPT_MARK.len()).any(|w| w == PROMPT_MARK),
        "native mode must not draw zdeck prompts"
    );
    assert!(!s.history_text().contains('\u{276f}'));
    s.send_line("exit 4").unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 4);
}

#[test]
fn e15_partial_line_output_is_preserved() {
    let s = boot_default();
    run(&s, "printf NO_NEWLINE");
    let history = s.history_text();
    assert!(
        history.lines().any(|line| line.starts_with("NO_NEWLINE")),
        "{history}"
    );
    assert_eq!(cursor_row(&s), idle_prompt());
    assert!(!status_row(&s).contains("NO_NEWLINE"), "{history}");
    run(&s, "echo next_ok");
    assert!(has_line(&s, "next_ok"));
}

#[test]
fn e16_background_job_output_keeps_editor_usable() {
    let s = boot_default();
    run(&s, "(sleep 0.2; echo BG_HELLO) &");
    s.wait_for_history_contains("BG_HELLO", T).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    s.send_bytes(b"echo still_usable").unwrap();
    s.wait_until("typed line", T, |s| {
        cursor_row(s) == "\u{276f} echo still_usable"
    })
    .unwrap();
    run(&s, "");
    assert!(has_line(&s, "still_usable"), "{}", s.history_text());
}

#[test]
fn e17_alt_arrows_step_through_real_directories() {
    const ALT_LEFT: &[u8] = b"\x1b[1;3D";
    const ALT_RIGHT: &[u8] = b"\x1b[1;3C";
    const ALT_UP: &[u8] = b"\x1b[1;3A";
    let s = boot_default();
    let home = s.home().to_path_buf();
    let here = |s: &Session| {
        run(s, "pwd > \"$HOME/where.txt\"");
        fs::read_to_string(home.join("where.txt"))
            .unwrap()
            .trim_end()
            .to_owned()
    };
    let canonical = |dir: &str| home.join(dir).canonicalize().unwrap();
    run(&s, "mkdir -p one two && cd one");
    run(&s, "cd ../two");
    for (key, expected) in [(ALT_LEFT, "one"), (ALT_RIGHT, "two")] {
        let mark = s.raw_len();
        s.send_bytes(key).unwrap();
        wait_new_prompt(&s, mark);
        let now = std::path::PathBuf::from(here(&s)).canonicalize().unwrap();
        assert_eq!(now, canonical(expected), "{}", s.history_text());
    }
    let mark = s.raw_len();
    s.send_bytes(ALT_UP).unwrap();
    wait_new_prompt(&s, mark);
    let now = std::path::PathBuf::from(here(&s)).canonicalize().unwrap();
    assert_eq!(now, home.canonicalize().unwrap());
}
