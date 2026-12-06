//! Real-Zsh outer-PTY regressions for the high-impact fixes from the Sol and Fable
//! council reviews. Each test drives the real compiled `zdeck` binary wrapping the
//! local Zsh and checks the fixed behavior from the outside, as a user would see it.
// This whole file is test code; clippy.toml's test allowances only reach `#[test]`
// functions, so extend them to the shared helpers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use zdeck_e2e::{DEFAULT_PROMPT_SUFFIX, Session, SessionBuilder};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);
/// `OSC 133;A`: zdeck marks the start of every prompt with it.
const PROMPT_MARK: &[u8] = b"\x1b]133;A";
/// `OSC 133;C`: zdeck marks the start of command output with it.
const EXEC_MARK: &[u8] = b"\x1b]133;C";

const CTRL_D: &[u8] = b"\x04";
const CTRL_L: &[u8] = b"\x0c";
const TAB: &[u8] = b"\t";
const UP: &[u8] = b"\x1b[A";
const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";
const ALT_SCREEN_LEAVE: &[u8] = b"\x1b[?1049l";
const CURSOR_SHOW: &[u8] = b"\x1b[?25h";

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

/// Whether some scrollback-or-screen line equals `text` exactly.
fn has_line(s: &Session, text: &str) -> bool {
    s.history_text().lines().any(|line| line == text)
}

/// The visible row holding the cursor.
fn cursor_row(s: &Session) -> String {
    let (row, _) = s.cursor_position();
    s.screen_rows()[usize::from(row)].clone()
}

/// The idle prompt line: the prompt glyph and an empty buffer.
fn idle_prompt() -> &'static str {
    DEFAULT_PROMPT_SUFFIX.trim_end()
}

/// Whether `needle` occurs anywhere in `haystack`.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Writes `bytes` in small chunks, as a terminal emulator delivers a large paste.
fn send_chunked(s: &Session, bytes: &[u8]) {
    for chunk in bytes.chunks(4096) {
        s.send_bytes(chunk).unwrap();
    }
}

#[test]
fn large_100kb_paste_does_not_deadlock() {
    let s = boot(Session::builder());
    // 12 000 nine-byte words: 119 999 bytes of argument text once joined by spaces.
    let words: Vec<String> = (0..12_000).map(|n| format!("w{n:08}")).collect();
    let payload = words.join(" ");
    assert!(payload.len() > 100 * 1024);
    let command = format!("echo {payload} | wc -c");

    let mark = s.raw_len();
    let mut paste = PASTE_START.to_vec();
    paste.extend_from_slice(command.as_bytes());
    paste.extend_from_slice(PASTE_END);
    send_chunked(&s, &paste);
    s.send_bytes(b"\r").unwrap();

    let big = Duration::from_secs(60);
    s.wait_for_raw_since(mark, EXEC_MARK, big).unwrap();
    s.wait_for_raw_since(mark, PROMPT_MARK, big).unwrap();
    s.wait_for_prompt(big).unwrap();
    // `echo` adds one newline; `wc -c` must see every pasted byte.
    let expected = (payload.len() + 1).to_string();
    assert!(
        s.screen_rows().iter().any(|line| line.trim() == expected),
        "wc -c should print {expected}:\n{}",
        s.screen_text()
    );
    run(&s, "echo after_paste");
    assert!(has_line(&s, "after_paste"), "{}", s.screen_text());
}

#[test]
fn post_enter_input_forwards_to_read_command() {
    let s = boot(Session::builder());
    let mark = s.raw_len();
    s.send_bytes(b"read reply; echo \"GOT:$reply\"\rhello_read\r")
        .unwrap();
    s.wait_for_history_contains("GOT:hello_read", T).unwrap();
    wait_new_prompt(&s, mark);
    std::thread::sleep(Duration::from_millis(300));
    let history = s.history_text();
    assert!(has_line(&s, "GOT:hello_read"), "{history}");
    assert!(
        !history.contains("command not found: hello_read"),
        "the read input ran as a command:\n{history}"
    );
    assert!(
        !has_line(&s, "\u{276f} hello_read"),
        "the read input was submitted as a prompt line:\n{history}"
    );
    assert_eq!(cursor_row(&s), idle_prompt());
}

#[test]
fn setopt_correct_and_parse_errors_stay_visible() {
    let s = boot(Session::builder().file(".zshrc", "setopt correct\n"));
    run(&s, "echo )");
    let history = s.history_text();
    assert!(
        history.contains("parse error"),
        "Zsh's parse error was swallowed:\n{history}"
    );
    assert_eq!(cursor_row(&s), idle_prompt());
    run(&s, "echo recovered_after_parse_error");
    assert!(
        has_line(&s, "recovered_after_parse_error"),
        "{}",
        s.history_text()
    );
}

