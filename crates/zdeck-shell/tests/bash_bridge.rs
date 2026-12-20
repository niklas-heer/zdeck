//! Drives the Readline bridge against the real local `bash` over a PTY.
//!
//! Every behavior is checked on each bridge tier by capping the tier with
//! `ZDECK_BASH_MAX_TIER`, plus the uncapped tier of the local Bash. Set
//! `ZDECK_TEST_BASH` to run the suite against another Bash binary, such as
//! macOS `/bin/bash` 3.2; tiers above that binary's own tier then collapse
//! to it.
// This whole crate is test code; clippy.toml's test allowances only reach
// `#[test]` functions, so extend them to the shared harness helpers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use zdeck_core::{
    Generation, Seq, ShellFrame, ShellMeta, ShellNames, ShellRequest, Suffix, VarStatus,
};
use zdeck_shell::codec::{CodecError, decode_frame, encode_bash_request};
use zdeck_shell::runtime::{RuntimeDir, mkfifo_command};
use zdeck_shell::{BASH_RPC_TRIGGER, BASH_SUBMIT_TRIGGER, ShellKind};

const TIMEOUT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(5);
const OSC: &[u8] = b"\x1b]7734;";

/// Tier caps exercised by every test: uncapped, then tiers 1 to 4.
const TIERS: [Option<u8>; 5] = [None, Some(1), Some(2), Some(3), Some(4)];

#[derive(Debug, Clone)]
struct Marker {
    kind: String,
    args: Vec<String>,
    /// Byte offset of the marker's ESC in the PTY output.
    at: usize,
    /// Byte offset just past the marker's BEL.
    end: usize,
}

struct Shell {
    home: tempfile::TempDir,
    runtime: RuntimeDir,
    nonce: String,
    /// Tier the shim selected, read back from the running shell.
    tier: u8,
    pty_out: Arc<Mutex<Vec<u8>>>,
    rsp_in: Arc<Mutex<Vec<u8>>>,
    writer: Box<dyn Write + Send>,
    req: File,
    child: Box<dyn Child + Send + Sync>,
    _master: Box<dyn MasterPty + Send>,
    /// PTY offset from which the next marker search starts.
    cursor: usize,
    /// Response-FIFO bytes already decoded.
    consumed: usize,
}

fn spawn_reader(mut source: impl Read + Send + 'static) -> Arc<Mutex<Vec<u8>>> {
    let sink = Arc::new(Mutex::new(Vec::new()));
    let out = Arc::clone(&sink);
    thread::spawn(move || {
        let mut buf = [0_u8; 8192];
        loop {
            match source.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.lock().unwrap().extend_from_slice(&buf[..n]),
            }
        }
    });
    sink
}

fn nonce() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        "{nanos:020x}{:06x}{:06x}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

fn bash_path() -> String {
    std::env::var("ZDECK_TEST_BASH").unwrap_or_else(|_| "bash".to_owned())
}

