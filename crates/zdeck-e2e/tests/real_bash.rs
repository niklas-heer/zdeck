//! Real-Bash end-to-end scenarios: the real `zdeck` binary hosting the real local
//! Bash (`--shell bash`, `--shell auto`, `--bash <path>`), observed through an
//! outer PTY and a `vt100` emulator.
//!
//! Every scenario must pass on Linux (Bash 5.x) and on macOS, where `bash` may be
//! Homebrew Bash 5 or Apple's stock `/bin/bash` 3.2.57. Scenarios that depend on
//! the running Bash version read `BASH_VERSINFO` inside the session instead of
//! assuming one. Atuin may or may not be installed, so prompt-buffer checks only
//! look left of the cursor, where ghost text never appears.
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
use std::path::Path;
use std::time::Duration;

use zdeck_e2e::{DEFAULT_PROMPT_SUFFIX, Session, SessionBuilder};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);
/// `OSC 133;A`: zdeck marks the start of every prompt with it.
const PROMPT_MARK: &[u8] = b"\x1b]133;A";
/// `OSC 133;C`: zdeck marks the start of command output with it.
const EXEC_MARK: &[u8] = b"\x1b]133;C";
/// The environment variable that caps the Bash bridge tier.
const MAX_TIER: &str = "ZDECK_BASH_MAX_TIER";
/// Where zdeck reads its configuration inside the temporary home.
const CONFIG: &str = ".config/zdeck/config.toml";
/// Apple's stock Bash on macOS; on Linux usually the distribution Bash.
const STOCK_BASH: &str = "/bin/bash";

const CTRL_C: &[u8] = b"\x03";
const CTRL_D: &[u8] = b"\x04";
const CTRL_T: &[u8] = b"\x14";
const CTRL_U: &[u8] = b"\x15";
const CTRL_Z: &[u8] = b"\x1a";
const UP: &[u8] = b"\x1b[A";
const DOWN: &[u8] = b"\x1b[B";
const ESC: &[u8] = b"\x1b";
const ENTER: &[u8] = b"\r";
const TAB: &[u8] = b"\t";
const F2: &[u8] = b"\x1bOQ";
const ALT_DOT: &[u8] = b"\x1b.";

/// A session builder hosting Bash from `PATH`.
fn bash() -> SessionBuilder {
    Session::builder().arg("--shell").arg("bash")
}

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

/// Waits until zdeck reports that a submitted command started running.
fn wait_exec(s: &Session, mark: usize) {
    s.wait_for_raw_since(mark, EXEC_MARK, T).unwrap();
}

/// Waits until the text left of the cursor ends with `text` (the prompt buffer).
fn wait_buffer(s: &Session, text: &str) {
    s.wait_until(&format!("prompt buffer ending in {text:?}"), T, |s| {
        s.cursor_after(text)
    })
    .unwrap();
}

/// Whether some scrollback-or-screen line equals `text` exactly.
fn has_line(s: &Session, text: &str) -> bool {
    line_count(s, text) > 0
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
        s.history_text()
    );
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

/// The `(row, col)` of the prompt glyph on the cursor row.
fn prompt_glyph(s: &Session) -> (u16, u16) {
    let (row, _) = s.cursor_position();
    let line = s.screen_rows()[usize::from(row)].clone();
    let col = line.chars().position(|c| c == '\u{276f}').unwrap();
    (row, u16::try_from(col).unwrap())
}

/// Reads a file the session wrote into its home, trimmed.
fn read_home(s: &Session, name: &str) -> String {
    fs::read_to_string(s.home().join(name))
        .unwrap()
        .trim()
        .to_owned()
}

/// The `(major, minor)` version of the Bash the session hosts.
fn bash_version(s: &Session) -> (u32, u32) {
    run(
        s,
        r#"printf '%s %s\n' "${BASH_VERSINFO[0]}" "${BASH_VERSINFO[1]}" > bash_version.txt"#,
    );
    let text = read_home(s, "bash_version.txt");
    let mut parts = text.split_whitespace().map(|n| n.parse::<u32>().unwrap());
    (parts.next().unwrap(), parts.next().unwrap())
}

