//! Real-PTY scenarios for package names after a package manager command.
//!
//! One test reads the host's real `pacman` databases. The others use a fake Homebrew
//! prefix and fake AUR helpers that record every call, so they also show that a
//! keystroke never starts a package manager beyond the local listing. No test submits
//! a package manager command, and no test uses the network.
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
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::Duration;

use tempfile::TempDir;
use zdeck_e2e::{DEFAULT_PROMPT_SUFFIX, Session};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);
/// Long enough for a late answer or a wrong edit to show up.
const SETTLE: Duration = Duration::from_millis(250);
/// `OSC 133;C`: zdeck marks the start of command output with it.
const EXEC_MARK: &[u8] = b"\x1b]133;C";
/// Where the shells and core utilities live.
const SYSTEM_PATH: &str = "/usr/bin:/bin";
const SHELLS: [&str; 2] = ["zsh", "bash"];

const CTRL_U: &[u8] = b"\x15";
const ENTER: &[u8] = b"\r";
const TAB: &[u8] = b"\t";

/// Files below a temporary directory, with commands in `bin`.
struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("zdeck-packages-")
            .tempdir()
            .unwrap();
        Self { dir }
    }

    fn path(&self, path: &str) -> String {
        self.dir.path().join(path).to_str().unwrap().to_owned()
    }

    fn file(&self, path: &str, content: &str) {
        let path = self.dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn dirs(&self, paths: &[&str]) {
        for path in paths {
            fs::create_dir_all(self.dir.path().join(path)).unwrap();
        }
    }

    /// Installs a command that records its arguments, then runs `body`.
    fn command(&self, name: &str, body: &str) {
        let path = format!("bin/{name}");
        let log = self.path("log");
        self.file(
            &path,
            &format!("#!/bin/sh\necho \"{name} $*\" >> '{log}'\n{body}\n"),
        );
        fs::set_permissions(self.path(&path), fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Commands run so far, without repeats.
    fn calls(&self) -> Vec<String> {
        let mut calls: Vec<String> = fs::read_to_string(self.path("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        calls.sort_unstable();
        calls.dedup();
        calls
    }

    /// Starts `shell` with this fixture's commands first on `PATH`, in a directory
    /// that contains `files`.
    fn boot(&self, shell: &str, env: &[(&str, String)], files: &[&str]) -> Session {
        let mut builder = Session::builder()
            .arg("--shell")
            .arg(shell)
            .env("PATH", format!("{}:{SYSTEM_PATH}", self.path("bin")))
            .cwd("work");
        for (name, value) in env {
            builder = builder.env(*name, value);
        }
        for file in files {
            builder = builder.file(format!("work/{file}"), "");
        }
        let session = builder.spawn().unwrap();
        session.wait_for_prompt(T).unwrap();
        session
    }
}

fn type_text(s: &Session, text: &str) {
    s.send_bytes(text.as_bytes()).unwrap();
}

/// Empties the prompt buffer.
fn clear(s: &Session) {
    s.send_bytes(CTRL_U).unwrap();
    s.wait_for_prompt(T).unwrap();
}

/// The menu below the prompt row, without the info panel to its right.
fn menu_text(s: &Session) -> String {
    let (row, _) = s.cursor_position();
    s.screen_rows()
        .iter()
        .skip(usize::from(row) + 1)
        .map(|line| {
            ["╮ ╭", "│ │", "╯ ╰"]
                .iter()
                .find_map(|gap| line.split_once(gap))
                .map_or(line.as_str(), |(menu, _)| menu)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Waits until the menu shows `name`, then checks that none of `others` appear.
fn wait_menu(s: &Session, name: &str, others: &[&str]) {
    s.wait_until(&format!("the menu to offer {name:?}"), T, |s| {
        menu_text(s).contains(name)
    })
    .unwrap();
    assert_menu_lacks(s, others);
}

fn assert_menu_lacks(s: &Session, others: &[&str]) {
    std::thread::sleep(SETTLE);
    let menu = menu_text(s);
    for other in others {
        assert!(!menu.contains(other), "menu offers {other:?}:\n{menu}");
    }
}

fn has_buffer(s: &Session, line: &str) -> bool {
    s.cursor_after(&format!("{DEFAULT_PROMPT_SUFFIX}{line}"))
}

fn wait_buffer(s: &Session, line: &str) {
    s.wait_until(&format!("the buffer {line:?}"), T, |s| has_buffer(s, line))
        .unwrap();
}

/// Asserts that the buffer still reads `line` once everything settled.
fn assert_buffer_stays(s: &Session, line: &str) {
    std::thread::sleep(SETTLE);
    assert!(has_buffer(s, line), "{line:?}:\n{}", s.history_text());
}

/// Types `line`, waits for `name` and not `others`, and completes it with Tab.
fn complete(s: &Session, line: &str, name: &str, others: &[&str]) {
    type_text(s, line);
    wait_menu(s, name, others);
    s.send_bytes(TAB).unwrap();
    let (command, _) = line.rsplit_once(' ').unwrap();
    wait_buffer(s, &format!("{command} {name}"));
}

/// Fails if any command was submitted during the session.
fn assert_nothing_ran(s: &Session) {
    let raw = s.raw_output();
    assert!(
        !raw.windows(EXEC_MARK.len()).any(|part| part == EXEC_MARK),
        "a command ran:\n{}",
        s.history_text()
    );
}

#[test]
fn real_pacman_packages_beat_files_in_the_directory() {
    if !Path::new("/var/lib/pacman/sync").exists() {
        return;
    }
    for shell in SHELLS {
        let fixture = Fixture::new();
        // Nothing below should submit the line. If it ever does, this is what runs.
        fixture.command("sudo", "exit 1");
        let s = fixture.boot(shell, &[], &["ripgrep-notes.txt"]);
        type_text(&s, "sudo pacman -S ripgr");
        wait_menu(&s, "ripgrep", &["ripgrep-notes.txt"]);

        // Tab completes what all matches share, or highlights the best one.
        s.send_bytes(TAB).unwrap();
        s.wait_until("ripgrep to be completed or highlighted", T, |s| {
            has_buffer(s, "sudo pacman -S ripgrep") || menu_text(s).contains("accept")
        })
        .unwrap();
        if !has_buffer(&s, "sudo pacman -S ripgrep") {
            s.send_bytes(ENTER).unwrap();
        }
        wait_buffer(&s, "sudo pacman -S ripgrep");
        assert_menu_lacks(&s, &["ripgrep-notes.txt"]);
        assert_nothing_ran(&s);
        assert_eq!(fixture.calls(), Vec::<String>::new(), "{shell}");
    }
}

/// A Homebrew prefix with name lists, two installed packages, and a third-party tap.
fn homebrew() -> Fixture {
    let fixture = Fixture::new();
    fixture.command("brew", "exit 1");
    fixture.file(
        "cache/api/formula_names.txt",
        "fd\nffmpeg\nfirefoxpwa\nripgrep\nwget\n",
    );
    fixture.file("cache/api/cask_names.txt", "firefox\nghostty\n");
    fixture.dirs(&["Cellar/fd/10.2.0", "Caskroom/ghostty/1.0"]);
    fixture.file(
        "Library/Taps/niklas-heer/homebrew-tap/Formula/zdeck.rb",
        "class Zdeck < Formula\nend\n",
    );
    fixture
}

#[test]
fn homebrew_packages_complete_without_running_brew() {
    for shell in SHELLS {
        let fixture = homebrew();
        let env = [
            ("HOMEBREW_PREFIX", fixture.path("")),
            ("HOMEBREW_CACHE", fixture.path("cache")),
        ];
        let files = ["ripgrep.txt", "firefox.txt", "zdeck.txt", "fd.txt"];
        let s = fixture.boot(shell, &env, &files);

        complete(&s, "brew install rip", "ripgrep", &["ripgrep.txt"]);
        // A package on the line is not offered again.
        s.send_bytes(TAB).unwrap();
        wait_menu(&s, "wget", &["ripgrep", ".txt"]);
        clear(&s);

        complete(
            &s,
            "brew install zdec",
            "niklas-heer/tap/zdeck",
            &["zdeck.txt"],
        );
        clear(&s);
        complete(
            &s,
            "brew install --cask fir",
            "firefox",
            &["firefoxpwa", "firefox.txt"],
        );
        clear(&s);
        complete(&s, "brew uninstall f", "fd", &["ffmpeg", "fire", "fd.txt"]);
        clear(&s);
        complete(&s, "brew untap nik", "niklas-heer/tap", &["zdeck"]);
        clear(&s);

        assert_nothing_ran(&s);
        assert_eq!(fixture.calls(), Vec::<String>::new(), "{shell}");
    }
}

/// `yay`, `pacman`, and `omarchy`, with AUR names that `yay` cached earlier.
fn aur() -> Fixture {
    let fixture = Fixture::new();
    fixture.command("yay", "exit 1");
    fixture.command("omarchy", "exit 1");
    fixture.command(
        "pacman",
        "case \"$*\" in\n\
         -Sl) echo 'extra ripgrep 14.1.1-1';;\n\
         -Q) exit 0;;\n\
         *) exit 1;;\n\
         esac",
    );
    let mut cache = String::from("visual-studio-code-bin\tAUR\n");
    // The 64 rows of one answer all start with `pkg-a`, but not all matches do.
    for index in 0..70 {
        writeln!(cache, "pkg-a{index:02}\tAUR").unwrap();
    }
    for index in 50..70 {
        writeln!(cache, "pkg-b{index:02}\tAUR").unwrap();
    }
    fixture.file("cache/yay/completion.cache", &cache);
    fixture
}

#[test]
fn aur_names_complete_from_the_cache_of_yay() {
    for shell in SHELLS {
        let fixture = aur();
        let env = [("XDG_CACHE_HOME", fixture.path("cache"))];
        let s = fixture.boot(shell, &env, &["visual-notes.txt"]);
        complete(
            &s,
            "omarchy pkg aur add vis",
            "visual-studio-code-bin",
            &["visual-notes.txt"],
        );
        assert_nothing_ran(&s);
        // Reading the AUR names lists the local repositories (and `pacman -Q`
        // when `/var/lib/pacman/local` is absent on non-Arch hosts), nothing else.
        let calls = fixture.calls();
        assert!(
            calls.iter().any(|call| call == "pacman -Sl"),
            "{shell}: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .all(|call| call == "pacman -Sl" || call == "pacman -Q"),
            "{shell}: {calls:?}"
        );
    }
}

#[test]
fn tab_never_guesses_from_a_shortened_list() {
    for shell in SHELLS {
        let fixture = aur();
        let env = [("XDG_CACHE_HOME", fixture.path("cache"))];
        let s = fixture.boot(shell, &env, &[]);

        // The rows shown share `pkg-a`, which would hide every `pkg-b` match.
        type_text(&s, "yay -S pkg-");
        wait_menu(&s, "pkg-a00", &["pkg-b"]);
        s.send_bytes(TAB).unwrap();
        s.wait_until("a highlighted row", T, |s| menu_text(s).contains("accept"))
            .unwrap();
        assert_buffer_stays(&s, "yay -S pkg-");
        clear(&s);

        // Typing on leaves one of the rows shown before. Tab arrives ahead of the
        // catalog's answer, which knows a second match.
        type_text(&s, "yay -S pkg-");
        wait_menu(&s, "pkg-a00", &["pkg-b"]);
        type_text(&s, "63\t");
        assert_buffer_stays(&s, "yay -S pkg-63");
        wait_menu(&s, "pkg-b63", &[]);
        assert!(menu_text(&s).contains("pkg-a63"));
        clear(&s);

        // A complete answer with one match is safe to insert.
        complete(&s, "yay -S pkg-b63", "pkg-b63", &["pkg-a"]);
        clear(&s);
        complete(&s, "yay -S pkgb63", "pkg-b63", &["pkg-a"]);
        assert_nothing_ran(&s);
        let calls = fixture.calls();
        assert!(
            calls.iter().any(|call| call == "pacman -Sl"),
            "{shell}: {calls:?}"
        );
        assert!(
            calls
                .iter()
                .all(|call| call == "pacman -Sl" || call == "pacman -Q"),
            "{shell}: {calls:?}"
        );
    }
}
