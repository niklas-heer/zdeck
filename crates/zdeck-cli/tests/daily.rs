//! Tests for `zdeck daily` startup integration. Every test uses a temporary
//! home directory; no real rc file is ever touched.

#![allow(clippy::expect_used, clippy::unwrap_used)]

#[allow(dead_code)]
#[path = "../src/daily.rs"]
mod daily;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use daily::{BlockState, DailyEnv, FindingKind};
use zdeck_shell::ShellKind;

fn env(home: &Path) -> DailyEnv {
    DailyEnv {
        home: home.to_path_buf(),
        zdotdir: None,
        config_dir: home.join(".config/zdeck"),
        zdeck_bin: home.join("bin/zdeck"),
    }
}

const USER_RC: &str = "# my settings\nexport EDITOR=vim  # keep this comment\nalias ll='ls -l'";

#[test]
fn enable_then_disable_restores_user_file_byte_for_byte() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path());
    let rc = home.path().join(".bashrc");
    fs::write(&rc, USER_RC).unwrap();

    let change = daily::enable(&env, ShellKind::Bash).unwrap();
    assert!(change.changed);
    assert_eq!(fs::read_to_string(change.backup.unwrap()).unwrap(), USER_RC);
    let enabled = fs::read_to_string(&rc).unwrap();
    assert!(enabled.starts_with(USER_RC));
    assert_eq!(daily::block_state(&enabled), BlockState::Present);

    // Idempotent: a second enable changes nothing and writes no backup.
    let again = daily::enable(&env, ShellKind::Bash).unwrap();
    assert!(!again.changed && again.backup.is_none());

    daily::disable(&env, ShellKind::Bash).unwrap();
    assert_eq!(fs::read_to_string(&rc).unwrap(), USER_RC);
    assert_eq!(daily::backups(&rc).len(), 2);
}

#[test]
fn block_is_replaced_in_place_and_text_after_it_survives() {
    let block = daily::render_block(ShellKind::Zsh, Path::new("/old/zdeck"), Path::new("/off"));
    let text = format!("before\n\n{block}after\n");
    let fresh = daily::render_block(ShellKind::Zsh, Path::new("/new/zdeck"), Path::new("/off"));
    let updated = daily::insert_block(&text, &fresh).unwrap();
    assert_eq!(updated, format!("before\n\n{fresh}after\n"));
    assert_eq!(daily::remove_block(&updated).unwrap(), "before\n\nafter\n");
}

#[test]
fn malformed_markers_are_never_edited() {
    let text = format!("x\n{}\ny\n", daily::BEGIN_MARKER);
    assert_eq!(daily::block_state(&text), BlockState::Malformed);
    assert!(daily::insert_block(&text, "b").is_err());
    assert!(daily::remove_block(&text).is_err());
    let doubled = format!(
        "{0}\n{1}\n{0}\n{1}\n",
        daily::BEGIN_MARKER,
        daily::END_MARKER
    );
    assert_eq!(daily::block_state(&doubled), BlockState::Malformed);

    let home = tempfile::tempdir().unwrap();
    let rc = home.path().join(".bashrc");
    fs::write(&rc, &text).unwrap();
    assert!(daily::enable(&env(home.path()), ShellKind::Bash).is_err());
    assert_eq!(fs::read_to_string(&rc).unwrap(), text);
}

#[test]
fn zsh_uses_zdotdir_and_symlinked_rc_edits_target() {
    let home = tempfile::tempdir().unwrap();
    let mut env = env(home.path());
    let dots = home.path().join("dotfiles");
    fs::create_dir_all(&dots).unwrap();
    let zdot = home.path().join("zsh");
    fs::create_dir_all(&zdot).unwrap();
    fs::write(dots.join("zshrc"), "setopt autocd\n").unwrap();
    std::os::unix::fs::symlink(dots.join("zshrc"), zdot.join(".zshrc")).unwrap();
    env.zdotdir = Some(zdot.clone());

    daily::enable(&env, ShellKind::Zsh).unwrap();
    assert!(
        fs::symlink_metadata(zdot.join(".zshrc"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let target = fs::read_to_string(dots.join("zshrc")).unwrap();
    assert!(target.starts_with("setopt autocd\n") && target.contains("--daily-start zsh"));
    assert!(!home.path().join(".zshrc").exists());
}

#[test]
fn restore_puts_back_newest_backup() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path());
    let rc = home.path().join(".bashrc");
    assert!(daily::restore(&env, ShellKind::Bash).is_err());
    fs::write(&rc, USER_RC).unwrap();
    daily::enable(&env, ShellKind::Bash).unwrap();
    daily::restore(&env, ShellKind::Bash).unwrap();
    assert_eq!(fs::read_to_string(&rc).unwrap(), USER_RC);
}

#[test]
fn pause_and_resume_toggle_marker_and_status() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path());
    daily::enable(&env, ShellKind::Bash).unwrap();
    daily::pause(&env).unwrap();
    assert!(daily::status_text(&env, ShellKind::Bash).contains("paused"));
    daily::resume(&env).unwrap();
    daily::resume(&env).unwrap();
    assert!(daily::status_text(&env, ShellKind::Bash).contains("state:    enabled\n"));
}