/// Presses `Ctrl-D` at an idle prompt and expects a clean exit.
fn ctrl_d_exits_cleanly(mut s: Session) {
    s.send_bytes(CTRL_D).unwrap();
    assert_eq!(
        s.wait_exit(T).unwrap(),
        0,
        "Ctrl-D should end the session cleanly:\n{}",
        s.history_text()
    );
    assert!(!s.alternate_screen());
}

#[test]
fn bash_boots_runs_commands_tracks_exit_and_cwd() {
    let s = boot(bash());
    assert!(s.cpr_answered() >= 1, "zdeck should query the cursor");
    run(&s, "echo hello_bash");
    assert!(
        has_line(&s, "\u{276f} echo hello_bash"),
        "{}",
        s.history_text()
    );
    assert!(has_line(&s, "hello_bash"), "{}", s.history_text());
    assert_eq!(cursor_row(&s), DEFAULT_PROMPT_SUFFIX.trim_end());

    run(&s, "false");
    let status = status_row(&s);
    assert!(
        status.contains("\u{2718} 1"),
        "status after false: {status:?}"
    );
    run(&s, "true");
    let status = status_row(&s);
    assert!(
        !status.contains('\u{2718}'),
        "status after true: {status:?}"
    );

    let mark = s.raw_len();
    run(&s, "cd /tmp");
    let status = status_row(&s);
    assert!(
        (status.starts_with("/tmp") && !status.starts_with("/tmp/"))
            || (status.starts_with("/private/tmp") && !status.starts_with("/private/tmp/")),
        "status after cd: {status:?}"
    );
    let raw = String::from_utf8_lossy(&s.raw_since(mark)).into_owned();
    assert!(
        raw.contains("\x1b]7;file://") && raw.contains("/tmp\x1b\\"),
        "no OSC 7 for /tmp in {raw:?}"
    );

    // Bash does not echo a newline after the command line, so zdeck must not
    // strip the first byte of output: the leading blank line survives.
    run(&s, "echo; echo after_blank");
    let history = s.history_text();
    let lines: Vec<&str> = history.lines().collect();
    let at = lines
        .iter()
        .rposition(|line| *line == "after_blank")
        .unwrap_or_else(|| panic!("no after_blank:\n{history}"));
    assert_eq!(lines[at - 1], "", "leading blank line lost:\n{history}");
    assert_eq!(
        lines[at - 2],
        "\u{276f} echo; echo after_blank",
        "{history}"
    );
    assert!(!s.alternate_screen());
}

#[test]
fn bash_all_four_tiers_boot_and_submit() {
    for tier in 1..=4_u32 {
        let s = boot(bash().env(MAX_TIER, tier.to_string()));
        run(&s, &format!("echo tier_{tier}_ok"));
        assert!(
            has_line(&s, &format!("tier_{tier}_ok")),
            "tier {tier}:\n{}",
            s.history_text()
        );
        // The cap is honored and never leaks into the user's environment.
        run(
            &s,
            &format!("echo \"$__zdeck_tier ${{{MAX_TIER}-unset}}\" > tier.txt"),
        );
        let report = read_home(&s, "tier.txt");
        let (active, env) = report.split_once(' ').unwrap();
        assert!(
            active.parse::<u32>().unwrap() <= tier,
            "tier {tier} cap ignored: {report:?}"
        );
        assert_eq!(env, "unset", "tier cap leaked into the shell");

        // Commands run at top level: globals persist across prompts.
        run(&s, "MYVAR=42; echo \"myvar=$MYVAR\"");
        assert!(
            has_line(&s, "myvar=42"),
            "tier {tier}:\n{}",
            s.history_text()
        );
        run(&s, "echo \"again=$MYVAR\"");
        assert!(
            has_line(&s, "again=42"),
            "tier {tier}:\n{}",
            s.history_text()
        );
        ctrl_d_exits_cleanly(s);
    }
}

/// Config for the v0.2 feature scenario: recall, a theme, and an abbreviation.
const V02_CONFIG: &str = "up_key_mode = \"search\"\ntheme = \"catppuccin-mocha\"\n\
                          [abbr]\ngitst = \"echo expanded_abbr_ok\"\n";

