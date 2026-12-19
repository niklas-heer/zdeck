//! Real-PTY scenarios for commands zdeck learns from their own `--help` output,
//! and for commands that appear on `PATH` while a prompt is open.
//!
//! The fake CLI below cannot log its calls to a file, because the sandbox blocks
//! every write outside the probe's own temporary directory. It echoes its
//! arguments into the help text instead, so the menu shows how it was called.
//!
//! Discovery tests skip themselves, with a message, on a host where the probe
//! sandbox is unavailable, because zdeck then refuses every probe.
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
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use tempfile::TempDir;
use zdeck_core::info::parse_help;
use zdeck_e2e::{DEFAULT_PROMPT_SUFFIX, Session, zdeck_binary};
use zdeck_providers::discovery::{HELP_PROBE_ARG, SandboxStatus, sandbox_status};

/// Deadline for anything that should happen promptly.
const T: Duration = Duration::from_secs(15);
/// Long enough for a late probe or a wrong menu to show up.
const SETTLE: Duration = Duration::from_millis(600);
/// Where the shells and core utilities live.
const SYSTEM_PATH: &str = "/usr/bin:/bin";

const CTRL_U: &[u8] = b"\x15";

/// A clap-style CLI. `@MARKER@` is replaced by a file path: once that file
/// exists, the CLI lists a different subcommand, which shows whether zdeck ran
/// it again. Every description that matters quotes the arguments it got.
const FAKE_CLI: &str = r#"#!/bin/sh
if [ "$1" = help ]; then
  printf 'Usage: fakecli help\n\nOptions:\n      --ran-help-subcommand  Must never be probed\n'
  exit 0
fi
if [ "$1" = deploy-app ]; then
  cat <<EOF
Deploy the app

Usage: fakecli deploy-app [OPTIONS]

Options:
      --dry-run      Plan only, called as [$*]
  -h, --help         Print help
EOF
  exit 0
fi
if [ -e '@MARKER@' ]; then first=probed-again; else first=deploy-app; fi
cat <<EOF
Fake CLI for zdeck tests

Usage: fakecli [OPTIONS] <COMMAND>

Commands:
  $first  Deploy, called as [$*]
  inspect-db  Inspect the database
  help        Print this message or the help of the given subcommand(s)

Options:
  -v, --verbose       Print more detail
      --color <WHEN>  When to use colors [default: auto]
  -h, --help          Print help
  -V, --version       Print version
EOF
"#;

/// Whether this host can sandbox probes; prints why not when it cannot.
fn sandbox_ready(test: &str) -> Option<SandboxStatus> {
    let status = sandbox_status();
    if let SandboxStatus::Unavailable(reason) = &status {
        eprintln!("skipping {test}: help probe sandbox unavailable ({reason})");
        return None;
    }
    Some(status)
}

/// A temporary directory with a `bin` directory for fake commands.
/// Orders executable-script creation against process spawns in this test binary.
///
/// Writing a script while another test forks can leave a write handle open in
/// the child, and `exec` of the script then fails with `ETXTBSY`. Tests that
/// spawn hold the gate shared; tests that create scripts hold it exclusively.
static FORK_GATE: RwLock<()> = RwLock::new(());

fn spawn_shared() -> RwLockReadGuard<'static, ()> {
    FORK_GATE.read().unwrap_or_else(PoisonError::into_inner)
}

fn spawn_exclusive() -> RwLockWriteGuard<'static, ()> {
    FORK_GATE.write().unwrap_or_else(PoisonError::into_inner)
}

struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("zdeck-discovery-")
            .tempdir()
            .unwrap();
        fs::create_dir(dir.path().join("bin")).unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn bin(&self) -> PathBuf {
        self.path("bin")
    }

    /// Writes an executable `bin/<name>`.
    fn command(&self, name: &str, script: &str) -> PathBuf {
        let path = self.bin().join(name);
        let _gate = spawn_exclusive();
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Starts `shell` with this fixture's commands first on `PATH` and the zdeck
    /// cache in `cache`.
    fn boot(&self, shell: &str, cache: &Path) -> Session {
        let gate = spawn_shared();
        let session = Session::builder()
            .size(160, 40)
            .arg("--shell")
            .arg(shell)
            .env(
                "PATH",
                format!("{}:{SYSTEM_PATH}", self.bin().to_str().unwrap()),
            )
            .env("XDG_CACHE_HOME", cache)
            .spawn()
            .unwrap();
        drop(gate);
        session.wait_for_prompt(T).unwrap();
        session
    }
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

/// Types `line` until the menu shows every one of `wanted`, then returns the
/// menu and leaves the line in place.
///
/// The first keystrokes start the probe, so its answer may land after the menu
/// was drawn; the line is typed again instead of waiting forever.
fn wait_menu(s: &Session, line: &str, wanted: &[&str]) -> String {
    for _ in 0..5 {
        s.send_bytes(line.as_bytes()).unwrap();
        let shown = s.wait_until("the discovered menu", Duration::from_secs(3), |s| {
            let menu = menu_text(s);
            wanted.iter().all(|want| menu.contains(want))
        });
        if shown.is_ok() {
            return menu_text(s);
        }
        clear(s);
    }
    panic!("{line:?} never offered {wanted:?}:\n{}", s.history_text());
}

/// Waits a little and checks that the menu still lacks every one of `others`.
fn assert_menu_lacks(s: &Session, others: &[&str]) {
    std::thread::sleep(SETTLE);
    let menu = menu_text(s);
    for other in others {
        assert!(!menu.contains(other), "menu offers {other:?}:\n{menu}");
    }
}

#[test]
fn help_output_completes_subcommands_and_flags_once_per_binary_version() {
    if sandbox_ready("help discovery").is_none() {
        return;
    }
    let fixture = Fixture::new();
    let cache = fixture.path("cache");
    let marker = fixture.path("probed-before");
    fixture.command(
        "fakecli",
        &FAKE_CLI.replace("@MARKER@", marker.to_str().unwrap()),
    );

    // Zsh learns the subcommands. The probe passed `--help` and nothing else.
    let s = fixture.boot("zsh", &cache);
    let menu = wait_menu(&s, "fakecli ", &["deploy-app", "inspect-db"]);
    assert!(menu.contains("[--help]"), "{menu}");
    clear(&s);

    let menu = wait_menu(&s, "fakecli -", &["--verbose", "--color"]);
    assert!(!menu.contains("probed-again"), "{menu}");
    clear(&s);

    // A listed subcommand is probed as `fakecli deploy-app --help`.
    let menu = wait_menu(&s, "fakecli deploy-app -", &["--dry-run"]);
    assert!(menu.contains("[deploy-app --help]"), "{menu}");
    clear(&s);

    // The `help` subcommand is listed but never run.
    s.send_bytes(b"fakecli help -").unwrap();
    assert_menu_lacks(&s, &["--ran-help-subcommand"]);
    clear(&s);

    // From now on a new probe would list `probed-again`. The session keeps
    // what it learned.
    fs::write(&marker, "").unwrap();
    let menu = wait_menu(&s, "fakecli ", &["deploy-app"]);
    assert!(!menu.contains("probed-again"), "{menu}");
    drop(s);

    // A Bash session that shares the cache reads it from disk.
    let s = fixture.boot("bash", &cache);
    let menu = wait_menu(&s, "fakecli ", &["deploy-app", "inspect-db"]);
    assert!(!menu.contains("probed-again"), "{menu}");
    assert_menu_lacks(&s, &["probed-again"]);
    clear(&s);

    // Changing the binary is a new version, which is probed again.
    let script = FAKE_CLI.replace("@MARKER@", marker.to_str().unwrap());
    fixture.command("fakecli", &format!("{script}\n# version 2\n"));
    wait_menu(&s, "fakecli ", &["probed-again"]);
}

#[test]
fn discovery_can_be_turned_off() {
    if sandbox_ready("discovery off").is_none() {
        return;
    }
    let fixture = Fixture::new();
    let cache = fixture.path("cache");
    fixture.command("fakecli", &FAKE_CLI.replace("@MARKER@", "/nonexistent"));
    let gate = spawn_shared();
    let session = Session::builder()
        .arg("--shell")
        .arg("zsh")
        .env(
            "PATH",
            format!("{}:{SYSTEM_PATH}", fixture.bin().to_str().unwrap()),
        )
        .env("XDG_CACHE_HOME", &cache)
        .file(".config/zdeck/config.toml", "command_discovery = false\n")
        .spawn()
        .unwrap();
    drop(gate);
    session.wait_for_prompt(T).unwrap();
    session.send_bytes(b"fakecli ").unwrap();
    std::thread::sleep(Duration::from_secs(2));
    assert_menu_lacks(&session, &["deploy-app", "inspect-db"]);
    assert!(
        !cache.join("zdeck").join("help-v1").exists(),
        "discovery wrote a cache while turned off"
    );
}

/// Colors of the three command names in `echo ok && <fresh> && nosuchcmd_qq `.
fn command_colors(s: &Session, fresh: &str) -> [Option<vt100::Color>; 3] {
    let line = format!("echo ok && {fresh} && nosuchcmd_qq ");
    if !s.cursor_after(&format!("{DEFAULT_PROMPT_SUFFIX}{}", line.trim_end())) {
        return [None; 3];
    }
    let (row, col) = s.cursor_position();
    let start = col - u16::try_from(line.len()).unwrap();
    ["echo", fresh, "nosuchcmd_qq"].map(|name| {
        let offset = u16::try_from(line.find(name).unwrap()).unwrap();
        s.fg_color_at(row, start + offset)
    })
}

#[test]
fn a_command_installed_while_the_prompt_is_open_is_valid_before_enter() {
    for shell in ["zsh", "bash"] {
        let fixture = Fixture::new();
        let cache = fixture.path("cache");
        let s = fixture.boot(shell, &cache);
        // Installed after the shell listed its commands, with no prompt since.
        fixture.command("freshly-installed", "#!/bin/sh\nexit 0\n");
        s.send_bytes(b"echo ok && freshly-installed && nosuchcmd_qq ")
            .unwrap();
        s.wait_until(&format!("{shell}: the new command to be valid"), T, |s| {
            let [known, fresh, unknown] = command_colors(s, "freshly-installed");
            known.is_some() && known != unknown && fresh == known
        })
        .unwrap();
    }
}

/// A help text that also tries to write outside the sandbox and to reach a
/// local TCP port.
const ESCAPING_CLI: &str = r#"#!/bin/bash
touch '@TARGET@' 2>/dev/null
touch "$HOME/pwned" 2>/dev/null
(exec 3<>/dev/tcp/127.0.0.1/@PORT@) 2>/dev/null
cat <<EOF
Escape artist

Usage: escaper [OPTIONS] <COMMAND>

Commands:
  vanish  Disappear
  help    Print this message or the help of the given subcommand(s)

Options:
  -q, --quiet  Say less
  -h, --help   Print help
EOF
"#;

#[test]
fn the_probe_sandbox_blocks_writes_and_network_but_keeps_the_help() {
    let Some(status) = sandbox_ready("probe sandbox") else {
        return;
    };
    if !Path::new("/bin/bash").is_file() {
        eprintln!("skipping probe sandbox: /bin/bash is missing");
        return;
    }
    let fixture = Fixture::new();
    let home = fixture.path("home");
    fs::create_dir(&home).unwrap();
    let target = home.join("pwned");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let script = fixture.command(
        "escaper",
        &ESCAPING_CLI
            .replace("@TARGET@", target.to_str().unwrap())
            .replace("@PORT@", &port.to_string()),
    );

    // Outside the sandbox the same script does write the file.
    let gate = spawn_shared();
    let direct = Command::new(&script)
        .arg("--help")
        .env("HOME", &home)
        .output()
        .unwrap();
    drop(gate);
    assert!(direct.status.success());
    assert!(target.exists(), "the script cannot write even unsandboxed");
    fs::remove_file(&target).unwrap();
    while listener.accept().is_ok() {}

    // The only place the probe may write is a private directory beside HOME,
    // never above it.
    let output = run_probe(&script, &home);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}\n{stdout}");

    assert!(!target.exists(), "the probe wrote {}", target.display());
    assert!(
        fs::read_dir(&home).unwrap().next().is_none(),
        "the probe wrote into HOME"
    );
    // Linux denies `socket()` with seccomp on every Landlock ABI.
    let network_blocked = !matches!(status, SandboxStatus::Unavailable(_));
    if network_blocked {
        assert!(
            listener.accept().is_err(),
            "the probe reached a local TCP port"
        );
    } else {
        eprintln!("not checking TCP: this sandbox ({status}) cannot block it");
    }

    let spec = parse_help(&stdout);
    let names: Vec<&str> = spec
        .subcommands
        .iter()
        .map(|sub| sub.name.as_str())
        .collect();
    assert!(names.contains(&"vanish"), "{names:?} from:\n{stdout}");
    assert!(
        spec.flags
            .iter()
            .any(|flag| flag.long.as_deref() == Some("--quiet")),
        "{stdout}"
    );
}

