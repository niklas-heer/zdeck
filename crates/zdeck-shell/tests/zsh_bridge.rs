//! Drives the headless-ZLE bridge against the real local `zsh` over a PTY.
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
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use zdeck_core::{Generation, Seq, ShellFrame, ShellMeta, ShellNames, ShellRequest, VarStatus};
use zdeck_shell::RPC_TRIGGER;
use zdeck_shell::codec::{CodecError, decode_frame, encode_request};
use zdeck_shell::runtime::RuntimeDir;

const TIMEOUT: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(5);
const OSC: &[u8] = b"\x1b]7734;";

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
    /// Taken by [`Shell::exit_and_clean_up`].
    runtime: Option<RuntimeDir>,
    nonce: String,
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

impl Shell {
    /// Boots Zsh with an empty `$HOME`, after `setup` populates it.
    ///
    /// `setup` returns the user `ZDOTDIR` to pass through, if any.
    /// `patch` then receives the shim `ZDOTDIR` and `$HOME`, and may edit the
    /// generated shim files to stand in for system files Zsh would read.
    fn spawn(
        login: bool,
        setup: impl FnOnce(&Path) -> Option<PathBuf>,
        patch: impl FnOnce(&Path, &Path),
    ) -> Self {
        let home = tempfile::tempdir().unwrap();
        let user_zdotdir = setup(home.path());
        let nonce = nonce();
        let runtime = RuntimeDir::create(&nonce).unwrap();
        patch(runtime.zdot_dir(), home.path());

        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut cmd = CommandBuilder::new("zsh");
        cmd.arg("-i");
        if login {
            cmd.arg("-l");
        }
        cmd.env_clear();
        cmd.env("HOME", home.path());
        cmd.env("PATH", std::env::var_os("PATH").unwrap());
        cmd.env("TERM", "xterm-256color");
        cmd.env("LANG", "C.UTF-8");
        cmd.env("GIT_CONFIG_NOSYSTEM", "1");
        for (key, value) in runtime.shell_env(user_zdotdir.as_deref().map(Path::as_os_str)) {
            cmd.env(key, value);
        }
        cmd.cwd(home.path());
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);

        // Opening both FIFOs read-write never blocks and never sees EOF.
        let open_rw = |path: &Path| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(path)
                .unwrap()
        };
        let rsp_in = spawn_reader(open_rw(runtime.rsp_fifo()));
        let req = open_rw(runtime.req_fifo());
        let pty_out = spawn_reader(pty.master.try_clone_reader().unwrap());
        let writer = pty.master.take_writer().unwrap();

        Self {
            home,
            runtime: Some(runtime),
            nonce,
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
    fn boot(setup: impl FnOnce(&Path) -> Option<PathBuf>) -> (Self, ShellMeta) {
        Self::boot_with(false, setup, |_, _| {})
    }

    /// Like [`Shell::boot`], with the options of [`Shell::spawn`].
    fn boot_with(
        login: bool,
        setup: impl FnOnce(&Path) -> Option<PathBuf>,
        patch: impl FnOnce(&Path, &Path),
    ) -> (Self, ShellMeta) {
        let mut shell = Self::spawn(login, setup, patch);
        let state = shell.state();
        let end = shell.marker("end");
        assert_eq!(end.args[0], state.seq.0.to_string());
        let ready = shell.marker("ready");
        assert_eq!(ready.args, vec![state.seq.0.to_string()]);
        (shell, state)
    }

    fn home(&self) -> &Path {
        self.home.path()
    }

    fn output(&self) -> Vec<u8> {
        self.pty_out.lock().unwrap().clone()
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
                "timed out waiting for `{kind}` marker; output:\n{}",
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
                "timed out waiting for a frame; output:\n{}",
                String::from_utf8_lossy(&self.output())
            );
            thread::sleep(POLL);
        }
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
        self.req.write_all(&encode_request(request)).unwrap();
        self.req.flush().unwrap();
        self.type_bytes(RPC_TRIGGER);
    }

    /// Submits `text` and waits for it to finish; returns the `start` and `end` markers.
    fn run(&mut self, text: &str) -> (Marker, Marker, ShellMeta) {
        self.request(&ShellRequest::Submit {
            text: text.to_owned(),
        });
        self.marker("accept");
        let start = self.marker("start");
        let end = self.marker("end");
        let state = self.state();
        let ready = self.marker("ready");
        assert_eq!(end.args[0], state.seq.0.to_string());
        assert_eq!(ready.args, vec![state.seq.0.to_string()]);
        (start, end, state)
    }

    fn sync(&mut self) -> Vec<u8> {
        self.request(&ShellRequest::Sync);
        match self.frame() {
            ShellFrame::Sync { typeahead } => typeahead,
            other => panic!("expected sync frame, got {other:?}"),
        }
    }
}