#[test]
fn bash_up_recall_ctrl_t_f2_abbr_and_alt_dot() {
    let s = boot(
        bash()
            .file(CONFIG, V02_CONFIG)
            .file("proj/src/deep/target_file.rs", "TARGET_CONTENT_OK\n")
            .cwd("proj"),
    );
    up_recall_and_ctrl_t_picker(&s);
    f2_theme_abbr_and_alt_dot(&s);
}

/// `Up` History Recall plus `Enter`, then a `Ctrl-T` insert that does not run.
fn up_recall_and_ctrl_t_picker(s: &Session) {
    run(s, "echo alpha_one");
    run(s, "echo beta_two");
    assert_eq!(line_count(s, "alpha_one"), 1);

    // Up opens History Recall on the newest Bash history entry.
    s.send_bytes(UP).unwrap();
    s.wait_for_screen_contains("History Recall", T).unwrap();
    wait_buffer(s, "echo beta_two");
    s.send_bytes(UP).unwrap();
    wait_buffer(s, "echo alpha_one");
    enter(s);
    s.wait_until("alpha_one to run again", T, |s| {
        line_count(s, "alpha_one") == 2
    })
    .unwrap();
    s.wait_for_screen_lacks("History Recall", T).unwrap();

    // Ctrl-T inserts a picked path without executing anything.
    s.send_bytes(b"cat ").unwrap();
    wait_buffer(s, "cat ");
    let mark = s.raw_len();
    s.send_bytes(CTRL_T).unwrap();
    s.wait_for_screen_contains("Files", T).unwrap();
    s.send_bytes(b"target").unwrap();
    s.wait_for_screen_contains("target_file.rs", T).unwrap();
    s.send_bytes(ENTER).unwrap();
    wait_buffer(s, "cat src/deep/target_file.rs ");
    assert_not_executed(s, mark, "accepting a Ctrl-T path");
    enter(s);
    assert_eq!(line_count(s, "TARGET_CONTENT_OK"), 1);
}

/// `F2` live preview with `Esc` revert, Space abbreviations, and `Alt-.`.
fn f2_theme_abbr_and_alt_dot(s: &Session) {
    // F2 previews themes live and Esc reverts without saving.
    let (row, glyph) = prompt_glyph(s);
    let original = s.fg_color_at(row, glyph);
    s.send_bytes(F2).unwrap();
    s.wait_for_screen_contains("Themes", T).unwrap();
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
    let config = fs::read_to_string(s.home().join(CONFIG)).unwrap();
    assert!(config.contains("theme = \"catppuccin-mocha\""), "{config}");

    // Space expands an abbreviation; Enter submits the literal word to Bash.
    s.send_bytes(b"gitst ").unwrap();
    wait_buffer(s, "echo expanded_abbr_ok ");
    enter(s);
    assert_eq!(line_count(s, "expanded_abbr_ok"), 1);
    s.send_bytes(b"gitst").unwrap();
    wait_buffer(s, "gitst");
    enter(s);
    s.wait_until("Bash to reject the literal abbreviation", T, |s| {
        s.history_text()
            .lines()
            .any(|line| line.contains("gitst") && line.contains("not found"))
    })
    .unwrap();
    assert_eq!(line_count(s, "expanded_abbr_ok"), 1);

    // Alt-. inserts the last argument of the previous command.
    run(s, "echo first_arg unique_last_arg");
    s.send_bytes(b"echo ").unwrap();
    wait_buffer(s, "echo ");
    s.send_bytes(ALT_DOT).unwrap();
    wait_buffer(s, "echo unique_last_arg");
    enter(s);
    assert_eq!(line_count(s, "unique_last_arg"), 1);
}

/// A `.bashrc` with an alias, a function, and a programmable completion.
const COMPLETION_RC: &str = r#"alias zqs='git status -s'
zqsfunc_hello() { echo zqsfunc_ran; }
_zdeck_e2e_mycmd() {
  COMPREPLY=($(compgen -W 'zeta_one zeta_two' -- "${COMP_WORDS[COMP_CWORD]}"))
}
complete -F _zdeck_e2e_mycmd mycmd
mycmd() { echo "mycmd_got_$1"; }
"#;

