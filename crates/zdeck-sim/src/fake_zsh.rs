//! Deterministic fake Zsh actor speaking the OSC 7734 + FIFO protocol.
//!
//! [`FakeZsh`] stands in for the persistent Zsh process behind the PTY. It
//! speaks the exact wire protocol of the real integration:
//!
//! - in-band markers `ESC ] 7734 ; <nonce> ; <verb> [; <arg>...] BEL` with the
//!   verbs `end`, `ready`, `accept`, `start`, and `cont`;
//! - out-of-band [`ShellFrame`] responses (`State`, `Sync`, `Candidates`,
//!   `Names`) for [`ShellRequest`]s received over the request FIFO.
//!
//! Foreground commands run as small step programs ([`ZshStep`]) driven by the
//! simulator's virtual clock: they can print, sleep, wait for a key, change
//! directory, spawn background jobs, or exit the shell. Built-in command names
//! model the scenarios the simulator needs, including fault injection:
//!
//! | Command line            | Behavior                                                     |
//! |-------------------------|--------------------------------------------------------------|
//! | `true`, `:`             | exit 0                                                        |
//! | `false`                 | exit 1                                                        |
//! | `(exit N)`              | exit `N`                                                      |
//! | `echo ARGS`             | prints `ARGS` and a newline                                   |
//! | `printf FMT`            | prints `FMT` (escapes decoded) with no implicit newline       |
//! | `cd [DIR]`              | changes the reported cwd                                      |
//! | `pwd`                   | prints the cwd                                                |
//! | `sleep SECS`            | sleeps `SECS` (fractional allowed) of virtual time            |
//! | `vim`, `less`, `htop`, `tui` | alt-screen app; exits cleanly on `q`                      |
//! | `tui-crash`             | enters alt screen + mouse mode, then dies with 139 (fault)    |
//! | `leak-modes`            | leaves mouse tracking and a scroll region active (fault)      |
//! | `spoof-marker`          | prints OSC 7734 markers carrying a wrong nonce (fault)        |
//! | `CMD &`                 | background job printing later while at the prompt             |
//! | `exit [N]`              | the shell itself exits                                        |
//! | anything else           | `zsh: command not found` with exit 127                        |
//!
//! Lines with unbalanced quotes, a trailing `\`, `|`, `&&`, `||`, or an
//! unclosed `do`/`then`/`{` trigger the `PS2` continuation marker instead.

use std::collections::{BTreeMap, VecDeque};

use zdeck_core::{
    Candidate, CandidateKind, Generation, Micros, Seq, ShellFrame, ShellMeta, ShellNames,
    ShellRequest, Size, SourceId, Suffix,
};

/// Output of the fake `compile-fail` command: two locations, a URL, and a hex id.
pub const COMPILE_FAIL_OUTPUT: &[u8] = b"error[E0308]: mismatched types\r\n \
--> src/main.rs:42:7\r\n  = note: see docs/guide.md:3 and https://example.com/E0308\r\n\
commit deadbeefcafe1234\r\n";

/// One unit of output produced by the fake shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZshOutput {
    /// Bytes written to the PTY master (terminal output, markers, noise).
    Pty(Vec<u8>),
    /// Frame written to the response FIFO.
    Frame(Box<ShellFrame>),
    /// The shell process exited and the PTY closed.
    Closed {
        /// Shell exit status.
        exit_code: Option<i32>,
    },
}

impl ZshOutput {
    fn frame(frame: ShellFrame) -> Self {
        Self::Frame(Box::new(frame))
    }
}

/// Lifecycle phase of the fake shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZshPhase {
    /// [`FakeZsh::boot`] has not been called yet.
    #[default]
    NotStarted,
    /// ZLE is idle at the primary prompt and services RPC requests.
    Prompt,
    /// ZLE shows the secondary `PS2` prompt for an incomplete command.
    Continuation,
    /// A foreground command is executing.
    Running,
    /// The shell exited.
    Exited,
}