/// Natural bridge tier of the local Bash binary, matching `bash/script.rs`.
fn natural_bash_tier() -> Option<u8> {
    let output = Command::new(bash_path())
        .args([
            "-c",
            r#"printf '%s.%s' "${BASH_VERSINFO[0]}" "${BASH_VERSINFO[1]}""#,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    let (major, minor) = text.trim().split_once('.')?;
    let major: u32 = major.parse().ok()?;
    let minor: u32 = minor.parse().ok()?;
    Some(if major > 5 || (major == 5 && minor >= 1) {
        4
    } else if major == 5 {
        3
    } else if major == 4 && minor >= 3 {
        2
    } else {
        1
    })
}

/// Distinct tier caps reachable by the local Bash binary: uncapped (`None`),
/// plus every strictly lower tier `1..natural`. Avoids re-running identical
/// capped tiers (for example running Tier 1 five times on macOS Bash 3.2).
fn distinct_tiers() -> &'static [Option<u8>] {
    static DISTINCT: OnceLock<Vec<Option<u8>>> = OnceLock::new();
    DISTINCT.get_or_init(|| {
        natural_bash_tier().map_or_else(
            || TIERS.to_vec(),
            |natural| {
                let mut tiers = vec![None];
                for cap in 1..natural {
                    tiers.push(Some(cap));
                }
                tiers
            },
        )
    })
}

/// Options for one test shell.
#[derive(Clone, Copy, Default)]
struct Opts {
    tier: Option<u8>,
    login: bool,
}

impl Opts {
    const fn tier(tier: Option<u8>) -> Self {
        Self { tier, login: false }
    }
}

impl Shell {
    /// Boots Bash with an empty `$HOME`, after `setup` populates it.
    fn spawn(opts: Opts, setup: impl FnOnce(&Path)) -> Self {
        let home = tempfile::tempdir().unwrap();
        setup(home.path());
        let nonce = nonce();
        let runtime =
            RuntimeDir::create_for_shell(ShellKind::Bash, &nonce, opts.login, mkfifo_command)
                .unwrap();

        // Open both FIFOs before Bash starts, like the real host does. Opening read-write
        // never blocks and never sees EOF. Bash writes each response frame through its own
        // short-lived `1<>` open, and Linux discards a FIFO's buffered bytes once the last
        // descriptor closes, so a frame written before this end is open would be lost.
        let open_rw = |path: &Path| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap()
        };
        let rsp_in = spawn_reader(open_rw(runtime.rsp_fifo()));
        let req = open_rw(runtime.req_fifo());

        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new(bash_path());
        cmd.env_clear();
        if opts.login {
            cmd.arg("--login");
            cmd.arg("--noprofile");
            cmd.env("ZDECK_BASH_BOOT", runtime.bash_rcfile());
            cmd.env(
                "PROMPT_COMMAND",
                r#"builtin unset PROMPT_COMMAND; builtin source "$ZDECK_BASH_BOOT""#,
            );
        } else {
            cmd.arg("--rcfile");
            cmd.arg(runtime.bash_rcfile());
        }
        cmd.arg("-i");
        cmd.env("HOME", home.path());
        cmd.env("PATH", std::env::var_os("PATH").unwrap());
        cmd.env("TERM", "xterm-256color");
        cmd.env("LANG", "C.UTF-8");
        if let Some(tier) = opts.tier {
            cmd.env("ZDECK_BASH_MAX_TIER", tier.to_string());
        }
        cmd.cwd(home.path());
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);

        let pty_out = spawn_reader(pty.master.try_clone_reader().unwrap());
        let writer = pty.master.take_writer().unwrap();

        Self {
            home,
            runtime,
            nonce,
            tier: 0,
            pty_out,
            rsp_in,
            writer,
            req,
            child,
            _master: pty.master,
            cursor: 0,
            consumed: 0,
        }
    }

    /// Boots and waits for the first prompt; returns the boot state frame.
    fn boot_with(opts: Opts, setup: impl FnOnce(&Path)) -> (Self, ShellMeta) {
        let mut shell = Self::spawn(opts, setup);
        let state = shell.state();
        let end = shell.marker("end");
        assert_eq!(end.args[0], state.seq.0.to_string());
        let ready = shell.marker("ready");
        assert_eq!(ready.args, vec![state.seq.0.to_string()]);
        shell.tier = shell.probe_tier();
        if let Some(cap) = opts.tier {
            assert!(shell.tier <= cap, "tier {} above cap {cap}", shell.tier);
        }
        (shell, state)
    }

    fn boot(tier: Option<u8>, setup: impl FnOnce(&Path)) -> (Self, ShellMeta) {
        Self::boot_with(Opts::tier(tier), setup)
    }

    /// Reads the selected tier back through a submitted command.
    fn probe_tier(&mut self) -> u8 {
        let file = self.home().join(".zdeck-tier");
        self.run(&format!("echo $__zdeck_tier > '{}'", file.display()));
        let tier = fs::read_to_string(&file).unwrap().trim().parse().unwrap();
        fs::remove_file(file).unwrap();
        tier
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn output(&self) -> Vec<u8> {
        self.pty_out.lock().unwrap().clone()
    }

    fn text(&self, from: usize, to: usize) -> String {
        String::from_utf8_lossy(&self.output()[from..to]).into_owned()
    }

    fn markers_from(&self, from: usize) -> Vec<Marker> {
        let out = self.output();
        let mut markers = Vec::new();
        let mut pos = from;
        while let Some(rel) = out[pos..].windows(OSC.len()).position(|w| w == OSC) {
            let at = pos + rel;
            let body_start = at + OSC.len();
            let Some(len) = out[body_start..].iter().position(|b| *b == 0x07) else {
                break;
            };
            let body = String::from_utf8_lossy(&out[body_start..body_start + len]).into_owned();
            let end = body_start + len + 1;
            let mut parts = body.split(';').map(str::to_owned);
            if parts.next().as_deref() == Some(self.nonce.as_str()) {
                let kind = parts.next().unwrap_or_default();
                markers.push(Marker {
                    kind,
                    args: parts.collect(),
                    at,
                    end,
                });
            }
            pos = end;
        }
        markers
    }

    /// Waits for the next marker of `kind` after the cursor and moves past it.
    fn marker(&mut self, kind: &str) -> Marker {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(found) = self
                .markers_from(self.cursor)
                .into_iter()
                .find(|m| m.kind == kind)
            {
                self.cursor = found.end;
                return found;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for `{kind}` marker (tier {}); output:\n{}",
                self.tier,
                String::from_utf8_lossy(&self.output()[self.cursor..])
            );
            thread::sleep(POLL);
        }
    }

    /// Kinds of all markers seen after the cursor so far.
    fn pending_kinds(&self) -> Vec<String> {
        self.markers_from(self.cursor)
            .into_iter()
            .map(|m| m.kind)
            .collect()
    }

    /// Waits for and decodes the next response frame.
    fn frame(&mut self) -> ShellFrame {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let result = decode_frame(&self.rsp_in.lock().unwrap()[self.consumed..]);
            match result {
                Ok((frame, used)) => {
                    self.consumed += used;
                    return frame;
                }
                Err(CodecError::UnexpectedEof) => {}
                Err(err) => panic!("bad frame: {err:?}"),
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a frame (tier {}); output:\n{}",
                self.tier,
                String::from_utf8_lossy(&self.output())
            );
            thread::sleep(POLL);
        }
    }

    /// Whether a complete frame is waiting.
    fn has_frame(&self) -> bool {
        decode_frame(&self.rsp_in.lock().unwrap()[self.consumed..]).is_ok()
    }

    fn state(&mut self) -> ShellMeta {
        match self.frame() {
            ShellFrame::State(meta) => meta,
            other => panic!("expected state frame, got {other:?}"),
        }
    }

    fn type_bytes(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).unwrap();
        self.writer.flush().unwrap();
    }

    fn request(&mut self, request: &ShellRequest) {
        self.req
            .write_all(&encode_bash_request(0, request))
            .unwrap();
        self.req.flush().unwrap();
        let trigger = match request {
            ShellRequest::Submit { .. } => BASH_SUBMIT_TRIGGER,
            _ => BASH_RPC_TRIGGER,
        };
        self.type_bytes(trigger);
    }

    /// Submits `text` and waits for it to finish; returns the `start` and `end` markers.
    fn run(&mut self, text: &str) -> (Marker, Marker, ShellMeta) {
        self.request(&ShellRequest::Submit {
            text: text.to_owned(),
        });
        self.marker("accept");
        self.marker("echoed");
        let start = self.marker("start");
        let end = self.marker("end");
        let state = self.state();
        let ready = self.marker("ready");
        assert_eq!(end.args[0], state.seq.0.to_string());
        assert_eq!(ready.args, vec![state.seq.0.to_string()]);
        (start, end, state)
    }

    /// Runs `text` and returns everything it printed between `start` and `end`.
    fn run_output(&mut self, text: &str) -> (String, ShellMeta) {
        let (start, end, state) = self.run(text);
        (self.text(start.end, end.at), state)
    }

    fn sync(&mut self) -> Vec<u8> {
        self.request(&ShellRequest::Sync);
        match self.frame() {
            ShellFrame::Sync { typeahead } => typeahead,
            other => panic!("expected sync frame, got {other:?}"),
        }
    }

    fn read_home(&self, name: &str) -> String {
        fs::read_to_string(self.home().join(name)).unwrap()
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

const fn no_user_files(_: &Path) {}

fn write_bashrc(home: &Path, rc: &str) {
    fs::write(home.join(".bashrc"), rc).unwrap();
}

fn names(shell: &mut Shell) -> ShellNames {
    shell.request(&ShellRequest::Names);
    match shell.frame() {
        ShellFrame::Names(names) => names,
        other => panic!("expected names frame, got {other:?}"),
    }
}

fn history(shell: &mut Shell, limit: usize) -> Vec<String> {
    shell.request(&ShellRequest::History { limit });
    match shell.frame() {
        ShellFrame::History(entries) => entries,
        other => panic!("expected history frame, got {other:?}"),
    }
}

fn complete(shell: &mut Shell, buffer: &str, cursor: usize) -> Vec<zdeck_core::Candidate> {
    shell.request(&ShellRequest::Complete {
        generation: Generation(9),
        buffer: buffer.to_owned(),
        cursor,
    });
    match shell.frame() {
        ShellFrame::Candidates { generation, items } => {
            assert_eq!(generation, Generation(9));
            items
        }
        other => panic!("expected candidates frame, got {other:?}"),
    }
}

#[test]
fn boot_emits_state_end_and_ready_with_nonce_on_every_tier() {
    let mut seen = Vec::new();
    for tier in TIERS {
        let (shell, state) = Shell::boot(tier, no_user_files);
        assert_eq!(state.seq, Seq(1));
        assert_eq!(state.exit_code, 0);
        assert_eq!(
            fs::canonicalize(&state.cwd).unwrap(),
            fs::canonicalize(shell.home()).unwrap()
        );
        assert_eq!(state.jobs, 0);
        assert_eq!(state.venv, None);
        assert!(state.names_stamp >= 1);
        let end = shell
            .markers_from(0)
            .into_iter()
            .find(|m| m.kind == "end")
            .unwrap();
        assert_eq!(end.args.len(), 3);
        assert_eq!(end.args[1], "0");
        let (secs, micros) = end.args[2].split_once('.').unwrap();
        let secs: u64 = secs.parse().unwrap();
        assert_eq!(micros.len(), 6);
        assert!(micros.chars().all(|c| c.is_ascii_digit()));
        if shell.tier >= 3 {
            assert!(secs > 1_600_000_000);
            assert_ne!(micros, "000000");
        }
        if let Some(cap) = tier {
            assert!(shell.tier <= cap);
        }
        seen.push(shell.tier);
    }
    // Capping works: tier 1 is always reachable.
    assert_eq!(seen[1], 1);
}

#[test]
fn submit_runs_commands_and_reports_state() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, no_user_files);
        let (start, end, state) = shell.run("echo hello && cd /tmp");
        assert_eq!(start.args[0], state.seq.0.saturating_sub(1).to_string());
        assert_eq!(end.args[1], "0");
        let between = shell.text(start.end, end.at);
        assert!(between.contains("hello\r\n"), "output: {between:?}");
        assert_eq!(state.cwd, "/tmp");
        assert_eq!(state.exit_code, 0);
        assert_eq!(state.pipestatus, vec![0]);

        // Assignments, functions, and `declare` stay global.
        shell.run("ZV=1; declare -a ZA=(x y); zf() { echo \"f:$ZV:${ZA[1]}\"; }");
        let (out, _) = shell.run_output("zf");
        assert!(out.contains("f:1:y"), "tier {}: {out:?}", shell.tier);

        // The command sees the previous `$?`.
        shell.run("false");
        let (out, state) = shell.run_output("echo \"rc=$?\"");
        assert!(out.contains("rc=1"), "tier {}: {out:?}", shell.tier);
        assert_eq!(state.exit_code, 0);

        // Multi-line loops and here-documents.
        let (out, _) =
            shell.run_output("for x in a b; do\n  echo \"it-$x\"\ndone\ncat <<EOF\nhere-$PWD\nEOF");
        assert!(out.contains("it-a\r\nit-b\r\n"), "{out:?}");
        assert!(out.contains("here-/tmp\r\n"), "{out:?}");

        // Multi-byte paths keep frame lengths exact.
        let dir = shell.home().join("d\u{00fc}r \u{2603}");
        fs::create_dir(&dir).unwrap();
        let (_, _, state) = shell.run(&format!("cd '{}'", dir.display()));
        assert_eq!(PathBuf::from(&state.cwd), dir);
    }
}

