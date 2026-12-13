//! Exercise the real viewport with shell state, user Morrow and Starship.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::time::Duration;
use zdeck_e2e::Session;

const CONFIG: &str = ".config/zdeck/config.toml";
const WIDGET: &str = ".config/zdeck/widgets/demo.mr";
const T: Duration = Duration::from_secs(12);

fn script(body: &str) -> String {
    format!(
        r#"import zdeck
pub fn status(ctx: zdeck.StatusContext) -> zdeck.Segment {{
    zdeck.Segment(text: {body}, style: "accent", priority: 150)
}}
"#
    )
}

fn boot(shell: &str, config: &str, widget: &str) -> Session {
    let s = Session::builder()
        .size(112, 25)
        .arg("--shell")
        .arg(shell)
        .env(
            "SHELL",
            if shell == "bash" {
                "/bin/zsh"
            } else {
                "/bin/bash"
            },
        )
        .file(CONFIG, config)
        .file(WIDGET, script(widget))
        .file("project/.node-version", "20.15.0\n")
        .file("project/mise.toml", "[tasks.build]\nrun='echo hi'\n")
        .file("project/sub/a", "a")
        .cwd("project")
        .spawn()
        .unwrap();
    s.wait_for_prompt(T).unwrap();
    s
}

fn assert_placement(s: &Session, needle: &str, bottom: bool) {
    s.wait_until("status bar on requested side of editor", T, |s| {
        let rows = s.screen_rows();
        let Some(prompt) = rows.iter().rposition(|r| r.contains('❯')) else {
            return false;
        };
        if bottom {
            // The info panel, when open, sits between the draft and the bar.
            return rows
                .iter()
                .skip(prompt.saturating_add(1))
                .any(|row| row.contains(needle));
        }
        prompt
            .checked_sub(1)
            .and_then(|i| rows.get(i))
            .is_some_and(|row| row.contains(needle))
    })
    .unwrap();
}

