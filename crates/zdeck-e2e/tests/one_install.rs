//! Real-PTY end-to-end fresh-install ("one-install") scenarios for `zdeck`.
//!
//! Every test runs plain `zdeck` (no `--shell` flag, no `config.toml`) in an
//! isolated temporary `$HOME` and a small `PATH` containing only standard system
//! utilities plus exactly one shell (`bash` or `zsh`), with no optional
//! integrations (`zoxide`, `atuin`, `carapace`, `starship`, `mise`, `just`,
//! `make`, `npm`).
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
use std::ops::Deref;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;
use zdeck_e2e::{Session, SessionBuilder};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);
/// `OSC 133;A`: zdeck marks the start of every prompt with it.
const PROMPT_MARK: &[u8] = b"\x1b]133;A";
/// `OSC 133;C`: zdeck marks the start of command output with it.
const EXEC_MARK: &[u8] = b"\x1b]133;C";

const CTRL_C: &[u8] = b"\x03";
const CTRL_D: &[u8] = b"\x04";
const CTRL_U: &[u8] = b"\x15";
const ENTER: &[u8] = b"\r";
const ESC: &[u8] = b"\x1b";
const TAB: &[u8] = b"\t";
const F3: &[u8] = b"\x1bOR";
const ALT_C: &[u8] = b"\x1bc";

/// Minimal POSIX/system utilities exposed on `PATH` for fresh-install tests.
///
/// Explicitly excludes optional integrations (`zoxide`, `atuin`, `carapace`,
/// `starship`, `git`, `fd`, `rg`, `fzf`, `man`, `whatis`, `tldr`) and task
/// runners (`mise`, `just`, `make`, `npm`, `mask`, `xc`, `task`).
const SYSTEM_UTILITIES: &[&str] = &[
    "mkfifo", "sh", "cat", "cp", "mv", "rm", "mkdir", "ls", "pwd", "printf", "echo", "env", "true",
    "false", "sleep", "touch", "stty", "tar",
];

/// Utilities that must be present on the host to build the minimal `PATH`.
const REQUIRED_UTILITIES: &[&str] = &["mkfifo", "sh", "tar"];

/// Optional integrations and runners that must stay absent from fresh `PATH`.
const OPTIONAL_TOOLS: &[&str] = &[
    "zoxide", "atuin", "carapace", "starship", "mise", "just", "make", "npm", "mask", "xc", "task",
];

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
  "name": "zdeck-e2e-one-install",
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

/// Built-in `tar` flag spellings paired with their descriptions from `zdeck-core`.
const BUILTIN_TAR_FLAGS: &[(&str, &str)] = &[
    ("-c", "Create a new archive"),
    ("--create", "Create a new archive"),
    ("-x", "Extract files from an archive"),
    ("--extract", "Extract files from an archive"),
    ("-t", "List archive contents"),
    ("--list", "List archive contents"),
    ("-f", "Archive file to use"),
    ("--file", "Archive file to use"),
    ("-z", "Filter through gzip"),
    ("--gzip", "Filter through gzip"),
    ("-v", "List processed files"),
    ("--verbose", "List processed files"),
];

/// The single shell placed on the minimal fresh-install `PATH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FreshShell {
    Bash,
    Zsh,
}

impl FreshShell {
    const fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
        }
    }

    const fn other_name(self) -> &'static str {
        match self {
            Self::Bash => "zsh",
            Self::Zsh => "bash",
        }
    }

    const fn rc_file(self) -> &'static str {
        match self {
            Self::Bash => ".bashrc",
            Self::Zsh => ".zshrc",
        }
    }
}

/// A running fresh-install `Session` whose minimal `PATH` directory stays alive
/// for the lifetime of the session.
struct FreshSession {
    session: Session,
    _bin_dir: TempDir,
}

impl Deref for FreshSession {
    type Target = Session;

    fn deref(&self) -> &Self::Target {
        &self.session
    }
}

