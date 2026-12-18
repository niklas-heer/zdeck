//! Real-PTY scenarios for zdeck installed and extended through Homebrew.
//!
//! Homebrew puts its `bin` directory on `PATH` from a startup file, adds and removes
//! commands while sessions run, and deletes the versioned directory of a formula when
//! it upgrades. Every test uses a temporary home and a fake Homebrew prefix, and
//! starts from the small `PATH` a desktop launcher passes on. No test touches a real
//! Homebrew installation.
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
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use tempfile::TempDir;
use zdeck_e2e::{Session, SessionBuilder, zdeck_binary};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);
/// `PATH` of a terminal that no startup file has extended yet.
const LAUNCHER_PATH: &str = "/usr/bin:/bin";
/// `OSC 133;A`: zdeck marks the start of every prompt with it.
const PROMPT_MARK: &[u8] = b"\x1b]133;A";
/// Part of the message for a startup file that runs `zdeck` again.
const REFUSAL: &str = "startup file ran zdeck";

const CTRL_D: &[u8] = b"\x04";
const CTRL_E: &[u8] = b"\x05";
const CTRL_U: &[u8] = b"\x15";
const TAB: &[u8] = b"\t";
const ALT_O: &[u8] = b"\x1bo";

/// What `brew shellenv` adds, for a prefix in the home directory.
const SHELLENV: &str = "chmod +x \"$HOME\"/brew/bin/*
export PATH=\"$HOME/brew/bin:$PATH\"
";

/// A completer for `brewdemo` that records each run in `~/carapace.log`.
const FAKE_CARAPACE: &str = r#"#!/bin/sh
echo "$*" >> "$HOME/carapace.log"
if [ "$1" = --list ]; then
  echo '{"brewdemo":"demo completer"}'
  exit 0
fi
echo '{"version":"1","nospace":"","usage":"brewdemo <step>","values":[
  {"value":"pour-bottle","display":"pour-bottle","description":"Pour a bottled formula"},
  {"value":"relink-keg","display":"relink-keg","description":"Link a keg again"}]}'
"#;

const DO_NOTHING: &str = "#!/bin/sh\nexit 0\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shell {
    Bash,
    Zsh,
}

impl Shell {
    const BOTH: [Self; 2] = [Self::Zsh, Self::Bash];

    const fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
        }
    }

    /// Startup file of every interactive shell.
    const fn rc(self) -> &'static str {
        match self {
            Self::Bash => ".bashrc",
            Self::Zsh => ".zshrc",
        }
    }

    /// Startup file of login shells, where Homebrew asks for `brew shellenv`.
    const fn profile(self) -> &'static str {
        match self {
            Self::Bash => ".bash_profile",
            Self::Zsh => ".zprofile",
        }
    }

    /// The shell on the launcher's `PATH`.
    fn path(self) -> PathBuf {
        std::env::split_paths(LAUNCHER_PATH)
            .map(|dir| dir.join(self.name()))
            .find(|path| path.is_file())
            .unwrap_or_else(|| panic!("host is missing {}", self.name()))
    }
}

/// A `zdeck` session for `shell` that starts with the launcher's `PATH`.
fn launcher(shell: Shell) -> SessionBuilder {
    Session::builder()
        .env("PATH", LAUNCHER_PATH)
        .arg("--shell")
        .arg(shell.name())
}

/// An interactive `shell` started directly by a terminal, without zdeck.
///
/// `skip_global_compinit=1` stops Ubuntu's `/etc/zsh/zshrc` from asking about
/// insecure completion directories on CI runners; zdeck's own shim sets it too.
fn plain_shell(shell: Shell) -> SessionBuilder {
    let builder = Session::builder().arg("-i").env("PATH", LAUNCHER_PATH);
    match shell {
        Shell::Zsh => builder.file(".zshenv", "skip_global_compinit=1\n"),
        Shell::Bash => builder,
    }
}

