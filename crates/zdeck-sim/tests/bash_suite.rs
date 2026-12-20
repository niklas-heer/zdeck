//! Bash deterministic simulation suite.
//!
//! Drives the production [`Deck`] configured with
//! [`DeckConfig::set_bash_traits`], the production [`Presenter`], and the
//! `vt100` oracle against [`FakeBash`], a deterministic Bash peer modelled on
//! the tiered Bash 3.2 to 5.3 bridge (decision `01M96JTPC386QSTYSSRNRRW09N`):
//!
//! | Bash behavior                 | Modelled as                                                  |
//! |-------------------------------|--------------------------------------------------------------|
//! | `PROMPT_COMMAND`              | `State` frame, `end` marker, then `ready` (PS1)              |
//! | `bind -x` RPC                 | every serviced FIFO request redraws PS1, repeating `ready`   |
//! | `SIGWINCH`                    | Readline redraws PS1, repeating `ready`                      |
//! | unified `eval` submit         | `accept`, `echoed`, then `start` (or `cont` for PS2)         |
//! | PS2                           | `cont`; only a raw `Ctrl-C` byte (`0x03`) aborts it          |
//! | Tier 1 (Bash 3.2 to 4.2)      | `Sync` returns no typeahead (it is lost), whole-second times |
//! | Tier 2 (Bash 4.3 to 4.4)      | `READLINE_LINE` typeahead recovery, whole-second times       |
//! | Tier 3 and 4 (Bash 5.0+)      | typeahead recovery, `EPOCHREALTIME` microsecond times        |
//!
//! The suite checks the shared invariants I1, I2, I4, I5, I6, I7, I8, I9,
//! I10, I11 (tiers 2 to 4), I12, I13, and I14, plus Bash protocol invariants:
//!
//! | Id  | Invariant                                                                  |
//! |-----|----------------------------------------------------------------------------|
//! | B1  | The deck never sends `ShellRequest::Abort` to Bash                         |
//! | B2  | `Sync` waits for the cycle's first `ready`; duplicates never repeat it; `Names` follows `Sync`; `History` is sent once, with the first `Sync` |
//! | B3  | A `cont` marker while submitting writes exactly the raw `Ctrl-C` byte       |
//! | B4  | Tier 1 typeahead is dropped, never replayed as a half-recovered buffer      |

#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::missing_const_for_fn,
    clippy::struct_excessive_bools,
    clippy::too_many_lines
)]

use std::collections::{BTreeMap, VecDeque};

use zdeck_core::overlay::OverlayState;
use zdeck_core::syntax::check_completeness;
use zdeck_core::view::MIN_ROWS_FOR_DRAWER;
use zdeck_core::{
    Candidate, CandidateKind, Completeness, Deck, DeckConfig, Effect, Event, FileEntry, Generation,
    HistoryEntry, Micros, Mode, OverlayKind, PresentOp, QueryData, QueryKind, QueryReply,
    QueryRequest, Seq, ShellFrame, ShellMeta, ShellNames, ShellRequest, Size, SourceId, Suffix,
    TerminalModes, TimerId, UpKeyMode,
};
use zdeck_sim::fake_zsh::is_incomplete;
use zdeck_sim::invariants::strip_session_markers;
use zdeck_sim::minimize::minimize_steps;
use zdeck_sim::rng::SimRng;
use zdeck_sim::scenarios::{Key, ScenarioConfig, v02_deck_config};
use zdeck_sim::vterm::VirtualTerminal;
use zdeck_sim::world::{TimerQueue, UiSnapshot, VirtualClock, fnv1a};
use zdeck_tui::{Presenter, Theme};

/// Seeds in the main campaign.
const SEEDS: u64 = 500;
/// Epoch seconds at virtual time zero.
const EPOCH_BASE_SECS: u64 = 1_700_000_000;
/// Maximum bytes the PTY scanner may hold back while `Running`.
const RUNNING_HOLDBACK_MAX: usize = 512;
/// Scheduler steps per advance before the run counts as a livelock.
const MAX_STEPS_PER_ADVANCE: usize = 200_000;
/// History lines the fake Bash reports for the one-time seed.
const BASH_HISTORY: &[&str] = &[
    "git status",
    "ls -la",
    "for (( i = 0; i < 2; i++ )); do echo $i; done",
    "echo hi",
];
/// Files streamed by the simulated `Ctrl-T` walk.
const REPO_FILES: &[&str] = &[
    "Cargo.toml",
    "README.md",
    "-weird.txt",
    "docs/with space.md",
    "src/",
    "src/main.rs",
    "src/lib.rs",
    "scripts/build.sh",
    "target/",
];

// ===========================================================================
// Fake Bash peer
// ===========================================================================

/// Bash integration tier, mirroring `zdeck_shell::BashTier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tier {
    /// Bash 3.2 to 4.2.
    One,
    /// Bash 4.3 to 4.4.
    Two,
    /// Bash 5.0.
    Three,
    /// Bash 5.1+.
    Four,
}

impl Tier {
    const ALL: [Self; 4] = [Self::One, Self::Two, Self::Three, Self::Four];

    const fn recovers_typeahead(self) -> bool {
        !matches!(self, Self::One)
    }

    const fn micros(self) -> bool {
        matches!(self, Self::Three | Self::Four)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    NotStarted,
    Prompt,
    Continuation,
    Running,
}

/// One unit of output produced by the fake Bash.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Out {
    Pty(Vec<u8>),
    Frame(Box<ShellFrame>),
}

impl Out {
    fn frame(frame: ShellFrame) -> Self {
        Self::Frame(Box::new(frame))
    }
}

/// One step of a foreground command program.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// The `__zdeck_pre` hook emits `start`.
    Start,
    Output(Vec<u8>),
    Sleep(Micros),
    WaitKey(u8),
    Cd(String),
    Finish(i32),
}

/// Deterministic Bash protocol peer.
#[derive(Debug)]
struct FakeBash {
    nonce: String,
    tier: Tier,
    phase: Phase,
    seq: u64,
    last_exit: i32,
    cwd: String,
    typeahead: Vec<u8>,
    pending: String,
    program: VecDeque<Step>,
    wake_at: Option<Micros>,
    waiting_for: Option<u8>,
    queued: VecDeque<ShellRequest>,
    scripts: BTreeMap<String, Vec<Step>>,
    commands_run: Vec<String>,
    frame_aborts: usize,
    ctrl_c_at_ps2: usize,
    redraws: usize,
}

impl FakeBash {
    fn new(nonce: &str, tier: Tier) -> Self {
        Self {
            nonce: nonce.to_owned(),
            tier,
            phase: Phase::NotStarted,
            seq: 0,
            last_exit: 0,
            cwd: String::from("/home/sim"),
            typeahead: Vec::new(),
            pending: String::new(),
            program: VecDeque::new(),
            wake_at: None,
            waiting_for: None,
            queued: VecDeque::new(),
            scripts: BTreeMap::new(),
            commands_run: Vec::new(),
            frame_aborts: 0,
            ctrl_c_at_ps2: 0,
            redraws: 0,
        }
    }

    fn marker_with(nonce: &str, body: &str) -> Vec<u8> {
        format!("\x1b]7734;{nonce};{body}\x07").into_bytes()
    }

    fn marker(&self, body: &str) -> Vec<u8> {
        Self::marker_with(&self.nonce, body)
    }

    /// Tiers 1 and 2 only know whole seconds; tiers 3 and 4 use `EPOCHREALTIME`.
    fn epoch(&self, now: Micros) -> String {
        let secs = EPOCH_BASE_SECS + now.0 / 1_000_000;
        if self.tier.micros() {
            format!("{secs}.{:06}", now.0 % 1_000_000)
        } else {
            format!("{secs}.0")
        }
    }

    fn ready_marker(&self) -> Vec<u8> {
        self.marker(&format!("ready;{}", self.seq))
    }

    fn spoofed_markers(&self) -> Vec<u8> {
        let mut wrong = self.nonce.clone();
        let flipped = if wrong.pop() == Some('f') { 'e' } else { 'f' };
        wrong.push(flipped);
        let next = self.seq + 1;
        let mut out = Self::marker_with(&wrong, &format!("end;{next};0;0"));
        out.extend(Self::marker_with(&wrong, &format!("ready;{next}")));
        out.extend(Self::marker_with(&wrong, "cont"));
        out
    }

    fn state_frame(&self) -> ShellFrame {
        ShellFrame::State(ShellMeta {
            seq: Seq(self.seq),
            cwd: self.cwd.clone(),
            exit_code: self.last_exit,
            pipestatus: vec![self.last_exit],
            jobs: 0,
            venv: None,
            names_stamp: 1,
        })
    }

    /// `PROMPT_COMMAND`: report state and emit `end`, then draw PS1 (`ready`).
    ///
    /// The `State` frame and `end` marker swap order every other cycle: a
    /// chained string `PROMPT_COMMAND` and the Bash 5.1 array run hooks in
    /// different orders relative to user hooks.
    fn prompt_cycle(&mut self, now: Micros, out: &mut Vec<Out>) {
        self.seq += 1;
        self.phase = Phase::Prompt;
        let end = Out::Pty(self.marker(&format!(
            "end;{};{};{}",
            self.seq,
            self.last_exit,
            self.epoch(now)
        )));
        if self.seq.is_multiple_of(2) {
            out.push(Out::frame(self.state_frame()));
            out.push(end);
        } else {
            out.push(end);
            out.push(Out::frame(self.state_frame()));
        }
        out.push(Out::Pty(self.ready_marker()));
        if !self.typeahead.is_empty() {
            // Readline shows typeahead on the fresh prompt line.
            out.push(Out::Pty(self.typeahead.clone()));
        }
        while self.phase == Phase::Prompt {
            let Some(request) = self.queued.pop_front() else {
                break;
            };
            self.service(request, now, out);
        }
    }

    /// Readline redraws PS1 after every `bind -x` call and on `SIGWINCH`.
    fn redraw(&mut self, out: &mut Vec<Out>) {
        if self.phase == Phase::Prompt {
            self.redraws += 1;
            out.push(Out::Pty(self.ready_marker()));
        }
    }

    fn boot(&mut self, now: Micros) -> Vec<Out> {
        let mut out = Vec::new();
        if self.phase == Phase::NotStarted {
            self.prompt_cycle(now, &mut out);
        }
        out
    }

    fn resize(&mut self) -> Vec<Out> {
        let mut out = Vec::new();
        self.redraw(&mut out);
        out
    }