/// Whether `path` resolves to an executable regular file.
fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Locates an executable named `name` on the host `PATH` or standard system dirs.
fn find_host_executable(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    for fallback in ["/usr/bin", "/bin", "/usr/local/bin"] {
        let dir = PathBuf::from(fallback);
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs.into_iter()
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

/// Creates a temporary `bin` directory with symlinks to system utilities and
/// exactly one shell, returning `(dir, shell_symlink_path)`.
fn build_minimal_bin(shell: FreshShell) -> (TempDir, PathBuf) {
    let bin_dir = tempfile::Builder::new()
        .prefix("zdeck-fresh-bin-")
        .tempdir()
        .unwrap();

    let real_shell = find_host_executable(shell.name())
        .unwrap_or_else(|| panic!("host is missing required shell {:?}", shell.name()));
    let shell_link = bin_dir.path().join(shell.name());
    symlink(&real_shell, &shell_link).unwrap();

    for &util in SYSTEM_UTILITIES {
        if let Some(target) = find_host_executable(util) {
            symlink(&target, bin_dir.path().join(util)).unwrap();
        } else if REQUIRED_UTILITIES.contains(&util) {
            panic!("host is missing required system utility {util:?}");
        }
    }

    assert!(
        !bin_dir.path().join(shell.other_name()).exists(),
        "minimal PATH must not expose {}",
        shell.other_name()
    );
    for &tool in OPTIONAL_TOOLS {
        assert!(
            !bin_dir.path().join(tool).exists(),
            "minimal PATH must not expose optional tool {tool}"
        );
    }

    (bin_dir, shell_link)
}

/// Spawns plain `zdeck` (no `--shell` flag, no `config.toml`) with isolated
/// `$HOME`, minimal `PATH` for `shell`, and `$SHELL` either pointing at that
/// shell or cleared so `PATH` detection must pick it.
fn boot_fresh(
    shell: FreshShell,
    set_env_shell: bool,
    configure: impl FnOnce(SessionBuilder) -> SessionBuilder,
) -> FreshSession {
    let (bin_dir, shell_path) = build_minimal_bin(shell);
    let mut builder = Session::builder().env("PATH", bin_dir.path());
    if set_env_shell {
        builder = builder.env("SHELL", &shell_path);
    } else {
        // `portable-pty` populates `$SHELL` from the host's `/etc/passwd` when
        // it is absent from the builder's env map, so clear it explicitly.
        builder = builder.env("SHELL", "");
    }
    builder = configure(builder).env("ZDECK_NO_SETUP", "0");
    let session = builder.spawn().unwrap();
    session
        .wait_for_screen_contains("Welcome to zdeck", T)
        .unwrap();
    session.send_bytes(b"\x1b").unwrap();
    session.wait_for_prompt(T).unwrap();
    FreshSession {
        session,
        _bin_dir: bin_dir,
    }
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

/// Clears the prompt with `Ctrl-C` and waits for an empty buffer.
fn cancel_line(s: &Session) {
    s.send_bytes(CTRL_C).unwrap();
    s.wait_for_prompt(T).unwrap();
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

/// Reads a file written inside the session's temporary `$HOME`, trimmed.
fn read_home(s: &Session, name: &str) -> String {
    fs::read_to_string(s.home().join(name))
        .unwrap()
        .trim()
        .to_owned()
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

/// Presses `Ctrl-D` at an idle prompt and expects a clean exit.
fn ctrl_d_exits_cleanly(mut fresh: FreshSession) {
    fresh.session.send_bytes(CTRL_D).unwrap();
    assert_eq!(
        fresh.session.wait_exit(T).unwrap(),
        0,
        "Ctrl-D should end the session cleanly:\n{}",
        fresh.session.history_text()
    );
    assert!(!fresh.session.alternate_screen());
}

/// Verifies the hosted shell identity and that neither the other shell nor
/// optional integrations are visible on `PATH` inside the session.
fn assert_isolated_shell(s: &Session, expected: FreshShell) {
    run(
        s,
        r#"printf 'bash=%s|zsh=%s\n' "$BASH_VERSION" "$ZSH_VERSION" > "$HOME/shell_id.txt""#,
    );
    let report = read_home(s, "shell_id.txt");
    let (bash_part, zsh_part) = report.split_once('|').unwrap();
    let bash_ver = bash_part.strip_prefix("bash=").unwrap();
    let zsh_ver = zsh_part.strip_prefix("zsh=").unwrap();
    match expected {
        FreshShell::Bash => {
            assert!(
                !bash_ver.is_empty(),
                "expected plain zdeck to host Bash, got: {report:?}"
            );
            assert!(
                zsh_ver.is_empty(),
                "expected Bash without ZSH_VERSION, got: {report:?}"
            );
        }
        FreshShell::Zsh => {
            assert!(
                !zsh_ver.is_empty(),
                "expected plain zdeck to host Zsh, got: {report:?}"
            );
            assert!(
                bash_ver.is_empty(),
                "expected Zsh without BASH_VERSION, got: {report:?}"
            );
        }
    }

    let mut forbidden = vec![expected.other_name()];
    forbidden.extend_from_slice(OPTIONAL_TOOLS);
    let check_cmd = format!(
        "for t in {}; do if command -v \"$t\" >/dev/null 2>&1; then printf '%s\\n' \"$t\"; fi; done > \"$HOME/found_tools.txt\"",
        forbidden.join(" ")
    );
    run(s, &check_cmd);
    let found = read_home(s, "found_tools.txt");
    assert_eq!(
        found, "",
        "unexpected tools on isolated fresh PATH: {found:?}"
    );
}

/// Exercises plain `zdeck` shell selection with `$SHELL` and honoring shell
/// aliases for execution and completion.
fn exercise_shell_selection_and_aliases(shell: FreshShell) {
    let body = format!("echo fresh_alias_{}_ok", shell.name());
    let rc = format!("alias fresh_greet='{body}'\n");
    let s = boot_fresh(shell, true, |b| b.file(shell.rc_file(), rc));

    assert_isolated_shell(&s, shell);

    // The shell executes the alias from the user's rc file.
    run(&s, "fresh_greet");
    assert!(
        has_line(&s, &format!("fresh_alias_{}_ok", shell.name())),
        "alias from {} did not expand:\n{}",
        shell.rc_file(),
        s.history_text()
    );

    // zdeck's live name table also exposes the alias and its expansion.
    s.send_bytes(b"fresh_gr").unwrap();
    wait_buffer(&s, "fresh_gr");
    s.send_bytes(TAB).unwrap();
    s.wait_until("alias completion row", T, |s| {
        s.screen_rows().iter().any(|row| {
            row.contains("fresh_greet")
                && row.contains(&format!("\u{2192} {body}"))
                && row.contains("alias")
        })
    })
    .unwrap();
    cancel_line(&s);

    ctrl_d_exits_cleanly(s);
}

/// Exercises `F3` task search in a project with no task runners installed,
/// confirming filtering, `Esc` draft preservation, and `Enter` staging without
/// executing any runner.
fn exercise_f3_tasks_without_runners(shell: FreshShell) {
    let s = boot_fresh(shell, true, |b| {
        b.file("proj/mise.toml", MISE_TOML)
            .file("proj/justfile", JUSTFILE)
            .file("proj/Makefile", MAKEFILE)
            .file("proj/package.json", PACKAGE_JSON)
            .cwd("proj")
    });

    assert_isolated_shell(&s, shell);

    // F3 opens the picker; Esc cancels and keeps the current prompt draft.
    s.send_bytes(b"echo keep_fresh_draft").unwrap();
    wait_buffer(&s, "\u{276f} echo keep_fresh_draft");
    let mark = s.raw_len();
    s.send_bytes(F3).unwrap();
    wait_overlay_tasks(&s, &ALL_TASKS);
    s.send_bytes(b"quartz").unwrap();
    wait_single_task(&s, "just package");
    s.send_bytes(ESC).unwrap();
    s.wait_for_screen_lacks("Project tasks", T).unwrap();
    wait_buffer(&s, "\u{276f} echo keep_fresh_draft");
    assert_not_executed(&s, mark, "cancelling F3 task picker with Esc");

    // F3 + filter + Enter stages the task command without executing it.
    for (query, expected) in [("alpine", "mise run verify"), ("obsidian", "make ship")] {
        let mark = s.raw_len();
        s.send_bytes(F3).unwrap();
        wait_overlay_tasks(&s, &ALL_TASKS);
        s.send_bytes(query.as_bytes()).unwrap();
        wait_single_task(&s, expected);
        s.send_bytes(ENTER).unwrap();
        s.wait_for_screen_lacks("Project tasks", T).unwrap();
        wait_buffer(&s, &format!("\u{276f} {expected}"));
        assert_not_executed(&s, mark, &format!("staging {expected:?} from F3"));
        for flag in TASK_FLAGS {
            assert!(
                !s.home().join(flag).exists(),
                "{expected:?} created {flag} instead of staying staged"
            );
        }
    }

    s.send_bytes(CTRL_U).unwrap();
    s.wait_for_prompt(T).unwrap();
    ctrl_d_exits_cleanly(s);
}

/// Exercises `Alt-C` directory jump back to a visited directory without
/// `zoxide`, confirming the in-progress prompt draft is restored intact.
fn exercise_alt_c_without_zoxide_restores_draft(shell: FreshShell) {
    let s = boot_fresh(shell, true, |b| {
        b.file("alpha_workspace/.keep", "")
            .file("beta_workspace/.keep", "")
    });

    assert_isolated_shell(&s, shell);

    // Visit two directories so `alpha_workspace` enters zdeck's built-in visit log.
    run(&s, "cd alpha_workspace");
    run(&s, "cd ../beta_workspace");
    assert!(
        status_row(&s).contains("beta_workspace"),
        "expected status bar in beta_workspace: {:?}",
        status_row(&s)
    );

    // Type a draft without submitting, then open Alt-C and jump back to alpha_workspace.
    let draft = "echo preserved_draft_42";
    s.send_bytes(draft.as_bytes()).unwrap();
    wait_buffer(&s, &format!("\u{276f} {draft}"));

    s.send_bytes(ALT_C).unwrap();
    s.wait_until("Directories overlay to list alpha_workspace", T, |s| {
        overlay_result_rows(s, "Directories")
            .is_some_and(|rows| rows.iter().any(|row| row.contains("alpha_workspace")))
    })
    .unwrap();
    s.send_bytes(b"alpha").unwrap();
    s.wait_until("Directories overlay to narrow to alpha_workspace", T, |s| {
        overlay_result_rows(s, "Directories").is_some_and(|rows| {
            rows.iter().any(|row| row.contains("alpha_workspace"))
                && !rows.iter().any(|row| row.contains("beta_workspace"))
        })
    })
    .unwrap();

    // Accept the jump: zdeck runs `cd`, closes the overlay, and restores the draft.
    let mark = s.raw_len();
    s.send_bytes(ENTER).unwrap();
    s.wait_for_raw_since(mark, PROMPT_MARK, T).unwrap();
    s.wait_for_screen_lacks("Directories", T).unwrap();
    wait_buffer(&s, &format!("\u{276f} {draft}"));
    assert!(
        status_row(&s).contains("alpha_workspace"),
        "expected status bar back in alpha_workspace: {:?}",
        status_row(&s)
    );

    // The restored draft is live and runs in the jumped-to directory.
    enter(&s);
    assert_eq!(
        line_count(&s, "preserved_draft_42"),
        1,
        "restored draft did not execute:\n{}",
        s.history_text()
    );
    run(&s, "pwd > ../alt_c_pwd.txt");
    let jumped_pwd = read_home(&s, "alt_c_pwd.txt");
    assert!(
        jumped_pwd.ends_with("/alpha_workspace"),
        "Alt-C did not land in alpha_workspace: {jumped_pwd:?}"
    );

    ctrl_d_exits_cleanly(s);
}

/// Exercises built-in flag completion for `tar -` with no external completion
/// engine (`carapace`, manuals, etc.) installed.
fn exercise_tar_builtin_flag_completion(shell: FreshShell) {
    let s = boot_fresh(shell, true, |b| b);

    assert_isolated_shell(&s, shell);

    let mark = s.raw_len();
    s.send_bytes(b"tar -").unwrap();
    wait_buffer(&s, "\u{276f} tar -");
    s.send_bytes(TAB).unwrap();

    // Expect zdeck's built-in `tar` flag specs (flag + built-in description),
    // not an empty menu or bare shell-completion flags without descriptions.
    s.wait_until("built-in tar flag completion menu", T, |s| {
        s.screen_rows().iter().any(|row| {
            BUILTIN_TAR_FLAGS
                .iter()
                .any(|(flag, desc)| row.contains(flag) && row.contains(desc))
        })
    })
    .unwrap();
    assert_not_executed(&s, mark, "opening built-in tar flag completions");

    cancel_line(&s);
    ctrl_d_exits_cleanly(s);
}

#[test]
fn fresh_bash_plain_zdeck_picks_shell_and_honors_aliases() {
    exercise_shell_selection_and_aliases(FreshShell::Bash);
}

#[test]
fn fresh_zsh_plain_zdeck_picks_shell_and_honors_aliases() {
    exercise_shell_selection_and_aliases(FreshShell::Zsh);
}

#[test]
fn fresh_bash_plain_zdeck_picks_path_shell_without_env_shell() {
    let s = boot_fresh(FreshShell::Bash, false, |b| b);
    assert_isolated_shell(&s, FreshShell::Bash);
    ctrl_d_exits_cleanly(s);
}

#[test]
fn fresh_zsh_plain_zdeck_picks_path_shell_without_env_shell() {
    let s = boot_fresh(FreshShell::Zsh, false, |b| b);
    assert_isolated_shell(&s, FreshShell::Zsh);
    ctrl_d_exits_cleanly(s);
}

#[test]
fn fresh_bash_f3_task_search_without_runners_stages_without_running() {
    exercise_f3_tasks_without_runners(FreshShell::Bash);
}

#[test]
fn fresh_zsh_f3_task_search_without_runners_stages_without_running() {
    exercise_f3_tasks_without_runners(FreshShell::Zsh);
}

#[test]
fn fresh_bash_alt_c_jumps_back_without_zoxide_and_restores_draft() {
    exercise_alt_c_without_zoxide_restores_draft(FreshShell::Bash);
}

#[test]
fn fresh_zsh_alt_c_jumps_back_without_zoxide_and_restores_draft() {
    exercise_alt_c_without_zoxide_restores_draft(FreshShell::Zsh);
}

#[test]
fn fresh_bash_tar_dash_shows_builtin_flag_completion() {
    exercise_tar_builtin_flag_completion(FreshShell::Bash);
}

#[test]
fn fresh_zsh_tar_dash_shows_builtin_flag_completion() {
    exercise_tar_builtin_flag_completion(FreshShell::Zsh);
}
