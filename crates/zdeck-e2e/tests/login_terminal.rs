//! Startup cases that need a real shell and terminal.
use std::time::Duration;
use zdeck_e2e::Session;

const TIMEOUT: Duration = Duration::from_secs(15);

#[test]
fn bash_login_runs_profile_once_and_reads_logout() {
    let mut shell = Session::builder()
        .arg("--shell")
        .arg("bash")
        .arg("--login")
        .file(
            ".bash_profile",
            "export PROFILE_COUNT=$((PROFILE_COUNT + 1))\n",
        )
        .file(".bash_logout", "printf done > \"$HOME/logout-marker\"\n")
        .spawn()
        .unwrap();
    shell.wait_for_prompt(TIMEOUT).unwrap();
    shell
        .send_line("shopt -q login_shell && echo LOGIN_$((PROFILE_COUNT))_$((40+2))")
        .unwrap();
    shell
        .wait_for_screen_contains("LOGIN_1_42", TIMEOUT)
        .unwrap();
    shell.send_line("exit 0").unwrap();
    assert_eq!(shell.wait_exit(TIMEOUT).unwrap(), 0);
    assert_eq!(
        std::fs::read_to_string(shell.home().join("logout-marker")).unwrap(),
        "done"
    );
}

#[test]
fn zsh_without_cursor_capabilities_can_submit_after_interrupt() {
    for term in ["dumb", "zdeck-unknown-terminal"] {
        let shell = Session::builder()
            .arg("--shell")
            .arg("zsh")
            .env("TERM", term)
            .prompt_suffix(if term == "dumb" { "> " } else { "❯ " })
            .spawn()
            .unwrap();
        shell.wait_for_prompt(TIMEOUT).unwrap();
        shell.send_bytes(b"unfinished\x03").unwrap();
        shell.send_line("echo READY_$((6*7))").unwrap();
        shell.wait_for_screen_contains("READY_42", TIMEOUT).unwrap();
    }
}