/// Spawns `builder` and waits for the first idle prompt.
fn boot(builder: SessionBuilder) -> Session {
    let session = builder.spawn().unwrap();
    session.wait_for_prompt(T).unwrap();
    session
}

/// Runs `cmd` at the prompt and waits for the next idle prompt.
fn run(s: &Session, cmd: &str) {
    let mark = s.raw_len();
    s.send_line(cmd).unwrap();
    s.wait_for_raw_since(mark, PROMPT_MARK, T).unwrap();
    s.wait_for_prompt(T).unwrap();
}

/// Empties the prompt buffer.
fn clear(s: &Session) {
    s.send_bytes(CTRL_U).unwrap();
    s.wait_for_prompt(T).unwrap();
}

/// Types `line` until the screen shows `expected`, then clears the prompt.
///
/// External completers get 300 ms, which a busy machine can exceed, so the line is
/// typed again instead of waiting longer for an answer that was dropped.
fn wait_completion(s: &Session, line: &str, expected: &str) {
    for _ in 0..5 {
        s.send_bytes(line.as_bytes()).unwrap();
        s.send_bytes(TAB).unwrap();
        let shown = s.wait_for_screen_contains(expected, Duration::from_secs(3));
        clear(s);
        if shown.is_ok() {
            return;
        }
    }
    panic!("{line:?} never offered {expected:?}:\n{}", s.history_text());
}

/// Text of a file in the session's home, or nothing when it does not exist.
fn read_home(s: &Session, name: &str) -> String {
    fs::read_to_string(s.home().join(name)).unwrap_or_default()
}

#[test]
fn tools_added_by_a_login_startup_file_are_used() {
    for shell in Shell::BOTH {
        let s = boot(
            launcher(shell)
                .arg("--login")
                .file("brew/bin/carapace", FAKE_CARAPACE)
                .file("brew/bin/hx", DO_NOTHING)
                .file(shell.profile(), format!("{SHELLENV}export EDITOR=hx\n"))
                .file("proj/src/lib.rs", "pub fn answer() -> u32 { 42 }\n")
                .cwd("proj"),
        );
        // zdeck itself was started without the Homebrew directory on PATH.
        wait_completion(&s, "brewdemo ", "Pour a bottled formula");
        let log = read_home(&s, "carapace.log");
        assert!(log.contains("--list"), "{shell:?}: {log}");
        assert!(log.contains("brewdemo export brewdemo"), "{shell:?}: {log}");

        // The output editor is the one that only the startup file made available.
        run(&s, "printf 'error at src/lib.rs:42:7\\n' && false");
        s.send_bytes(ALT_O).unwrap();
        s.wait_for_screen_contains("src/lib.rs:42:7", T).unwrap();
        s.wait_for_screen_contains("Output", T).unwrap();
        s.send_bytes(CTRL_E).unwrap();
        s.wait_until("the editor command in the prompt", T, |s| {
            s.cursor_after("\u{276f} hx -- src/lib.rs:42:7")
        })
        .unwrap();
    }
}

/// Colors of the three command names in `echo ok && freshtool && nosuchcmd_qq `.
fn command_colors(s: &Session) -> [Option<vt100::Color>; 3] {
    let line = "echo ok && freshtool && nosuchcmd_qq ";
    if !s.cursor_after(line.trim_end()) {
        return [None; 3];
    }
    let (row, col) = s.cursor_position();
    let start = col - u16::try_from(line.len()).unwrap();
    ["echo", "freshtool", "nosuchcmd_qq"].map(|name| {
        let offset = u16::try_from(line.find(name).unwrap()).unwrap();
        s.fg_color_at(row, start + offset)
    })
}