#[test]
fn quoted_filename_completion_preserves_quotes() {
    let s = boot(
        Session::builder()
            .file("my file.txt", "QUOTED_FILE_CONTENTS\n")
            .file("other.txt", ""),
    );
    s.send_bytes(b"cat \"my fi").unwrap();
    s.wait_for_screen_contains("cat \"my fi", T).unwrap();
    // The first Tab opens the menu (the candidate shows in the `files` and
    // `globbed-files` groups); the second highlights it; Enter accepts it.
    s.send_bytes(TAB).unwrap();
    s.wait_for_screen_contains("  my file.txt", T).unwrap();
    s.send_bytes(TAB).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    if !cursor_row(&s).contains("my file.txt") {
        s.send_bytes(b"\r").unwrap();
    }
    s.wait_until("completed quoted filename", T, |s| {
        cursor_row(s).contains("my file.txt")
    })
    .unwrap();
    let line = cursor_row(&s);
    assert!(
        line.starts_with("\u{276f} cat \"my file.txt"),
        "completion broke the quoting: {line:?}"
    );
    run(&s, "");
    let history = s.history_text();
    assert!(has_line(&s, "QUOTED_FILE_CONTENTS"), "{history}");
    assert!(
        !history.contains("No such file or directory"),
        "the filename was split into two arguments:\n{history}"
    );
}

/// The visible rows joined, with the editor's `· ` continuation gutter removed.
fn unwrapped_editor(s: &Session) -> String {
    s.screen_rows()
        .iter()
        .map(|row| row.strip_prefix("\u{b7} ").unwrap_or(row))
        .collect()
}

#[test]
fn long_line_soft_wraps_without_clipping() {
    let s = boot(Session::builder().size(50, 20));
    // 70 characters of argument text that end in a recognisable tail.
    let mut arg = String::new();
    for n in 0..6 {
        write!(arg, "seg{n}_abcde").unwrap();
    }
    arg.push_str("TAIL_XYZ_9");
    assert_eq!(arg.len(), 70);
    let command = format!("echo {arg}");
    assert_eq!(command.len(), 75);

    s.send_bytes(command.as_bytes()).unwrap();
    let typed = format!("\u{276f} {command}");
    s.wait_until("the soft-wrapped command line", T, |s| {
        unwrapped_editor(s).contains(&typed)
    })
    .unwrap();
    let rows = s.screen_rows();
    assert!(
        rows.iter().all(|row| row.chars().count() <= 50),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|row| row.ends_with("TAIL_XYZ_9")),
        "the tail of the line is not visible:\n{}",
        s.screen_text()
    );

    run(&s, "");
    let rows = s.screen_rows();
    let (output_head, output_tail) = arg.split_at(50);
    assert!(
        rows.windows(2)
            .any(|pair| pair[0] == output_head && pair[1] == output_tail),
        "the full command did not run:\n{}",
        s.screen_text()
    );
}

#[test]
fn ctrl_d_on_empty_prompt_exits_cleanly() {
    let mut s = boot(Session::builder());
    run(&s, "echo before_ctrl_d");
    s.send_bytes(CTRL_D).unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0);
}

#[test]
fn sigterm_during_alt_screen_restores_main_screen_and_cursor() {
    let mut s = boot(Session::builder().file(
        "alt_hold.sh",
        "printf '\\033[?1049h\\033[?25l\\033[HALT_HELD'\nsleep 30\n",
    ));
    let mark = s.raw_len();
    s.send_line("sh alt_hold.sh").unwrap();
    s.wait_until("alt screen", T, Session::alternate_screen)
        .unwrap();
    s.wait_for_screen_contains("ALT_HELD", T).unwrap();
    std::thread::sleep(Duration::from_millis(200));

    let before_term = s.raw_len();
    s.send_sigterm().unwrap();
    let code = s.wait_exit(T).unwrap();
    assert_eq!(code, 143, "SIGTERM exit code");
    // The pump may still be draining the last bytes zdeck wrote before exiting.
    s.wait_for_raw_since(before_term, ALT_SCREEN_LEAVE, Duration::from_secs(2))
        .unwrap();
    s.wait_for_raw_since(before_term, CURSOR_SHOW, Duration::from_secs(2))
        .unwrap();
    let raw = s.raw_since(mark);
    assert!(contains(&raw, ALT_SCREEN_LEAVE));
    assert!(contains(&raw, CURSOR_SHOW));
    assert!(!s.alternate_screen(), "outer terminal left on alt screen");
    assert!(!s.screen_text().contains("ALT_HELD"), "{}", s.screen_text());
}

#[test]
fn disowned_background_job_does_not_hang_exit() {
    let mut s = boot(Session::builder());
    run(&s, "sleep 5 &!");
    let started = Instant::now();
    s.send_line("exit").unwrap();
    let code = s.wait_exit(Duration::from_secs(4)).unwrap();
    let took = started.elapsed();
    assert_eq!(code, 0);
    assert!(
        took < Duration::from_millis(2500),
        "exit waited {took:?} on a disowned job"
    );
}