/// A single step of a foreground command program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZshStep {
    /// Write raw bytes to the PTY.
    Output(Vec<u8>),
    /// Block for a span of virtual time.
    Sleep(Micros),
    /// Block until `byte` is written to the PTY; other input is consumed by the app.
    WaitForKey(u8),
    /// Change the shell's working directory.
    SetCwd(String),
    /// Spawn a background job that prints `output` after `delay`.
    Background {
        /// Delay before the job prints and finishes.
        delay: Micros,
        /// Bytes the job writes when it fires.
        output: Vec<u8>,
        /// Job label used in the completion notice.
        label: String,
    },
    /// Finish the foreground command with this exit status.
    Finish(i32),
    /// Exit the shell process itself.
    ShellExit(i32),
}

/// Tunable behavior of [`FakeZsh`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeZshConfig {
    /// Initial working directory.
    pub cwd: String,
    /// Home directory used for `cd` with no argument and `~` expansion.
    pub home: String,
    /// Echo bytes typed during a foreground command (cooked-mode TTY echo).
    pub echo_typeahead: bool,
    /// Emit ZLE redraw noise (typeahead echo after `ready`, clear-line on sync).
    pub zle_redraw_noise: bool,
    /// Seconds added to virtual time when formatting `EPOCHREALTIME`.
    pub epoch_base_secs: u64,
    /// Delay before a `CMD &` background job prints.
    pub background_delay: Micros,
    /// Optional startup banner printed before the first prompt.
    pub motd: Option<String>,
    /// Emit wrong-nonce markers before the genuine boot markers.
    pub spoof_on_boot: bool,
    /// Symbol tables returned for [`ShellRequest::Names`].
    pub names: ShellNames,
    /// Command words offered by [`ShellRequest::Complete`].
    pub completion_words: Vec<String>,
}

impl Default for FakeZshConfig {
    fn default() -> Self {
        Self {
            cwd: String::from("/home/sim"),
            home: String::from("/home/sim"),
            echo_typeahead: true,
            zle_redraw_noise: true,
            epoch_base_secs: 1_700_000_000,
            background_delay: Micros::from_millis(50),
            motd: None,
            spoof_on_boot: false,
            names: ShellNames {
                aliases: vec![String::from("ll")],
                functions: vec![String::from("mkcd")],
                builtins: vec![
                    String::from("cd"),
                    String::from("echo"),
                    String::from("printf"),
                    String::from("exit"),
                ],
                named_dirs: Vec::new(),
                alias_values: std::collections::BTreeMap::from([(
                    String::from("ll"),
                    String::from("ls -la"),
                )]),
                commands: Vec::new(),
                path: None,
                visual: None,
                editor: None,
                manpath: None,
            },
            completion_words: vec![
                String::from("git"),
                String::from("grep"),
                String::from("ls"),
                String::from("less"),
                String::from("sleep"),
            ],
        }
    }
}

#[derive(Debug, Clone)]
struct BackgroundJob {
    fire_at: Micros,
    order: u64,
    output: Vec<u8>,
    label: String,
}

#[derive(Debug, Clone, Default)]
struct Foreground {
    program: VecDeque<ZshStep>,
    wake_at: Option<Micros>,
    waiting_for: Option<u8>,
}

/// Deterministic in-memory Zsh protocol peer for simulation tests.
#[derive(Debug, Default)]
pub struct FakeZsh {
    nonce: String,
    config: FakeZshConfig,
    phase: ZshPhase,
    seq: Seq,
    last_exit: i32,
    cwd: String,
    size: Size,
    typeahead: Vec<u8>,
    pending_lines: String,
    foreground: Foreground,
    background: Vec<BackgroundJob>,
    job_counter: u64,
    queued_requests: VecDeque<ShellRequest>,
    scripts: BTreeMap<String, Vec<ZshStep>>,
    requests_seen: Vec<ShellRequest>,
    commands_run: Vec<String>,
    names_stamp: u64,
}