#[test]
fn commands_installed_during_a_session_work_at_the_next_prompt() {
    for shell in Shell::BOTH {
        let s = boot(
            launcher(shell)
                .file(".config/zdeck/config.toml", "theme = \"tokyo-night\"\n")
                .file("brew/bin/keep", DO_NOTHING)
                .file("stage/freshtool", "#!/bin/sh\necho fresh_tool_ran\n")
                .file("stage/carapace", FAKE_CARAPACE)
                .file(shell.rc(), SHELLENV),
        );
        let line = b"echo ok && freshtool && nosuchcmd_qq ";
        s.send_bytes(line).unwrap();
        s.wait_until("freshtool to be unknown", T, |s| {
            let [known, fresh, unknown] = command_colors(s);
            known.is_some() && known != unknown && fresh == unknown
        })
        .unwrap();
        clear(&s);
        // Remembers that Carapace is missing.
        s.send_bytes(b"brewdemo ").unwrap();
        s.send_bytes(TAB).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        clear(&s);

        // `brew install` from inside the session.
        run(&s, "chmod +x ~/stage/* && cp ~/stage/* ~/brew/bin/");
        s.send_bytes(line).unwrap();
        s.wait_until("freshtool to be known", T, |s| {
            let [known, fresh, unknown] = command_colors(s);
            known.is_some() && known != unknown && fresh == known
        })
        .unwrap();
        clear(&s);

        s.send_bytes(b"freshto").unwrap();
        s.wait_for_screen_contains("freshtool", T).unwrap();
        s.send_bytes(TAB).unwrap();
        s.wait_for_screen_contains("accept", T).unwrap();
        s.send_bytes(b"\r").unwrap();
        s.wait_until("freshtool to be completed", T, |s| {
            s.cursor_after("\u{276f} freshtool")
        })
        .unwrap();
        clear(&s);
        run(&s, "freshtool");
        s.wait_for_history_contains("fresh_tool_ran", T).unwrap();
        wait_completion(&s, "brewdemo ", "Pour a bottled formula");
    }
}

/// A tool that records which program started it: `<parent> <path> <arguments>`.
const PLANTED_TOOL: &str = r#"#!/bin/sh
parent=$(cat "/proc/$PPID/comm" 2>/dev/null || ps -o comm= -p "$PPID")
echo "$parent $0 $*" >> "$HOME/planted.log"
"#;

#[test]
fn zdeck_never_runs_tools_planted_in_a_repository() {
    for shell in Shell::BOTH {
        let s = boot(
            launcher(shell)
                .file("repo/.git/HEAD", "ref: refs/heads/trunk\n")
                .file("repo/.git/config", "[core]\n\tbare = false\n")
                .file("repo/.git/objects/keep", "")
                .file("repo/.git/refs/heads/keep", "")
                .file("repo/bin/git", PLANTED_TOOL)
                .file("repo/bin/carapace", PLANTED_TOOL)
                .file("repo/src/main.rs", "fn main() {}\n")
                .file("brew/bin/carapace", FAKE_CARAPACE)
                .file(
                    shell.rc(),
                    format!(
                        "{SHELLENV}chmod +x \"$HOME\"/repo/bin/*\nexport PATH=\"$HOME/repo/bin:$PATH\"\n"
                    ),
                )
                .cwd("repo/src"),
        );
        // The safe Carapace further along PATH answers instead of the planted one.
        wait_completion(&s, "brewdemo ", "Pour a bottled formula");
        s.send_bytes(b"git checkout ").unwrap();
        std::thread::sleep(Duration::from_secs(1));
        clear(&s);
        run(&s, "true");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(read_home(&s, "planted.log"), "", "{shell:?}: while typing");

        // An explicit Tab also asks the shell's own completion functions, which run
        // the `git` that the user's PATH names, as they do without zdeck. Nothing
        // else may start a planted tool.
        s.send_bytes(b"git checkout ").unwrap();
        s.send_bytes(TAB).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        clear(&s);
        wait_completion(&s, "brewdemo ", "Pour a bottled formula");
        for line in read_home(&s, "planted.log").lines() {
            let parent = line.split(' ').next().unwrap_or_default();
            let parent = parent.rsplit('/').next().unwrap_or_default();
            assert_eq!(parent.trim_start_matches('-'), shell.name(), "{line}");
            assert!(line.contains("/repo/bin/git "), "{shell:?}: {line}");
        }

        // The planted tools do work, so the empty log above means something.
        run(&s, "git typed-by-the-user");
        assert!(
            read_home(&s, "planted.log").contains("repo/bin/git typed-by-the-user"),
            "{shell:?}"
        );
    }
}