    fn write_pty(&mut self, bytes: &[u8], now: Micros) -> Vec<Out> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Prompt => {
                for &byte in bytes {
                    if byte == 0x03 {
                        // Ctrl-C at PS1 discards the line and redraws PS1.
                        self.typeahead.clear();
                        out.push(Out::Pty(b"^C\r\n".to_vec()));
                        self.redraw(&mut out);
                    } else {
                        self.typeahead.push(byte);
                    }
                }
            }
            Phase::Continuation => {
                for (index, &byte) in bytes.iter().enumerate() {
                    if byte == 0x03 {
                        self.ctrl_c_at_ps2 += 1;
                        self.pending.clear();
                        self.typeahead.clear();
                        out.push(Out::Pty(b"^C\r\n".to_vec()));
                        self.last_exit = 130;
                        self.prompt_cycle(now, &mut out);
                        if let Some(rest) = bytes.get(index + 1..) {
                            self.typeahead.extend_from_slice(rest);
                        }
                        return out;
                    }
                    self.typeahead.push(byte);
                }
            }
            Phase::Running => self.running_input(bytes, now, &mut out),
            Phase::NotStarted => {}
        }
        out
    }

    fn running_input(&mut self, bytes: &[u8], now: Micros, out: &mut Vec<Out>) {
        if let Some(wanted) = self.waiting_for {
            if bytes.contains(&wanted) {
                self.waiting_for = None;
                self.run_program(now, out);
            }
            return;
        }
        for (index, &byte) in bytes.iter().enumerate() {
            if byte == 0x03 {
                out.push(Out::Pty(b"^C\r\n".to_vec()));
                self.finish(130, now, out);
                if let Some(rest) = bytes.get(index + 1..) {
                    self.typeahead.extend_from_slice(rest);
                }
                return;
            }
            self.typeahead.push(byte);
        }
        // The TTY echoes typeahead while a non-Readline program runs.
        let echo: Vec<u8> = bytes
            .iter()
            .copied()
            .filter(|b| b.is_ascii_graphic() || *b == b' ')
            .collect();
        if !echo.is_empty() {
            out.push(Out::Pty(echo));
        }
    }

    fn handle_request(&mut self, request: ShellRequest, now: Micros) -> Vec<Out> {
        let mut out = Vec::new();
        if request == ShellRequest::Abort {
            // Bash has no frame-level abort: Readline cannot run `bind -x` at PS2.
            self.frame_aborts += 1;
            return out;
        }
        match self.phase {
            Phase::Prompt => self.service(request, now, &mut out),
            Phase::Continuation | Phase::Running | Phase::NotStarted => {
                self.queued.push_back(request);
            }
        }
        out
    }

    fn service(&mut self, request: ShellRequest, now: Micros, out: &mut Vec<Out>) {
        match request {
            ShellRequest::Sync => {
                let typeahead = std::mem::take(&mut self.typeahead);
                if !typeahead.is_empty() {
                    out.push(Out::Pty(b"\r\x1b[K".to_vec()));
                }
                // Bash 3.2 to 4.2 cannot read `READLINE_LINE`: typeahead is lost.
                let typeahead = if self.tier.recovers_typeahead() {
                    typeahead
                } else {
                    Vec::new()
                };
                out.push(Out::frame(ShellFrame::Sync { typeahead }));
                self.redraw(out);
            }
            ShellRequest::Submit { text } => self.submit(&text, now, out),
            ShellRequest::Complete {
                generation,
                buffer,
                cursor,
            } => {
                out.push(Out::frame(Self::candidates(generation, &buffer, cursor)));
                self.redraw(out);
            }
            ShellRequest::Names => {
                out.push(Out::frame(ShellFrame::Names(bash_names())));
                self.redraw(out);
            }
            ShellRequest::History { limit } => {
                let lines = BASH_HISTORY
                    .iter()
                    .take(limit)
                    .map(|s| (*s).to_owned())
                    .collect();
                out.push(Out::frame(ShellFrame::History(lines)));
                self.redraw(out);
            }
            ShellRequest::Abort => self.frame_aborts += 1,
            ShellRequest::Vars { generation, .. } => {
                out.push(Out::frame(ShellFrame::Vars {
                    generation,
                    states: Vec::new(),
                }));
                self.redraw(out);
            }
        }
    }

    fn candidates(generation: Generation, buffer: &str, cursor: usize) -> ShellFrame {
        let head = buffer.get(..cursor).unwrap_or(buffer);
        let word = head.rsplit(char::is_whitespace).next().unwrap_or("");
        let items = ["git", "grep", "ls", "less", "shopt", "mapfile"]
            .iter()
            .filter(|w| w.starts_with(word))
            .map(|w| Candidate {
                value: (*w).to_owned(),
                display: (*w).to_owned(),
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

    /// Unified `eval` submit: `accept`, `echoed`, then PS2 or `start`.
    fn submit(&mut self, text: &str, now: Micros, out: &mut Vec<Out>) {
        out.push(Out::Pty(self.marker("accept")));
        self.typeahead.clear();
        out.push(Out::Pty(self.marker("echoed")));
        if !self.pending.is_empty() {
            self.pending.push('\n');
        }
        self.pending.push_str(text);
        if is_incomplete(&self.pending) {
            self.phase = Phase::Continuation;
            out.push(Out::Pty(self.marker("cont")));
            return;
        }
        let line = std::mem::take(&mut self.pending);
        if line.trim().is_empty() {
            self.prompt_cycle(now, out);
            return;
        }
        self.commands_run.push(line.clone());
        self.phase = Phase::Running;
        self.program = self.program_for(&line).into();
        self.run_program(now, out);
    }

    fn finish(&mut self, code: i32, now: Micros, out: &mut Vec<Out>) {
        self.last_exit = code;
        self.program.clear();
        self.wake_at = None;
        self.waiting_for = None;
        self.prompt_cycle(now, out);
    }

    fn run_program(&mut self, now: Micros, out: &mut Vec<Out>) {
        while let Some(step) = self.program.pop_front() {
            match step {
                Step::Start => {
                    let body = format!("start;{};{}", self.seq, self.epoch(now));
                    out.push(Out::Pty(self.marker(&body)));
                }
                Step::Output(bytes) => out.push(Out::Pty(bytes)),
                Step::Sleep(span) => {
                    self.wake_at = Some(Micros(now.0 + span.0));
                    return;
                }
                Step::WaitKey(byte) => {
                    self.waiting_for = Some(byte);
                    return;
                }
                Step::Cd(dir) => self.cwd = dir,
                Step::Finish(code) => {
                    self.finish(code, now, out);
                    return;
                }
            }
        }
        self.finish(0, now, out);
    }

    fn next_wakeup(&self) -> Option<Micros> {
        if self.phase == Phase::Running {
            self.wake_at
        } else {
            None
        }
    }

    fn poll(&mut self, now: Micros) -> Vec<Out> {
        let mut out = Vec::new();
        if self.next_wakeup().is_some_and(|t| t <= now) {
            self.wake_at = None;
            self.run_program(now, &mut out);
        }
        out
    }

    fn program_for(&self, line: &str) -> Vec<Step> {
        if let Some(steps) = self.scripts.get(line) {
            return steps.clone();
        }
        let out = |text: &str| Step::Output(text.as_bytes().to_vec());
        let steps = match line.trim() {
            "echo; echo hi" => vec![out("\r\nhi\r\n")],
            "for (( i = 0; i < 2; i++ )); do echo $i; done" => vec![out("0\r\n1\r\n")],
            "case x in x) echo a ;;& *) echo b ;; esac" => vec![out("a\r\nb\r\n")],
            "[[ a < b ]] && echo lt" => vec![out("lt\r\n")],
            "cat <<''\nhello" => vec![out("hello\r\n")],
            "time -p true" => vec![out("real 0.00\r\nuser 0.00\r\nsys 0.00\r\n")],
            "select x in a b; do echo $x; break; done" => vec![
                out("1) a\r\n2) b\r\n#? "),
                Step::WaitKey(b'\r'),
                out("\r\na\r\n"),
            ],
            "true" | ":" => Vec::new(),
            "false" => vec![Step::Finish(1)],
            "(exit 3)" => vec![Step::Finish(3)],
            "pwd" => vec![out(&format!("{}\r\n", self.cwd))],
            "sleep 0.01" => vec![Step::Sleep(Micros::from_millis(10))],
            "sleep 0.05" => vec![Step::Sleep(Micros::from_millis(50))],
            "vim" | "less" => vec![
                out("\x1b[?1049h\x1b[H\x1b[2J\x1b[?25lpress q to quit"),
                Step::WaitKey(b'q'),
                out("\x1b[?25h\x1b[?1049l"),
            ],
            other => {
                let mut words = other.split_whitespace();
                match (words.next(), words.next()) {
                    (Some("echo"), _) => {
                        let rest: Vec<&str> = other.split_whitespace().skip(1).collect();
                        vec![out(&format!("{}\r\n", rest.join(" ")))]
                    }
                    (Some("cd"), Some(dir)) => vec![Step::Cd(dir.to_owned())],
                    (Some(name), _) => vec![
                        out(&format!("bash: {name}: command not found\r\n")),
                        Step::Finish(127),
                    ],
                    (None, _) => Vec::new(),
                }
            }
        };
        let mut program = vec![Step::Start];
        program.extend(steps);
        program
    }
}

fn bash_names() -> ShellNames {
    let owned = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect();
    ShellNames {
        aliases: owned(&["ll"]),
        functions: owned(&["mkcd"]),
        builtins: owned(&[
            "cd", "echo", "printf", "exit", "shopt", "mapfile", "source", "declare", ":", "true",
            "false", "pwd",
        ]),
        named_dirs: Vec::new(),
        alias_values: BTreeMap::from([(String::from("ll"), String::from("ls -la"))]),
        commands: owned(&["git", "grep", "ls", "less", "vim", "sleep", "cat"]),
        path: None,
        visual: None,
        editor: None,
        manpath: None,
    }
}

// ===========================================================================
// Simulation world
// ===========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Channel {
    Pty,
    Fifo,
    Stdin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    Event(Micros, Event),
    Effect(Micros, Effect),
    Presented(Micros, Vec<u8>),
    Fault(Micros, String),
}

#[derive(Debug, Clone)]
struct Record {
    trace_index: usize,
    mode_before: Mode,
    mode_after: Mode,
    size_after: Size,
    desired_height: u16,
    term_modes: TerminalModes,
    alt_screen: bool,
    ui_before: UiSnapshot,
    ui_after: UiSnapshot,
}

/// Deterministic provider pool with streamed file walks and late replies.
#[derive(Debug, Default)]
struct Providers {
    latency: Micros,
    jitter_max: Micros,
    late_reply_one_in: u64,
    started: Vec<QueryRequest>,
    late_replies: u64,
}

impl Providers {
    fn replies_for(&mut self, request: QueryRequest) -> Vec<(Micros, QueryReply)> {
        let outcomes: Vec<(Micros, QueryData)> = match &request.kind {
            QueryKind::FileWalk { limit, .. } => {
                let walked: Vec<FileEntry> = REPO_FILES
                    .iter()
                    .take(*limit)
                    .map(|path| FileEntry {
                        path: (*path).to_owned(),
                        is_dir: path.ends_with('/'),
                    })
                    .collect();
                let chunks: Vec<Vec<FileEntry>> = walked.chunks(4).map(<[_]>::to_vec).collect();
                let last = chunks.len().saturating_sub(1);
                chunks
                    .into_iter()
                    .enumerate()
                    .map(|(index, entries)| {
                        (
                            Micros::from_millis(4 * u64::try_from(index).unwrap_or(0)),
                            QueryData::Files {
                                entries,
                                done: index == last,
                                truncated: false,
                            },
                        )
                    })
                    .collect()
            }
            QueryKind::HistorySearch { query, limit, .. } => vec![(
                Micros(0),
                QueryData::History(
                    BASH_HISTORY
                        .iter()
                        .filter(|c| c.contains(query.as_str()))
                        .take(*limit)
                        .map(|c| HistoryEntry {
                            command: (*c).to_owned(),
                            cwd: Some(String::from("/home/sim")),
                            exit_code: Some(0),
                            duration_ms: Some(5),
                            age_secs: Some(30),
                        })
                        .collect(),
                ),
            )],
            QueryKind::Complete { .. } if request.source == SourceId::Carapace => vec![(
                Micros(0),
                QueryData::Candidates(vec![
                    candidate("git", SourceId::Carapace),
                    candidate("gitk", SourceId::Carapace),
                    candidate("grep", SourceId::Carapace),
                ]),
            )],
            QueryKind::Complete { .. } => vec![(Micros(0), QueryData::Candidates(Vec::new()))],
            QueryKind::HistoryPrefix { .. } => vec![(Micros(0), QueryData::Ghost(None))],
            QueryKind::Directories { .. } => vec![(Micros(0), QueryData::Directories(Vec::new()))],
            QueryKind::ProjectTasks { .. } => vec![(
                Micros(0),
                QueryData::ProjectTasks {
                    entries: Vec::new(),
                    truncated: false,
                },
            )],
            QueryKind::GitStatus { .. } => vec![(Micros(0), QueryData::GitStatus(None))],
            QueryKind::CommandInfo { .. } => vec![(Micros(0), QueryData::CommandInfo(None))],
            QueryKind::TaskPreview { cwd, .. } => vec![(
                Micros(0),
                QueryData::TaskPreview {
                    cwd: cwd.clone(),
                    task: None,
                },
            )],
            QueryKind::Preview { .. } => vec![(Micros(0), QueryData::Preview(Vec::new()))],
            QueryKind::Packages(_) => vec![(
                Micros(0),
                QueryData::PackageCandidates {
                    items: Vec::new(),
                    truncated: false,
                },
            )],
            QueryKind::ResolveCommand { name } => vec![(
                Micros(0),
                QueryData::CommandResolved {
                    name: name.clone(),
                    path: None,
                },
            )],
        };
        let generation = request.generation;
        let source = request.source;
        self.started.push(request);
        outcomes
            .into_iter()
            .map(|(delay, data)| {
                (
                    delay,
                    QueryReply {
                        generation,
                        source,
                        outcome: Ok(data),
                    },
                )
            })
            .collect()
    }
}

fn candidate(value: &str, source: SourceId) -> Candidate {
    Candidate {
        value: value.to_owned(),
        display: value.to_owned(),
        description: None,
        tag: None,
        kind: CandidateKind::Command,
        source,
        weight: None,
        suffix: Suffix::Space,
    }
}

/// Per-seed environment.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BashConfig {
    tier: Tier,
    size: Size,
    io_jitter_max: Micros,
    up_key_mode: UpKeyMode,
    late_replies: bool,
    /// Use the Bash traits (`false` swaps in the Zsh defaults for sensitivity tests).
    bash_traits: bool,
    /// Split PTY output into random chunks (including 1-byte reads).
    chunk_pty: bool,
}

