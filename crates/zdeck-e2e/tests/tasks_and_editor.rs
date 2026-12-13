//! Real-PTY end-to-end coverage for the `Alt-T` `Project tasks` picker and
//! `Alt-O` + `Ctrl-E` editor command preparation, across both Zsh and Bash.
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

use zdeck_e2e::{Session, SessionBuilder};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);
/// `OSC 133;A`: zdeck marks the start of every prompt with it.
const PROMPT_MARK: &[u8] = b"\x1b]133;A";
/// `OSC 133;C`: zdeck marks the start of command output with it.
const EXEC_MARK: &[u8] = b"\x1b]133;C";

const ALT_O: &[u8] = b"\x1bo";
const ALT_T: &[u8] = b"\x1bt";
const CTRL_E: &[u8] = b"\x05";
const CTRL_U: &[u8] = b"\x15";
const ENTER: &[u8] = b"\r";
const ESC: &[u8] = b"\x1b";

const MISE_TOML: &str = "\
[tasks.verify]
description = \"Run alpine verification suite\"
run = \"touch mise_ran.flag\"
";

const JUSTFILE: &str = "\
# Package quartz release archive
package:
    touch just_ran.flag
";

const MAKEFILE: &str = "\
.PHONY: ship

## Publish obsidian staging image
ship:
\t@touch make_ran.flag
";

const PACKAGE_JSON: &str = r#"{
  "name": "zdeck-e2e-tasks",
  "scripts": {
    "lint": "touch npm_ran.flag && echo cobalt-lint"
  }
}
"#;

const ALL_TASKS: [&str; 4] = [
    "mise run verify",
    "just package",
    "make ship",
    "npm run lint",
];

const TASK_FLAGS: [&str; 4] = [
    "proj/mise_ran.flag",
    "proj/just_ran.flag",
    "proj/make_ran.flag",
    "proj/npm_ran.flag",
];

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

/// Visible result rows of the active overlay whose top border contains `title`,
/// skipping the top border and the query input row beneath it.
fn overlay_result_rows(s: &Session, title: &str) -> Option<Vec<String>> {
    let rows = s.screen_rows();
    let start = rows.iter().rposition(|row| row.contains(title))?;
    Some(rows.into_iter().skip(start + 2).collect())
}

/// Waits until the `Project tasks` overlay lists every command in `tasks`.
fn wait_overlay_tasks(s: &Session, tasks: &[&str]) {
    s.wait_until("Project tasks overlay to list all tasks", T, |s| {
        overlay_result_rows(s, "Project tasks").is_some_and(|rows| {
            tasks
                .iter()
                .all(|task| rows.iter().any(|row| row.contains(task)))
        })
    })
    .unwrap();
}

/// Waits until the `Project tasks` overlay has narrowed to only `expected`.
fn wait_single_task(s: &Session, expected: &str) {
    s.wait_until(
        &format!("Project tasks overlay to narrow to {expected:?}"),
        T,
        |s| {
            overlay_result_rows(s, "Project tasks").is_some_and(|rows| {
                let has_expected = rows.iter().any(|row| row.contains(expected));
                let no_others = ALL_TASKS
                    .iter()
                    .filter(|&&task| task != expected)
                    .all(|other| !rows.iter().any(|row| row.contains(other)));
                has_expected && no_others
            })
        },
    )
    .unwrap();
}

/// Waits until the `Output` overlay is open and lists `token` in its result rows.
fn wait_output_token(s: &Session, token: &str) {
    s.wait_until(&format!("Output overlay to list {token:?}"), T, |s| {
        overlay_result_rows(s, "Output")
            .is_some_and(|rows| rows.iter().any(|row| row.contains(token)))
    })
    .unwrap();
}

/// Opens `Alt-T`, filters by `query` (command or description), accepts `expected`
/// with `Enter`, and verifies the draft is replaced without executing anything.
fn pick_task_and_verify_no_run(s: &Session, query: &str, expected: &str) {
    let mark = s.raw_len();
    s.send_bytes(ALT_T).unwrap();
    wait_overlay_tasks(s, &ALL_TASKS);
    s.send_bytes(query.as_bytes()).unwrap();
    wait_single_task(s, expected);
    s.send_bytes(ENTER).unwrap();
    s.wait_for_screen_lacks("Project tasks", T).unwrap();
    wait_buffer(s, &format!("\u{276f} {expected}"));
    assert_not_executed(s, mark, &format!("accepting {expected:?} from Alt-T"));
    for flag in TASK_FLAGS {
        assert!(
            !s.home().join(flag).exists(),
            "{expected:?} created {flag} instead of staying in the editor"
        );
    }
}