impl FakeZsh {
    /// Creates a fake Zsh peer using `nonce`.
    #[must_use]
    pub fn new(nonce: impl Into<String>) -> Self {
        Self::with_config(nonce, FakeZshConfig::default())
    }

    /// Creates a fake Zsh peer using `nonce` and explicit `config`.
    #[must_use]
    pub fn with_config(nonce: impl Into<String>, config: FakeZshConfig) -> Self {
        Self {
            nonce: nonce.into(),
            cwd: config.cwd.clone(),
            config,
            ..Self::default()
        }
    }

    /// Returns the configured session nonce.
    #[must_use]
    pub fn nonce(&self) -> &str {
        &self.nonce
    }

    /// Returns the active configuration.
    #[must_use]
    pub const fn config(&self) -> &FakeZshConfig {
        &self.config
    }

    /// Returns the current lifecycle phase.
    #[must_use]
    pub const fn phase(&self) -> ZshPhase {
        self.phase
    }

    /// Returns the current prompt sequence number.
    #[must_use]
    pub const fn seq(&self) -> Seq {
        self.seq
    }

    /// Returns the exit status of the last foreground command.
    #[must_use]
    pub const fn last_exit(&self) -> i32 {
        self.last_exit
    }

    /// Returns the current working directory.
    #[must_use]
    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    /// Returns the PTY size most recently set via [`FakeZsh::resize`].
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Returns bytes currently accumulated in ZLE `$BUFFER` (typeahead).
    #[must_use]
    pub fn typeahead(&self) -> &[u8] {
        &self.typeahead
    }

    /// Returns the number of still-running background jobs.
    #[must_use]
    pub const fn background_jobs(&self) -> usize {
        self.background.len()
    }

    /// Returns every request received, in order.
    #[must_use]
    pub fn requests_seen(&self) -> &[ShellRequest] {
        &self.requests_seen
    }

    /// Returns every command line executed, in order.
    #[must_use]
    pub fn commands_run(&self) -> &[String] {
        &self.commands_run
    }

    /// Returns requests waiting for ZLE to become idle again.
    #[must_use]
    pub fn queued_requests(&self) -> usize {
        self.queued_requests.len()
    }

    /// Registers a custom program for an exact command line, overriding built-ins.
    pub fn register_command(&mut self, line: impl Into<String>, steps: Vec<ZshStep>) {
        self.scripts.insert(line.into(), steps);
    }

    /// Updates the PTY window size (`TIOCSWINSZ`).
    pub const fn resize(&mut self, size: Size) {
        self.size = size;
    }

    // ----- markers -------------------------------------------------------

    fn marker_with(nonce: &str, body: &str) -> Vec<u8> {
        format!("\x1b]7734;{nonce};{body}\x07").into_bytes()
    }

    fn marker(&self, body: &str) -> Vec<u8> {
        Self::marker_with(&self.nonce, body)
    }

    fn epoch(&self, now: Micros) -> String {
        let secs = self
            .config
            .epoch_base_secs
            .saturating_add(now.0.checked_div(1_000_000).unwrap_or(0));
        let micros = now.0.checked_rem(1_000_000).unwrap_or(0);
        format!("{secs}.{micros:06}")
    }

    /// Encodes the `end` marker for the current state at `now`.
    #[must_use]
    pub fn end_marker(&self, now: Micros) -> Vec<u8> {
        self.marker(&format!(
            "end;{};{};{}",
            self.seq.0,
            self.last_exit,
            self.epoch(now)
        ))
    }

    /// Encodes the `ready` marker for the current prompt.
    #[must_use]
    pub fn ready_marker(&self) -> Vec<u8> {
        self.marker(&format!("ready;{}", self.seq.0))
    }

    /// Encodes the `accept` marker.
    #[must_use]
    pub fn accept_marker(&self) -> Vec<u8> {
        self.marker("accept")
    }

    /// Encodes the `start` marker for the current prompt at `now`.
    #[must_use]
    pub fn start_marker(&self, now: Micros) -> Vec<u8> {
        self.marker(&format!("start;{};{}", self.seq.0, self.epoch(now)))
    }