#[test]
fn failing_commands_report_exit_and_pipestatus() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, no_user_files);
        let (_, end, state) = shell.run("false");
        assert_eq!(end.args[1], "1");
        assert_eq!(state.exit_code, 1);
        assert_eq!(state.pipestatus, vec![1]);

        let (_, end, state) = shell.run("true | (exit 3) | true");
        assert_eq!(end.args[1], "0");
        assert_eq!(state.pipestatus, vec![0, 3, 0]);

        let (_, end, state) = shell.run("(exit 7)");
        assert_eq!(end.args[1], "7");
        assert_eq!(state.exit_code, 7);

        let (_, _, state) = shell.run("sleep 30 &");
        assert_eq!(state.jobs, 1);
        let (_, _, state) = shell.run("kill %1; wait");
        assert_eq!(state.jobs, 0);
    }
}

#[test]
fn syntax_errors_follow_echoed_and_keep_the_shell_alive() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, no_user_files);
        shell.request(&ShellRequest::Submit {
            text: "echo )".to_owned(),
        });
        let accept = shell.marker("accept");
        let echoed = shell.marker("echoed");
        let end = shell.marker("end");
        let state = shell.state();
        shell.marker("ready");
        assert_ne!(state.exit_code, 0);
        let before = shell.text(accept.end, echoed.at);
        assert!(!before.contains("syntax error"), "early: {before:?}");
        let after = shell.text(echoed.end, end.at);
        assert!(after.contains("syntax error"), "diagnostics: {after:?}");

        // Unfinished compound commands fail instead of waiting for `PS2`.
        shell.request(&ShellRequest::Submit {
            text: "if true; then".to_owned(),
        });
        shell.marker("end");
        let state = shell.state();
        shell.marker("ready");
        assert_ne!(state.exit_code, 0);
        assert!(!shell.pending_kinds().contains(&"cont".to_owned()));

        let (out, _) = shell.run_output("echo alive");
        assert!(out.contains("alive"));
    }
}