/// Exercises `Alt-T` discovery, command/description filtering, `Esc` draft
/// preservation, and `Enter` draft replacement with no auto-run.
fn exercise_project_tasks(builder: SessionBuilder) {
    let s = boot(
        builder
            .file("proj/mise.toml", MISE_TOML)
            .file("proj/justfile", JUSTFILE)
            .file("proj/Makefile", MAKEFILE)
            .file("proj/package.json", PACKAGE_JSON)
            .cwd("proj"),
    );

    s.wait_for_screen_contains("Alt-T tasks", T).unwrap();
    // Esc closes the picker and preserves the existing prompt draft untouched.
    s.send_bytes(b"echo keep_this_draft").unwrap();
    wait_buffer(&s, "\u{276f} echo keep_this_draft");
    let mark = s.raw_len();
    s.send_bytes(ALT_T).unwrap();
    wait_overlay_tasks(&s, &ALL_TASKS);
    s.send_bytes(b"quartz").unwrap();
    wait_single_task(&s, "just package");
    s.send_bytes(ESC).unwrap();
    s.wait_for_screen_lacks("Project tasks", T).unwrap();
    wait_buffer(&s, "\u{276f} echo keep_this_draft");
    assert_not_executed(&s, mark, "cancelling Alt-T with Esc");

    // Enter replaces the draft across all four task runners, filtering by both
    // description and command, and never submits any command.
    pick_task_and_verify_no_run(&s, "alpine", "mise run verify");
    pick_task_and_verify_no_run(&s, "just package", "just package");
    pick_task_and_verify_no_run(&s, "make ship", "make ship");
    pick_task_and_verify_no_run(&s, "cobalt", "npm run lint");

    // The session stays healthy after clearing the prepared task command.
    s.send_bytes(CTRL_U).unwrap();
    s.wait_for_prompt(T).unwrap();
    run(&s, "echo alt_t_done_ok");
    assert!(has_line(&s, "alt_t_done_ok"), "{}", s.history_text());
}

/// Exercises `Alt-O` + `Ctrl-E` editor command preparation and plain `Enter`
/// literal insertion over `src/lib.rs:42:7` with `EDITOR=vim` and `VISUAL=vim`.
fn exercise_output_editor_and_insert(builder: SessionBuilder) {
    let s = boot(
        builder
            .file("proj/src/lib.rs", "pub fn answer() -> u32 { 42 }\n")
            .cwd("proj")
            .env("EDITOR", "vim")
            .env("VISUAL", "vim"),
    );

    run(
        &s,
        "printf 'abcdef12\\nerror at src/lib.rs:42:7\\n' && false",
    );
    s.wait_for_screen_contains("Alt-O output", T).unwrap();
    assert!(
        has_line(&s, "error at src/lib.rs:42:7"),
        "expected command output in history:\n{}",
        s.history_text()
    );

    // Alt-O then Ctrl-E prepares the editor command in the prompt without running it.
    let mark = s.raw_len();
    s.send_bytes(ALT_O).unwrap();
    wait_output_token(&s, "src/lib.rs:42:7");
    s.send_bytes(CTRL_E).unwrap();
    s.wait_for_screen_lacks("Output", T).unwrap();
    wait_buffer(&s, "\u{276f} vim +42 -- src/lib.rs");
    assert_not_executed(&s, mark, "preparing editor command with Alt-O + Ctrl-E");
    assert!(
        !s.alternate_screen(),
        "Alt-O + Ctrl-E should not enter alternate screen:\n{}",
        s.screen_text()
    );

    s.send_bytes(CTRL_U).unwrap();
    s.wait_for_prompt(T).unwrap();

    // Plain Enter in Alt-O keeps literal token insertion without submitting.
    s.send_bytes(b"echo ").unwrap();
    wait_buffer(&s, "\u{276f} echo ");
    let mark = s.raw_len();
    s.send_bytes(ALT_O).unwrap();
    wait_output_token(&s, "src/lib.rs:42:7");
    s.send_bytes(ENTER).unwrap();
    s.wait_for_screen_lacks("Output", T).unwrap();
    wait_buffer(&s, "\u{276f} echo src/lib.rs:42:7 ");
    assert_not_executed(&s, mark, "inserting token with Alt-O + Enter");
    assert_eq!(
        line_count(&s, "src/lib.rs:42:7"),
        0,
        "literal token insert should not run before a second Enter:\n{}",
        s.history_text()
    );

    // A second Enter with the overlay closed runs the prepared echo command.
    enter(&s);
    s.wait_until("echoed literal token line", T, |s| {
        line_count(s, "src/lib.rs:42:7") == 1
    })
    .unwrap();
}