impl Shell {
    /// Exits Zsh through the bridge, waits for it, and removes the runtime
    /// directory the way the host does.
    fn exit_and_clean_up(&mut self) {
        self.request(&ShellRequest::Submit {
            text: "exit".to_owned(),
        });
        let deadline = Instant::now() + TIMEOUT;
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "zsh did not exit");
            thread::sleep(POLL);
        }
        let runtime = self.runtime.take().unwrap();
        let root = runtime.root().to_path_buf();
        runtime.cleanup().unwrap();
        assert!(!root.exists());
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

const fn no_user_files(_: &Path) -> Option<PathBuf> {
    None
}

#[test]
fn boot_emits_state_end_and_ready_with_nonce() {
    let (shell, state) = Shell::boot(no_user_files);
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
    assert!(secs.parse::<u64>().unwrap() > 1_600_000_000);
    assert!(micros.chars().all(|c| c.is_ascii_digit()));
}

#[test]
fn submit_runs_command_and_reports_new_cwd() {
    let (mut shell, _) = Shell::boot(no_user_files);
    let (start, end, state) = shell.run("echo hello && cd /tmp");
    assert_eq!(start.args[0], "1");
    assert_eq!(end.args[0], "2");
    assert_eq!(end.args[1], "0");
    let output = shell.output();
    let between = String::from_utf8_lossy(&output[start.end..end.at]);
    assert!(between.contains("hello\r\n"), "output: {between:?}");
    assert_eq!(state.seq, Seq(2));
    assert_eq!(state.cwd, "/tmp");
    assert_eq!(state.exit_code, 0);
    assert_eq!(state.pipestatus, vec![0]);
}

#[test]
fn failing_commands_report_exit_and_pipestatus() {
    let (mut shell, _) = Shell::boot(no_user_files);
    let (_, end, state) = shell.run("false");
    assert_eq!(end.args[1], "1");
    assert_eq!(state.exit_code, 1);
    assert_eq!(state.pipestatus, vec![1]);

    let (_, end, state) = shell.run("true | (exit 3) | true");
    assert_eq!(end.args[1], "0");
    assert_eq!(state.pipestatus, vec![0, 3, 0]);

    let (_, _, state) = shell.run("sleep 30 &");
    assert_eq!(state.jobs, 1);
}

#[test]
fn incomplete_line_enters_continuation_and_abort_returns_to_prompt() {
    let (mut shell, _) = Shell::boot(no_user_files);
    shell.request(&ShellRequest::Submit {
        text: "for x in a b; do".to_owned(),
    });
    shell.marker("accept");
    shell.marker("cont");
    assert!(!shell.pending_kinds().contains(&"start".to_owned()));

    shell.request(&ShellRequest::Abort);
    let end = shell.marker("end");
    let state = shell.state();
    let ready = shell.marker("ready");
    assert_eq!(end.args[0], state.seq.0.to_string());
    assert_eq!(ready.args[0], state.seq.0.to_string());

    // The aborted loop never ran and the shell accepts commands again.
    let (start, end, _) = shell.run("echo back");
    let output = shell.output();
    let between = String::from_utf8_lossy(&output[start.end..end.at]);
    assert!(between.contains("back\r\n"), "output: {between:?}");
    assert!(!between.contains("\r\na\r\n"));
    assert_eq!(end.args[1], "0");
}

#[test]
fn typeahead_during_command_is_returned_by_sync_without_running() {
    let (mut shell, _) = Shell::boot(no_user_files);
    let typed: &[u8] = "echo typed \u{00fc} 'q' $x\t\x1b[A".as_bytes();
    shell.request(&ShellRequest::Submit {
        text: "sleep 0.3".to_owned(),
    });
    shell.marker("start");
    shell.type_bytes(typed);
    shell.marker("end");
    shell.state();
    shell.marker("ready");
    assert_eq!(shell.sync(), typed);
    // The buffer was drained.
    assert_eq!(shell.sync(), b"");

    // Enter (CR) is held too, not executed. A typed LF would also arrive as CR:
    // the cooked tty maps CR to LF and ZLE swaps LF back to CR.
    let marker_file = shell.home().join("ran");
    let typed = format!("touch {}\r", marker_file.display());
    shell.request(&ShellRequest::Submit {
        text: "sleep 0.3".to_owned(),
    });
    shell.marker("start");
    shell.type_bytes(typed.as_bytes());
    shell.marker("end");
    shell.state();
    shell.marker("ready");
    assert_eq!(shell.sync(), typed.as_bytes());
    thread::sleep(Duration::from_millis(100));
    assert!(!marker_file.exists());
    assert!(!shell.pending_kinds().contains(&"start".to_owned()));
}