#[test]
fn history_seeds_from_histfile_and_records_submits_without_bridge_noise() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, |home| {
            fs::write(
                home.join(".bash_history"),
                "echo one\ngit status\nls -la \u{00fc}\n",
            )
            .unwrap();
        });
        // The tier probe that `boot` submits comes last.
        let entries = history(&mut shell, 50);
        assert_eq!(entries.len(), 4, "tier {}: {entries:?}", shell.tier);
        assert_eq!(&entries[..3], ["echo one", "git status", "ls -la \u{00fc}"]);
        assert!(entries[3].contains(".zdeck-tier"), "{entries:?}");
        assert_eq!(history(&mut shell, 2)[0], "ls -la \u{00fc}");
        assert_eq!(history(&mut shell, 0), Vec::<String>::new());

        shell.run("echo four");
        shell.run("for x in 1; do\necho $x\ndone");
        let entries = history(&mut shell, 50);
        assert!(
            entries.iter().all(|e| !e.contains("__zdeck_pre")),
            "tier {}: {entries:?}",
            shell.tier
        );
        // The tier probe ran first, so the last entries are ours.
        let n = entries.len();
        assert!(n >= 5, "{entries:?}");
        assert_eq!(entries[n - 2], "echo four", "{entries:?}");
        assert_eq!(entries[n - 1], "for x in 1; do\necho $x\ndone");
        assert_eq!(&entries[..3], ["echo one", "git status", "ls -la \u{00fc}"]);

        // History expansion runs on the submitted text.
        let (out, _) = shell.run_output("echo !!:0-1 zz");
        assert!(out.contains("for x zz"), "tier {}: {out:?}", shell.tier);
        assert_eq!(history(&mut shell, 1), vec!["echo for x zz"]);

        // The editor buffer is untouched and the prompt keeps working.
        assert_eq!(shell.sync(), b"");
        let (_, end, _) = shell.run("true");
        assert_eq!(end.args[1], "0");
    }
}

#[test]
fn history_is_empty_without_entries() {
    let (mut shell, _) = Shell::boot(None, |home| write_bashrc(home, "HISTSIZE=0\n"));
    assert_eq!(history(&mut shell, 500), Vec::<String>::new());
    shell.run("echo first");
    assert_eq!(history(&mut shell, 500), Vec::<String>::new());
}

#[test]
fn names_report_aliases_functions_builtins_and_path_commands() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, |home| {
            write_bashrc(
                home,
                "alias zdeckll='ls -l'\nalias zq=\"echo 'it''s'\"\nzdeckfn() { :; }\n",
            );
        });
        let names = names(&mut shell);
        assert!(names.aliases.contains(&"zdeckll".to_owned()));
        assert_eq!(
            names.alias_values.get("zdeckll").map(String::as_str),
            Some("ls -l")
        );
        assert_eq!(
            names.alias_values.get("zq").map(String::as_str),
            Some("echo 'it''s'")
        );
        assert!(names.functions.contains(&"zdeckfn".to_owned()));
        assert!(!names.functions.iter().any(|f| f.starts_with("__zdeck")));
        assert!(names.builtins.contains(&"cd".to_owned()));
        assert!(names.builtins.contains(&"compgen".to_owned()));
        assert_eq!(names.named_dirs, Vec::<String>::new());
        assert!(
            names.commands.iter().any(|c| c == "sh"),
            "{:?}",
            names.commands
        );
        assert!(names.commands.iter().any(|c| c == "ls"));
        assert!(names.commands.len() <= zdeck_shell::script::MAX_COMMANDS);
    }
}