    /// Encodes the `cont` (`PS2`) marker.
    #[must_use]
    pub fn cont_marker(&self) -> Vec<u8> {
        self.marker("cont")
    }

    /// Returns a nonce that differs from the session nonce in its last character.
    #[must_use]
    pub fn wrong_nonce(&self) -> String {
        let mut wrong: String = self.nonce.clone();
        let flipped = match wrong.pop() {
            Some('f') => 'e',
            Some(_) => 'f',
            None => 'x',
        };
        wrong.push(flipped);
        wrong
    }

    /// Builds spoofed `end` + `ready` markers carrying a wrong nonce.
    #[must_use]
    pub fn spoofed_markers(&self) -> Vec<u8> {
        let wrong = self.wrong_nonce();
        let next = self.seq.next().0;
        let mut out = Self::marker_with(&wrong, &format!("end;{next};0;0"));
        out.extend(Self::marker_with(&wrong, &format!("ready;{next}")));
        out
    }

    fn state_frame(&self) -> ShellFrame {
        ShellFrame::State(ShellMeta {
            seq: self.seq,
            cwd: self.cwd.clone(),
            exit_code: self.last_exit,
            pipestatus: vec![self.last_exit],
            jobs: u32::try_from(self.background.len()).unwrap_or(u32::MAX),
            venv: None,
            names_stamp: self.names_stamp,
        })
    }

    /// Emits `precmd` (State frame + `end`) and the prompt (`ready`).
    fn prompt_cycle(&mut self, now: Micros, out: &mut Vec<ZshOutput>) {
        self.seq = self.seq.next();
        self.phase = ZshPhase::Prompt;
        out.push(ZshOutput::frame(self.state_frame()));
        out.push(ZshOutput::Pty(self.end_marker(now)));
        out.push(ZshOutput::Pty(self.ready_marker()));
        if self.config.zle_redraw_noise && !self.typeahead.is_empty() {
            out.push(ZshOutput::Pty(self.typeahead.clone()));
        }
        while self.phase == ZshPhase::Prompt {
            let Some(request) = self.queued_requests.pop_front() else {
                break;
            };
            self.service_request(request, now, out);
        }
    }

    // ----- lifecycle -----------------------------------------------------

    /// Starts the shell: optional banner, then the first prompt cycle.
    pub fn boot(&mut self, now: Micros) -> Vec<ZshOutput> {
        let mut out = Vec::new();
        if self.phase != ZshPhase::NotStarted {
            return out;
        }
        if let Some(motd) = &self.config.motd {
            out.push(ZshOutput::Pty(crlf(motd.as_bytes())));
        }
        if self.config.spoof_on_boot {
            out.push(ZshOutput::Pty(self.spoofed_markers()));
        }
        self.prompt_cycle(now, &mut out);
        out
    }

    /// Handles bytes written by the host to the PTY master.
    pub fn write_pty(&mut self, bytes: &[u8], now: Micros) -> Vec<ZshOutput> {
        let mut out = Vec::new();
        match self.phase {
            ZshPhase::Prompt | ZshPhase::Continuation => {
                for &byte in bytes {
                    if byte == 0x03 {
                        self.typeahead.clear();
                    } else {
                        self.typeahead.push(byte);
                    }
                }
            }
            ZshPhase::Running => self.running_input(bytes, now, &mut out),
            ZshPhase::NotStarted | ZshPhase::Exited => {}
        }
        out
    }

    fn running_input(&mut self, bytes: &[u8], now: Micros, out: &mut Vec<ZshOutput>) {
        if let Some(wanted) = self.foreground.waiting_for {
            if bytes.contains(&wanted) {
                self.foreground.waiting_for = None;
                self.run_program(now, out);
            }
            return;
        }
        for (index, &byte) in bytes.iter().enumerate() {
            if byte == 0x03 {
                out.push(ZshOutput::Pty(b"^C\r\n".to_vec()));
                self.foreground = Foreground::default();
                self.finish_command(130, now, out);
                if let Some(rest) = bytes.get(index.saturating_add(1)..) {
                    self.typeahead.extend_from_slice(rest);
                }
                return;
            }
            self.typeahead.push(byte);
        }
        if self.config.echo_typeahead {
            let echo: Vec<u8> = bytes
                .iter()
                .copied()
                .filter(|b| b.is_ascii_graphic() || *b == b' ')
                .collect();
            if !echo.is_empty() {
                out.push(ZshOutput::Pty(echo));
            }
        }
    }