#[test]
fn completion_captures_git_subcommands_without_touching_prompt() {
    let (mut shell, _) = Shell::boot(no_user_files);
    shell.request(&ShellRequest::Complete {
        generation: Generation(7),
        buffer: "git chec".to_owned(),
        cursor: 8,
    });
    let ShellFrame::Candidates { generation, items } = shell.frame() else {
        panic!("expected candidates");
    };
    assert_eq!(generation, Generation(7));
    let checkout = items
        .iter()
        .find(|c| c.value == "checkout")
        .unwrap_or_else(|| panic!("no checkout in {items:?}"));
    assert_eq!(checkout.display, "checkout");
    let description = checkout.description.as_deref().unwrap();
    assert_ne!(description, "");
    assert!(!description.contains(" -- "));
    assert!(items.iter().all(|c| c.value.starts_with("chec")));

    // The editor buffer is left empty and the prompt keeps working.
    assert_eq!(shell.sync(), b"");
    assert!(!shell.pending_kinds().contains(&"start".to_owned()));
    let (_, end, _) = shell.run("echo ok");
    assert_eq!(end.args[1], "0");
}

#[test]
fn completion_cursor_is_a_byte_offset_and_marks_directories() {
    let (mut shell, _) = Shell::boot(|home| {
        fs::create_dir(home.join("dir-\u{00e4}")).unwrap();
        fs::write(home.join("dir-file"), b"").unwrap();
        None
    });
    // Cursor sits after `ls dir-` with a multibyte word following it.
    let buffer = "ls dir- \u{00fc}\u{00fc}".to_owned();
    shell.request(&ShellRequest::Complete {
        generation: Generation(1),
        buffer,
        cursor: 7,
    });
    let ShellFrame::Candidates { items, .. } = shell.frame() else {
        panic!("expected candidates");
    };
    let mut values: Vec<_> = items.iter().map(|c| (c.value.as_str(), c.suffix)).collect();
    values.sort_unstable();
    assert_eq!(
        values,
        vec![
            ("dir-file", zdeck_core::Suffix::Space),
            ("dir-\u{00e4}", zdeck_core::Suffix::Slash)
        ]
    );
    assert_eq!(shell.sync(), b"");
}

#[test]
fn names_lists_aliases_functions_builtins() {
    let (mut shell, _) = Shell::boot(|home| {
        fs::write(
            home.join(".zshrc"),
            "alias zdeckll='ls -l'\nzdeckfn() { :; }\nhash -d zdeckdir=/tmp\n",
        )
        .unwrap();
        None
    });
    shell.request(&ShellRequest::Names);
    let ShellFrame::Names(names) = shell.frame() else {
        panic!("expected names");
    };
    assert!(names.aliases.contains(&"zdeckll".to_owned()));
    assert!(names.functions.contains(&"zdeckfn".to_owned()));
    assert!(!names.functions.iter().any(|f| f.starts_with("__zdeck")));
    assert!(names.builtins.contains(&"cd".to_owned()));
    assert!(names.named_dirs.contains(&"zdeckdir".to_owned()));
}

#[test]
fn names_stamp_changes_when_aliases_change() {
    let (mut shell, boot) = Shell::boot(no_user_files);
    let (_, _, same) = shell.run("true");
    assert_eq!(same.names_stamp, boot.names_stamp);
    let (_, _, changed) = shell.run("alias zz=ls");
    assert!(changed.names_stamp > boot.names_stamp);
}

fn names(shell: &mut Shell) -> ShellNames {
    shell.request(&ShellRequest::Names);
    match shell.frame() {
        ShellFrame::Names(names) => names,
        other => panic!("expected names frame, got {other:?}"),
    }
}

#[test]
fn names_lists_external_commands_from_path() {
    let (mut shell, _) = Shell::boot(no_user_files);
    let names = names(&mut shell);
    assert!(
        names.commands.iter().any(|c| c == "sh"),
        "{:?}",
        names.commands
    );
    assert!(names.commands.iter().any(|c| c == "ls"));
    assert!(names.commands.len() <= zdeck_shell::script::MAX_COMMANDS);
}