/// Clears the prompt with `Ctrl-C` and waits for an empty buffer.
fn cancel_line(s: &Session) {
    s.send_bytes(CTRL_C).unwrap();
    s.wait_for_prompt(T).unwrap();
}

#[test]
fn bash_completion_menu_and_live_names() {
    let s = boot(bash().file(".bashrc", COMPLETION_RC));
    // The boot-time `names` frame (alias bodies, functions) can land a few
    // milliseconds after the first prompt, and an open menu does not pick it
    // up later. One command round trip guarantees the names are loaded.
    run(&s, "echo names_loaded");

    // Command position: aliases (with their expansion) and functions, tagged.
    // No installed command matches `zqs`, so `PATH` results arriving later
    // cannot push either row out of view.
    s.send_bytes(b"zqs").unwrap();
    wait_buffer(&s, "zqs");
    s.send_bytes(TAB).unwrap();
    s.wait_until("alias and function rows", T, |s| {
        let screen = s.screen_text();
        let alias = screen.lines().any(|l| {
            l.contains(" zqs ") && l.contains("\u{2192} git status -s") && l.contains("alias")
        });
        let function = screen
            .lines()
            .any(|l| l.contains("zqsfunc_hello") && l.contains("function"));
        alias && function
    })
    .unwrap();
    cancel_line(&s);

    // Argument position: the custom `complete -F` function's COMPREPLY.
    s.send_bytes(b"mycmd ").unwrap();
    wait_buffer(&s, "mycmd ");
    s.send_bytes(TAB).unwrap();
    s.wait_for_screen_contains("zeta_one", T).unwrap();
    s.wait_for_screen_contains("zeta_two", T).unwrap();
    cancel_line(&s);

    // A unique COMPREPLY match: the first Tab lists it, the second inserts it.
    s.send_bytes(b"mycmd zeta_t").unwrap();
    wait_buffer(&s, "mycmd zeta_t");
    s.send_bytes(TAB).unwrap();
    s.wait_for_screen_contains("zeta_two", T).unwrap();
    s.send_bytes(TAB).unwrap();
    wait_buffer(&s, "mycmd zeta_two ");
    enter(&s);
    assert!(has_line(&s, "mycmd_got_zeta_two"), "{}", s.history_text());

    // Names defined at the prompt are completed on the next request.
    run(&s, "alias zqlive='echo zqlive_ran'");
    s.send_bytes(b"zqli").unwrap();
    wait_buffer(&s, "zqli");
    s.wait_until("zqlive completion menu row", T, |s| {
        s.screen_rows().iter().any(|row| {
            row.contains("zqlive") && row.contains("alias") && !row.contains("alias zqlive=")
        })
    })
    .unwrap();
    s.send_bytes(DOWN).unwrap();
    s.wait_until("zqlive row highlighted", T, |s| {
        s.screen_rows()
            .iter()
            .any(|row| row.contains('\u{258e}') && row.contains("zqlive"))
    })
    .unwrap();
    s.send_bytes(ENTER).unwrap();
    wait_buffer(&s, "zqlive ");
    enter(&s);
    assert!(has_line(&s, "zqlive_ran"), "{}", s.history_text());
}

/// Starts `sleep 0.5`, types `text` while it runs, and waits for the next prompt.
fn type_ahead(s: &Session, text: &str) -> usize {
    let mark = s.raw_len();
    s.send_line("sleep 0.5").unwrap();
    wait_exec(s, mark);
    s.send_bytes(text.as_bytes()).unwrap();
    s.wait_for_raw_since(mark, PROMPT_MARK, T).unwrap();
    mark
}

