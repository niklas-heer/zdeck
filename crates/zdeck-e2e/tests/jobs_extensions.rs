//! Exercise the background inspector and the command staging boundary on real shells.
use std::time::Duration;
use zdeck_e2e::{Session, zdeck_binary};

#[test]
fn extension_install_is_staged_and_never_accepted_for_the_user() {
    for shell in ["bash", "zsh"] {
        let timeout = Duration::from_secs(20);
        let s = Session::builder()
            .arg("--shell")
            .arg(shell)
            .size(145, 32)
            .spawn()
            .unwrap();
        s.wait_for_prompt(timeout).unwrap();
        let mark = s.raw_len();
        s.send_bytes(b"\x1bOSextensions\r").unwrap();
        s.wait_for_screen_contains("zdeck plugins install docker", timeout)
            .unwrap();
        s.send_bytes(b"\r").unwrap();
        s.wait_until("review installation", timeout, |s| {
            s.cursor_after("zdeck plugins install docker")
        })
        .unwrap();
        assert!(!s.raw_since(mark).windows(7).any(|w| w == b"\x1b]133;C"));
        assert!(!s.home().join(".config/zdeck/plugins/docker.mr").exists());
    }
}

#[test]
fn finished_jobs_notify_at_a_prompt_and_f4_prepares_logs() {
    let timeout = Duration::from_secs(20);
    let s = Session::builder()
        .arg("--shell")
        .arg("bash")
        .size(124, 32)
        .spawn()
        .unwrap();
    s.wait_for_prompt(timeout).unwrap();
    let run = |args: &[&str]| {
        let result = std::process::Command::new(zdeck_binary().unwrap())
            .env_clear()
            .env("HOME", s.home())
            .env("PATH", "/usr/bin:/bin")
            .current_dir(s.home())
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    run(&["jobs", "run", "--", "echo", "hello"]);
    run(&["jobs", "logs", "--follow", "1"]);
    s.send_line("true").unwrap();
    s.wait_for_screen_contains("job 1 finished", timeout)
        .unwrap();
    s.send_bytes(b"\x1bOSbackground jobs\r").unwrap();
    s.wait_for_screen_contains("zdeck jobs logs 1", timeout)
        .unwrap();
    s.send_bytes(b"\r").unwrap();
    s.wait_until("log command in editor", timeout, |s| {
        s.cursor_after("zdeck jobs logs 1")
    })
    .unwrap();
}