    /// Handles a FIFO request. Requests arriving while a command runs are
    /// queued until ZLE is idle again, exactly like the real FIFO.
    pub fn handle_request(&mut self, request: ShellRequest, now: Micros) -> Vec<ZshOutput> {
        self.requests_seen.push(request.clone());
        let mut out = Vec::new();
        match self.phase {
            ZshPhase::Prompt | ZshPhase::Continuation => {
                self.service_request(request, now, &mut out);
            }
            ZshPhase::Running | ZshPhase::NotStarted => self.queued_requests.push_back(request),
            ZshPhase::Exited => {}
        }
        out
    }

    fn service_request(&mut self, request: ShellRequest, now: Micros, out: &mut Vec<ZshOutput>) {
        match request {
            ShellRequest::Sync => {
                let typeahead = std::mem::take(&mut self.typeahead);
                if self.config.zle_redraw_noise && !typeahead.is_empty() {
                    out.push(ZshOutput::Pty(b"\r\x1b[K".to_vec()));
                }
                out.push(ZshOutput::frame(ShellFrame::Sync { typeahead }));
            }
            ShellRequest::Submit { text } => self.submit(&text, now, out),
            ShellRequest::Complete {
                generation,
                buffer,
                cursor,
            } => out.push(ZshOutput::frame(
                self.candidates(generation, &buffer, cursor),
            )),
            ShellRequest::Names => {
                out.push(ZshOutput::frame(ShellFrame::Names(
                    self.config.names.clone(),
                )));
            }
            ShellRequest::History { .. } => {
                out.push(ZshOutput::frame(ShellFrame::History(Vec::new())));
            }
            ShellRequest::Abort => {
                if self.phase == ZshPhase::Continuation {
                    self.pending_lines.clear();
                    self.last_exit = 1;
                    self.prompt_cycle(now, out);
                }
            }
            ShellRequest::Vars { generation, .. } => {
                out.push(ZshOutput::frame(ShellFrame::Vars {
                    generation,
                    states: Vec::new(),
                }));
            }
        }
    }

    fn candidates(&self, generation: Generation, buffer: &str, cursor: usize) -> ShellFrame {
        let head = buffer.get(..cursor).unwrap_or(buffer);
        let word = head.rsplit(char::is_whitespace).next().unwrap_or("");
        let items = self
            .config
            .completion_words
            .iter()
            .filter(|w| w.starts_with(word))
            .map(|w| Candidate {
                value: w.clone(),
                display: w.clone(),
                description: None,
                tag: None,
                kind: CandidateKind::Command,
                source: SourceId::Zsh,
                weight: None,
                suffix: Suffix::Space,
            })
            .collect();
        ShellFrame::Candidates { generation, items }
    }

    fn submit(&mut self, text: &str, now: Micros, out: &mut Vec<ZshOutput>) {
        out.push(ZshOutput::Pty(self.accept_marker()));
        self.typeahead.clear();
        if !self.pending_lines.is_empty() {
            self.pending_lines.push('\n');
        }
        self.pending_lines.push_str(text);
        if is_incomplete(&self.pending_lines) {
            self.phase = ZshPhase::Continuation;
            out.push(ZshOutput::Pty(self.cont_marker()));
            return;
        }
        let line = std::mem::take(&mut self.pending_lines);
        if line.trim().is_empty() {
            // Empty line: no preexec; precmd reports the unchanged status.
            self.prompt_cycle(now, out);
            return;
        }
        self.commands_run.push(line.clone());
        out.push(ZshOutput::Pty(self.start_marker(now)));
        self.phase = ZshPhase::Running;
        self.foreground = Foreground {
            program: self.program_for(&line).into(),
            wake_at: None,
            waiting_for: None,
        };
        self.run_program(now, out);
    }