#[test]
fn bash_typeahead_tier2_vs_tier1() {
    // Default tier: typeahead lands in the editor without executing.
    let s = boot(bash());
    let (major, minor) = bash_version(&s);
    if (major, minor) >= (4, 3) {
        type_ahead(&s, "echo TYPEAHEAD_T2");
        wait_buffer(&s, "\u{276f} echo TYPEAHEAD_T2");
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            !has_line(&s, "TYPEAHEAD_T2"),
            "typeahead ran:\n{}",
            s.history_text()
        );
        enter(&s);
        assert_eq!(line_count(&s, "TYPEAHEAD_T2"), 1, "{}", s.history_text());
    } else {
        eprintln!("skipping tier-2 typeahead: Bash {major}.{minor} is below 4.3");
    }
    drop(s);

    // Tier 1 drops typeahead: a clean, empty prompt and nothing executed.
    let s = boot(bash().env(MAX_TIER, "1"));
    type_ahead(&s, "echo TYPEAHEAD_T1");
    s.wait_for_prompt(T).unwrap();
    let mark = s.raw_len();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !has_line(&s, "TYPEAHEAD_T1"),
        "tier-1 typeahead ran:\n{}",
        s.history_text()
    );
    assert_not_executed(&s, mark, "tier-1 typeahead");
    run(&s, "echo after_t1");
    assert_eq!(line_count(&s, "after_t1"), 1, "{}", s.history_text());
    assert!(!has_line(&s, "TYPEAHEAD_T1"), "{}", s.history_text());
    assert_eq!(cursor_row(&s), DEFAULT_PROMPT_SUFFIX.trim_end());
}

#[test]
fn bash_ctrl_c_ctrl_z_fg_and_multiline() {
    let mut s = boot(bash());

    // Ctrl-C interrupts a running command.
    let mark = s.raw_len();
    s.send_line("sleep 30").unwrap();
    wait_exec(&s, mark);
    std::thread::sleep(Duration::from_millis(200));
    s.send_bytes(CTRL_C).unwrap();
    wait_new_prompt(&s, mark);
    let status = status_row(&s);
    assert!(status.contains("130"), "status after ^C: {status:?}");

    // Ctrl-C at the prompt cancels the line and keeps zdeck alive.
    s.send_bytes(b"echo CANCELLED_LINE").unwrap();
    wait_buffer(&s, "echo CANCELLED_LINE");
    cancel_line(&s);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!has_line(&s, "CANCELLED_LINE"), "{}", s.history_text());
    assert_eq!(s.try_exit_code().unwrap(), None, "zdeck exited on ^C");

    // Ctrl-Z suspends, the status bar counts the job, and fg resumes it.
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
    let jobs = read_home(&s, "jobs.txt");
    assert!(
        jobs.contains("Stopped") && jobs.contains("sleep 30"),
        "{jobs:?}"
    );
    let mark = s.raw_len();
    s.send_line("fg").unwrap();
    wait_exec(&s, mark);
    std::thread::sleep(Duration::from_millis(300));
    s.send_bytes(CTRL_C).unwrap();
    wait_new_prompt(&s, mark);
    run(&s, "jobs > jobs.txt");
    assert_eq!(
        read_home(&s, "jobs.txt"),
        "",
        "no job should survive fg + ^C"
    );

    // Arithmetic for loop on one line, then a loop typed over several lines.
    run(&s, r#"for ((i=0; i<2; i++)); do echo "loop_$i"; done"#);
    assert!(has_line(&s, "loop_0"), "{}", s.history_text());
    assert!(has_line(&s, "loop_1"), "{}", s.history_text());
    let mark = s.raw_len();
    s.send_bytes(b"for x in multi_a multi_b; do\r").unwrap();
    std::thread::sleep(Duration::from_millis(150));
    s.send_bytes(b"echo $x\r").unwrap();
    std::thread::sleep(Duration::from_millis(150));
    s.send_bytes(b"done\r").unwrap();
    wait_new_prompt(&s, mark);
    assert!(has_line(&s, "multi_a"), "{}", s.history_text());
    assert!(has_line(&s, "multi_b"), "{}", s.history_text());
    run(&s, "echo after_loops");
    assert!(has_line(&s, "after_loops"));
}

/// A hostile `.bashrc`: exports `PS1` and turns on `allexport`.
const EXPORTING_RC: &str = "export PS1='rc$ '\nset -a\nRC_AUTO_EXPORTED=yes\n";