impl Default for BashConfig {
    fn default() -> Self {
        Self {
            tier: Tier::Four,
            size: Size::new(80, 24),
            io_jitter_max: Micros(0),
            up_key_mode: UpKeyMode::Search,
            late_replies: false,
            bash_traits: true,
            chunk_pty: true,
        }
    }
}

struct BashWorld {
    deck: Deck,
    presenter: Presenter,
    vterm: VirtualTerminal,
    bash: FakeBash,
    rng: SimRng,
    clock: VirtualClock,
    timers: TimerQueue,
    providers: Providers,
    io_jitter_max: Micros,
    chunk_pty: bool,
    committed_theme: String,
    nonce: String,
    deliveries: BTreeMap<(Micros, u64), Event>,
    counter: u64,
    tails: BTreeMap<Channel, Micros>,
    trace: Vec<Entry>,
    records: Vec<Record>,
    exit_code: Option<i32>,
}

fn theme_named(name: &str) -> Theme {
    Theme::preset(name).unwrap_or_else(Theme::default_ansi)
}

impl BashWorld {
    fn new(seed: u64, config: &BashConfig) -> Self {
        let scenario = ScenarioConfig {
            size: config.size,
            up_key_mode: config.up_key_mode,
            ..ScenarioConfig::default()
        };
        let mut deck_config: DeckConfig = v02_deck_config(seed, &scenario);
        if config.bash_traits {
            deck_config.set_bash_traits();
        }
        let nonce = deck_config.session_nonce.clone();
        let committed_theme = deck_config.active_theme.clone();
        Self {
            presenter: Presenter::new(theme_named(&committed_theme), config.size),
            deck: Deck::new(deck_config, config.size),
            vterm: VirtualTerminal::with_nonce(config.size, 1_000, &nonce),
            bash: FakeBash::new(&nonce, config.tier),
            rng: SimRng::new(seed),
            clock: VirtualClock::default(),
            timers: TimerQueue::default(),
            providers: Providers {
                latency: Micros::from_millis(2),
                jitter_max: Micros::from_millis(3),
                late_reply_one_in: if config.late_replies { 3 } else { 0 },
                ..Providers::default()
            },
            io_jitter_max: config.io_jitter_max,
            chunk_pty: config.chunk_pty,
            committed_theme,
            nonce,
            deliveries: BTreeMap::new(),
            counter: 0,
            tails: BTreeMap::new(),
            trace: Vec::new(),
            records: Vec::new(),
            exit_code: None,
        }
    }

    fn now(&self) -> Micros {
        self.clock.now()
    }

    fn boot(&mut self) {
        let out = self.bash.boot(self.now());
        self.schedule_bash(out);
        self.settle();
    }

    fn step_event(&mut self, event: Event) {
        self.dispatch(event);
        self.settle();
    }

    fn stdin(&mut self, bytes: &[u8]) {
        self.step_event(Event::Stdin(bytes.to_vec()));
    }

    fn stdin_chunked(&mut self, bytes: &[u8]) {
        let chunks: Vec<Vec<u8>> = self
            .rng
            .split_chunks(bytes)
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect();
        for chunk in chunks {
            self.step_event(Event::Stdin(chunk));
        }
    }

    fn resize(&mut self, size: Size) {
        self.vterm.resize(size);
        self.presenter.set_size(size);
        self.step_event(Event::Resize(size));
    }

    /// Injects PTY bytes through the ordered PTY channel, as if Bash wrote them.
    fn inject_pty(&mut self, bytes: Vec<u8>) {
        self.schedule(Channel::Pty, Event::Pty(bytes), Micros(0));
        self.settle();
    }

    fn advance_time(&mut self, delta: Micros) {
        let target = Micros(self.now().0 + delta.0);
        self.run_due(target);
        self.clock.advance_to(target);
    }

    fn next_wakeup(&self) -> Option<Micros> {
        [
            self.deliveries.keys().next().map(|(at, _)| *at),
            self.bash.next_wakeup(),
            self.timers.peek().map(|(at, _)| at),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn run_until_quiet(&mut self, horizon: Micros) {
        let deadline = Micros(self.now().0 + horizon.0);
        while let Some(next) = self.next_wakeup().filter(|t| *t <= deadline) {
            self.run_due(next);
            self.clock.advance_to(next);
        }
    }

    fn settle(&mut self) {
        self.run_due(self.now());
    }

    fn run_due(&mut self, limit: Micros) {
        for _ in 0..MAX_STEPS_PER_ADVANCE {
            let delivery = self.deliveries.keys().next().copied();
            let shell_at = self.bash.next_wakeup();
            let timer = self.timers.peek();
            let mut best: Option<(Micros, u8)> = None;
            for (at, rank) in [
                delivery.map(|(at, _)| (at, 0)),
                shell_at.map(|at| (at, 1)),
                timer.map(|(at, _)| (at, 2)),
            ]
            .into_iter()
            .flatten()
            {
                if at <= limit && best.is_none_or(|b| (at, rank) < b) {
                    best = Some((at, rank));
                }
            }
            let Some((at, rank)) = best else {
                return;
            };
            self.clock.advance_to(at);
            match rank {
                0 => {
                    if let Some(key) = delivery
                        && let Some(event) = self.deliveries.remove(&key)
                    {
                        self.dispatch(event);
                    }
                }
                1 => {
                    let out = self.bash.poll(at);
                    self.schedule_bash(out);
                }
                _ => {
                    if let Some((_, id)) = self.timers.pop_due(at) {
                        self.dispatch(Event::Timer(id));
                    }
                }
            }
        }
        self.fault("livelock guard: step budget exhausted".to_owned());
    }

    fn dispatch(&mut self, event: Event) {
        let at = self.now();
        let trace_index = self.trace.len();
        let mode_before = self.deck.mode();
        let ui_before = UiSnapshot::capture(&self.deck);
        self.trace.push(Entry::Event(at, event.clone()));
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        for effect in effects {
            self.trace.push(Entry::Effect(at, effect.clone()));
            self.execute(effect);
        }
        self.records.push(Record {
            trace_index,
            mode_before,
            mode_after: self.deck.mode(),
            size_after: self.deck.size(),
            desired_height: self.deck.view().desired_height,
            term_modes: self.vterm.modes(),
            alt_screen: self.vterm.in_alt_screen(),
            ui_before,
            ui_after: UiSnapshot::capture(&self.deck),
        });
    }

    fn execute(&mut self, effect: Effect) {
        let now = self.now();
        match effect {
            Effect::WriteTerminal(bytes) => {
                self.vterm.process(&bytes);
                self.answer_dsr();
            }
            Effect::Present(op) => self.present(&op),
            Effect::WritePty(bytes) => {
                let out = self.bash.write_pty(&bytes, now);
                self.schedule_bash(out);
            }
            Effect::SendShell(request) => {
                let out = self.bash.handle_request(request, now);
                self.schedule_bash(out);
            }
            Effect::ResizePty(_) => {
                let out = self.bash.resize();
                self.schedule_bash(out);
            }
            Effect::StartQuery(request) => {
                let jitter = self.jitter(self.providers.jitter_max);
                let at = now.0 + self.providers.latency.0 + jitter.0;
                for (delay, reply) in self.providers.replies_for(request) {
                    self.push_delivery(Micros(at + delay.0), Event::Query(reply));
                }
            }
            Effect::CancelQueries { before } => self.cancel_deliveries(|r| r.generation < before),
            Effect::CancelSource(source) => self.cancel_deliveries(|r| r.source == source),
            Effect::PreviewTheme(name) => self.presenter.set_theme(theme_named(&name)),
            Effect::CommitTheme(name) => {
                self.presenter.set_theme(theme_named(&name));
                self.committed_theme = name;
            }
            Effect::RevertTheme => self.presenter.set_theme(theme_named(&self.committed_theme)),
            Effect::SetTimer { id, after } => self.timers.set(id, Micros(now.0 + after.0)),
            Effect::CancelTimer(id) => self.timers.cancel(id),
            Effect::SyncPlugins { .. } | Effect::ResolvePluginTrust { .. } => {}
            Effect::Exit { code } => {
                self.exit_code.get_or_insert(code);
            }
        }
    }

    /// Drops cancelled provider replies; with late replies on, one in three
    /// was already in flight and arrives anyway.
    fn cancel_deliveries(&mut self, cancelled: impl Fn(&QueryReply) -> bool) {
        let one_in = self.providers.late_reply_one_in;
        let rng = &mut self.rng;
        let mut late = 0_u64;
        self.deliveries.retain(|_, event| match event {
            Event::Query(reply) if cancelled(reply) => {
                let survives = one_in > 0 && rng.gen_bool(1, one_in);
                late += u64::from(survives);
                survives
            }
            _ => true,
        });
        self.providers.late_replies += late;
    }

    fn present(&mut self, op: &PresentOp) {
        if matches!(op, PresentOp::Open { anchor: None, .. }) {
            self.presenter.set_cursor_anchor(self.vterm.cursor_pos());
        }
        let mut buf = Vec::new();
        match self.presenter.apply(op, self.deck.view(), &mut buf) {
            Ok(()) if !buf.is_empty() => {
                self.vterm.process(&buf);
                self.trace.push(Entry::Presented(self.now(), buf));
                self.answer_dsr();
            }
            Ok(()) => {}
            Err(err) => self.fault(format!("presenter error: {err}")),
        }
    }

    fn answer_dsr(&mut self) {
        while let Some(reply) = self.vterm.take_dsr_reply() {
            self.schedule(Channel::Stdin, Event::Stdin(reply), Micros::from_millis(1));
        }
    }

    fn fault(&mut self, detail: String) {
        self.trace.push(Entry::Fault(self.now(), detail));
    }

    fn jitter(&mut self, max: Micros) -> Micros {
        if max.0 == 0 {
            Micros(0)
        } else {
            Micros(self.rng.gen_range_u64(max.0 + 1))
        }
    }

    fn push_delivery(&mut self, at: Micros, event: Event) {
        self.counter += 1;
        self.deliveries.insert((at, self.counter), event);
    }

    /// Schedules `event` on `channel`, keeping each channel in order.
    fn schedule(&mut self, channel: Channel, event: Event, latency: Micros) {
        let jitter = match channel {
            Channel::Pty | Channel::Fifo => self.jitter(self.io_jitter_max),
            Channel::Stdin => Micros(0),
        };
        let earliest = Micros(self.now().0 + latency.0 + jitter.0);
        let at = earliest.max(self.tails.get(&channel).copied().unwrap_or_default());
        self.tails.insert(channel, at);
        self.push_delivery(at, event);
    }

    fn schedule_bash(&mut self, outputs: Vec<Out>) {
        for output in outputs {
            match output {
                Out::Pty(bytes) => {
                    let chunks: Vec<Vec<u8>> = if self.chunk_pty {
                        self.rng
                            .split_chunks(&bytes)
                            .into_iter()
                            .map(<[u8]>::to_vec)
                            .collect()
                    } else {
                        vec![bytes]
                    };
                    for chunk in chunks {
                        self.schedule(Channel::Pty, Event::Pty(chunk), Micros(0));
                    }
                }
                Out::Frame(frame) => self.schedule(Channel::Fifo, Event::Shell(*frame), Micros(0)),
            }
        }
    }

    fn event_of(&self, record: &Record) -> Option<&Event> {
        match self.trace.get(record.trace_index) {
            Some(Entry::Event(_, event)) => Some(event),
            _ => None,
        }
    }

    fn effects_of(&self, index: usize) -> Vec<&Effect> {
        let Some(record) = self.records.get(index) else {
            return Vec::new();
        };
        let end = self
            .records
            .get(index + 1)
            .map_or(self.trace.len(), |next| next.trace_index);
        self.trace
            .get(record.trace_index + 1..end)
            .unwrap_or_default()
            .iter()
            .filter_map(|entry| match entry {
                Entry::Effect(_, effect) => Some(effect),
                _ => None,
            })
            .collect()
    }

    fn submits(&self) -> Vec<String> {
        self.trace
            .iter()
            .filter_map(|entry| match entry {
                Entry::Effect(_, Effect::SendShell(ShellRequest::Submit { text })) => {
                    Some(text.clone())
                }
                _ => None,
            })
            .collect()
    }

    fn transcript_hash(&self) -> u64 {
        use std::fmt::Write as _;
        let mut out = String::new();
        for entry in &self.trace {
            let _ = writeln!(out, "{entry:?}");
        }
        let _ = writeln!(out, "{:?}", self.vterm.visible_rows());
        let _ = writeln!(out, "{:?} {:?}", self.vterm.cursor_pos(), self.now());
        fnv1a(out.as_bytes())
    }
}

// ===========================================================================
// Invariant checker
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct Violation {
    id: &'static str,
    detail: String,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.id, self.detail)
    }
}