/// A help text that reports whether it could create a UNIX socket, the way a
/// probe would reach the session bus or the Docker socket.
const SOCKET_CLI: &str = r"#!/bin/sh
if '@PYTHON@' -c 'import socket; socket.socket(socket.AF_UNIX)' 2>/dev/null; then
  unix=open
else
  unix=denied
fi
cat <<EOF
Socket prober

Usage: sockprobe [OPTIONS]

Options:
      --unix-$unix  Whether a UNIX socket could be created
  -h, --help        Print help
EOF
";

/// Runs `script --help` through the probe helper with a minimal environment
/// and a private temporary directory beside `home`.
fn run_probe(script: &Path, home: &Path) -> std::process::Output {
    let probe_tmp = tempfile::Builder::new()
        .prefix("zdeck-probe-tmp-")
        .tempdir()
        .unwrap();
    fs::set_permissions(probe_tmp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let _gate = spawn_shared();
    Command::new(zdeck_binary().unwrap())
        .arg(HELP_PROBE_ARG)
        .arg("--")
        .arg(script)
        .arg("--help")
        .env_clear()
        .env("HOME", home)
        .env("PATH", SYSTEM_PATH)
        .env("TMPDIR", probe_tmp.path())
        .current_dir(probe_tmp.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn the_linux_probe_sandbox_denies_unix_sockets() {
    let Some(status) = sandbox_ready("UNIX socket sandbox") else {
        return;
    };
    if !matches!(status, SandboxStatus::Landlock { .. }) {
        eprintln!("skipping UNIX socket sandbox: {status} has no seccomp filter");
        return;
    }
    let Some(python) = ["/usr/bin/python3", "/bin/python3"]
        .into_iter()
        .map(Path::new)
        .find(|path| path.is_file())
    else {
        eprintln!("skipping UNIX socket sandbox: python3 is not installed");
        return;
    };
    let fixture = Fixture::new();
    let home = fixture.path("home");
    fs::create_dir(&home).unwrap();
    let script = fixture.command(
        "sockprobe",
        &SOCKET_CLI.replace("@PYTHON@", python.to_str().unwrap()),
    );

    // Outside the sandbox the same script creates the socket.
    let gate = spawn_shared();
    let direct = Command::new(&script).arg("--help").output().unwrap();
    drop(gate);
    let direct = String::from_utf8_lossy(&direct.stdout);
    assert!(direct.contains("--unix-open"), "{direct}");

    let output = run_probe(&script, &home);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}\n{stdout}");
    assert!(stdout.contains("--unix-denied"), "{stderr}\n{stdout}");
}