    fn finish_command(&mut self, exit_code: i32, now: Micros, out: &mut Vec<ZshOutput>) {
        self.last_exit = exit_code;
        self.foreground = Foreground::default();
        self.prompt_cycle(now, out);
    }

    fn run_program(&mut self, now: Micros, out: &mut Vec<ZshOutput>) {
        while let Some(step) = self.foreground.program.pop_front() {
            match step {
                ZshStep::Output(bytes) => out.push(ZshOutput::Pty(bytes)),
                ZshStep::Sleep(span) => {
                    self.foreground.wake_at = Some(Micros(now.0.saturating_add(span.0)));
                    return;
                }
                ZshStep::WaitForKey(byte) => {
                    self.foreground.waiting_for = Some(byte);
                    return;
                }
                ZshStep::SetCwd(dir) => self.cwd = dir,
                ZshStep::Background {
                    delay,
                    output,
                    label,
                } => {
                    self.job_counter = self.job_counter.saturating_add(1);
                    self.background.push(BackgroundJob {
                        fire_at: Micros(now.0.saturating_add(delay.0)),
                        order: self.job_counter,
                        output,
                        label,
                    });
                }
                ZshStep::Finish(code) => {
                    self.finish_command(code, now, out);
                    return;
                }
                ZshStep::ShellExit(code) => {
                    self.last_exit = code;
                    self.phase = ZshPhase::Exited;
                    self.foreground = Foreground::default();
                    out.push(ZshOutput::Closed {
                        exit_code: Some(code),
                    });
                    return;
                }
            }
        }
        // Program ran off the end without an explicit status.
        self.finish_command(0, now, out);
    }