#[test]
fn both_shells_show_real_shell_and_dynamic_morrow_in_the_lower_bar() {
    for shell in ["zsh", "bash"] {
        let s = boot(
            shell,
            r#"[statusbar]
position="both"
left=["shell","demo"]
center=["project"]
right=["languages","clock"]
separator=" | "
"#,
            r#""host-" + ctx.shell"#,
        );
        assert_placement(&s, &format!("{shell} | host-{shell}"), true);
        assert_placement(&s, "~/project", false);
        s.wait_for_screen_contains("20.15.0", T).unwrap();
        s.wait_for_screen_contains("mise", T).unwrap();
        s.send_bytes(b"echo draft").unwrap();
        s.wait_for_screen_contains("echo draft", T).unwrap();
        fs::write(s.home().join(WIDGET), "not a valid widget").unwrap();
        s.wait_for_screen_contains(&format!("host-{shell} !"), T)
            .unwrap();
        fs::write(s.home().join(WIDGET), script(r#""changed-" + ctx.shell"#)).unwrap();
        s.wait_for_screen_contains(&format!("changed-{shell}"), T)
            .unwrap();
        assert!(s.screen_text().contains("echo draft"));
        s.send_bytes(b"\x15cd sub\r").unwrap();
        s.wait_for_screen_contains("~/project/sub", T).unwrap();
        assert_placement(&s, &format!("changed-{shell}"), true);
        fs::remove_file(s.home().join(WIDGET)).unwrap();
        s.wait_for_screen_lacks(&format!("changed-{shell}"), T)
            .unwrap();
    }
}

#[test]
fn f2_placement_preview_reverts_and_saves_without_losing_config() {
    let s = boot(
        "zsh",
        "[statusbar]\nleft=['shell', 'demo'] # retain\n",
        r#""marker""#,
    );
    assert_placement(&s, "marker", false);
    s.send_bytes(b"echo keep\x1bOQ\t").unwrap();
    s.wait_for_screen_contains("bottom", T).unwrap();
    s.send_bytes(b"\x1b").unwrap();
    s.wait_for_screen_lacks("Themes", T).unwrap();
    assert_placement(&s, "marker", false);
    assert!(
        !fs::read_to_string(s.home().join(CONFIG))
            .unwrap()
            .contains("position")
    );
    s.send_bytes(b"\x1bOQ\t\r").unwrap();
    assert_placement(&s, "marker", true);
    assert!(s.screen_text().contains("echo keep"));
    s.wait_until("F2 saves only the requested keys", T, |s| {
        fs::read_to_string(s.home().join(CONFIG)).is_ok_and(|config| {
            config.contains("position = \"bottom\"") && config.contains("# retain")
        })
    })
    .unwrap();
    s.resize(40, 8).unwrap();
    s.wait_for_screen_contains("marker", T).unwrap();
    s.resize(112, 25).unwrap();
    assert_placement(&s, "marker", true);
}

#[test]
fn denied_data_is_empty_in_morrow_and_hidden_bar_keeps_risk_warning() {
    let s = boot(
        "bash",
        "[statusbar]\nposition='bottom'\nleft=['demo']\n",
        r#""data[" + ctx.kubernetes + ctx.cpu + ctx.memory + "]""#,
    );
    assert_placement(&s, "data[]", true);
    let s = boot(
        "bash",
        "[statusbar]\nposition='hidden'\nleft=['demo']\n",
        r#""hiddentext""#,
    );
    s.send_bytes(b"rm -rf /").unwrap();
    s.wait_for_screen_contains("DANGER", T).unwrap();
    s.send_bytes(b"\x15").unwrap();
    s.wait_for_screen_lacks("DANGER", T).unwrap();
    assert!(!s.screen_text().contains("hiddentext"));
}

#[test]
fn starship_requires_permission_and_cannot_inject_terminal_controls() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("starship");
    fs::write(
        &bin,
        r#"#!/bin/sh
echo "$@" >> "$HOME/invoked"
printf '\033]0;unsafe-title\007\033[31mcustom-prompt\033[0m\nextra-line\n'
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    for allow in [false, true] {
        let config = format!(
            "[statusbar]\nposition='bottom'\nleft=['starship','demo']\nallow_starship={allow}\n"
        );
        let s = Session::builder()
            .file(CONFIG, config)
            .file(WIDGET, script(r#""completed""#))
            .file(
                ".config/zdeck/widgets/starship.mr",
                script(r#""styled-" + ctx.starship"#),
            )
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .spawn()
            .unwrap();
        s.wait_for_screen_contains("completed", T).unwrap();
        assert_eq!(s.home().join("invoked").exists(), allow);
        if allow {
            assert_placement(&s, "styled-custom-prompt", true);
            s.resize(91, 23).unwrap();
            fs::remove_file(s.home().join(".config/zdeck/widgets/starship.mr")).unwrap();
            s.wait_for_screen_lacks("styled-custom-prompt", T).unwrap();
            assert_placement(&s, "custom-prompt", true);
            let args = fs::read_to_string(s.home().join("invoked")).unwrap();
            assert!(args.contains("prompt --status 0"), "{args}");
            assert_eq!(args.lines().count(), 1, "resize must reuse the prompt");
        }
        let raw = s.raw_output();
        let output = String::from_utf8_lossy(&raw);
        assert!(!output.contains("unsafe-title") && !output.contains("extra-line"));
    }
}

#[test]
fn stalled_starship_drops_out_and_the_draft_survives() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("starship");
    fs::write(
        &bin,
        "#!/bin/sh\ntouch \"$HOME/started\"\nsleep 30\necho too_late\n",
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let s = Session::builder()
        .file(
            CONFIG,
            "[statusbar]\nposition='bottom'\nleft=['starship','demo']\nallow_starship=true\n",
        )
        .file(WIDGET, script(r#""survivor""#))
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .spawn()
        .unwrap();
    s.wait_until("Starship started", T, |s| s.home().join("started").exists())
        .unwrap();
    s.send_bytes(b"keep_this_draft").unwrap();
    s.wait_for_screen_contains("keep_this_draft", T).unwrap();
    assert_placement(&s, "survivor", true);
    assert!(s.screen_text().contains("keep_this_draft"));
    assert!(!s.screen_text().contains("too_late"));
}