#[test]
fn names_stamp_and_commands_follow_path_changes() {
    let (mut shell, boot) = Shell::boot(|home| {
        let bin = home.join("zbin");
        fs::create_dir(&bin).unwrap();
        let tool = bin.join("zdeck-probe-tool");
        fs::write(&tool, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        None
    });
    assert!(
        !names(&mut shell)
            .commands
            .iter()
            .any(|c| c == "zdeck-probe-tool")
    );
    let (_, _, changed) = shell.run("PATH=$HOME/zbin:$PATH");
    assert!(changed.names_stamp > boot.names_stamp);
    let (_, _, same) = shell.run("true");
    assert_eq!(same.names_stamp, changed.names_stamp);
    let updated = names(&mut shell);
    assert!(
        updated.commands.iter().any(|c| c == "zdeck-probe-tool"),
        "{:?}",
        updated.commands
    );
    assert!(
        updated
            .path
            .as_deref()
            .is_some_and(|path| path.contains("/zbin")),
        "expected updated $PATH to include zbin, got {:?}",
        updated.path
    );
}

#[test]
fn nonce_and_control_fds_do_not_reach_children() {
    let (mut shell, _) = Shell::boot(no_user_files);
    let home = shell.home().to_path_buf();
    let (_, end, _) = shell.run(&format!(
        "env > {0}/env.txt; if [ -d /proc/self/fd ]; then ls -l /proc/self/fd/; else sh -c 'lsof -p $$' 2>/dev/null || ls -l /dev/fd/; fi > {0}/fds.txt",
        home.display()
    ));
    assert_eq!(end.args[1], "0");
    let env = fs::read_to_string(home.join("env.txt")).unwrap();
    assert!(env.contains("HOME="));
    assert!(!env.contains(&shell.nonce), "nonce leaked: {env}");
    assert!(!env.contains("__zdeck"));
    assert!(!env.contains("ZDECK_USER_ZDOTDIR"));
    assert!(!env.contains("ZDOTDIR="), "shim ZDOTDIR leaked: {env}");
    let fds = fs::read_to_string(home.join("fds.txt")).unwrap();
    let root = shell.runtime.as_ref().unwrap().root().to_path_buf();
    let runtime = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    assert!(
        !fds.contains(root.to_str().unwrap()) && !fds.contains(runtime.to_str().unwrap()),
        "control fd leaked: {fds}"
    );
    assert!(!fds.contains("pipe:"), "pipe fd leaked: {fds}");
}

#[test]
fn user_zshenv_setting_zdotdir_is_respected() {
    let (mut shell, _) = Shell::boot(|home| {
        let cfg = home.join("cfg");
        fs::create_dir(&cfg).unwrap();
        fs::write(home.join(".zshenv"), "ZDOTDIR=$HOME/cfg\n").unwrap();
        fs::write(cfg.join(".zshrc"), "typeset -g ZDECK_TEST_RC=cfg\n").unwrap();
        fs::write(home.join(".zshrc"), "typeset -g ZDECK_TEST_RC=home\n").unwrap();
        None
    });
    let home = shell.home().to_path_buf();
    shell.run(&format!(
        "print -r -- \"$ZDOTDIR|$ZDECK_TEST_RC\" > {}/out.txt",
        home.display()
    ));
    let out = fs::read_to_string(home.join("out.txt")).unwrap();
    assert_eq!(out.trim_end(), format!("{}/cfg|cfg", home.display()));
}

#[test]
fn passed_user_zdotdir_is_restored_for_user_files() {
    let (mut shell, _) = Shell::boot(|home| {
        let zd = home.join("zd");
        fs::create_dir(&zd).unwrap();
        fs::write(zd.join(".zshenv"), "typeset -g ZDECK_TEST_ENV=$ZDOTDIR\n").unwrap();
        fs::write(zd.join(".zshrc"), "typeset -g ZDECK_TEST_RC=zd\n").unwrap();
        Some(zd)
    });
    let home = shell.home().to_path_buf();
    shell.run(&format!(
        "print -r -- \"$ZDOTDIR|$ZDECK_TEST_ENV|$ZDECK_TEST_RC\" > {0}/out.txt; env > {0}/env.txt",
        home.display()
    ));
    let zd = home.join("zd");
    let out = fs::read_to_string(home.join("out.txt")).unwrap();
    assert_eq!(out.trim_end(), format!("{0}|{0}|zd", zd.display()));
    // The originally exported ZDOTDIR stays exported with the user's value.
    let env = fs::read_to_string(home.join("env.txt")).unwrap();
    assert!(
        env.lines()
            .any(|l| l == format!("ZDOTDIR={}", zd.display()))
    );
}

#[test]
fn spelling_correction_never_blocks_before_preexec() {
    let (mut shell, _) = Shell::boot(|home| {
        fs::write(home.join(".zshrc"), "setopt correct correct_all\n").unwrap();
        None
    });
    // `ehco` is one transposition away from the `echo` builtin, which would
    // trigger a `correct 'ehco' to 'echo' [nyae]?` prompt with `correct` set.
    let (start, end, state) = shell.run("ehco hi");
    assert_eq!(state.exit_code, 127);
    assert_eq!(end.args[1], "127");
    let output = shell.output();
    let text = String::from_utf8_lossy(&output[..end.at]);
    assert!(!text.contains("[nyae]"), "correction prompt: {text:?}");
    let between = String::from_utf8_lossy(&output[start.end..end.at]);
    assert!(between.contains("command not found"), "output: {between:?}");
}

/// Submits `text`, which fails before `preexec`, and returns the text between
/// `accept` and `echoed`, and between `echoed` and `end`.
fn submit_failing_line(shell: &mut Shell, text: &str) -> (String, String) {
    shell.request(&ShellRequest::Submit {
        text: text.to_owned(),
    });
    let accept = shell.marker("accept");
    let echoed = shell.marker("echoed");
    assert_eq!(echoed.args, Vec::<String>::new());
    let end = shell.marker("end");
    let state = shell.state();
    shell.marker("ready");
    assert_ne!(state.exit_code, 0);
    let output = shell.output();
    let before = String::from_utf8_lossy(&output[accept.end..echoed.at]).into_owned();
    let after = String::from_utf8_lossy(&output[echoed.end..end.at]).into_owned();
    // The line never reached `preexec`.
    let start = shell
        .markers_from(accept.end)
        .into_iter()
        .find(|m| m.kind == "start");
    assert!(start.is_none_or(|m| m.at > end.at), "start fired");
    (before, after)
}

#[test]
fn echoed_marker_precedes_parse_and_history_errors() {
    let (mut shell, _) = Shell::boot(no_user_files);

    let (before, after) = submit_failing_line(&mut shell, "echo )");
    assert!(before.contains("echo )"), "echo: {before:?}");
    assert!(!before.contains("parse error"), "early error: {before:?}");
    assert!(after.contains("parse error"), "diagnostics: {after:?}");

    let (before, after) = submit_failing_line(&mut shell, "!nonexistent_history_xyz");
    assert!(
        before.contains("!nonexistent_history_xyz"),
        "echo: {before:?}"
    );
    assert!(
        !before.contains("event not found"),
        "early error: {before:?}"
    );
    assert!(after.contains("event not found"), "diagnostics: {after:?}");

    // Successful commands emit `echoed` between `accept` and `start`.
    shell.request(&ShellRequest::Submit {
        text: "echo fine".to_owned(),
    });
    let accept = shell.marker("accept");
    let echoed = shell.marker("echoed");
    let start = shell.marker("start");
    assert!(accept.end <= echoed.at && echoed.end <= start.at);
    shell.marker("end");
    shell.state();
    shell.marker("ready");
}

fn history(shell: &mut Shell, limit: usize) -> Vec<String> {
    shell.request(&ShellRequest::History { limit });
    match shell.frame() {
        ShellFrame::History(entries) => entries,
        other => panic!("expected history frame, got {other:?}"),
    }
}

#[test]
fn history_returns_histfile_entries_oldest_first() {
    let (mut shell, _) = Shell::boot(|home| {
        fs::write(
            home.join(".zshrc"),
            "HISTFILE=$HOME/.zsh_history\nHISTSIZE=1000\nSAVEHIST=1000\n",
        )
        .unwrap();
        fs::write(
            home.join(".zsh_history"),
            "echo one\ngit status\nls -la \u{00fc}\n",
        )
        .unwrap();
        None
    });
    assert_eq!(
        history(&mut shell, 50),
        vec!["echo one", "git status", "ls -la \u{00fc}"]
    );
    assert_eq!(
        history(&mut shell, 2),
        vec!["git status", "ls -la \u{00fc}"]
    );
    assert_eq!(history(&mut shell, 0), Vec::<String>::new());

    // Commands submitted through the bridge join the end of the history.
    shell.run("echo four");
    assert_eq!(
        history(&mut shell, 50),
        vec!["echo one", "git status", "ls -la \u{00fc}", "echo four"]
    );
    // The editor buffer is untouched and the prompt keeps working.
    assert_eq!(shell.sync(), b"");
    let (_, end, _) = shell.run("true");
    assert_eq!(end.args[1], "0");
}

#[test]
fn history_is_empty_without_events() {
    let (mut shell, _) = Shell::boot(|home| {
        fs::write(home.join(".zshrc"), "HISTSIZE=0\n").unwrap();
        None
    });
    assert_eq!(history(&mut shell, 500), Vec::<String>::new());
    // Zsh clamps `HISTSIZE` to 1, so only the latest event survives.
    shell.run("echo first");
    shell.run("echo second");
    assert_eq!(history(&mut shell, 500), vec!["echo second"]);
    let (mut shell, _) = Shell::boot(no_user_files);
    assert_eq!(history(&mut shell, 500), Vec::<String>::new());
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
            assert_eq!(echoed, Generation(generation));
            states.into_iter().map(|v| (v.name, v.status)).collect()
        }
        other => panic!("expected vars frame, got {other:?}"),
    }
}