type Check = Result<(), Violation>;

fn ensure(cond: bool, id: &'static str, detail: impl FnOnce() -> String) -> Check {
    if cond {
        Ok(())
    } else {
        Err(Violation {
            id,
            detail: detail(),
        })
    }
}

/// Snapshot of prompt state taken before an audited action.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    mode: Mode,
    buffer: String,
    has_selection: bool,
    overlay_kind: Option<OverlayKind>,
    overlay_accepts: bool,
    selected_theme: Option<String>,
    recall_open: bool,
    menu_values: Vec<String>,
    ghost: Option<String>,
    records: usize,
}

impl Snapshot {
    fn capture(world: &BashWorld) -> Self {
        let deck = &world.deck;
        Self {
            mode: deck.mode(),
            buffer: deck.editor_text().to_owned(),
            has_selection: deck.menu().selected_candidate().is_some(),
            overlay_kind: deck.overlay().map(OverlayState::kind),
            overlay_accepts: deck.overlay().and_then(OverlayState::accept).is_some(),
            selected_theme: deck
                .overlay()
                .and_then(|o| o.selected_theme())
                .map(str::to_owned),
            recall_open: deck.recall().is_some(),
            menu_values: deck
                .menu()
                .items()
                .iter()
                .map(|r| r.candidate.value.clone())
                .collect(),
            ghost: deck.ghost().map(str::to_owned),
            records: world.records.len(),
        }
    }
}

/// Coverage counters proving the campaign exercised every Bash path.
#[derive(Debug, Default, Clone)]
struct Coverage {
    seeds_per_tier: BTreeMap<String, u64>,
    syncs_on_ready: u64,
    duplicate_readies_ignored: u64,
    state_frames_before_ready: u64,
    continuation_aborts: u64,
    echoed_passthrough: u64,
    enter_submits: u64,
    enter_newlines: u64,
    menu_enters: u64,
    recall_opened: u64,
    file_walks: u64,
    theme_commits: u64,
    abbr_expansions: u64,
    last_arg_inserts: u64,
    pastes: u64,
    resizes: u64,
    alt_screen_runs: u64,
    late_replies: u64,
    query_dispatches: u64,
    spoofs: u64,
    stale_replies: u64,
    typeahead_recovered: u64,
    typeahead_dropped: u64,
    heredoc_submits: u64,
    quiescent_prompts: u64,
    checks: u64,
}

/// Streaming checker over a [`BashWorld`].
#[derive(Debug, Default)]
struct Checker {
    nonce: String,
    cursor: usize,
    trace_cursor: usize,
    running_in: Vec<u8>,
    running_out: Vec<u8>,
    marker_tail: Vec<u8>,
    ready_since_end: bool,
    syncs_this_cycle: u32,
    history_requests: u32,
    abort_pending: bool,
    /// The user pressed `Ctrl-C` while submitting; the deck holds it and
    /// replays it raw on `echoed` or `start`.
    user_ctrl_c_held: bool,
    /// Bash echoed the submitted line, so keys now belong to the command.
    echoed_seen: bool,
    coverage: Coverage,
}

const MARKER_PREFIX: &[u8] = b"\x1b]7734;";

impl Checker {
    fn new(world: &BashWorld) -> Self {
        Self {
            nonce: world.nonce.clone(),
            ..Self::default()
        }
    }

    fn tick(&mut self) {
        self.coverage.checks += 1;
    }

    /// Extracts verbs of complete session markers from the PTY stream.
    fn scan_markers(&mut self, bytes: &[u8]) -> Vec<String> {
        self.marker_tail.extend_from_slice(bytes);
        let mut verbs = Vec::new();
        loop {
            let Some(start) = find(&self.marker_tail, MARKER_PREFIX) else {
                let keep = self.marker_tail.len().min(MARKER_PREFIX.len() - 1);
                let drop = self.marker_tail.len() - keep;
                self.marker_tail.drain(..drop);
                break;
            };
            let body_start = start + MARKER_PREFIX.len();
            let rest = &self.marker_tail[body_start..];
            let Some(len) = rest.iter().position(|&b| b == 0x07) else {
                self.marker_tail.drain(..start);
                break;
            };
            let payload = String::from_utf8_lossy(&rest[..len]).into_owned();
            self.marker_tail.drain(..=body_start + len);
            let mut fields = payload.split(';');
            if fields.next() == Some(self.nonce.as_str())
                && let Some(verb) = fields.next()
            {
                verbs.push(verb.to_owned());
            }
        }
        verbs
    }

    /// Audits every dispatch recorded since the last call.
    fn observe(&mut self, world: &BashWorld) -> Check {
        while self.cursor < world.records.len() {
            let index = self.cursor;
            self.cursor += 1;
            let record = world.records[index].clone();
            self.check_dispatch(world, index, &record)?;
        }
        ensure(!world.vterm.leaked_private_osc(), "I5", || {
            String::from("session OSC 7734 marker or nonce reached the terminal")
        })?;
        let fresh = world.trace.get(self.trace_cursor..).unwrap_or_default();
        if let Some(Entry::Fault(at, detail)) = fresh.iter().find(|e| matches!(e, Entry::Fault(..)))
        {
            return Err(Violation {
                id: "I12",
                detail: format!("fault at {at:?}: {detail}"),
            });
        }
        self.trace_cursor = world.trace.len();
        ensure(
            world.deliveries.len() < 50_000 && world.timers.len() < 32,
            "I12",
            || String::from("unbounded deliveries or timers"),
        )?;
        self.tick();
        Ok(())
    }

    fn check_dispatch(&mut self, world: &BashWorld, index: usize, record: &Record) -> Check {
        let event = world.event_of(record);
        let effects = world.effects_of(index);

        // I8: the viewport never exceeds the terminal minus one row, and no
        // drawer stays open on a terminal too short to show it.
        let limit = record.size_after.rows.saturating_sub(1).max(1);
        ensure(record.desired_height <= limit, "I8", || {
            format!(
                "desired_height {} > {limit} at {:?}",
                record.desired_height, record.size_after
            )
        })?;
        if record.size_after.rows < MIN_ROWS_FOR_DRAWER {
            ensure(
                record.ui_after.overlay.is_none() && !record.ui_after.recall_open,
                "I8",
                || format!("drawer open at {:?}", record.size_after),
            )?;
        }

        // I14: provider replies never edit the buffer.
        if let Some(Event::Query(reply)) = event {
            self.coverage.query_dispatches += 1;
            ensure(
                record.ui_before.editor == record.ui_after.editor,
                "I14",
                || {
                    format!(
                        "{:?} reply {:?} changed editor {:?} -> {:?}",
                        reply.source,
                        reply.generation,
                        record.ui_before.editor,
                        record.ui_after.editor
                    )
                },
            )?;
        }

        // I7: a closed `Files` overlay cancels its walk.
        if let Some(walk) = record.ui_before.files_walk
            && record.ui_after.files_walk != Some(walk)
        {
            let cancelled = effects
                .iter()
                .any(|e| matches!(e, Effect::CancelSource(SourceId::Files)));
            ensure(cancelled, "I7", || {
                format!("Files walk {walk:?} closed without CancelSource")
            })?;
        }
        if !record.ui_before.recall_open && record.ui_after.recall_open {
            self.coverage.recall_opened += 1;
        }

        // I5: keystrokes at the prompt never reach the PTY raw. Once Bash
        // echoed the submitted line they belong to the command and pass
        // through, except that only `Ctrl-C` passes while PS2 is aborted.
        if let Some(Event::Stdin(_)) = event
            && matches!(
                record.mode_before,
                Mode::Prompt | Mode::Syncing | Mode::Submitting
            )
        {
            let written: Vec<u8> = effects
                .iter()
                .filter_map(|e| match e {
                    Effect::WritePty(b) => Some(b.as_slice()),
                    _ => None,
                })
                .flatten()
                .copied()
                .collect();
            let allowed = record.mode_before == Mode::Submitting
                && self.echoed_seen
                && (!self.abort_pending || written.iter().all(|&b| b == 0x03));
            ensure(written.is_empty() || allowed, "I5", || {
                format!(
                    "stdin in {:?} (echoed {}, aborting {}) wrote {written:?} to the PTY",
                    record.mode_before, self.echoed_seen, self.abort_pending
                )
            })?;
        }
        if effects
            .iter()
            .any(|e| matches!(e, Effect::SendShell(ShellRequest::Submit { .. })))
        {
            self.echoed_seen = false;
        }

        // I6: clean terminal modes at mode boundaries.
        if record.mode_after == Mode::Prompt && record.mode_before != Mode::Prompt {
            let modes = record.term_modes;
            ensure(
                !record.alt_screen
                    && !modes.mouse_tracking
                    && !modes.scroll_region_set
                    && !modes.cursor_hidden,
                "I6",
                || {
                    format!(
                        "entered Prompt with alt={} modes={modes:?}",
                        record.alt_screen
                    )
                },
            )?;
        }
        if record.mode_after == Mode::Running
            && record.mode_before != Mode::Running
            && record.term_modes.bracketed_paste
        {
            return Err(Violation {
                id: "I6",
                detail: String::from("entered Running with bracketed paste on"),
            });
        }

        if let Some(Event::Stdin(bytes)) = event
            && record.mode_before == Mode::Submitting
            && bytes.contains(&0x03)
        {
            self.user_ctrl_c_held = true;
        }
        self.check_running(record, event, &effects)?;
        self.check_bash_protocol(record, event, &effects)?;
        self.tick();
        Ok(())
    }