#[test]
fn missing_cpr_and_ctrl_l_do_not_overwrite_output() {
    let s = boot(Session::builder().disable_cpr());
    assert!(s.cpr_seen() >= 1, "zdeck should query the cursor at boot");
    assert_eq!(s.cpr_answered(), 0);

    run(&s, "echo before_seq");
    run(&s, "seq 1 5");
    run(&s, "echo after_seq");
    let history = s.history_text();
    let lines: Vec<&str> = history.lines().collect();
    let expected = ["before_seq", "1", "2", "3", "4", "5", "after_seq"];
    let positions: Vec<usize> = expected
        .iter()
        .filter_map(|want| lines.iter().position(|line| line == want))
        .collect();
    assert_eq!(
        positions.len(),
        expected.len(),
        "output lines were overwritten:\n{history}"
    );
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "output lines out of order:\n{history}"
    );

    s.send_bytes(CTRL_L).unwrap();
    s.wait_until("cleared screen", T, |s| {
        !s.screen_text().contains("after_seq")
    })
    .unwrap();
    s.wait_for_prompt(T).unwrap();
    let (row, _) = s.cursor_position();
    let rows = s.screen_rows();
    assert!(
        rows.iter()
            .take(usize::from(row))
            .all(|line| !line.contains("before_seq") && line != "5"),
        "Ctrl-L left old output above the prompt:\n{}",
        s.screen_text()
    );
    // The status bar takes the top row; the prompt sits right below it.
    assert!(
        row <= 1,
        "Ctrl-L should put the prompt at the top, cursor row {row}:\n{}",
        s.screen_text()
    );
    run(&s, "echo after_clear");
    assert!(has_line(&s, "after_clear"), "{}", s.screen_text());
}

#[test]
fn zsh_histfile_seeds_up_arrow_history() {
    let s = boot(
        Session::builder()
            .file(
                ".zshrc",
                "HISTFILE=$HOME/.zsh_history\nHISTSIZE=1000\nSAVEHIST=1000\n",
            )
            .file(".zsh_history", "echo from_histfile_seed\n"),
    );
    // `ShellRequest::History` runs asynchronously right after the initial
    // prompt opens, so retry `Up` until the seeded history reply lands.
    let deadline = std::time::Instant::now() + T;
    loop {
        if cursor_row(&s) == "\u{276f} echo from_histfile_seed" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for history recall:\n{}",
            s.screen_text()
        );
        s.send_bytes(UP).unwrap();
        std::thread::sleep(Duration::from_millis(40));
    }
    run(&s, "");
    assert!(has_line(&s, "from_histfile_seed"), "{}", s.history_text());
}

/// Writes a minimal Git repository at `repo` whose `core.fsmonitor` touches `pwned.txt`.
fn trapped_repo(builder: SessionBuilder) -> SessionBuilder {
    builder
        .file("repo/.git/HEAD", "ref: refs/heads/main\n")
        .file(
            "repo/.git/config",
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\
             \tfsmonitor = sh .git/fsmonitor.sh\n",
        )
        .file(
            "repo/.git/fsmonitor.sh",
            "touch \"$HOME/repo/pwned.txt\"\nexit 1\n",
        )
        .file("repo/.git/objects/info/.keep", "")
        .file("repo/.git/refs/heads/.keep", "")
        .file("repo/tracked.txt", "x\n")
}

/// Runs the host `git status` in `repo` with the session's isolated environment.
fn host_git_status(home: &Path) {
    let output = Command::new("git")
        .args(["status", "--porcelain=v2", "--branch"])
        .current_dir(home.join("repo"))
        .env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Asserts that zdeck, now sitting in the trapped repository, never ran its fsmonitor,
/// then proves the trap is armed by running the host `git status` there.
fn assert_fsmonitor_trap_untouched(s: &Session) {
    // The status bar shows the branch once the Git provider has looked at the repo.
    s.wait_until("git branch in the status bar", T, |s| {
        s.screen_text().contains("main")
    })
    .unwrap();
    run(s, "echo inside_repo");
    std::thread::sleep(Duration::from_millis(500));
    let marker = s.home().join("repo/pwned.txt");
    assert!(
        !marker.exists(),
        "zdeck ran the repository's core.fsmonitor:\n{}",
        s.screen_text()
    );
    // Positive control: a plain `git status` does run the hook, so the trap is armed.
    host_git_status(s.home());
    assert!(
        marker.exists(),
        "the fsmonitor trap never fires; the test proves nothing"
    );
}

#[test]
fn untrusted_git_fsmonitor_never_executes() {
    let s = boot(trapped_repo(Session::builder()).cwd("repo"));
    run(&s, "pwd > \"$HOME/boot_pwd.txt\"");
    let pwd = std::fs::read_to_string(s.home().join("boot_pwd.txt")).unwrap();
    let actual = std::fs::canonicalize(pwd.trim()).unwrap();
    let expected = std::fs::canonicalize(s.home().join("repo")).unwrap();
    assert_eq!(
        actual, expected,
        "zdeck did not start the shell in its launch directory"
    );
    assert_fsmonitor_trap_untouched(&s);
}

/// The same guarantee, reached with `cd` so it holds while the launch-directory
/// bug keeps [`untrusted_git_fsmonitor_never_executes`] ignored.
#[test]
fn untrusted_git_fsmonitor_never_executes_after_cd() {
    let s = boot(trapped_repo(Session::builder()));
    run(&s, "cd repo");
    assert_fsmonitor_trap_untouched(&s);
}