    /// Returns the earliest virtual time at which [`FakeZsh::poll`] has work.
    #[must_use]
    pub fn next_wakeup(&self) -> Option<Micros> {
        let fg = if self.phase == ZshPhase::Running {
            self.foreground.wake_at
        } else {
            None
        };
        let bg = if self.phase == ZshPhase::Exited {
            None
        } else {
            self.background.iter().map(|j| j.fire_at).min()
        };
        match (fg, bg) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Runs every timed action due at or before `now`, in time order.
    pub fn poll(&mut self, now: Micros) -> Vec<ZshOutput> {
        let mut out = Vec::new();
        while let Some(due) = self.next_wakeup().filter(|t| *t <= now) {
            if self.phase == ZshPhase::Running && self.foreground.wake_at == Some(due) {
                self.foreground.wake_at = None;
                self.run_program(due, &mut out);
            } else {
                self.fire_background(due, &mut out);
            }
        }
        out
    }

    fn fire_background(&mut self, due: Micros, out: &mut Vec<ZshOutput>) {
        let Some(index) = self
            .background
            .iter()
            .enumerate()
            .filter(|(_, j)| j.fire_at == due)
            .min_by_key(|(_, j)| j.order)
            .map(|(i, _)| i)
        else {
            return;
        };
        let job = self.background.remove(index);
        out.push(ZshOutput::Pty(job.output));
        let notice = format!("[{}]  + done       {}\r\n", job.order, job.label);
        out.push(ZshOutput::Pty(notice.into_bytes()));
        if self.phase == ZshPhase::Prompt {
            // `setopt notify` redraws the prompt, re-emitting `ready` for the same seq.
            out.push(ZshOutput::Pty(self.ready_marker()));
        }
    }

    // ----- command programs ----------------------------------------------

    fn program_for(&self, line: &str) -> Vec<ZshStep> {
        if let Some(steps) = self.scripts.get(line) {
            return steps.clone();
        }
        let trimmed = line.trim();
        if let Some(job) = trimmed.strip_suffix('&').filter(|j| !j.ends_with('&')) {
            let job = job.trim();
            let output = self
                .program_for(job)
                .into_iter()
                .filter_map(|s| match s {
                    ZshStep::Output(b) => Some(b),
                    _ => None,
                })
                .flatten()
                .collect();
            return vec![
                ZshStep::Output(
                    format!("[{}] {}\r\n", self.job_counter.saturating_add(1), 4242).into_bytes(),
                ),
                ZshStep::Background {
                    delay: self.config.background_delay,
                    output,
                    label: job.to_owned(),
                },
                ZshStep::Finish(0),
            ];
        }
        let words = split_words(trimmed);
        let name = words.first().map_or("", String::as_str);
        let args = words.get(1..).unwrap_or_default();
        match name {
            "true" | ":" => vec![ZshStep::Finish(0)],
            "false" => vec![ZshStep::Finish(1)],
            "echo" => vec![
                ZshStep::Output(format!("{}\r\n", args.join(" ")).into_bytes()),
                ZshStep::Finish(0),
            ],
            "printf" => vec![
                ZshStep::Output(crlf(&unescape(&args.join(" ")))),
                ZshStep::Finish(0),
            ],
            "pwd" => vec![
                ZshStep::Output(format!("{}\r\n", self.cwd).into_bytes()),
                ZshStep::Finish(0),
            ],
            "cd" => vec![
                ZshStep::SetCwd(self.resolve_dir(args.first().map(String::as_str))),
                ZshStep::Finish(0),
            ],
            "sleep" => vec![
                ZshStep::Sleep(parse_seconds(args.first().map_or("0", String::as_str))),
                ZshStep::Finish(0),
            ],
            "exit" => vec![ZshStep::ShellExit(
                args.first()
                    .and_then(|a| a.parse().ok())
                    .unwrap_or(self.last_exit),
            )],
            // A failing build whose output names source locations (`Alt-O`).
            "compile-fail" => vec![
                ZshStep::Output(COMPILE_FAIL_OUTPUT.to_vec()),
                ZshStep::Finish(101),
            ],
            "vim" | "less" | "htop" | "tui" => vec![
                ZshStep::Output(
                    format!("\x1b[?1049h\x1b[H\x1b[2J\x1b[?25l{name}: press q to quit")
                        .into_bytes(),
                ),
                ZshStep::WaitForKey(b'q'),
                ZshStep::Output(b"\x1b[?25h\x1b[?1049l".to_vec()),
                ZshStep::Finish(0),
            ],
            "tui-crash" => vec![
                ZshStep::Output(
                    b"\x1b[?1049h\x1b[H\x1b[2J\x1b[?1000h\x1b[?1006h\x1b[?25lcrashing app".to_vec(),
                ),
                ZshStep::Sleep(Micros::from_millis(5)),
                ZshStep::Finish(139),
            ],
            "leak-modes" => vec![
                ZshStep::Output(b"\x1b[?1000h\x1b[?1006h\x1b[3;10r".to_vec()),
                ZshStep::Finish(0),
            ],
            "spoof-marker" => vec![ZshStep::Output(self.spoofed_markers()), ZshStep::Finish(0)],
            _ => match parse_subshell_exit(trimmed) {
                Some(code) => vec![ZshStep::Finish(code)],
                None if is_compound(trimmed) => vec![ZshStep::Finish(0)],
                None => vec![
                    ZshStep::Output(format!("zsh: command not found: {name}\r\n").into_bytes()),
                    ZshStep::Finish(127),
                ],
            },
        }
    }

    fn resolve_dir(&self, arg: Option<&str>) -> String {
        let target = match arg {
            None | Some("~") => return self.config.home.clone(),
            Some(dir) => dir,
        };
        let joined = target.strip_prefix("~/").map_or_else(
            || {
                if target.starts_with('/') {
                    target.to_owned()
                } else {
                    format!("{}/{target}", self.cwd)
                }
            },
            |rest| format!("{}/{rest}", self.config.home),
        );
        let mut parts: Vec<&str> = Vec::new();
        for part in joined.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                other => parts.push(other),
            }
        }
        format!("/{}", parts.join("/"))
    }
}