#[test]
fn names_stamp_follows_path_and_alias_changes() {
    for &tier in distinct_tiers() {
        let (mut shell, boot) = Shell::boot(tier, |home| {
            let bin = home.join("zbin");
            fs::create_dir(&bin).unwrap();
            let tool = bin.join("zdeck-probe-tool");
            fs::write(&tool, "#!/bin/sh\n").unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        });
        let (_, _, same) = shell.run("true");
        assert!(same.names_stamp >= boot.names_stamp);
        let (_, _, same2) = shell.run("true");
        assert_eq!(same2.names_stamp, same.names_stamp);
        assert!(
            !names(&mut shell)
                .commands
                .iter()
                .any(|c| c == "zdeck-probe-tool")
        );

        let (_, _, changed) = shell.run("PATH=$HOME/zbin:$PATH");
        assert!(changed.names_stamp > same.names_stamp);
        let (_, _, same3) = shell.run("true");
        assert_eq!(same3.names_stamp, changed.names_stamp);
        assert!(
            names(&mut shell)
                .commands
                .iter()
                .any(|c| c == "zdeck-probe-tool")
        );

        let (_, _, aliased) = shell.run("alias zz=ls");
        assert!(aliased.names_stamp > changed.names_stamp);
        let (_, _, defined) = shell.run("zfn() { :; }");
        assert!(defined.names_stamp > aliased.names_stamp);
        assert!(names(&mut shell).functions.contains(&"zfn".to_owned()));
    }
}

#[test]
fn completion_runs_compspec_functions_and_files() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, |home| {
            write_bashrc(
                home,
                "_zprobe() { COMPREPLY=($(compgen -W 'alpha alps beta --long=' -- \"$2\")); }\n\
                 complete -F _zprobe zprobe\n\
                 complete -W 'red green' -o nospace zcolor\n",
            );
            fs::create_dir(home.join("dir-\u{00e4}")).unwrap();
            fs::write(home.join("dir-file"), b"").unwrap();
        });
        let items = complete(&mut shell, "zprobe al", 9);
        let mut values: Vec<_> = items.iter().map(|c| (c.value.as_str(), c.suffix)).collect();
        values.sort_unstable();
        assert_eq!(
            values,
            vec![("alpha", Suffix::Space), ("alps", Suffix::Space)],
            "tier {}",
            shell.tier
        );
        let items = complete(&mut shell, "zprobe --", 9);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].value, "--long=");
        assert_eq!(items[0].suffix, Suffix::None);

        let items = complete(&mut shell, "FOO=1 zcolor g", 14);
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].value.as_str(), items[0].suffix),
            ("green", Suffix::None)
        );

        // Cursor is a byte offset; directories get a slash; no compspec
        // means files.
        let items = complete(&mut shell, "ls dir- \u{00fc}\u{00fc}", 7);
        let mut values: Vec<_> = items.iter().map(|c| (c.value.as_str(), c.suffix)).collect();
        values.sort_unstable();
        assert_eq!(
            values,
            vec![("dir-file", Suffix::Space), ("dir-\u{00e4}", Suffix::Slash)]
        );

        // Command position lists builtins, functions, and commands.
        let items = complete(&mut shell, "echo hi | compg", 15);
        let compgen = items.iter().find(|c| c.value == "compgen").unwrap();
        assert_eq!(compgen.tag.as_deref(), Some("builtins"));
        let items = complete(&mut shell, "_zpr", 4);
        assert!(items.iter().any(|c| c.value == "_zprobe"));

        // Nothing leaked into the editor and the prompt keeps working.
        assert_eq!(shell.sync(), b"");
        assert!(!shell.pending_kinds().contains(&"start".to_owned()));
        let (_, end, _) = shell.run("echo ok");
        assert_eq!(end.args[1], "0");
    }
}

#[test]
fn completion_retries_after_a_default_loader() {
    let (mut shell, _) = Shell::boot(None, |home| {
        write_bashrc(
            home,
            "_zload() { [[ $1 == zlazy ]] || return 1; complete -W 'one two' zlazy; return 124; }\n\
             complete -D -F _zload 2>/dev/null\n",
        );
    });
    if shell.tier < 2 {
        // `complete -D` needs Bash 4.1.
        return;
    }
    let items = complete(&mut shell, "zlazy t", 7);
    assert_eq!(
        items.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(),
        ["two"]
    );
}

/// Hostile startup files: strict mode, vi mode, noclobber, `set -a`,
/// `export PS1`, a custom `PROMPT_COMMAND`, and aliases over builtins.
const HOSTILE_RC: &str = "set -euo pipefail\n\
set -o vi\n\
set -o noclobber\n\
set -a\n\
export PS1='hostile> '\n\
PROMPT_COMMAND='zdeck_pc_runs=$((${zdeck_pc_runs:-0} + 1));'\n\
cd() { builtin cd \"$@\" && echo moved; }\n\
alias printf=false read=false eval=false bind=false builtin=false history=false\n";

#[test]
fn hostile_bashrc_keeps_the_bridge_working() {
    for &tier in distinct_tiers() {
        let (mut shell, state) = Shell::boot(tier, |home| write_bashrc(home, HOSTILE_RC));
        assert_eq!(state.exit_code, 0);
        let (out, state) = shell.run_output("echo hi | cat; echo \"pc=$zdeck_pc_runs\"");
        assert!(out.contains("hi\r\n"), "tier {}: {out:?}", shell.tier);
        assert!(out.contains("pc="), "{out:?}");
        assert!(
            !out.contains("pc=\r"),
            "user PROMPT_COMMAND never ran: {out:?}"
        );
        assert_eq!(state.pipestatus, vec![0]);
        let (out, state) = shell.run_output("cd /tmp");
        assert!(out.contains("moved"));
        assert_eq!(state.cwd, "/tmp");
        // `set -e` still applies to the user's commands, so a failing
        // command in a condition keeps the shell alive.
        let (_, _, state) = shell.run("if false; then :; fi; (exit 4) || true");
        assert_eq!(state.exit_code, 0);
        // Strict mode survives for the user's commands.
        let (out, _) = shell.run_output("case $- in *u*) echo nounset;; esac; shopt -o pipefail");
        assert!(out.contains("nounset") && out.contains("on"), "{out:?}");
        assert_eq!(history(&mut shell, 1).len(), 1);
        assert_ne!(names(&mut shell).aliases, Vec::<String>::new());
        assert_eq!(shell.sync(), b"");
    }
}