/// A Homebrew prefix with zdeck 1.1.1 installed and linked.
struct Homebrew {
    prefix: TempDir,
}

impl Homebrew {
    fn new() -> Self {
        let homebrew = Self {
            prefix: tempfile::Builder::new()
                .prefix("zdeck-brew-")
                .tempdir()
                .unwrap(),
        };
        homebrew.install("1.1.1");
        homebrew
    }

    fn link(&self) -> PathBuf {
        self.prefix.path().join("bin/zdeck")
    }

    fn keg(&self, version: &str) -> PathBuf {
        self.prefix.path().join("Cellar/zdeck").join(version)
    }

    /// Installs the binary under test as `version` and moves the links to it.
    fn install(&self, version: &str) {
        let target = self.keg(version).join("bin/zdeck");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        let binary = zdeck_binary().unwrap();
        if fs::hard_link(&binary, &target).is_err() {
            fs::copy(&binary, &target).unwrap();
        }
        for (link, to) in [
            ("bin/zdeck", format!("../Cellar/zdeck/{version}/bin/zdeck")),
            ("opt/zdeck", format!("../Cellar/zdeck/{version}")),
        ] {
            let link = self.prefix.path().join(link);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            let _ = fs::remove_file(&link);
            symlink(to, &link).unwrap();
        }
    }

    /// `brew upgrade`: installs `new` and deletes `old`.
    fn upgrade(&self, old: &str, new: &str) {
        self.install(new);
        fs::remove_dir_all(self.keg(old)).unwrap();
    }

    fn path_env(&self) -> String {
        format!(
            "{}:{LAUNCHER_PATH}",
            self.prefix.path().join("bin").display()
        )
    }
}