#[test]
fn vars_reports_set_empty_and_unset_without_values() {
    let (mut shell, _) = Shell::boot(|home| {
        fs::write(
            home.join(".zshrc"),
            format!(
                "ZDECK_T_SET='{SECRET}'\nZDECK_T_EMPTY=\ntypeset -a ZDECK_T_ARR=(one)\n\
                 unset ZDECK_T_UNSET\n"
            ),
        )
        .unwrap();
        None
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
        ]
    );
    // No value, and nothing evaluated.
    let wire = shell.rsp_in.lock().unwrap().clone();
    assert!(
        !String::from_utf8_lossy(&wire).contains(SECRET),
        "secret leaked over the wire"
    );
    assert!(!String::from_utf8_lossy(&shell.output()).contains(SECRET));
    assert!(!pwned.exists());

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
        ]
    );
    // The editor buffer is untouched and the prompt keeps working.
    assert_eq!(shell.sync(), b"");
    let (_, end, _) = shell.run("true");
    assert_eq!(end.args[1], "0");
}

#[test]
fn vars_caps_names_and_answers_an_empty_request() {
    let (mut shell, _) = Shell::boot(no_user_files);
    assert_eq!(vars(&mut shell, 1, &[]), Vec::new());
    let many: Vec<String> = (0..20).map(|i| format!("ZDECK_T_{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let states = vars(&mut shell, 2, &many);
    assert_eq!(states.len(), zdeck_shell::script::MAX_VARS);
    assert!(states.iter().all(|(_, status)| *status == VarStatus::Unset));
}

#[test]
fn vars_under_xtrace_never_leaks_secret_value_and_reads_real_reply() {
    const XTRACE_SECRET: &str = "zdeck-xtrace-secret-value-9911";
    let (mut shell, _) = Shell::boot(no_user_files);
    shell.run(&format!(
        "export ZDECK_XTRACE_SECRET='{XTRACE_SECRET}'; REPLY=userval; set -x"
    ));
    let pre_len = shell.output().len();
    let states = vars(&mut shell, 77, &["ZDECK_XTRACE_SECRET", "REPLY", "reply"]);
    assert_eq!(
        states,
        vec![
            ("ZDECK_XTRACE_SECRET".to_owned(), VarStatus::Set),
            ("REPLY".to_owned(), VarStatus::Set),
            ("reply".to_owned(), VarStatus::Unset),
        ]
    );
    let after = String::from_utf8_lossy(&shell.output()[pre_len..]).into_owned();
    assert!(
        !after.contains(XTRACE_SECRET),
        "secret leaked under set -x: {after:?}"
    );
}

/// What Apple's `/etc/zshrc` does with the history.
const GLOBAL_HISTORY: &str =
    "HISTFILE=${ZDOTDIR:-$HOME}/.zsh_history\nHISTSIZE=2000\nSAVEHIST=1000\n";

fn append(path: &Path, text: &str) {
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// Creates the user's own `ZDOTDIR` when `custom`; `$HOME` serves otherwise.
fn user_zdotdir(home: &Path, custom: bool) -> Option<PathBuf> {
    custom.then(|| {
        let dir = home.join("zd");
        fs::create_dir(&dir).unwrap();
        dir
    })
}

/// Every combination of login shell and custom `ZDOTDIR`.
const STARTUPS: [(bool, bool); 4] = [(false, false), (false, true), (true, false), (true, true)];

#[test]
fn history_placed_in_the_shim_by_a_global_file_survives_cleanup() {
    for (login, custom) in STARTUPS {
        let (mut shell, _) = Shell::boot_with(
            login,
            |home| user_zdotdir(home, custom),
            // Runs where Zsh reads the global `zshrc`: after the last shim
            // file before `.zshrc`, with `ZDOTDIR` still naming the shim.
            |shim, _| {
                let last = if login { ".zprofile" } else { ".zshenv" };
                append(&shim.join(last), GLOBAL_HISTORY);
            },
        );
        let real = if custom {
            shell.home().join("zd")
        } else {
            shell.home().to_path_buf()
        };
        shell.run("print -r -- $HISTFILE > $HOME/histfile; : zdeck-persisted");
        assert_eq!(
            fs::read_to_string(shell.home().join("histfile")).unwrap(),
            format!("{}/.zsh_history\n", real.display()),
            "login={login} custom={custom}"
        );
        shell.exit_and_clean_up();
        let saved = fs::read_to_string(real.join(".zsh_history")).unwrap();
        assert!(saved.contains(": zdeck-persisted"), "{saved:?}");
    }
}

// macOS reads its real `/etc/zshrc`, which replaces this choice.
#[cfg(not(target_os = "macos"))]
#[test]
fn histfile_chosen_by_the_user_is_left_alone() {
    let (mut shell, _) = Shell::boot(|home| {
        fs::write(home.join(".zshenv"), "HISTFILE=$HOME/mine/.history\n").unwrap();
        None
    });
    let home = shell.home().to_path_buf();
    shell.run("print -r -- $HISTFILE > $HOME/histfile");
    assert_eq!(
        fs::read_to_string(home.join("histfile")).unwrap(),
        format!("{}/mine/.history\n", home.display())
    );
}

/// Boots Zsh as if on macOS, with `$HOME/etc-zshrc` in place of `/etc/zshrc`.
///
/// Each startup file logs the state it runs in to `$HOME/log`. `zshenv` is
/// added to the user's `.zshenv`.
fn boot_like_macos(login: bool, custom: bool, zshenv: &str) -> Shell {
    let (shell, _) = Shell::boot_with(
        login,
        |home| {
            let zdotdir = user_zdotdir(home, custom);
            let dir = zdotdir.as_deref().unwrap_or(home);
            fs::write(
                home.join("etc-zshrc"),
                format!(
                    "print -r -- \"global $options[globalrcs] ${{ZDOTDIR-unset}}\" >> $HOME/log\n\
                     SHELL_SESSION_DIR=${{ZDOTDIR:-$HOME}}/.zsh_sessions\n{GLOBAL_HISTORY}"
                ),
            )
            .unwrap();
            fs::write(
                dir.join(".zshenv"),
                format!("OSTYPE=darwin24.0\n{zshenv}\n"),
            )
            .unwrap();
            for (file, vars) in [
                (
                    ".zshrc",
                    "${ZDOTDIR-unset} ${SHELL_SESSION_DIR-unset} ${+__zdeck_defer_etc_zshrc}",
                ),
                (".zlogin", "${ZDOTDIR-unset}"),
            ] {
                fs::write(
                    dir.join(file),
                    format!("print -r -- \"{file} $options[globalrcs] {vars}\" >> $HOME/log\n"),
                )
                .unwrap();
            }
            zdotdir
        },
        |shim, home| {
            let fake = home.join("etc-zshrc");
            for file in [".zshenv", ".zprofile", ".zshrc"] {
                let path = shim.join(file);
                let text = fs::read_to_string(&path).unwrap();
                fs::write(&path, text.replace("/etc/zshrc", fake.to_str().unwrap())).unwrap();
            }
            // The state in which Zsh decides about its next global file.
            for file in [".zshenv", ".zprofile"] {
                append(
                    &shim.join(file),
                    &format!("print -r -- \"after-{file} $options[globalrcs]\" >> $HOME/log\n"),
                );
            }
        },
    );
    shell
}

#[test]
fn macos_global_zshrc_runs_once_with_the_users_zdotdir() {
    for (login, custom) in STARTUPS {
        let mut shell = boot_like_macos(login, custom, "");
        let home = shell.home().to_path_buf();
        let real = if custom {
            home.join("zd")
        } else {
            home.clone()
        };
        let zdotdir = if custom {
            real.display().to_string()
        } else {
            "unset".to_owned()
        };
        let zshrc = format!(".zshrc on {zdotdir} {}/.zsh_sessions 0", real.display());
        let global = format!("global on {zdotdir}");
        let zlogin = format!(".zlogin on {zdotdir}");
        // `off` right before `.zshrc` keeps Zsh from reading the global file
        // itself; `/etc/zprofile` and `/etc/zlogin` still see `on`.
        let expected = if login {
            vec![
                "after-.zshenv on",
                "after-.zprofile off",
                &global,
                &zshrc,
                &zlogin,
            ]
        } else {
            vec!["after-.zshenv off", &global, &zshrc]
        };
        let log = fs::read_to_string(home.join("log")).unwrap();
        assert_eq!(log.lines().collect::<Vec<_>>(), expected);

        shell.run(": zdeck-persisted");
        shell.exit_and_clean_up();
        let saved = fs::read_to_string(real.join(".zsh_history")).unwrap();
        assert!(saved.contains(": zdeck-persisted"), "{saved:?}");
    }
}

#[test]
fn global_zshrc_is_not_forced_on_users_or_other_systems() {
    for login in [false, true] {
        // A user who disabled global files stays without them.
        let shell = boot_like_macos(login, false, "unsetopt global_rcs");
        let log = fs::read_to_string(shell.home().join("log")).unwrap();
        assert!(!log.contains("global "), "{log}");
        assert!(log.contains(".zshrc off unset unset 0"), "{log}");
        assert!(!log.contains(" on"), "{log}");

        // Elsewhere Zsh keeps reading its own global file, wherever that is.
        let shell = boot_like_macos(login, false, "OSTYPE=linux-gnu");
        let log = fs::read_to_string(shell.home().join("log")).unwrap();
        assert!(!log.contains("global "), "{log}");
        assert!(!log.contains(" off"), "{log}");
    }
}

#[test]
fn names_report_editor_variables_and_stamp_their_changes() {
    let (mut shell, boot) = Shell::boot(|home| {
        fs::write(
            home.join(".zshrc"),
            "export VISUAL='code --wait' EDITOR=vim MANPATH=/opt/man:\n",
        )
        .unwrap();
        None
    });
    let first = names(&mut shell);
    assert_eq!(first.visual.as_deref(), Some("code --wait"));
    assert_eq!(first.editor.as_deref(), Some("vim"));
    assert_eq!(first.manpath.as_deref(), Some("/opt/man:"));
    assert!(first.path.is_some());

    let mut stamp = boot.names_stamp;
    for change in [
        "export EDITOR=nvim",
        "unset VISUAL",
        "export MANPATH=/opt/other",
    ] {
        let (_, _, changed) = shell.run(change);
        assert!(changed.names_stamp > stamp, "{change}");
        let (_, _, same) = shell.run("true");
        assert_eq!(same.names_stamp, changed.names_stamp);
        stamp = changed.names_stamp;
    }
    let second = names(&mut shell);
    assert_eq!(second.visual, None);
    assert_eq!(second.editor.as_deref(), Some("nvim"));
    assert_eq!(second.manpath.as_deref(), Some("/opt/other"));

    // The limit counts bytes: 20,000 two-byte characters are too long.
    shell.run("export EDITOR=${(l:20000::\u{00fc}:)}");
    let third = names(&mut shell);
    assert_eq!(third.editor, None);
    assert_eq!(third.manpath.as_deref(), Some("/opt/other"));
    let wire = shell.rsp_in.lock().unwrap().clone();
    assert!(
        !String::from_utf8_lossy(&wire).contains("\u{00fc}"),
        "oversized value crossed the wire"
    );
}

#[test]
// `${PWD:A}` is Zsh, not a format argument.
#[allow(clippy::literal_string_with_formatting_args)]
fn user_precmd_changes_reach_the_same_prompt() {
    // Works like direnv: the hook edits the environment after a `cd`.
    // `:A` resolves links: on macOS `$HOME` is below `/var`, `$PWD` below `/private/var`.
    let (mut shell, boot) = Shell::boot(|home| {
        let bin = home.join("proj/bin");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("zdeck-probe-tool"), "#!/bin/sh\n").unwrap();
        fs::write(
            home.join(".zshrc"),
            "_envhook() {\n\
               if [[ ${PWD:A} == ${HOME:A}/proj && $path[1] != $PWD/bin ]]; then\n\
                 path=($PWD/bin $path)\n\
                 export EDITOR=proj-editor VIRTUAL_ENV=$PWD/venv\n\
               fi\n\
               return 7\n\
             }\n\
             precmd_functions=(_envhook)\n",
        )
        .unwrap();
        None
    });
    let (_, end, before) = shell.run("cd proj; (exit 3)");
    // The first report precedes the hook, the second follows it.
    let after = shell.state();
    assert_eq!(end.args[1], "3");
    assert_eq!(after.seq, before.seq);
    assert_eq!((after.exit_code, &after.pipestatus), (3, &vec![3]));
    assert_eq!(after.cwd, before.cwd);
    assert_eq!(before.venv, None);
    assert_eq!(after.venv.as_deref(), Some("venv"));
    assert!(before.names_stamp >= boot.names_stamp);
    assert!(after.names_stamp > before.names_stamp);
    let names = names(&mut shell);
    assert!(names.path.unwrap().contains("/proj/bin:"));
    assert_eq!(names.editor.as_deref(), Some("proj-editor"));
    assert!(names.commands.iter().any(|c| c == "zdeck-probe-tool"));

    // An idle hook causes no second report: the next frame answers `sync`.
    let (_, _, idle) = shell.run("true");
    assert_eq!(idle.names_stamp, after.names_stamp);
    assert_eq!(shell.sync(), b"");
}

#[test]
fn precmd_report_precedes_the_prompt_and_survives_one_shot_hooks() {
    let (mut shell, _) = Shell::boot(no_user_files);
    shell.run(
        "_once() { PATH=$HOME/once:$PATH; precmd_functions=(__zdeck_end __zdeck_prompt) }; \
         precmd_functions=(__zdeck_end _once __zdeck_prompt)",
    );
    // `ready` was seen, so the second report is already in the FIFO, ahead of
    // the answer to a request the host sends after it.
    shell.request(&ShellRequest::Sync);
    assert!(matches!(shell.frame(), ShellFrame::State(_)));
    assert!(matches!(shell.frame(), ShellFrame::Sync { .. }));
    assert!(names(&mut shell).path.unwrap().contains("/once:"));
}