/// Translates bare `\n` into `\r\n` (TTY `ONLCR` output processing).
fn crlf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut prev = 0_u8;
    for &b in bytes {
        if b == b'\n' && prev != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        prev = b;
    }
    out
}

/// Decodes `printf`-style backslash escapes.
fn unescape(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            let mut buf = [0_u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            continue;
        }
        match chars.next() {
            Some('n') => out.push(b'\n'),
            Some('r') => out.push(b'\r'),
            Some('t') => out.push(b'\t'),
            Some('a') => out.push(0x07),
            Some('e') => out.push(0x1b),
            Some('0') => {
                // Octal `\033` style escape: up to three more octal digits.
                let digits: String = chars
                    .clone()
                    .take(3)
                    .take_while(|d| d.is_digit(8))
                    .collect();
                for _ in 0..digits.len() {
                    chars.next();
                }
                out.push(u8::from_str_radix(&digits, 8).unwrap_or(0));
            }
            Some(other) => {
                let mut buf = [0_u8; 4];
                out.extend_from_slice(other.encode_utf8(&mut buf).as_bytes());
            }
            None => out.push(b'\\'),
        }
    }
    out
}

/// Splits a command line into words, honoring single and double quotes.
fn split_words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => current.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                in_word = true;
            }
            (None, c) if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut current));
                    in_word = false;
                }
            }
            (None, c) => {
                current.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(current);
    }
    words
}

/// Parses `SECS` with an optional fractional part into microseconds.
fn parse_seconds(text: &str) -> Micros {
    let (whole, frac) = text.split_once('.').unwrap_or((text, ""));
    let secs: u64 = whole.parse().unwrap_or(0);
    let frac_digits: String = frac.chars().take(6).collect();
    let padded = format!("{frac_digits:0<6}");
    let micros: u64 = padded.parse().unwrap_or(0);
    Micros(secs.saturating_mul(1_000_000).saturating_add(micros))
}

fn parse_subshell_exit(line: &str) -> Option<i32> {
    line.strip_prefix("(exit")?
        .strip_suffix(')')?
        .trim()
        .parse()
        .ok()
}

fn is_compound(line: &str) -> bool {
    let first = line.split_whitespace().next().unwrap_or("");
    matches!(first, "for" | "while" | "until" | "if" | "{" | "case")
}

/// Heuristic incompleteness check mirroring when Zsh would show `PS2`.
#[must_use]
pub fn is_incomplete(text: &str) -> bool {
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    for c in text.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if !single => escaped = true,
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            _ => {}
        }
    }
    if single || double || escaped {
        return true;
    }
    let trimmed = text.trim_end();
    if trimmed.ends_with('|') || trimmed.ends_with("&&") {
        return true;
    }
    let mut depth: i64 = 0;
    for word in trimmed.split(|c: char| c.is_whitespace() || c == ';') {
        match word {
            "do" | "then" | "{" | "case" => depth = depth.saturating_add(1),
            "done" | "fi" | "}" | "esac" => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    depth > 0
}

#[cfg(test)]
mod tests {
    use super::{crlf, is_incomplete, parse_seconds, split_words, unescape};
    use zdeck_core::Micros;

    #[test]
    fn helpers_behave() {
        assert_eq!(crlf(b"a\nb\r\n"), b"a\r\nb\r\n");
        assert_eq!(unescape(r"x\e[1m\033[0m\n"), b"x\x1b[1m\x1b[0m\n");
        assert_eq!(split_words(r#"echo "a b" 'c'"#), vec!["echo", "a b", "c"]);
        assert_eq!(parse_seconds("1.5"), Micros(1_500_000));
        assert!(is_incomplete("echo 'open"));
        assert!(is_incomplete("for x in a b; do"));
        assert!(is_incomplete("ls |"));
        assert!(is_incomplete("echo \\"));
        assert!(!is_incomplete("for x in a; do echo; done"));
        assert!(!is_incomplete("echo done"));
    }
}