/// `zdeck doctor --shell <shell>` for a home directory.
fn doctor(homebrew: &Homebrew, shell: Shell, home: &Path) -> String {
    let output = Command::new(homebrew.link())
        .args(["doctor", "--shell", shell.name()])
        .env_clear()
        .env("HOME", home)
        .env("PATH", homebrew.path_env())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn daily_startup_survives_a_homebrew_upgrade() {
    for shell in Shell::BOTH {
        let homebrew = Homebrew::new();
        let mut setup = Session::builder()
            .arg("daily")
            .arg("--shell")
            .arg(shell.name())
            .env("PATH", homebrew.path_env())
            .spawn_binary(&homebrew.link())
            .unwrap();
        setup.wait_for_screen_contains("[y/N]", T).unwrap();
        setup.send_line("y").unwrap();
        assert_eq!(setup.wait_exit(T).unwrap(), 0, "{}", setup.history_text());
        let rc = read_home(&setup, shell.rc());
        let pinned = format!("__zdeck_bin='{}'", homebrew.link().display());
        assert!(rc.contains(&pinned), "{shell:?}: {rc}");
        assert!(!rc.contains("Cellar"), "{shell:?}: {rc}");

        homebrew.upgrade("1.1.1", "1.2.0");
        let report = doctor(&homebrew, shell, setup.home());
        assert!(!report.contains("no longer exists"), "{report}");

        // A new terminal runs the shell, and its startup block opens zdeck.
        let mut terminal = plain_shell(shell)
            .file(shell.rc(), rc.as_str())
            .spawn_binary(&shell.path())
            .unwrap();
        terminal.wait_for_prompt(T).unwrap();
        run(&terminal, "echo \"daily:$ZDECK_DAILY_ACTIVE\"");
        terminal.wait_for_history_contains("daily:1", T).unwrap();
        terminal.send_bytes(CTRL_D).unwrap();
        assert_eq!(terminal.wait_exit(T).unwrap(), 0);

        // A block that an older version pinned to the deleted directory.
        let keg_bin = homebrew.keg("1.1.1").join("bin/zdeck");
        let stale = rc.replace(
            &homebrew.link().display().to_string(),
            &keg_bin.display().to_string(),
        );
        fs::write(setup.home().join(shell.rc()), stale).unwrap();
        let report = doctor(&homebrew, shell, setup.home());
        let row = report
            .lines()
            .find(|line| line.contains("no longer exists"))
            .unwrap_or_else(|| panic!("{shell:?}: {report}"));
        assert!(row.contains("warn"), "{row}");
        assert!(row.contains(&keg_bin.display().to_string()), "{row}");
        assert!(row.contains("zdeck daily enable"), "{row}");
    }
}

/// How often the refusal was printed.
fn refusals(s: &Session) -> usize {
    String::from_utf8_lossy(&s.raw_output())
        .matches(REFUSAL)
        .count()
}

#[test]
fn a_startup_file_that_runs_zdeck_does_not_start_session_after_session() {
    let zdeck = zdeck_binary().unwrap().display().to_string();
    for shell in Shell::BOTH {
        let mut s = boot(launcher(shell).file(shell.rc(), format!("'{zdeck}'\n")));
        assert_eq!(refusals(&s), 1, "{}", s.history_text());

        // Reports work once the shell has started, and so does a session on purpose.
        run(
            &s,
            &format!(
                "'{zdeck}' doctor --shell {} > doctor.txt && echo doctor_ok",
                shell.name()
            ),
        );
        s.wait_for_history_contains("doctor_ok", T).unwrap();
        assert!(read_home(&s, "doctor.txt").contains("zdeck doctor"));
        run(&s, &format!("'{zdeck}' --shell {}", shell.name()));
        assert_eq!(refusals(&s), 2, "{}", s.history_text());
        run(&s, "echo \"nested:${ZDECK_BOOTSTRAP_GUARD:-unset}\"");
        s.wait_for_history_contains("nested:unset", T).unwrap();
        run(&s, "exit");
        s.send_bytes(CTRL_D).unwrap();
        assert_eq!(s.wait_exit(T).unwrap(), 0, "{}", s.history_text());
    }
}

#[test]
fn a_plain_shell_whose_startup_file_runs_zdeck_opens_one_session() {
    let zdeck = zdeck_binary().unwrap().display().to_string();
    for shell in Shell::BOTH {
        let mut s = plain_shell(shell)
            .file(
                shell.rc(),
                format!("'{zdeck}' --shell {}\nexit 0\n", shell.name()),
            )
            .spawn_binary(&shell.path())
            .unwrap();
        // The hosted shell reads the same file, is refused, and then exits.
        assert_eq!(s.wait_exit(T).unwrap(), 0, "{}", s.history_text());
        assert_eq!(refusals(&s), 1, "{}", s.history_text());
    }
}

#[test]
fn zlogin_that_runs_zdeck_login_does_not_recurse() {
    let zdeck = zdeck_binary().unwrap().display().to_string();
    let mut s = boot(
        launcher(Shell::Zsh)
            .arg("--login")
            .file(".zlogin", format!("'{zdeck}' --login\n")),
    );
    assert_eq!(refusals(&s), 1, "{}", s.history_text());
    run(&s, "echo \"guard:${ZDECK_BOOTSTRAP_GUARD:-unset}\"");
    s.wait_for_history_contains("guard:unset", T).unwrap();
    s.send_bytes(CTRL_D).unwrap();
    assert_eq!(s.wait_exit(T).unwrap(), 0, "{}", s.history_text());
}