    /// I4: `Running` passes program bytes through verbatim in both directions.
    fn check_running(
        &mut self,
        record: &Record,
        event: Option<&Event>,
        effects: &[&Effect],
    ) -> Check {
        let stays = record.mode_before == Mode::Running && record.mode_after == Mode::Running;
        match event {
            Some(Event::Stdin(bytes)) if record.mode_before == Mode::Running => {
                let written: Vec<&[u8]> = effects
                    .iter()
                    .filter_map(|e| match e {
                        Effect::WritePty(b) => Some(b.as_slice()),
                        _ => None,
                    })
                    .collect();
                let expected: Vec<&[u8]> = if bytes.is_empty() {
                    Vec::new()
                } else {
                    vec![bytes.as_slice()]
                };
                ensure(written == expected, "I4", || {
                    format!("stdin {bytes:?} in Running became {written:?}")
                })?;
            }
            Some(Event::Pty(bytes)) if stays => {
                self.running_in.extend_from_slice(bytes);
                for effect in effects {
                    if let Effect::WriteTerminal(out) = effect {
                        self.running_out.extend_from_slice(out);
                    }
                }
                let expected = strip_session_markers(&self.running_in, &self.nonce);
                ensure(expected.starts_with(&self.running_out), "I4", || {
                    format!(
                        "Running output diverged: program={:?} terminal={:?}",
                        String::from_utf8_lossy(&expected),
                        String::from_utf8_lossy(&self.running_out)
                    )
                })?;
                let lag = expected.len().saturating_sub(self.running_out.len());
                ensure(lag <= RUNNING_HOLDBACK_MAX, "I4", || {
                    format!("Running held back {lag} bytes")
                })?;
            }
            _ => {}
        }
        if !stays {
            self.running_in.clear();
            self.running_out.clear();
        }
        Ok(())
    }

    /// B1 to B3: deferred sync, duplicate `ready`, and raw `Ctrl-C` aborts.
    fn check_bash_protocol(
        &mut self,
        record: &Record,
        event: Option<&Event>,
        effects: &[&Effect],
    ) -> Check {
        let count = |want: fn(&ShellRequest) -> bool| {
            effects
                .iter()
                .filter(|e| matches!(e, Effect::SendShell(r) if want(r)))
                .count()
        };
        let syncs = count(|r| *r == ShellRequest::Sync);
        let names = count(|r| *r == ShellRequest::Names);
        let histories = count(|r| matches!(r, ShellRequest::History { .. }));
        let aborts = count(|r| *r == ShellRequest::Abort);
        let ctrl_c = effects
            .iter()
            .filter(|e| matches!(e, Effect::WritePty(b) if b.as_slice() == [0x03]))
            .count();

        // B1: Bash cannot service a frame-level abort.
        ensure(aborts == 0, "B1", || {
            format!(
                "deck sent ShellRequest::Abort to Bash in {:?}",
                record.mode_before
            )
        })?;

        let verbs = match event {
            Some(Event::Pty(bytes)) => self.scan_markers(bytes),
            _ => Vec::new(),
        };
        let mut ready_here = false;
        let mut cont_here = false;
        let flushes_held = record.mode_before == Mode::Submitting
            && verbs.iter().any(|v| v == "echoed" || v == "start");
        let held_ctrl_c = usize::from(flushes_held && self.user_ctrl_c_held);
        if flushes_held {
            self.user_ctrl_c_held = false;
        }
        for verb in &verbs {
            match verb.as_str() {
                "end" => {
                    self.ready_since_end = false;
                    self.syncs_this_cycle = 0;
                    self.abort_pending = false;
                    self.echoed_seen = false;
                    ready_here = false;
                }
                "ready" => {
                    if self.ready_since_end {
                        if syncs == 0 && record.mode_before == Mode::Syncing {
                            self.coverage.duplicate_readies_ignored += 1;
                        }
                    } else {
                        ready_here = true;
                    }
                    self.ready_since_end = true;
                }
                "cont" => cont_here = true,
                "echoed" if record.mode_before == Mode::Submitting => {
                    self.echoed_seen = true;
                    self.coverage.echoed_passthrough += 1;
                }
                _ => {}
            }
        }

        // B2: `Sync` only on the cycle's first `ready`, at most once per cycle.
        if syncs > 0 {
            ensure(ready_here, "B2", || {
                format!(
                    "Sync sent without a first ready marker (event {:?}, mode {:?})",
                    event.map(event_kind),
                    record.mode_before
                )
            })?;
            self.syncs_this_cycle += u32::try_from(syncs).unwrap_or(u32::MAX);
            ensure(self.syncs_this_cycle == 1, "B2", || {
                format!(
                    "{} Sync requests in one prompt cycle",
                    self.syncs_this_cycle
                )
            })?;
            self.coverage.syncs_on_ready += 1;
        }
        if names > 0 {
            ensure(self.syncs_this_cycle >= 1, "B2", || {
                format!(
                    "Names requested before Sync (event {:?})",
                    event.map(event_kind)
                )
            })?;
        }
        if histories > 0 {
            self.history_requests += u32::try_from(histories).unwrap_or(u32::MAX);
            ensure(self.history_requests == 1 && syncs == 1, "B2", || {
                format!(
                    "History requested {} times (with {syncs} Sync in this dispatch)",
                    self.history_requests
                )
            })?;
        }
        if let Some(Event::Shell(ShellFrame::State(_))) = event
            && record.mode_before == Mode::Syncing
            && !self.ready_since_end
        {
            self.coverage.state_frames_before_ready += 1;
        }

        // B3: PS2 is aborted with exactly one raw `Ctrl-C`; any other raw
        // `Ctrl-C` from a PTY event is the user's own, held while submitting.
        if cont_here && record.mode_before == Mode::Submitting && !self.abort_pending {
            ensure(ctrl_c == 1 + held_ctrl_c, "B3", || {
                format!("cont marker produced {ctrl_c} raw Ctrl-C writes: {effects:?}")
            })?;
            self.abort_pending = true;
            self.coverage.continuation_aborts += 1;
        } else if matches!(event, Some(Event::Pty(_))) {
            ensure(ctrl_c <= held_ctrl_c, "B3", || {
                format!("raw Ctrl-C written without a fresh cont marker: {effects:?}")
            })?;
        }
        Ok(())
    }

    /// I1/I2: Enter submits the visible buffer exactly once, inserts a
    /// newline when incomplete, or acts on a menu row or overlay.
    fn check_enter(&mut self, world: &BashWorld, before: &Snapshot) -> Check {
        if before.mode != Mode::Prompt {
            return Ok(());
        }
        let effects: Vec<&Effect> = (before.records..world.records.len())
            .flat_map(|i| world.effects_of(i))
            .collect();
        let submits: Vec<&str> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::SendShell(ShellRequest::Submit { text }) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        if let Some(kind) = before.overlay_kind {
            check_overlay_enter(world, before, kind, &effects, &submits)?;
        } else if before.has_selection {
            self.coverage.menu_enters += 1;
            ensure(submits.is_empty(), "I2", || {
                format!("Enter on a menu row submitted {submits:?}")
            })?;
            ensure(
                world.deck.editor_text() != before.buffer || !world.deck.is_menu_open(),
                "I2",
                || format!("Enter on a menu row left {:?} untouched", before.buffer),
            )?;
        } else if !before.buffer.is_empty()
            && matches!(
                check_completeness(&before.buffer),
                Completeness::Incomplete(_)
            )
        {
            self.coverage.enter_newlines += 1;
            ensure(submits.is_empty(), "I1", || {
                format!("incomplete {:?} submitted as {submits:?}", before.buffer)
            })?;
            let editor = world.deck.editor_text();
            let newline_inserted = editor.match_indices('\n').any(|(at, _)| {
                editor
                    .get(..at)
                    .zip(editor.get(at + 1..))
                    .is_some_and(|(head, tail)| {
                        head.len() + tail.len() == before.buffer.len()
                            && before.buffer.starts_with(head)
                            && before.buffer.ends_with(tail)
                    })
            });
            ensure(newline_inserted, "I1", || {
                format!(
                    "Enter on incomplete {:?} left {editor:?} instead of inserting a newline",
                    before.buffer
                )
            })?;
        } else {
            self.coverage.enter_submits += 1;
            ensure(
                submits.len() == 1 && submits.first() == Some(&before.buffer.as_str()),
                "I1",
                || {
                    format!(
                        "Enter on {:?} (recall {}) produced submits {submits:?}",
                        before.buffer, before.recall_open
                    )
                },
            )?;
        }
        if before.recall_open {
            ensure(world.deck.recall().is_none(), "I1", || {
                String::from("Enter left the recall drawer open")
            })?;
        }
        self.tick();
        Ok(())
    }

    /// I7: a stale or duplicate reply leaves menu, ghost, and buffer untouched.
    fn check_reply_ignored(&mut self, world: &BashWorld, before: &Snapshot) -> Check {
        let after = Snapshot::capture(world);
        ensure(
            after.menu_values == before.menu_values
                && after.ghost == before.ghost
                && after.buffer == before.buffer,
            "I7",
            || {
                format!(
                    "stale reply changed menu {:?} -> {:?}, ghost {:?} -> {:?}",
                    before.menu_values, after.menu_values, before.ghost, after.ghost
                )
            },
        )?;
        self.coverage.stale_replies += 1;
        self.tick();
        Ok(())
    }

    /// I10: wrong-nonce markers never change the mode.
    fn check_mode_unchanged(&mut self, world: &BashWorld, before: &Snapshot) -> Check {
        for record in world.records.get(before.records..).unwrap_or_default() {
            ensure(record.mode_before == record.mode_after, "I10", || {
                format!(
                    "wrong-nonce marker moved {:?} -> {:?}",
                    record.mode_before, record.mode_after
                )
            })?;
        }
        self.coverage.spoofs += 1;
        self.tick();
        Ok(())
    }

    /// I9: once quiet with Bash at PS1, the deck is at `Prompt` and responsive;
    /// Bash is never left stuck at PS2.
    fn check_quiescent(&mut self, world: &mut BashWorld) -> Check {
        world.run_until_quiet(Micros::from_secs(30));
        self.observe(world)?;
        ensure(world.bash.phase != Phase::Continuation, "I9", || {
            format!(
                "Bash left at PS2 (deck {:?}, editor {:?})",
                world.deck.mode(),
                world.deck.editor_text()
            )
        })?;
        if world.bash.phase != Phase::Prompt || matches!(world.deck.mode(), Mode::Degraded) {
            return Ok(());
        }
        ensure(world.deck.mode() == Mode::Prompt, "I9", || {
            format!(
                "quiescent Bash prompt but deck stuck in {:?}",
                world.deck.mode()
            )
        })?;
        let before = world.deck.view().clone();
        world.stdin(b"z");
        world.run_until_quiet(Micros::from_secs(30));
        self.observe(world)?;
        ensure(world.deck.view() != &before, "I9", || {
            String::from("typing at the quiescent prompt did not change the view")
        })?;
        self.coverage.quiescent_prompts += 1;
        self.tick();
        Ok(())
    }
}