#[test]
fn errexit_failure_ends_the_shell_like_bash() {
    let (mut shell, _) = Shell::boot(None, |home| write_bashrc(home, "set -e\n"));
    // A command that fails under `set -e` exits Bash, as it would without zdeck.
    shell.request(&ShellRequest::Submit {
        text: "false".to_owned(),
    });
    shell.marker("start");
    let deadline = Instant::now() + TIMEOUT;
    while shell.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "bash kept running");
        thread::sleep(POLL);
    }
}

#[test]
fn nonce_and_control_fds_never_reach_children() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, |home| {
            write_bashrc(home, "export PS1='$ '\nset -a\n");
        });
        let home = shell.home().to_path_buf();
        let (_, end, _) = shell.run(&format!(
            "env > {0}/env.txt; if [ -d /proc/self/fd ]; then ls -l /proc/self/fd/; else sh -c 'lsof -p $$' 2>/dev/null || ls -l /dev/fd/; fi > {0}/fds.txt",
            home.display()
        ));
        assert_eq!(end.args[1], "0");
        let env = shell.read_home("env.txt");
        assert!(env.contains("HOME="));
        assert!(
            !env.contains(&shell.nonce),
            "nonce leaked (tier {}): {env}",
            shell.tier
        );
        assert!(!env.contains("__zdeck"), "{env}");
        assert!(!env.contains("ZDECK_BASH_MAX_TIER"), "{env}");
        let fds = shell.read_home("fds.txt");
        let root = shell.runtime.root().to_str().unwrap().to_owned();
        let canonical =
            fs::canonicalize(&root).map_or_else(|_| root.clone(), |p| p.display().to_string());
        assert!(
            !fds.contains(&root) && !fds.contains(&canonical),
            "control fd leaked: {fds}"
        );
        assert!(!fds.contains("pipe:"), "pipe fd leaked: {fds}");

        // A completion function sees no control FDs either.
        shell.run(&format!(
            "_zfd() {{ ls -l /proc/self/fd/ > {0}/cfds.txt 2>&1; COMPREPLY=(x); }}; complete -F _zfd zfd",
            home.display()
        ));
        let _ = complete(&mut shell, "zfd ", 4);
        if Path::new("/proc/self/fd").is_dir() {
            let cfds = shell.read_home("cfds.txt");
            assert!(
                !cfds.contains(&root) && !cfds.contains(&canonical),
                "{cfds}"
            );
        }
    }
}

#[test]
fn xtrace_never_prints_the_nonce() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, |home| write_bashrc(home, "set -x\n"));
        let from = shell.cursor;
        shell.run("echo traced");
        let _ = names(&mut shell);
        let _ = history(&mut shell, 5);
        let _ = complete(&mut shell, "ech", 3);
        assert_eq!(shell.sync(), b"");
        shell.run("true");
        // Only markers may carry the nonce; strip them and look again.
        let out = shell.output();
        let mut plain = Vec::new();
        let mut pos = from;
        for marker in shell.markers_from(from) {
            plain.extend_from_slice(&out[pos..marker.at]);
            pos = marker.end;
        }
        plain.extend_from_slice(&out[pos..]);
        let plain = String::from_utf8_lossy(&plain);
        assert!(
            !plain.contains(&shell.nonce),
            "tier {}: {plain}",
            shell.tier
        );
        assert!(plain.contains("+ echo traced"), "{plain}");
    }
}

#[test]
fn typeahead_is_recovered_on_tier_2_and_dropped_on_tier_1() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, no_user_files);
        let typed: &[u8] = "echo typed \u{00fc} 'q' $x\t\x1b[A\x01".as_bytes();
        shell.request(&ShellRequest::Submit {
            text: "sleep 0.4".to_owned(),
        });
        shell.marker("start");
        shell.type_bytes(typed);
        shell.marker("end");
        shell.state();
        shell.marker("ready");
        let expected: &[u8] = if shell.tier >= 2 { typed } else { b"" };
        assert_eq!(shell.sync(), expected, "tier {}", shell.tier);
        // The buffer was drained.
        assert_eq!(shell.sync(), b"");

        // Enter is held as CR, never executed.
        let marker_file = shell.home().join("ran");
        let typed = format!("touch {}\r", marker_file.display());
        shell.request(&ShellRequest::Submit {
            text: "sleep 0.4".to_owned(),
        });
        shell.marker("start");
        shell.type_bytes(typed.as_bytes());
        shell.marker("end");
        shell.state();
        shell.marker("ready");
        let expected: &[u8] = if shell.tier >= 2 {
            typed.as_bytes()
        } else {
            b""
        };
        assert_eq!(shell.sync(), expected, "tier {}", shell.tier);
        thread::sleep(Duration::from_millis(150));
        assert!(!marker_file.exists(), "typeahead ran (tier {})", shell.tier);
        assert!(!shell.pending_kinds().contains(&"start".to_owned()));
        assert!(!shell.has_frame());

        // Submitting afterwards runs only the submitted text.
        let (out, _) = shell.run_output("echo after");
        assert!(out.contains("after\r\n"), "{out:?}");
        assert!(!marker_file.exists());
    }
}