#[test]
fn scan_finds_frameworks_and_conflicts_outside_block() {
    let block = daily::render_block(ShellKind::Zsh, Path::new("/z"), Path::new("/off"));
    let text = format!(
        "source ~/.p10k-instant-prompt.zsh\n# exec tmux\nsource $ZSH/oh-my-zsh.sh\nexec zdeck\n{block}"
    );
    let findings = daily::scan_rc(ShellKind::Zsh, &text);
    let names: Vec<_> = findings.iter().map(|f| (f.name, f.kind, f.line)).collect();
    assert_eq!(
        names,
        vec![
            ("p10k instant prompt", FindingKind::Conflict, 1),
            ("oh-my-zsh", FindingKind::Framework, 3),
            ("manual zdeck start", FindingKind::Conflict, 4),
        ]
    );
    assert!(
        daily::scan_rc(ShellKind::Bash, "source ~/.local/share/blesh/ble.sh\n")
            .iter()
            .any(|f| f.name == "ble.sh")
    );
    assert_eq!(
        daily::scan_rc(ShellKind::Bash, "source ~/oh-my-zsh.sh\n"),
        Vec::new()
    );
}

#[test]
fn parse_args_accepts_commands_and_shell() {
    let args = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let parsed = daily::parse_args(&args(&["enable", "--shell", "zsh"])).unwrap();
    assert_eq!(parsed.command.as_deref(), Some("enable"));
    assert_eq!(parsed.shell, Some(ShellKind::Zsh));
    assert_eq!(
        daily::parse_args(&args(&["--shell=bash"])).unwrap().command,
        None
    );
    assert!(daily::parse_args(&args(&["--shell", "fish"])).is_err());
    assert!(daily::parse_args(&args(&["enable", "disable"])).is_err());
    assert!(daily::parse_args(&args(&["--shell"])).is_err());
}

#[test]
fn guided_flow_asks_before_writing() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path());
    let rc = home.path().join(".bashrc");

    let mut out = Vec::new();
    daily::guided(&env, ShellKind::Bash, false, &mut &b"y\n"[..], &mut out).unwrap();
    assert!(
        String::from_utf8(out)
            .unwrap()
            .contains("nothing was changed")
    );
    assert!(!rc.exists());

    let mut out = Vec::new();
    daily::guided(&env, ShellKind::Bash, true, &mut &b"n\n"[..], &mut out).unwrap();
    assert!(!rc.exists());

    let mut out = Vec::new();
    daily::guided(&env, ShellKind::Bash, true, &mut &b"y\n"[..], &mut out).unwrap();
    let shown = String::from_utf8(out).unwrap();
    assert!(shown.contains(daily::BEGIN_MARKER) && shown.contains("added the startup block"));
    assert_eq!(
        daily::block_state(&fs::read_to_string(&rc).unwrap()),
        BlockState::Present
    );

    let mut out = Vec::new();
    daily::guided(&env, ShellKind::Bash, true, &mut &b"y\n"[..], &mut out).unwrap();
    assert_eq!(
        daily::block_state(&fs::read_to_string(&rc).unwrap()),
        BlockState::Absent
    );
}