fn check_overlay_enter(
    world: &BashWorld,
    before: &Snapshot,
    kind: OverlayKind,
    effects: &[&Effect],
    submits: &[&str],
) -> Check {
    // An early Enter in the task picker (no row yet) keeps it and the draft.
    let early_task_enter = matches!(kind, OverlayKind::Tasks | OverlayKind::Suggestions)
        && world.deck.editor_text() == before.buffer;
    ensure(
        world.deck.overlay().is_none() || early_task_enter || kind == OverlayKind::Actions,
        "I1",
        || format!("Enter left the {kind:?} overlay open"),
    )?;
    match kind {
        OverlayKind::Files => {
            ensure(submits.is_empty(), "I1", || {
                format!("Files Enter submitted {submits:?}")
            })?;
            let inserted = world.deck.editor_text() != before.buffer;
            ensure(inserted == before.overlay_accepts, "I1", || {
                format!(
                    "Files Enter (row selected {}) left {:?} -> {:?}",
                    before.overlay_accepts,
                    before.buffer,
                    world.deck.editor_text()
                )
            })?;
            ensure(
                effects
                    .iter()
                    .any(|e| matches!(e, Effect::CancelSource(SourceId::Files))),
                "I7",
                || String::from("Files Enter did not cancel the walk"),
            )?;
        }
        OverlayKind::Actions => {
            ensure(
                submits.is_empty() && world.deck.editor_text() == before.buffer,
                "I1",
                || "Actions Enter submitted or changed the draft".into(),
            )?;
        }
        OverlayKind::Themes => {
            let commits: Vec<&str> = effects
                .iter()
                .filter_map(|e| match e {
                    Effect::CommitTheme(name) => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            let expected: Vec<&str> = before.selected_theme.as_deref().into_iter().collect();
            ensure(
                submits.is_empty()
                    && commits == expected
                    && world.deck.editor_text() == before.buffer,
                "I1",
                || format!("Themes Enter: commits {commits:?}, submits {submits:?}"),
            )?;
        }
        OverlayKind::Output
        | OverlayKind::Trust
        | OverlayKind::Tasks
        | OverlayKind::Suggestions => {
            ensure(submits.is_empty(), "I1", || {
                format!("{kind:?} Enter submitted {submits:?}")
            })?;
        }
        OverlayKind::History | OverlayKind::Directory => {
            ensure(submits.len() <= 1, "I1", || {
                format!("overlay Enter submitted {} times", submits.len())
            })?;
        }
    }
    Ok(())
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn event_kind(event: &Event) -> &'static str {
    match event {
        Event::Stdin(_) => "Stdin",
        Event::Pty(_) => "Pty",
        Event::Shell(_) => "Shell",
        Event::Resize(_) => "Resize",
        Event::Query(_) => "Query",
        Event::Timer(_) => "Timer",
        Event::Signal(_) => "Signal",
        Event::PtyClosed { .. } => "PtyClosed",
        Event::Plugins(_) => "Plugins",
        Event::OutputEditor(_) => "OutputEditor",
        Event::ExternalCommands(_) => "ExternalCommands",
    }
}

// ===========================================================================
// Workload
// ===========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Type(String),
    Key(Key),
    Paste(String),
    Enter,
    Command(String),
    CommandWithTypeahead {
        command: String,
        typeahead: String,
    },
    /// Types `cat <<''`, `hello`, then presses Enter three times.
    Heredoc,
    Resize(Size),
    Advance(Micros),
    Quiesce,
    /// Extra `ready` redraw for the current prompt (`bind -x` or `SIGWINCH`).
    DuplicateReady,
    SpoofMarkers,
    StaleReply,
    Abbr {
        word: String,
        enter: bool,
    },
    /// Opens Up-key recall on an empty line, steps it, then Enter or Esc.
    Recall {
        steps: usize,
        enter: bool,
    },
    /// Opens the `F2` theme picker, moves down, then Enter or Esc.
    Theme {
        down: usize,
        enter: bool,
    },
}

const COMMANDS: &[&str] = &[
    "echo hi",
    "echo; echo hi",
    "true",
    "false",
    "sleep 0.01",
    "vim",
    "less",
    "nosuchcmd",
    "cd /tmp",
    "pwd",
    "",
    "(exit 3)",
    "for (( i = 0; i < 2; i++ )); do echo $i; done",
    "case x in x) echo a ;;& *) echo b ;; esac",
    "[[ a < b ]] && echo lt",
    "time -p true",
    "select x in a b; do echo $x; break; done",
    // Complete for zdeck but incomplete for the fake Bash: PS2, then `Ctrl-C`.
    "echo {",
    "echo case",
    "echo h\u{e9}llo \u{20ac}\u{2192}",
];

const TYPED: &[&str] = &[
    "g",
    "gi",
    "ls -la",
    "echo ",
    "for (( i=0",
    "[[ -n $x",
    "case $x in",
    "cd ",
    "q",
    "x",
    "gs",
    "gp",
    "time -p ",
    "coproc ",
    "\u{e9}\u{2192}",
];

const KEYS: &[Key] = &[
    Key::Tab,
    Key::Tab,
    Key::ShiftTab,
    Key::Up,
    Key::Up,
    Key::Down,
    Key::Left,
    Key::Esc,
    Key::CtrlC,
    Key::CtrlR,
    Key::AltC,
    Key::CtrlU,
    Key::Backspace,
    Key::AltEnter,
    Key::CtrlT,
    Key::F2,
    Key::AltDot,
    Key::Space,
];

const SIZES: &[(u16, u16)] = &[(80, 24), (120, 40), (60, 12), (40, 8), (30, 5), (100, 30)];

fn size_at(index: usize) -> Size {
    let (cols, rows) = SIZES[index % SIZES.len()];
    Size::new(cols, rows)
}

fn config_for(seed: u64) -> BashConfig {
    let mut rng = SimRng::new(seed ^ 0xBA5E_0000_C0F1_6000);
    BashConfig {
        tier: Tier::ALL[usize::try_from(seed % 4).unwrap_or(0)],
        size: size_at(rng.gen_range_usize(SIZES.len())),
        io_jitter_max: Micros::from_millis(rng.gen_range_u64(4)),
        up_key_mode: if (seed / 4).is_multiple_of(2) {
            UpKeyMode::Search
        } else {
            UpKeyMode::Cycle
        },
        late_replies: seed.is_multiple_of(3),
        bash_traits: true,
        chunk_pty: true,
    }
}

fn generate(seed: u64) -> Vec<Action> {
    let mut rng = SimRng::new(seed ^ 0x0BA5_4AC7_1095_0000);
    let len = 30 + rng.gen_range_usize(30);
    let pick =
        |rng: &mut SimRng, items: &[&str]| items[rng.gen_range_usize(items.len())].to_owned();
    (0..len)
        .map(|_| match rng.gen_range_u64(22) {
            0..=3 => Action::Type(pick(&mut rng, TYPED)),
            4..=6 => Action::Key(KEYS[rng.gen_range_usize(KEYS.len())]),
            7 => Action::Paste(pick(
                &mut rng,
                &["git log\n--oneline", "echo pasted", "a\tb"],
            )),
            8 => Action::Enter,
            9..=10 => Action::Command(pick(&mut rng, COMMANDS)),
            11 => Action::CommandWithTypeahead {
                command: String::from("sleep 0.05"),
                typeahead: pick(&mut rng, &["ls", "git st", "echo x"]),
            },
            12 => Action::Heredoc,
            13 => Action::Resize(size_at(rng.gen_range_usize(SIZES.len()))),
            14 => Action::Advance(Micros::from_millis(rng.gen_range_u64(40))),
            15 => Action::Quiesce,
            16 => Action::DuplicateReady,
            17 => {
                if rng.gen_bool(1, 2) {
                    Action::SpoofMarkers
                } else {
                    Action::StaleReply
                }
            }
            18 => Action::Recall {
                steps: rng.gen_range_usize(3),
                enter: rng.gen_bool(1, 2),
            },
            19 => Action::Theme {
                down: rng.gen_range_usize(4),
                enter: rng.gen_bool(2, 3),
            },
            _ => Action::Abbr {
                word: pick(&mut rng, &["gs", "gp", "gco"]),
                enter: rng.gen_bool(1, 3),
            },
        })
        .collect()
}

fn fire_pending_esc(world: &mut BashWorld) {
    if let Some(at) = world.timers.deadline(TimerId::ESC_DISAMBIGUATE) {
        world.advance_time(Micros(at.0.saturating_sub(world.now().0)));
    }
}

fn press_enter(world: &mut BashWorld, checker: &mut Checker) -> Check {
    fire_pending_esc(world);
    checker.observe(world)?;
    let before = Snapshot::capture(world);
    world.stdin(b"\r");
    checker.check_enter(world, &before)
}

fn type_command(world: &mut BashWorld, command: &str) {
    if world.deck.mode() == Mode::Prompt && !world.deck.editor_text().is_empty() {
        world.stdin(Key::CtrlU.bytes());
    }
    world.stdin_chunked(command.as_bytes());
}

/// Resizes `vt100` 0.15 survives: never under an alternate-screen app.
fn resize_is_oracle_safe(world: &BashWorld) -> bool {
    !world.vterm.in_alt_screen()
}

fn execute(world: &mut BashWorld, checker: &mut Checker, action: &Action) -> Check {
    match action {
        Action::Type(text) => world.stdin_chunked(text.as_bytes()),
        Action::Key(key) => {
            let before = world.deck.editor_text().to_owned();
            world.stdin(key.bytes());
            if *key == Key::AltDot && world.deck.editor_text() != before {
                checker.coverage.last_arg_inserts += 1;
            }
        }
        Action::Paste(text) => {
            let mut bytes = b"\x1b[200~".to_vec();
            bytes.extend_from_slice(text.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
            world.stdin_chunked(&bytes);
            checker.coverage.pastes += 1;
        }
        Action::Enter => press_enter(world, checker)?,
        Action::Command(command) => {
            type_command(world, command);
            let alt = matches!(command.as_str(), "vim" | "less");
            press_enter(world, checker)?;
            if alt {
                world.run_until_quiet(Micros::from_millis(20));
                checker.observe(world)?;
                if world.vterm.in_alt_screen() {
                    checker.coverage.alt_screen_runs += 1;
                }
                world.stdin(b"q");
            }
        }
        Action::CommandWithTypeahead { command, typeahead } => {
            run_with_typeahead(world, checker, command, typeahead)?;
        }
        Action::Heredoc => run_heredoc(world, checker)?,
        Action::Resize(size) => {
            if resize_is_oracle_safe(world) {
                world.resize(*size);
                checker.coverage.resizes += 1;
            }
        }
        Action::Advance(delta) => world.advance_time(*delta),
        Action::Quiesce => world.run_until_quiet(Micros::from_secs(5)),
        Action::DuplicateReady => {
            let ready = world.bash.ready_marker();
            world.inject_pty(ready);
        }
        Action::SpoofMarkers => {
            world.settle();
            checker.observe(world)?;
            let before = Snapshot::capture(world);
            let spoof = world.bash.spoofed_markers();
            world.inject_pty(spoof);
            checker.check_mode_unchanged(world, &before)?;
        }
        Action::StaleReply => {
            let current = world.deck.generation();
            if current.0 > 0 {
                world.settle();
                checker.observe(world)?;
                let before = Snapshot::capture(world);
                world.step_event(Event::Query(QueryReply {
                    generation: Generation(current.0 - 1),
                    source: SourceId::Carapace,
                    outcome: Ok(QueryData::Candidates(vec![candidate(
                        "STALE",
                        SourceId::Carapace,
                    )])),
                }));
                checker.check_reply_ignored(world, &before)?;
            }
        }
        Action::Recall { steps, enter } => {
            fire_pending_esc(world);
            type_command(world, "");
            world.stdin(Key::Up.bytes());
            for _ in 0..*steps {
                world.advance_time(Micros::from_millis(3));
                world.stdin(Key::Up.bytes());
            }
            world.advance_time(Micros::from_millis(5));
            if *enter {
                press_enter(world, checker)?;
            } else {
                world.stdin(Key::Esc.bytes());
                fire_pending_esc(world);
            }
        }
        Action::Theme { down, enter } => {
            fire_pending_esc(world);
            world.stdin(Key::F2.bytes());
            for _ in 0..*down {
                world.stdin(Key::Down.bytes());
            }
            if *enter {
                press_enter(world, checker)?;
            } else {
                world.stdin(Key::Esc.bytes());
                fire_pending_esc(world);
            }
        }
        Action::Abbr { word, enter } => {
            fire_pending_esc(world);
            world.settle();
            checker.observe(world)?;
            type_command(world, "");
            let clean = world.deck.mode() == Mode::Prompt
                && world.deck.editor_text().is_empty()
                && world.deck.overlay().is_none()
                && world.deck.recall().is_none();
            world.stdin_chunked(word.as_bytes());
            if *enter {
                press_enter(world, checker)?;
            } else {
                world.stdin(Key::Space.bytes());
                if clean && let Some(expansion) = world.deck.config().abbrs.get(word) {
                    let expected = format!("{expansion} ");
                    ensure(world.deck.editor_text() == expected, "I1", || {
                        format!(
                            "abbreviation {word:?} + Space gave {:?}",
                            world.deck.editor_text()
                        )
                    })?;
                    checker.coverage.abbr_expansions += 1;
                }
            }
        }
    }
    Ok(())
}

/// Types a `<<''` heredoc line by line: Enter inserts newlines until the
/// empty line closes it, then submits exactly once.
fn run_heredoc(world: &mut BashWorld, checker: &mut Checker) -> Check {
    world.run_until_quiet(Micros::from_secs(5));
    checker.observe(world)?;
    let clean = world.deck.mode() == Mode::Prompt
        && world.deck.overlay().is_none()
        && world.deck.recall().is_none()
        && !world.deck.is_menu_open();
    type_command(world, "cat <<''");
    // `Ctrl-U` clears only the cursor's line of a multi-line buffer.
    if !clean || world.deck.is_menu_open() || world.deck.editor_text() != "cat <<''" {
        return Ok(());
    }
    let submits_before = world.submits().len();
    press_enter(world, checker)?;
    world.stdin_chunked(b"hello");
    if world.deck.is_menu_open() {
        return Ok(());
    }
    press_enter(world, checker)?;
    ensure(world.submits().len() == submits_before, "I1", || {
        format!(
            "heredoc submitted before its empty delimiter line: {:?}",
            world.submits().last()
        )
    })?;
    press_enter(world, checker)?;
    let submits = world.submits();
    ensure(
        submits.len() == submits_before + 1
            && submits.last().map(String::as_str) == Some("cat <<''\nhello\n"),
        "I1",
        || format!("heredoc produced submits {:?}", &submits[submits_before..]),
    )?;
    checker.coverage.heredoc_submits += 1;
    Ok(())
}

/// I11 (tiers 2 to 4) and B4 (tier 1): typeahead typed while a command runs.
fn run_with_typeahead(
    world: &mut BashWorld,
    checker: &mut Checker,
    command: &str,
    typeahead: &str,
) -> Check {
    world.run_until_quiet(Micros::from_secs(5));
    checker.observe(world)?;
    let clean = world.deck.mode() == Mode::Prompt
        && world.deck.editor_text().is_empty()
        && world.deck.overlay().is_none()
        && world.deck.recall().is_none()
        && !world.deck.is_menu_open();
    type_command(world, command);
    let runs_before = world.bash.commands_run.len();
    press_enter(world, checker)?;
    world.stdin_chunked(typeahead.as_bytes());
    if !clean {
        return Ok(());
    }
    checker.observe(world)?;
    world.run_until_quiet(Micros::from_secs(5));
    checker.observe(world)?;
    if world.deck.mode() != Mode::Prompt {
        return Ok(());
    }
    let editor = world.deck.editor_text();
    if world.bash.tier.recovers_typeahead() {
        ensure(editor == typeahead, "I11", || {
            format!("typeahead {typeahead:?} reappeared as {editor:?}")
        })?;
        checker.coverage.typeahead_recovered += 1;
    } else {
        ensure(editor.is_empty(), "B4", || {
            format!("tier 1 typeahead {typeahead:?} half-recovered as {editor:?}")
        })?;
        checker.coverage.typeahead_dropped += 1;
    }
    let ran = &world.bash.commands_run[runs_before..];
    ensure(ran == [command], "I11", || {
        format!("Bash ran {ran:?} but zdeck submitted only {command:?}")
    })?;
    Ok(())
}

/// Result of one seeded run.
struct RunOutcome {
    world: BashWorld,
    checker: Checker,
    result: Check,
}

fn run_actions(seed: u64, config: &BashConfig, actions: &[Action]) -> RunOutcome {
    let mut world = BashWorld::new(seed, config);
    let mut checker = Checker::new(&world);
    world.boot();
    let mut result = checker.observe(&world);
    if result.is_ok() {
        for action in actions {
            if world.exit_code.is_some() {
                break;
            }
            result =
                execute(&mut world, &mut checker, action).and_then(|()| checker.observe(&world));
            if result.is_err() {
                break;
            }
        }
    }
    if result.is_ok() {
        result = checker.check_quiescent(&mut world);
    }
    checker.coverage.late_replies = world.providers.late_replies;
    checker.coverage.file_walks = u64::try_from(
        world
            .providers
            .started
            .iter()
            .filter(|r| matches!(r.kind, QueryKind::FileWalk { .. }))
            .count(),
    )
    .unwrap_or(0);
    checker.coverage.theme_commits = u64::try_from(
        world
            .trace
            .iter()
            .filter(|e| matches!(e, Entry::Effect(_, Effect::CommitTheme(_))))
            .count(),
    )
    .unwrap_or(0);
    RunOutcome {
        world,
        checker,
        result,
    }
}

fn merge(total: &mut Coverage, run: &Coverage) {
    macro_rules! add {
        ($($field:ident),*) => { $( total.$field += run.$field; )* };
    }
    add!(
        syncs_on_ready,
        duplicate_readies_ignored,
        state_frames_before_ready,
        continuation_aborts,
        echoed_passthrough,
        enter_submits,
        enter_newlines,
        menu_enters,
        recall_opened,
        file_walks,
        theme_commits,
        abbr_expansions,
        last_arg_inserts,
        pastes,
        resizes,
        alt_screen_runs,
        late_replies,
        query_dispatches,
        spoofs,
        stale_replies,
        typeahead_recovered,
        typeahead_dropped,
        heredoc_submits,
        quiescent_prompts,
        checks
    );
}

// ===========================================================================
// Campaign
// ===========================================================================

#[test]
fn bash_campaign_holds_every_invariant_across_seeds() {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(1, 8));
    let threads = u64::try_from(threads).unwrap();
    let lane_results: Vec<(Coverage, Vec<(u64, String)>)> = std::thread::scope(|scope| {
        #[allow(clippy::needless_collect)] // spawn every lane before joining any
        let handles: Vec<_> = (0..threads)
            .map(|lane| {
                scope.spawn(move || {
                    let mut lane_total = Coverage::default();
                    let mut lane_failures = Vec::new();
                    for seed in (lane..SEEDS).step_by(usize::try_from(threads).unwrap()) {
                        let config = config_for(seed);
                        let actions = generate(seed);
                        let a = run_actions(seed, &config, &actions);
                        if let Err(violation) = &a.result {
                            let minimal = minimize_steps(&actions, |steps| {
                                run_actions(seed, &config, steps)
                                    .result
                                    .is_err_and(|v| v.id == violation.id)
                            });
                            lane_failures.push((
                                seed,
                                format!(
                                    "seed {seed} tier {:?}: {violation}\n  minimal actions: {minimal:?}",
                                    config.tier
                                ),
                            ));
                            continue;
                        }
                        // I13: replaying the same seed gives a byte-identical trace and screen.
                        let b = run_actions(seed, &config, &actions);
                        if a.world.transcript_hash() != b.world.transcript_hash()
                            || a.world.vterm.contents() != b.world.vterm.contents()
                        {
                            lane_failures.push((seed, format!("seed {seed}: I13 replay diverged")));
                        }
                        *lane_total
                            .seeds_per_tier
                            .entry(format!("{:?}", config.tier))
                            .or_default() += 1;
                        merge(&mut lane_total, &a.checker.coverage);
                    }
                    (lane_total, lane_failures)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut total = Coverage::default();
    let mut failures = Vec::new();
    for (lane_total, lane_failures) in lane_results {
        merge(&mut total, &lane_total);
        for (tier, count) in lane_total.seeds_per_tier {
            *total.seeds_per_tier.entry(tier).or_default() += count;
        }
        failures.extend(lane_failures);
    }
    failures.sort_by_key(|(seed, _)| *seed);
    let failures: Vec<String> = failures.into_iter().map(|(_, msg)| msg).collect();
    println!("{total:#?}");
    assert!(
        failures.is_empty(),
        "{} failing seeds:\n{}",
        failures.len(),
        failures.join("\n")
    );
    for tier in Tier::ALL {
        let seeds = total.seeds_per_tier.get(&format!("{tier:?}")).copied();
        assert_eq!(seeds, Some(SEEDS / 4), "{tier:?}");
    }
    let floors = [
        ("syncs_on_ready", total.syncs_on_ready, 2_000),
        (
            "duplicate_readies_ignored",
            total.duplicate_readies_ignored,
            200,
        ),
        (
            "state_frames_before_ready",
            total.state_frames_before_ready,
            200,
        ),
        ("continuation_aborts", total.continuation_aborts, 50),
        ("echoed_passthrough", total.echoed_passthrough, 500),
        ("enter_submits", total.enter_submits, 1_000),
        ("enter_newlines", total.enter_newlines, 100),
        ("menu_enters", total.menu_enters, 10),
        ("recall_opened", total.recall_opened, 100),
        ("file_walks", total.file_walks, 100),
        ("theme_commits", total.theme_commits, 20),
        ("abbr_expansions", total.abbr_expansions, 50),
        ("last_arg_inserts", total.last_arg_inserts, 20),
        ("pastes", total.pastes, 100),
        ("resizes", total.resizes, 200),
        ("alt_screen_runs", total.alt_screen_runs, 50),
        ("late_replies", total.late_replies, 20),
        ("query_dispatches", total.query_dispatches, 1_000),
        ("spoofs", total.spoofs, 50),
        ("stale_replies", total.stale_replies, 50),
        ("typeahead_recovered", total.typeahead_recovered, 30),
        ("typeahead_dropped", total.typeahead_dropped, 10),
        ("heredoc_submits", total.heredoc_submits, 30),
        ("quiescent_prompts", total.quiescent_prompts, SEEDS / 2),
    ];
    for (name, count, floor) in floors {
        assert!(count >= floor, "{name}: {count} < {floor}");
    }
}

// ===========================================================================
// Targeted scenarios
// ===========================================================================

fn booted(config: &BashConfig) -> (BashWorld, Checker) {
    let mut world = BashWorld::new(7, config);
    let mut checker = Checker::new(&world);
    world.boot();
    world.run_until_quiet(Micros::from_secs(5));
    assert_eq!(
        checker.observe(&world),
        Ok(()),
        "boot violated an invariant"
    );
    assert_eq!(world.deck.mode(), Mode::Prompt);
    (world, checker)
}

fn requests_between(world: &BashWorld, from: usize, to: usize) -> Vec<ShellRequest> {
    (from..to)
        .flat_map(|i| world.effects_of(i))
        .filter_map(|e| match e {
            Effect::SendShell(r) => Some(r.clone()),
            _ => None,
        })
        .collect()
}

fn marker(nonce: &str, body: &str) -> Vec<u8> {
    format!("\x1b]7734;{nonce};{body}\x07").into_bytes()
}

#[test]
fn deferred_sync_waits_for_first_ready_and_ignores_duplicate_readies() {
    let config = BashConfig::default();
    let mut world = BashWorld::new(11, &config);
    let nonce = world.nonce.clone();

    // `PROMPT_COMMAND` reports state and `end` before PS1 is drawn.
    let mark = world.records.len();
    world.step_event(Event::Shell(ShellFrame::State(ShellMeta {
        seq: Seq(1),
        cwd: String::from("/home/sim"),
        names_stamp: 1,
        ..ShellMeta::default()
    })));
    world.step_event(Event::Pty(marker(&nonce, "end;1;0;1700000000.000001")));
    assert_eq!(world.deck.mode(), Mode::Syncing);
    assert_eq!(requests_between(&world, mark, world.records.len()), []);

    // The first `ready` requests Sync, Names, and the one-time History seed.
    let mark = world.records.len();
    world.step_event(Event::Pty(marker(&nonce, "ready;1")));
    assert_eq!(
        requests_between(&world, mark, world.records.len()),
        [
            ShellRequest::Sync,
            ShellRequest::Names,
            ShellRequest::History { limit: 500 }
        ]
    );

    // `bind -x` redraws repeat `ready`; none of them re-requests anything.
    let mark = world.records.len();
    for _ in 0..5 {
        world.step_event(Event::Pty(marker(&nonce, "ready;1")));
    }
    world.step_event(Event::Shell(ShellFrame::Sync {
        typeahead: Vec::new(),
    }));
    world.step_event(Event::Pty(marker(&nonce, "ready;1")));
    world.run_until_quiet(Micros::from_secs(1));
    assert_eq!(world.deck.mode(), Mode::Prompt);
    let requests = requests_between(&world, mark, world.records.len());
    assert!(
        !requests.iter().any(|r| matches!(
            r,
            ShellRequest::Sync | ShellRequest::Names | ShellRequest::History { .. }
        )),
        "duplicate ready re-requested: {requests:?}"
    );
}

#[test]
fn every_bash_prompt_cycle_syncs_exactly_once_under_redraw_storms() {
    for tier in Tier::ALL {
        for jitter in [0, 1, 3] {
            let config = BashConfig {
                tier,
                io_jitter_max: Micros::from_millis(jitter),
                ..BashConfig::default()
            };
            let (mut world, mut checker) = booted(&config);
            for command in ["true", "echo hi", "", "false", "cd /tmp"] {
                type_command(&mut world, command);
                press_enter(&mut world, &mut checker).unwrap();
                for _ in 0..3 {
                    let ready = world.bash.ready_marker();
                    world.inject_pty(ready);
                }
                world.resize(Size::new(90, 30));
                world.run_until_quiet(Micros::from_secs(5));
                checker.observe(&world).unwrap();
                assert_eq!(world.deck.mode(), Mode::Prompt, "{tier:?} {command:?}");
            }
            let syncs = world
                .trace
                .iter()
                .filter(|e| matches!(e, Entry::Effect(_, Effect::SendShell(ShellRequest::Sync))))
                .count();
            // One Sync per prompt cycle: boot plus five submits.
            assert_eq!(syncs, 6, "{tier:?} jitter {jitter}");
            assert!(world.bash.redraws > 10, "{tier:?}: {}", world.bash.redraws);
        }
    }
}

#[test]
fn bash_keeps_the_newline_after_echoed_but_zsh_traits_strip_it() {
    let script = vec![
        Step::Output(b"\r\nhi\r\n".to_vec()),
        Step::Start,
        Step::Finish(0),
    ];
    let mut outputs = Vec::new();
    for bash_traits in [true, false] {
        // Whole PTY reads: Zsh's strip only sees `\r\n` at the start of a read.
        let config = BashConfig {
            bash_traits,
            chunk_pty: false,
            ..BashConfig::default()
        };
        let mut world = BashWorld::new(7, &config);
        let mut checker = Checker::new(&world);
        world.boot();
        world.run_until_quiet(Micros::from_secs(5));
        assert_eq!(world.deck.mode(), Mode::Prompt);
        world
            .bash
            .scripts
            .insert(String::from("echo; echo hi"), script.clone());
        let mark = world.records.len();
        type_command(&mut world, "echo; echo hi");
        world.stdin(b"\r");
        world.run_until_quiet(Micros::from_secs(1));
        if bash_traits {
            // The Bash checker only applies to the Bash traits.
            checker.observe(&world).unwrap();
        }
        // Bytes the deck wrote between `echoed` and `start` (Submitting).
        let passed: Vec<u8> = (mark..world.records.len())
            .filter(|&i| {
                world.records[i].mode_before == Mode::Submitting
                    && matches!(world.event_of(&world.records[i]), Some(Event::Pty(_)))
            })
            .flat_map(|i| world.effects_of(i))
            .filter_map(|e| match e {
                Effect::WriteTerminal(bytes) => Some(bytes.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        outputs.push(passed);
        if bash_traits {
            // The blank line from the first `echo` is visible above `hi`.
            let rows = world.vterm.scrollback_and_visible();
            let hi = rows.iter().rposition(|r| r.trim_end() == "hi").unwrap();
            assert_eq!(rows[hi - 1].trim_end(), "", "{rows:#?}");
        }
    }
    assert_eq!(outputs[0], b"\r\nhi\r\n", "Bash keeps the leading newline");
    assert_eq!(outputs[1], b"hi\r\n", "Zsh strips ZLE's newline");
}

#[test]
fn continuation_is_aborted_with_raw_ctrl_c_never_an_abort_frame() {
    for tier in Tier::ALL {
        let config = BashConfig {
            tier,
            ..BashConfig::default()
        };
        let (mut world, mut checker) = booted(&config);
        // zdeck sees a complete line; the (stricter) Bash opens PS2.
        type_command(&mut world, "echo {");
        let mark = world.records.len();
        press_enter(&mut world, &mut checker).unwrap();
        // Keys typed while the abort is in flight are held, never sent raw.
        world.stdin_chunked(b"ls");
        world.run_until_quiet(Micros::from_secs(1));
        checker.observe(&world).unwrap();

        let effects: Vec<&Effect> = (mark..world.records.len())
            .flat_map(|i| world.effects_of(i))
            .collect();
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::SendShell(ShellRequest::Abort))),
            "{tier:?}: Abort frame sent"
        );
        let raw: Vec<&Vec<u8>> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::WritePty(b) => Some(b),
                _ => None,
            })
            .collect();
        assert_eq!(raw, [&vec![0x03]], "{tier:?}");
        assert_eq!(world.bash.ctrl_c_at_ps2, 1, "{tier:?}");
        assert_eq!(world.bash.frame_aborts, 0, "{tier:?}");
        assert_eq!(world.bash.phase, Phase::Prompt, "{tier:?}");
        assert_eq!(world.deck.mode(), Mode::Prompt, "{tier:?}");
        // The rejected line comes back for editing, followed by the held keys.
        assert_eq!(world.deck.editor_text(), "echo {\nls", "{tier:?}");
        checker.check_quiescent(&mut world).unwrap();
    }
}

#[test]
fn bash_syntax_from_the_lexer_submits_once_end_to_end() {
    for command in [
        "for (( i = 0; i < 2; i++ )); do echo $i; done",
        "case x in x) echo a ;;& *) echo b ;; esac",
        "[[ a < b ]] && echo lt",
        "time -p true",
    ] {
        let (mut world, mut checker) = booted(&BashConfig::default());
        type_command(&mut world, command);
        press_enter(&mut world, &mut checker).unwrap();
        world.run_until_quiet(Micros::from_secs(1));
        checker.observe(&world).unwrap();
        assert_eq!(world.submits(), [command]);
        assert_eq!(world.bash.commands_run, [command]);
        assert_eq!(world.bash.ctrl_c_at_ps2, 0, "{command:?} hit PS2");
    }
    let (mut world, mut checker) = booted(&BashConfig::default());
    run_heredoc(&mut world, &mut checker).unwrap();
    world.run_until_quiet(Micros::from_secs(1));
    checker.observe(&world).unwrap();
    assert_eq!(world.bash.commands_run, ["cat <<''\nhello\n"]);
    let rows = world.vterm.visible_rows();
    assert!(rows.iter().any(|r| r.trim_end() == "hello"), "{rows:#?}");
}

#[test]
fn tier_one_drops_typeahead_and_higher_tiers_recover_it() {
    for tier in Tier::ALL {
        let config = BashConfig {
            tier,
            ..BashConfig::default()
        };
        let (mut world, mut checker) = booted(&config);
        run_with_typeahead(&mut world, &mut checker, "sleep 0.05", "git st").unwrap();
        let expected = if tier.recovers_typeahead() {
            "git st"
        } else {
            ""
        };
        assert_eq!(world.deck.editor_text(), expected, "{tier:?}");
    }
}

#[test]
fn coarse_and_microsecond_timestamps_both_yield_durations() {
    for (tier, expected) in [(Tier::One, 0), (Tier::Four, 50)] {
        let config = BashConfig {
            tier,
            ..BashConfig::default()
        };
        let (mut world, mut checker) = booted(&config);
        type_command(&mut world, "sleep 0.05");
        press_enter(&mut world, &mut checker).unwrap();
        world.run_until_quiet(Micros::from_secs(1));
        checker.observe(&world).unwrap();
        assert_eq!(world.deck.last_duration_ms(), Some(expected), "{tier:?}");
    }
}

#[test]
fn alt_screen_app_restores_cleanly_under_bash() {
    let (mut world, mut checker) = booted(&BashConfig::default());
    type_command(&mut world, "vim");
    press_enter(&mut world, &mut checker).unwrap();
    world.run_until_quiet(Micros::from_millis(20));
    assert!(world.vterm.in_alt_screen());
    assert_eq!(world.deck.mode(), Mode::Running);
    world.stdin(b"q");
    world.run_until_quiet(Micros::from_secs(1));
    checker.observe(&world).unwrap();
    assert!(!world.vterm.in_alt_screen());
    assert_eq!(world.deck.mode(), Mode::Prompt);
}

#[test]
fn query_replies_never_edit_the_buffer_during_bash_cycles() {
    let config = BashConfig {
        late_replies: true,
        io_jitter_max: Micros::from_millis(2),
        ..BashConfig::default()
    };
    let (mut world, mut checker) = booted(&config);
    for step in 0..40_u64 {
        // Completion and ghost queries race the next keystrokes.
        world.stdin_chunked(b"gi");
        world.advance_time(Micros::from_millis(step % 60));
        world.stdin(b"t");
        // A streamed file walk closes while batches are still in flight.
        world.stdin(Key::CtrlT.bytes());
        world.advance_time(Micros::from_millis(step % 7));
        world.stdin(Key::Esc.bytes());
        fire_pending_esc(&mut world);
        // Recall enrichment replies arrive while recall is open or closing.
        world.stdin(Key::Up.bytes());
        world.advance_time(Micros::from_millis(step % 5));
        world.stdin(Key::CtrlU.bytes());
        let ready = world.bash.ready_marker();
        world.inject_pty(ready);
        checker.observe(&world).unwrap();
    }
    world.run_until_quiet(Micros::from_secs(5));
    checker.observe(&world).unwrap();
    assert!(checker.coverage.query_dispatches > 40);
}

// ===========================================================================
// Invariant sensitivity: the checkers catch broken Bash wiring
// ===========================================================================

#[test]
fn zsh_traits_against_bash_trip_the_bash_invariants() {
    let config = BashConfig {
        bash_traits: false,
        ..BashConfig::default()
    };
    // Zsh syncs on `end`, before Bash has drawn PS1.
    let mut world = BashWorld::new(3, &config);
    let mut checker = Checker::new(&world);
    world.boot();
    world.run_until_quiet(Micros::from_secs(5));
    let err = checker.observe(&world).unwrap_err();
    assert_eq!(err.id, "B2", "{err}");

    // Zsh aborts PS2 with a frame Bash cannot service, leaving Bash at PS2.
    let mut world = BashWorld::new(3, &config);
    world.boot();
    world.run_until_quiet(Micros::from_secs(5));
    let mut checker = Checker::new(&world);
    checker.cursor = world.records.len();
    type_command(&mut world, "echo {");
    world.stdin(b"\r");
    world.run_until_quiet(Micros::from_secs(1));
    let err = checker.observe(&world).unwrap_err();
    assert_eq!(err.id, "B1", "{err}");
    assert_eq!(world.bash.frame_aborts, 1);
    assert_eq!(world.bash.phase, Phase::Continuation);
}

#[test]
fn checker_flags_a_sync_without_ready_and_a_leaked_marker() {
    let (mut world, mut checker) = booted(&BashConfig::default());
    // A Sync emitted on a dispatch with no `ready` marker is a B2 violation.
    world.dispatch(Event::Stdin(Vec::new()));
    world.trace.push(Entry::Effect(
        world.now(),
        Effect::SendShell(ShellRequest::Sync),
    ));
    assert_eq!(checker.observe(&world).unwrap_err().id, "B2");

    let (mut world, mut checker) = booted(&BashConfig::default());
    let leaked = marker(&world.nonce.clone(), "ready;9");
    world.vterm.process(&leaked);
    assert_eq!(checker.observe(&world).unwrap_err().id, "I5");
}

#[test]
fn minimizer_shrinks_a_failing_bash_workload() {
    // Under Zsh traits the deck aborts PS2 with a frame Bash cannot service.
    // The minimizer keeps only the line that opens PS2.
    let config = BashConfig {
        bash_traits: false,
        ..BashConfig::default()
    };
    let mut actions = generate(5);
    actions.insert(3, Action::Command(String::from("echo {")));
    let fails = |steps: &[Action]| {
        let mut world = BashWorld::new(5, &config);
        let mut checker = Checker::new(&world);
        world.boot();
        for action in steps {
            // Audit nothing: only the fake Bash's own state decides the outcome.
            checker.cursor = world.records.len();
            let _ = execute(&mut world, &mut checker, action);
        }
        world.run_until_quiet(Micros::from_secs(5));
        world.bash.frame_aborts > 0
    };
    assert!(fails(&actions));
    let minimal = minimize_steps(&actions, fails);
    assert_eq!(minimal.len(), 1, "{minimal:?}");
    assert!(
        matches!(&minimal[0], Action::Command(c) if c == "echo {" || c == "echo case"),
        "{minimal:?}"
    );
}