#[test]
fn ctrl_c_interrupts_and_ctrl_z_suspends() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, no_user_files);
        shell.request(&ShellRequest::Submit {
            text: "sleep 30".to_owned(),
        });
        shell.marker("start");
        thread::sleep(Duration::from_millis(150));
        shell.type_bytes(b"\x03");
        let end = shell.marker("end");
        let state = shell.state();
        shell.marker("ready");
        assert_eq!(end.args[1], "130", "tier {}", shell.tier);
        assert_eq!(state.exit_code, 130);

        shell.request(&ShellRequest::Submit {
            text: "sleep 30".to_owned(),
        });
        shell.marker("start");
        thread::sleep(Duration::from_millis(150));
        shell.type_bytes(b"\x1a");
        let end = shell.marker("end");
        let state = shell.state();
        shell.marker("ready");
        // SIGTSTP is 18 on macOS (128+18=146) and 20 on Linux (128+20=148).
        let expected_sigtstp = if cfg!(target_os = "macos") {
            "146"
        } else {
            "148"
        };
        assert_eq!(end.args[1], expected_sigtstp);
        assert_eq!(state.jobs, 1);
        // A suspended job's notice is not swallowed, and `fg` resumes it.
        assert_eq!(shell.sync(), b"");

        shell.request(&ShellRequest::Submit {
            text: "fg".to_owned(),
        });
        let start = shell.marker("start");
        thread::sleep(Duration::from_millis(150));
        shell.type_bytes(b"\x03");
        let end = shell.marker("end");
        let state = shell.state();
        shell.marker("ready");
        assert!(shell.text(start.end, end.at).contains("sleep 30"));
        assert_eq!(state.exit_code, 130);
        assert_eq!(state.jobs, 0);
    }
}

#[test]
fn prompt_command_keeps_user_hooks_between_bridge_hooks() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, |home| {
            write_bashrc(home, "PROMPT_COMMAND='zpc_status=$?;'\n");
        });
        shell.run("(exit 5)");
        let (out, _) = shell.run_output("echo \"seen=$zpc_status\"");
        // The user's hook runs after __zdeck_end and sees the real `$?`.
        assert!(out.contains("seen=5"), "tier {}: {out:?}", shell.tier);
        // A hook added at runtime is kept and the bridge stays last.
        shell.run("PROMPT_COMMAND+=$'\\n''zpc_late=1'");
        shell.run("true");
        let (out, _) = shell.run_output("echo \"late=$zpc_late\"");
        assert!(out.contains("late=1"), "{out:?}");
        let (_, end, state) = shell.run("true");
        assert_eq!(end.args[0], state.seq.0.to_string());
    }
}

#[test]
fn read_e_uses_the_users_editing_mode() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, no_user_files);
        let file = shell.home().join("read.txt");
        shell.request(&ShellRequest::Submit {
            text: format!("read -e line && echo \"$line\" > '{}'", file.display()),
        });
        shell.marker("start");
        thread::sleep(Duration::from_millis(100));
        shell.type_bytes(b"typed line\r");
        shell.marker("end");
        shell.state();
        shell.marker("ready");
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "typed line\n",
            "tier {}",
            shell.tier
        );
        let (out, _) = shell.run_output("[[ $SHELLOPTS == *emacs* ]] && echo EMACS-ON");
        assert!(out.contains("EMACS-ON"), "{out:?}");
    }
}

#[test]
fn login_shim_sources_profile_files() {
    let opts = Opts {
        tier: None,
        login: true,
    };
    let (mut shell, _) = Shell::boot_with(opts, |home| {
        fs::write(home.join(".bash_profile"), "ZLOGIN=profile\n").unwrap();
        fs::write(home.join(".profile"), "ZLOGIN=fallback\n").unwrap();
        write_bashrc(home, "ZLOGIN=bashrc\n");
    });
    let (out, _) = shell.run_output("echo \"login=$ZLOGIN\"");
    assert!(out.contains("login=profile"), "{out:?}");
}

/// Secret value planted in the shell; it must never cross the wire.
const SECRET: &str = "hunter2-do-not-leak";

fn vars(shell: &mut Shell, generation: u64, names: &[&str]) -> Vec<(String, VarStatus)> {
    shell.request(&ShellRequest::Vars {
        generation: Generation(generation),
        names: names.iter().map(|name| (*name).to_owned()).collect(),
    });
    match shell.frame() {
        ShellFrame::Vars {
            generation: echoed,
            states,
        } => {
            assert_eq!(echoed, Generation(generation), "tier {}", shell.tier);
            states.into_iter().map(|v| (v.name, v.status)).collect()
        }
        other => panic!("expected vars frame, got {other:?}"),
    }
}

#[test]
fn vars_reports_set_empty_and_unset_without_values() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, |home| {
            write_bashrc(
                home,
                &format!(
                    "ZDECK_T_SET='{SECRET}'\nZDECK_T_EMPTY=\nZDECK_T_ARR=(one)\n\
                     unset ZDECK_T_UNSET\n"
                ),
            );
        });
        let pwned = shell.home().join("pwned");
        let states = vars(
            &mut shell,
            41,
            &[
                "ZDECK_T_SET",
                "ZDECK_T_EMPTY",
                "ZDECK_T_UNSET",
                "ZDECK_T_ARR",
                "bad-name",
                "$(touch",
                &format!("{})", pwned.display()),
                "x;touch",
                "HOME",
            ],
        );
        assert_eq!(
            states,
            vec![
                ("ZDECK_T_SET".to_owned(), VarStatus::Set),
                ("ZDECK_T_EMPTY".to_owned(), VarStatus::Empty),
                ("ZDECK_T_UNSET".to_owned(), VarStatus::Unset),
                ("ZDECK_T_ARR".to_owned(), VarStatus::Set),
                ("HOME".to_owned(), VarStatus::Set),
            ],
            "tier {}",
            shell.tier
        );
        let wire = shell.rsp_in.lock().unwrap().clone();
        assert!(
            !String::from_utf8_lossy(&wire).contains(SECRET),
            "tier {}: secret leaked over the wire",
            shell.tier
        );
        assert!(!String::from_utf8_lossy(&shell.output()).contains(SECRET));
        assert!(!pwned.exists(), "tier {}", shell.tier);

        // Bridge locals never shadow user variables, and state follows commands.
        shell.run("ZDECK_T_UNSET=now");
        let states = vars(&mut shell, 42, &["ZDECK_T_UNSET", "v", "tb", "out"]);
        assert_eq!(
            states,
            vec![
                ("ZDECK_T_UNSET".to_owned(), VarStatus::Set),
                ("v".to_owned(), VarStatus::Unset),
                ("tb".to_owned(), VarStatus::Unset),
                ("out".to_owned(), VarStatus::Unset),
            ],
            "tier {}",
            shell.tier
        );
        // The prompt keeps working afterwards.
        let (out, _) = shell.run_output("echo still-alive");
        assert!(out.contains("still-alive"), "tier {}: {out:?}", shell.tier);
    }
}