/// Writes a fake `zdeck` that records each start and exits with `code`.
fn fake_zdeck(home: &Path, code: i32) -> PathBuf {
    let bin = home.join("bin/zdeck");
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    let log = home.join("started");
    fs::write(
        &bin,
        format!(
            "#!/bin/sh\necho \"$ZDECK_DAILY_ACTIVE $*\" >> '{}'\nexit {code}\n",
            log.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    log
}

/// Runs an interactive shell under a pseudo-terminal via `script(1)`.
fn run_in_pty(home: &Path, shell: &str, extra_env: &[(&str, &str)]) -> Option<String> {
    let has = |prog: &str| {
        Command::new("sh")
            .args(["-c", &format!("command -v {prog}")])
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if !has("script") || !has(shell) {
        return None;
    }
    let inner = match shell {
        "bash" => "bash -i -c 'echo PLAIN'",
        _ => "zsh -i -c 'echo PLAIN'",
    };
    let mut cmd = Command::new("script");
    if cfg!(target_os = "macos") {
        cmd.args(["-q", "/dev/null", "/bin/sh", "-c", inner]);
    } else {
        cmd.args(["-qec", inner, "/dev/null"]);
    }
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "xterm-256color");
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    let output = cmd.output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[test]
fn startup_block_guards_run_in_real_shells() {
    for shell in ["bash", "zsh"] {
        let home = tempfile::tempdir().unwrap();
        let kind = if shell == "bash" {
            ShellKind::Bash
        } else {
            ShellKind::Zsh
        };
        let env = env(home.path());
        let log = fake_zdeck(home.path(), 0);
        daily::enable(&env, kind).unwrap();
        let rc = env.rc(kind);

        // Non-interactive / no TTY: never starts.
        let status = Command::new(shell)
            .args(["-c", &format!(". '{}'; echo ok", rc.display())])
            .env("HOME", home.path())
            .output();
        if status.is_err() {
            continue;
        }
        assert!(!log.exists(), "{shell}: started without a terminal");

        let Some(_) = run_in_pty(home.path(), shell, &[]) else {
            continue;
        };
        let started = fs::read_to_string(&log).unwrap_or_default();
        assert_eq!(
            started.trim(),
            format!("1 --daily-start {shell}"),
            "{shell}"
        );

        for guard in [
            ("SSH_CONNECTION", "1 2 3 4"),
            ("ZDECK_DAILY", "0"),
            ("ZDECK_DAILY_ACTIVE", "1"),
            ("TERM", "dumb"),
        ] {
            fs::remove_file(&log).ok();
            let out = run_in_pty(home.path(), shell, &[guard]).unwrap();
            assert!(!log.exists(), "{shell}: {guard:?} should skip zdeck");
            assert!(out.contains("PLAIN"), "{shell}: {out}");
        }

        daily::pause(&env).unwrap();
        let out = run_in_pty(home.path(), shell, &[]).unwrap();
        assert!(!log.exists() && out.contains("PLAIN"), "{shell}: paused");
        daily::resume(&env).unwrap();

        // A failing zdeck leaves the user in the plain shell with a hint.
        fake_zdeck(home.path(), 3);
        let out = run_in_pty(home.path(), shell, &[]).unwrap();
        assert!(
            out.contains("status 3") && out.contains("PLAIN"),
            "{shell}: {out}"
        );
    }
}

#[test]
fn startup_refuses_dangling_links_and_noninteractive_restore() {
    let home = tempfile::tempdir().unwrap();
    let env = env(home.path());
    let rc = env.rc(ShellKind::Bash);
    std::os::unix::fs::symlink(home.path().join("missing"), &rc).unwrap();
    assert!(daily::enable(&env, ShellKind::Bash).is_err());
    assert!(rc.is_symlink());
    fs::remove_file(&rc).unwrap();
    fs::write(&rc, USER_RC).unwrap();
    let backup = daily::enable(&env, ShellKind::Bash)
        .unwrap()
        .backup
        .unwrap();
    assert_eq!(
        fs::metadata(backup).unwrap().permissions().mode() & 0o777,
        0o600
    );
    fs::write(&rc, "# later edit").unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_zdeck"));
    cmd.env_clear()
        .env("HOME", home.path())
        .args(["daily", "restore", "--shell", "bash"]);
    let refused = cmd.output().unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--yes"));
    assert_eq!(fs::read_to_string(&rc).unwrap(), "# later edit");
    assert!(cmd.arg("--yes").output().unwrap().status.success());
    assert_eq!(fs::read_to_string(&rc).unwrap(), USER_RC);
}