#[test]
fn bash_child_env_has_no_nonce_or_fifo_fds() {
    let s = boot(bash().file(".bashrc", EXPORTING_RC));
    // Run a few commands first so the bridge has assigned all its state while
    // `allexport` was on.
    run(&s, "echo warm_up");
    run(&s, "LATER_VAR=1; true");
    // The shell itself knows the nonce; a child process must not.
    run(
        &s,
        r#"printf '%s' "$__zdeck_nonce" > nonce.txt; env > env.txt"#,
    );
    let nonce = read_home(&s, "nonce.txt");
    assert!(nonce.len() >= 32, "unexpected nonce {nonce:?}");
    let env = read_home(&s, "env.txt");
    assert!(
        env.lines().any(|l| l == "RC_AUTO_EXPORTED=yes"),
        "allexport from .bashrc should still apply:\n{env}"
    );
    for line in env.lines() {
        assert!(!line.contains(&nonce), "nonce leaked into env: {line}");
        assert!(
            !line.starts_with("__zdeck") && !line.starts_with(MAX_TIER),
            "bridge variable leaked into env: {line}"
        );
    }

    // No FIFO (the bridge's request or response pipe) is open in a child.
    run(
        &s,
        r#"sh -c 'for f in /dev/fd/*; do if [ -p "$f" ]; then echo "fifo $f"; fi; done' > fifos.txt"#,
    );
    let fifos = read_home(&s, "fifos.txt");
    assert_eq!(fifos, "", "FIFO fds leaked into a child");
    if Path::new("/proc/self/fd").is_dir() {
        run(&s, "ls -l /proc/$$/fd /proc/self/fd > fds.txt");
        let fds = read_home(&s, "fds.txt");
        let runtime = s.home().join("run");
        let runtime = runtime.to_string_lossy();
        for line in fds.lines() {
            assert!(
                !line.contains(&*runtime),
                "runtime fd leaked: {line}\n{fds}"
            );
        }
    }
}

#[test]
fn bash_shell_auto_and_native_passthrough() {
    // `--shell auto` follows `$SHELL`.
    let s = boot(
        Session::builder()
            .arg("--shell")
            .arg("auto")
            .env("SHELL", STOCK_BASH),
    );
    run(&s, r#"echo "auto_is_bash_${BASH_VERSINFO[0]:-no}""#);
    assert!(
        s.history_text()
            .lines()
            .any(|l| l.starts_with("auto_is_bash_") && !l.ends_with("_no")),
        "--shell auto with SHELL=/bin/bash did not host Bash:\n{}",
        s.history_text()
    );
    ctrl_d_exits_cleanly(s);

    // `--native` hands the terminal to plain Bash with no zdeck prompt.
    let mut s = boot(
        bash()
            .arg("--native")
            .prompt_suffix("native$ ")
            .file(".bashrc", "PS1='native$ '\n"),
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
fn macos_stock_bash_32_gate() {
    if !Path::new(STOCK_BASH).is_file() {
        eprintln!("skipping: {STOCK_BASH} is missing");
        return;
    }
    // On macOS this is Apple's Bash 3.2.57 (tier 1); on Linux, the system Bash.
    let s = boot(
        Session::builder()
            .arg("--bash")
            .arg(STOCK_BASH)
            .file(CONFIG, "up_key_mode = \"search\"\n"),
    );
    let (major, minor) = bash_version(&s);
    eprintln!("{STOCK_BASH} is Bash {major}.{minor}");
    if cfg!(target_os = "macos") {
        assert!(
            major >= 3,
            "unexpected {STOCK_BASH} version {major}.{minor}"
        );
    }
    run(&s, "echo stock_bash_ok");
    assert_eq!(line_count(&s, "stock_bash_ok"), 1, "{}", s.history_text());

    s.send_bytes(UP).unwrap();
    s.wait_for_screen_contains("History Recall", T).unwrap();
    wait_buffer(&s, "echo stock_bash_ok");
    enter(&s);
    s.wait_until("stock_bash_ok to run again", T, |s| {
        line_count(s, "stock_bash_ok") == 2
    })
    .unwrap();
    s.wait_for_screen_lacks("History Recall", T).unwrap();
    s.send_bytes(CTRL_U).unwrap();
    s.wait_for_prompt(T).unwrap();
    ctrl_d_exits_cleanly(s);
}