#[test]
fn zsh_alt_t_project_tasks_filters_and_replaces_draft_without_running() {
    exercise_project_tasks(Session::builder());
}

#[test]
fn bash_alt_t_project_tasks_filters_and_replaces_draft_without_running() {
    exercise_project_tasks(bash());
}

#[test]
fn zsh_alt_o_ctrl_e_prepares_editor_and_enter_inserts_literally() {
    exercise_output_editor_and_insert(Session::builder());
}

#[test]
fn bash_alt_o_ctrl_e_prepares_editor_and_enter_inserts_literally() {
    exercise_output_editor_and_insert(bash());
}

/// A late line in the recipe changes the advisory badge even when the
/// description looks harmless. No part of that recipe runs during inspection.
#[test]
fn task_xray_shows_the_script_and_retracts_the_warning_after_edits() {
    let s = boot(
        Session::builder()
            .size(100, 26)
            .file(
                "proj/Makefile",
                "## Prepare output\nclean:\n\t@echo preparing\n\t@rm -rf target\n",
            )
            .cwd("proj"),
    );
    let mark = s.raw_len();
    s.send_bytes(ALT_T).unwrap();
    s.wait_for_screen_contains("CAUTION", T).unwrap();
    s.wait_for_screen_contains("+1 more", T).unwrap();
    s.send_bytes(ENTER).unwrap();
    wait_buffer(&s, "❯ make clean");
    s.wait_for_screen_contains("Task X-Ray", T).unwrap();
    s.wait_for_screen_contains("rm -rf target", T).unwrap();
    s.send_bytes(b"er").unwrap();
    s.wait_for_screen_lacks("CAUTION", T).unwrap();
    s.wait_for_screen_lacks("Task X-Ray", T).unwrap();
    assert_not_executed(&s, mark, "inspecting a Make target");
}

#[test]
fn bash_history_filters_work_without_an_external_history_database() {
    let s = boot(bash());
    run(&s, "echo successful");
    run(&s, "false");
    let mark = s.raw_len();
    s.send_bytes(b"\x12@here @failed").unwrap();
    s.wait_until("only the failed shell command in Ctrl-R", T, |s| {
        overlay_result_rows(s, "History").is_some_and(|rows| {
            rows.iter().any(|r| r.contains("false"))
                && !rows.iter().any(|r| r.contains("successful"))
        })
    })
    .unwrap();
    s.send_bytes(ENTER).unwrap();
    wait_buffer(&s, "❯ false");
    assert_not_executed(&s, mark, "recalling a failed command");
}

fn workspace_tasks(builder: SessionBuilder) {
    let s = boot(
        builder
            .size(118, 28)
            .file("proj/package.json", r#"{"workspaces":["packages/*"]}"#)
            .file(
                "proj/packages/demo app/package.json",
                r#"{"name":"@example/inventory"}"#,
            )
            .file(
                "proj/packages/demo app/Makefile",
                "check:\n\t@pwd > ran.txt\n",
            )
            .file("proj/maskfile.md", "## docs\n```sh\necho docs\n```\n")
            .file(
                "proj/README.md",
                "## Tasks\n### publish\n```sh\necho publish\n```\n",
            )
            .file("proj/Taskfile.yml", "tasks:\n  lint: echo lint\n")
            .cwd("proj"),
    );
    let mark = s.raw_len();
    s.send_bytes(ALT_T).unwrap();
    wait_overlay_tasks(&s, &["mask docs", "xc publish", "task lint"]);
    s.send_bytes(b"inventory").unwrap();
    wait_single_task(&s, "make check");
    s.send_bytes(ENTER).unwrap();
    wait_buffer(&s, "❯ (builtin cd -- './packages/demo app' && make check)");
    assert_not_executed(&s, mark, "selecting a workspace task");
    let file = s.home().join("proj/packages/demo app/ran.txt");
    assert!(!file.exists());
    let mark = s.raw_len();
    s.send_bytes(ENTER).unwrap();
    wait_new_prompt(&s, mark);
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .trim_end()
            .ends_with("/proj/packages/demo app")
    );
    run(&s, "pwd > parent.txt");
    assert!(s.home().join("proj/parent.txt").exists());
}

#[test]
fn zsh_workspace_tasks_stage_then_run_in_the_member_only() {
    workspace_tasks(Session::builder());
}

#[test]
fn bash_workspace_tasks_stage_then_run_in_the_member_only() {
    workspace_tasks(bash());
}