#[test]
fn vars_caps_names_and_answers_an_empty_request() {
    let (mut shell, _) = Shell::boot(None, no_user_files);
    assert_eq!(vars(&mut shell, 1, &[]), Vec::new());
    let many: Vec<String> = (0..20).map(|i| format!("ZDECK_T_{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let states = vars(&mut shell, 2, &many);
    assert_eq!(states.len(), zdeck_shell::script::MAX_VARS);
    assert!(states.iter().all(|(_, status)| *status == VarStatus::Unset));
}

#[test]
fn names_report_editor_variables_and_stamp_their_changes() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, |home| {
            write_bashrc(
                home,
                "export VISUAL='code --wait' EDITOR=vim MANPATH=/opt/man:\n",
            );
        });
        let first = names(&mut shell);
        assert_eq!(first.visual.as_deref(), Some("code --wait"));
        assert_eq!(first.editor.as_deref(), Some("vim"));
        assert_eq!(first.manpath.as_deref(), Some("/opt/man:"));
        // `$PATH` still arrives through the `commands` field.
        assert!(first.path.is_some());
        assert!(first.commands.iter().any(|c| c == "ls"));

        let (_, _, idle) = shell.run("true");
        let mut stamp = idle.names_stamp;
        for change in ["export EDITOR=nvim", "VISUAL=", "export MANPATH=/opt/other"] {
            let (_, _, changed) = shell.run(change);
            assert!(changed.names_stamp > stamp, "{change} on {tier:?}");
            let (_, _, same) = shell.run("true");
            assert_eq!(same.names_stamp, changed.names_stamp);
            stamp = changed.names_stamp;
        }
        let second = names(&mut shell);
        assert_eq!(second.visual, None);
        assert_eq!(second.editor.as_deref(), Some("nvim"));
        assert_eq!(second.manpath.as_deref(), Some("/opt/other"));

        // The limit counts bytes: 20,480 two-byte characters are too long.
        // Doubling builds the value quickly; Bash 3.2 replaces `${x//0/ü}`
        // on 20,000 characters too slowly for the marker timeout.
        shell.run(
            "x=\u{00fc}; for i in 1 2 3 4 5 6 7 8 9 10 11 12; do x=$x$x; done; \
             EDITOR=$x$x$x$x$x; unset x i",
        );
        let third = names(&mut shell);
        assert_eq!(third.editor, None);
        assert_eq!(third.manpath.as_deref(), Some("/opt/other"));
        let wire = shell.rsp_in.lock().unwrap().clone();
        assert!(
            !String::from_utf8_lossy(&wire).contains("\u{00fc}"),
            "oversized value crossed the wire"
        );
    }
}

#[test]
fn prompt_command_path_and_cwd_changes_arrive_on_the_same_prompt() {
    for &tier in distinct_tiers() {
        let (mut shell, _) = Shell::boot(tier, |home| {
            let moved = home.join("hook-moved");
            fs::create_dir(&moved).unwrap();
            let hook_bin = home.join("hook-bin");
            fs::create_dir(&hook_bin).unwrap();
            write_bashrc(
                home,
                &format!(
                    r#"_direnv_like() {{
  if [ "${{_HOOK_ARMED:-0}}" = 1 ]; then
    _HOOK_ARMED=0
    PATH='{bin}':"$PATH"
    cd '{moved}' || true
  fi
}}
PROMPT_COMMAND='_direnv_like'
"#,
                    bin = hook_bin.display(),
                    moved = moved.display(),
                ),
            );
        });
        let moved = fs::canonicalize(shell.home().join("hook-moved")).unwrap();
        let hook_bin = shell.home().join("hook-bin");

        let (_, _, base) = shell.run("true");
        shell.request(&ShellRequest::Submit {
            text: "_HOOK_ARMED=1".to_owned(),
        });
        shell.marker("start");
        shell.marker("end");
        let first = shell.state();
        shell.marker("ready");
        // The user PROMPT_COMMAND hook ran between __zdeck_end and __zdeck_prompt,
        // so a second state frame for the same sequence carries the updated PATH stamp and PWD.
        let second = shell.state();
        assert_eq!(second.seq, first.seq, "tier {tier:?}");
        assert!(
            second.names_stamp > base.names_stamp,
            "tier {tier:?}: expected updated stamp after hook, base={} first={} second={}",
            base.names_stamp,
            first.names_stamp,
            second.names_stamp
        );
        assert_eq!(
            fs::canonicalize(&second.cwd).unwrap(),
            moved,
            "tier {tier:?}"
        );
        let live = names(&mut shell);
        assert!(
            live.path
                .as_deref()
                .is_some_and(|p| p.contains(&hook_bin.display().to_string())),
            "tier {tier:?}: {:?}",
            live.path
        );
    }
}
