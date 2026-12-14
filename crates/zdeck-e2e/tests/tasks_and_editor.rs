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

use std::ffi::OsString;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::PathBuf;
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

/// Creates a temporary directory with executable stub scripts for `names`,
/// returning `(tempdir, joined_PATH)` with the fixture dir prepended to host `PATH`.
fn fixture_path_with_editors(names: &[&str]) -> (tempfile::TempDir, OsString) {
    let dir = tempfile::tempdir().unwrap();
    for name in names {
        let stub = dir.path().join(name);
        std::fs::write(&stub, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut dirs = vec![dir.path().to_path_buf()];
    if let Some(existing) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&existing));
    }
    let joined = std::env::join_paths(dirs).unwrap();
    (dir, joined)
}

/// Locates a real host utility on `PATH` or standard directories.
fn find_host_tool(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for fallback in ["/bin", "/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"] {
        dirs.push(PathBuf::from(fallback));
    }
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

/// Builds an isolated `PATH` directory containing only `bash`, basic shell
/// utilities, and the requested stub `editors` (no host editors leak in).
fn isolated_bash_path(editors: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    for tool in [
        "bash", "sh", "printf", "false", "true", "stty", "uname", "cat", "rm",
    ] {
        if let Some(target) = find_host_tool(tool) {
            let link = dir.path().join(tool);
            if !link.exists() {
                symlink(&target, &link).unwrap();
            }
        }
    }
    for name in editors {
        let stub = dir.path().join(name);
        std::fs::write(&stub, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = dir.path().to_path_buf();
    (dir, path)
}

/// Exercises `Alt-O` + `Ctrl-E` editor command preparation and plain `Enter`
/// literal insertion over `src/lib.rs:42:7` with an installed fixture `vim`.
fn exercise_output_editor_and_insert(builder: SessionBuilder) {
    let (_bin_dir, path) = fixture_path_with_editors(&["vim"]);
    let s = boot(
        builder
            .file("proj/src/lib.rs", "pub fn answer() -> u32 { 42 }\n")
            .cwd("proj")
            .env("PATH", path)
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

#[test]
fn omarchy_editor_without_vim_prepares_installed_nvim() {
    let (_bin_dir, path) = isolated_bash_path(&["nvim"]);
    assert!(!path.join("vim").exists());
    let s = boot(
        bash()
            .file("proj/src/lib.rs", "pub fn answer() -> u32 { 42 }\n")
            .cwd("proj")
            .env("PATH", &path)
            .env("EDITOR", "omarchy-launch-editor --inline"),
    );
    run(
        &s,
        "printf 'abcdef12\\nerror at src/lib.rs:42:7\\n' && false",
    );
    let mark = s.raw_len();
    s.send_bytes(ALT_O).unwrap();
    wait_output_token(&s, "src/lib.rs:42:7");
    s.send_bytes(CTRL_E).unwrap();
    s.wait_for_screen_lacks("Output", T).unwrap();
    wait_buffer(&s, "\u{276f} nvim +42 -- src/lib.rs");
    assert_not_executed(&s, mark, "preparing nvim via omarchy-launch-editor");
}

#[test]
fn missing_editor_shows_hint_and_still_prepares_git_show_for_commits() {
    let (_bin_dir, path) = isolated_bash_path(&[]);
    let s = boot(
        bash()
            .file("proj/src/lib.rs", "pub fn answer() -> u32 { 42 }\n")
            .cwd("proj")
            .env("PATH", &path)
            .env("EDITOR", "vim"),
    );
    run(
        &s,
        "printf 'abcdef12\\nerror at src/lib.rs:42:7\\n' && false",
    );
    s.send_bytes(ALT_O).unwrap();
    wait_output_token(&s, "src/lib.rs:42:7");
    s.wait_for_screen_contains("no editor", T).unwrap();
    // Ctrl-E on a file location with no editor installed must not invent `vim`.
    s.send_bytes(CTRL_E).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    assert!(
        !s.screen_text().contains("vim +42"),
        "must not invent missing vim:\n{}",
        s.screen_text()
    );
    // Filtering to the commit ID still allows `Ctrl-E` -> `git show abcdef12`.
    s.send_bytes(b"abcdef12").unwrap();
    s.wait_for_screen_contains("Ctrl-E git show", T).unwrap();
    s.send_bytes(CTRL_E).unwrap();
    s.wait_for_screen_lacks("Output", T).unwrap();
    wait_buffer(&s, "\u{276f} git show abcdef12");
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

fn workspace_actions(builder: SessionBuilder) {
    let s = boot(builder);
    run(&s, "echo src/cart.rs:71");
    let mark = s.raw_len();
    s.send_bytes(b"draft\x1bh").unwrap();
    s.wait_for_screen_contains("Past output", T).unwrap();
    s.send_bytes(b"cart\x1bp\x1bs").unwrap();
    s.wait_for_screen_contains("Saved locally", T).unwrap();
    let snapshot = s.home().join(".local/state/zdeck/output.json");
    assert_eq!(
        snapshot.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    s.send_bytes(b"\x03").unwrap();
    wait_buffer(&s, "draft");
    s.send_bytes(b"\x1bOSsaved output\r").unwrap();
    s.wait_for_screen_contains("Saved output", T).unwrap();
    s.wait_for_screen_contains("Read only", T).unwrap();
    s.send_bytes(b"\r\x03").unwrap();
    wait_buffer(&s, "draft");
    s.send_bytes(b"\x1bOSask\rlist hidden files").unwrap();
    s.wait_for_screen_contains("ls -la", T).unwrap();
    s.send_bytes(ENTER).unwrap();
    wait_buffer(&s, "ls -la");
    s.send_bytes(b"\x1f").unwrap();
    wait_buffer(&s, "draft");
    assert_not_executed(&s, mark, "Workspace shortcuts");
}

#[test]
fn bash_workspace_actions_preserve_drafts_and_require_explicit_submit() {
    workspace_actions(bash());
}

#[test]
fn zsh_workspace_actions_preserve_drafts_and_require_explicit_submit() {
    workspace_actions(Session::builder().arg("--shell").arg("zsh"));
}

/// Replay the first-minute exercise. The fixture editor corrects just the
/// selected line, so the retry can only pass if we opened the right file.
fn fix_receipt(shell: &str) {
    let (tools, path) = fixture_path_with_editors(&["vim"]);
    std::fs::write(
        tools.path().join("vim"),
        r#"#!/bin/sh
[ "$#" = 3 ] && [ "$1" = +2 ] && [ "$2" = -- ] && [ "$3" = src/total.sh ] || exit 4
printf '%s\n' '#!/bin/sh' 'echo $((2 + 3))' > "$3"
"#,
    )
    .unwrap();
    // Use the same files a first-time user gets, including the diagnostic.
    let exercise = include_str!("../../../scripts/first-minute.sh");
    let fixture = |begin, end| {
        exercise
            .split_once(begin)
            .unwrap()
            .1
            .split_once(end)
            .unwrap()
            .0
    };
    let makefile = fixture("<<'MAKE'\n", "\nMAKE\n");
    let source = fixture("<<'SCRIPT'\n", "\nSCRIPT\n");
    let s = boot(
        Session::builder()
            .arg("--shell")
            .arg(shell)
            .env("EDITOR", "vim")
            .env("VISUAL", "vim")
            .env("PATH", path)
            .file("shop/src/total.sh", format!("{source}\n"))
            .file("shop/Makefile", format!("{makefile}\n"))
            .cwd("shop"),
    );
    let mark = s.raw_len();
    s.send_bytes(b"\x1bORtest").unwrap();
    s.wait_for_screen_contains("make test", T).unwrap();
    s.send_bytes(ENTER).unwrap();
    wait_buffer(&s, "❯ make test");
    assert_not_executed(&s, mark, "choosing a test");
    enter(&s);
    assert!(
        s.history_text().contains("expected 5, got 6"),
        "{}",
        s.history_text()
    );

    let mark = s.raw_len();
    s.send_bytes(b"\x1bOSproblems\r").unwrap();
    s.wait_for_screen_contains("vim +2 -- src/total.sh", T)
        .unwrap();
    s.send_bytes(ENTER).unwrap();
    wait_buffer(&s, "❯ vim +2 -- src/total.sh");
    assert_not_executed(&s, mark, "choosing a problem");
    enter(&s);
    let mark = s.raw_len();
    s.send_bytes(b"\x1br").unwrap();
    wait_buffer(&s, "❯ make test");
    assert_not_executed(&s, mark, "retrying a test");
    enter(&s);
    assert!(
        has_line(&s, "Receipt total correct"),
        "{}",
        s.history_text()
    );

    s.send_bytes(b"\x1bOScompare\r").unwrap();
    s.wait_for_screen_contains("Compare runs", T).unwrap();
    s.wait_for_screen_contains("+ Receipt total correct", T)
        .unwrap();
    s.wait_for_screen_contains("− src/total.sh:2:1", T).unwrap();
}

#[test]
fn bash_find_fix_retry_and_compare() {
    fix_receipt("bash");
}

#[test]
fn zsh_find_fix_retry_and_compare() {
    fix_receipt("zsh");
}

fn inline_forms(shell: &str) {
    let state = tempfile::tempdir().unwrap();
    let result = std::process::Command::new(zdeck_e2e::zdeck_binary().unwrap())
        .env_clear()
        .env("HOME", state.path())
        .env("XDG_STATE_HOME", state.path())
        .args([
            "workflow",
            "save",
            "greeting",
            "echo {person} {word} {person}",
            "--param",
            "person",
            "--param",
            "word=welcome",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{:?}", result.stderr);
    let s = boot(
        Session::builder()
            .arg("--shell")
            .arg(shell)
            .env("XDG_STATE_HOME", state.path()),
    );
    let mark = s.raw_len();
    s.send_bytes(b"draft\x1bOSworkflows\r").unwrap();
    s.wait_for_screen_contains("Enter fill", T).unwrap();
    s.send_bytes(ENTER).unwrap();
    s.wait_for_screen_contains("1/2", T).unwrap();
    s.send_bytes(b"\t\r").unwrap();
    s.wait_for_screen_contains("Fill required fields", T)
        .unwrap();
    s.send_bytes(b"my friend\t$(id)\r").unwrap();
    wait_buffer(&s, "echo 'my friend' '$(id)' 'my friend'");
    assert_not_executed(&s, mark, "workflow form");
    s.send_bytes(b"\x1f").unwrap();
    wait_buffer(&s, "draft");
    s.send_bytes(b"\x15tar -c\x1bx").unwrap();
    s.wait_for_screen_contains("Command examples", T).unwrap();
    s.send_bytes(b"backup\r").unwrap();
    s.wait_for_screen_contains("1/2", T).unwrap();
    s.send_bytes(b"my archive.tar.gz\tsrc path\r").unwrap();
    wait_buffer(&s, "tar -czf 'my archive.tar.gz' 'src path'");
    assert_not_executed(&s, mark, "example form");
}

#[test]
fn bash_inline_forms_stage_in_current_shell() {
    inline_forms("bash");
}
#[test]
fn zsh_inline_forms_stage_in_current_shell() {
    inline_forms("zsh");
}
