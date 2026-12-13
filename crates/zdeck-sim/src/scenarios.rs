//! Randomized workload and fault-injection scenario generators.
//!
//! A [`Scenario`] is a seeded [`ScenarioConfig`] (terminal size, I/O jitter,
//! DSR behavior, boot faults, provider faults) plus an ordered list of
//! high-level [`Action`]s. [`run_actions`] replays the actions against a fresh
//! [`SimWorld`] and audits invariants I1–I12, I14, and I15 after every step;
//! the caller proves I13 by replaying the same seed twice. [`generate_tasks`]
//! layers task-picker and output-action flows over the same workloads without
//! changing what [`generate`] produces for any seed.
//!
//! Because every random choice derives from the seed, any failing run can be
//! handed to [`crate::minimize::minimize_steps`] together with
//! [`run_actions`] to obtain a minimal reproducing trace.

use std::collections::BTreeMap;

use zdeck_core::{
    Candidate, CandidateKind, DeckConfig, Event, FileEntry, Generation, HistoryEntry, Micros, Mode,
    OverlayKind, ProjectTask, QueryData, QueryError, QueryKind, QueryReply, SignalKind, Size,
    SourceId, Suffix, TimerId, UpKeyMode,
};

use crate::invariants::{Check, InvariantChecker, InvariantViolation, PromptSnapshot, ensure};
use crate::minimize::minimize_steps;
use crate::rng::SimRng;
use crate::world::{SimConfig, SimWorld, seed_nonce};

/// Named keys the workload generator can press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// `Tab` (complete / menu next).
    Tab,
    /// `Shift-Tab`.
    ShiftTab,
    /// Arrow up.
    Up,
    /// Arrow down.
    Down,
    /// Arrow left.
    Left,
    /// Lone `Escape` (arms the disambiguation timer).
    Esc,
    /// `Ctrl-C`.
    CtrlC,
    /// `Ctrl-R` history overlay.
    CtrlR,
    /// `Alt-C` directory overlay.
    AltC,
    /// `Ctrl-U`.
    CtrlU,
    /// `Backspace`.
    Backspace,
    /// `Ctrl-L` clear screen.
    CtrlL,
    /// `Alt-Enter` (insert newline).
    AltEnter,
    /// `Ctrl-T` fuzzy file picker.
    CtrlT,
    /// `F2` theme picker (SS3 form).
    F2,
    /// `Alt-.` insert last argument.
    AltDot,
    /// Space (expands abbreviations).
    Space,
    /// `Alt-T` project task picker.
    AltT,
    /// `F3` project task picker (SS3 form).
    F3,
    /// `F3` project task picker (CSI form).
    F3Csi,
    /// `Alt-O` last-output token picker.
    AltO,
    /// `Ctrl-E` (line end at the prompt, editor command in the output picker).
    CtrlE,
    /// `Ctrl-_` undo.
    Undo,
    /// `Alt-_` redo.
    Redo,
}

impl Key {
    /// Returns the raw terminal bytes for this key.
    #[must_use]
    pub const fn bytes(self) -> &'static [u8] {
        match self {
            Self::Tab => b"\t",
            Self::ShiftTab => b"\x1b[Z",
            Self::Up => b"\x1b[A",
            Self::Down => b"\x1b[B",
            Self::Left => b"\x1b[D",
            Self::Esc => b"\x1b",
            Self::CtrlC => b"\x03",
            Self::CtrlR => b"\x12",
            Self::AltC => b"\x1bc",
            Self::CtrlU => b"\x15",
            Self::Backspace => b"\x7f",
            Self::CtrlL => b"\x0c",
            Self::AltEnter => b"\x1b\r",
            Self::CtrlT => b"\x14",
            Self::F2 => b"\x1bOQ",
            Self::AltDot => b"\x1b.",
            Self::Space => b" ",
            Self::AltT => b"\x1bt",
            Self::F3 => b"\x1bOR",
            Self::F3Csi => b"\x1b[13~",
            Self::AltO => b"\x1bo",
            Self::CtrlE => b"\x05",
            Self::Undo => b"\x1f",
            Self::Redo => b"\x1b_",
        }
    }
}

/// One high-level workload step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Type text, split into random stdin chunks (UTF-8 may split mid code point).
    Type(String),
    /// Press a named key.
    Key(Key),
    /// Bracketed paste, split into random chunks.
    Paste(String),
    /// Press Enter (audited by I1/I2).
    Enter,
    /// Clear the line, type a command, and press Enter.
    Command(String),
    /// Run `command` and type `typeahead` while it executes (audited by I11).
    CommandWithTypeahead {
        /// Command line to run.
        command: String,
        /// Printable text typed while the command runs.
        typeahead: String,
    },
    /// Resize the outer terminal.
    Resize(Size),
    /// Advance virtual time.
    Advance(Micros),
    /// Run until nothing is scheduled within five virtual seconds.
    Quiesce,
    /// Inject OSC 7734 markers carrying a wrong nonce (audited by I10).
    SpoofMarkers,
    /// Deliver a provider reply for a stale generation (audited by I7).
    StaleReply {
        /// Deliver a ghost suggestion instead of candidates.
        ghost: bool,
    },
    /// Deliver the same current-generation candidate batch twice (audited by I7).
    DuplicateReply,
    /// Deliver an errored provider reply for the current generation (audited by I7).
    ErrorReply,
    /// Deliver `SIGCONT`.
    SigCont,
    /// Clear the line, type an abbreviation, then Space (audited by I1) or
    /// Enter (audited by I1: submitted literally, never expanded).
    Abbr {
        /// Abbreviation word.
        word: String,
        /// Press Enter instead of Space.
        enter: bool,
    },
    /// Deliver a `Files` batch for an earlier (closed or replaced) walk
    /// (audited by I7 and I14).
    LateFilesBatch,
    /// Deliver a `ProjectTasks` scan for a dismissed or superseded picker
    /// (audited by I7 and I14).
    LateTasksReply,
    /// Press Enter in the task picker, then optionally undo and redo
    /// (audited by I15: never submits, one undoable edit).
    AcceptTask {
        /// Undo once and redo once after accepting.
        undo: bool,
    },
    /// Press `Ctrl-E` (audited by I15 inside the output picker).
    PrepareOutput,
}

/// Environment knobs for one scenario.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ScenarioConfig {
    /// Initial outer terminal size.
    pub size: Size,
    /// Maximum PTY/FIFO delivery jitter.
    pub io_jitter_max: Micros,
    /// Whether the virtual terminal answers `CSI 6n`.
    pub auto_answer_dsr: bool,
    /// Latency of `CSI 6n` replies.
    pub dsr_latency: Micros,
    /// Start the shell only after the boot timeout fired (`Degraded`).
    pub late_boot: bool,
    /// Emit wrong-nonce markers before the genuine boot markers.
    pub spoof_on_boot: bool,
    /// Optional startup banner.
    pub motd: Option<String>,
    /// Number of sentinel lines seeded above the prompt (I3).
    pub sentinels: usize,
    /// Script provider timeouts and unavailability.
    pub provider_errors: bool,
    /// Run the (expensive) full scrollback audit at the end.
    pub check_scrollback: bool,
    /// Up-key behavior configured for the deck.
    pub up_key_mode: UpKeyMode,
    /// Let some cancelled provider replies arrive late anyway.
    pub late_replies: bool,
    /// Script the `Ctrl-T` file walk to fail.
    pub files_error: bool,
}

impl Default for ScenarioConfig {
    fn default() -> Self {
        Self {
            size: Size::new(80, 24),
            io_jitter_max: Micros(0),
            auto_answer_dsr: true,
            dsr_latency: Micros::from_millis(1),
            late_boot: false,
            spoof_on_boot: false,
            motd: None,
            sentinels: 3,
            provider_errors: false,
            check_scrollback: true,
            up_key_mode: UpKeyMode::Search,
            late_replies: false,
            files_error: false,
        }
    }
}

/// A complete, reproducible workload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scenario {
    /// World seed.
    pub seed: u64,
    /// Environment knobs.
    pub config: ScenarioConfig,
    /// Ordered workload steps.
    pub actions: Vec<Action>,
}

/// Result of replaying a scenario.
pub struct RunOutcome {
    /// Final world state.
    pub world: SimWorld,
    /// Checker state (including the number of passed assertions).
    pub checker: InvariantChecker,
    /// First invariant violation, if any.
    pub result: Check,
    /// Number of actions executed before stopping.
    pub actions_run: usize,
    /// Whether the final I9 quiescent-prompt check applied.
    pub prompt_verified: bool,
}

/// The resize storm from the Council brief: `80x24 -> 19x4 -> 1x1 -> 120x40`.
#[must_use]
pub fn resize_storm() -> Vec<Action> {
    vec![
        Action::Resize(Size::new(80, 24)),
        Action::Resize(Size::new(19, 4)),
        Action::Resize(Size::new(1, 1)),
        Action::Resize(Size::new(120, 40)),
    ]
}

// Random workloads use 2- and 3-byte single-width UTF-8 (`é`, `€`, `→`): a
// shrinking resize in `vt100` 0.15.2 can split a double-width cell and then
// panic on overwrite. Double-width text is covered by targeted tests that do
// not resize.
const COMMANDS: &[&str] = &[
    "echo hi",
    "printf x",
    "true",
    "false",
    "sleep 0.01",
    "vim",
    "tui-crash",
    "leak-modes",
    "spoof-marker",
    "sleep 0.02 &",
    "echo 'open",
    "",
    "nosuchcmd",
    "cd /tmp",
    "pwd",
    "for x in a; do",
    "echo h\u{e9}llo w\u{f6}rld \u{20ac}\u{2192}",
    "(exit 3)",
];

const TYPED: &[&str] = &[
    "g",
    "gi",
    "gr",
    "l",
    "ls -la",
    "h\u{e9}",
    "\u{20ac}\u{2192}",
    "echo \"x\"",
    "q",
    "cd ",
    "x",
    "gs",
    "gp",
    "kubectl ge",
    "gh pr ",
    "target",
    "vim src/de",
    "echo ",
];

/// Abbreviations configured for every simulated deck.
pub const ABBRS: &[(&str, &str)] = &[
    ("gs", "git status"),
    ("gp", "git push"),
    ("gco", "git checkout"),
];

/// Themes offered by the simulated `F2` picker.
pub const THEMES: &[(&str, &str)] = &[
    ("auto", "follow the terminal"),
    ("catppuccin-mocha", "dark"),
    ("tokyo-night", "dark"),
    ("gruvbox-light", "light"),
];

/// Realistic repository paths streamed by the simulated file walk,
/// including a hyphen-leading name and names that need quoting.
const REPO_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "README.md",
    "-weird.txt",
    "docs/with space.md",
    "docs/it's.md",
    "src/",
    "src/main.rs",
    "src/lib.rs",
    "src/deep/",
    "src/deep/target_file.rs",
    "src/deck/mod.rs",
    "src/deck/overlay.rs",
    "src/deck/recall.rs",
    "tests/target_test.rs",
    "tests/fixtures/caf\u{e9}.txt",
    "scripts/release.sh",
    "target/",
    ".github/workflows/ci.yml",
    "assets/logo.svg",
];

/// History records answering simulated Atuin `HistorySearch` queries.
const ATUIN_HISTORY: &[&str] = &[
    "git status",
    "git push origin main",
    "echo hi",
    "cargo test --workspace",
    "kubectl get pods",
    "ls -la",
];

/// Project tasks answering simulated `ProjectTasks` scans: several runners,
/// descriptions worth searching, and a shell-quoted task name.
pub const PROJECT_TASKS: &[(&str, Option<&str>)] = &[
    ("mise run test", Some("Run workspace tests")),
    ("mise run test-e2e", Some("Real shell tests")),
    ("mise run lint", None),
    ("npm run 'test:ui'", Some("Playwright tests")),
    ("just test-db", Some("Database integration")),
    ("make build", None),
];

/// Extra latency of simulated `ProjectTasks` scans, long enough for typeahead.
pub const TASKS_LATENCY: Micros = Micros::from_millis(6);

/// Returns [`PROJECT_TASKS`] as core values.
#[must_use]
pub fn project_tasks() -> Vec<ProjectTask> {
    PROJECT_TASKS
        .iter()
        .map(|(command, description)| ProjectTask {
            workspace: None,
            preview: None,
            command: (*command).to_owned(),
            description: description.map(str::to_owned),
        })
        .collect()
}

const KEYS: &[Key] = &[
    Key::Tab,
    Key::Tab,
    Key::ShiftTab,
    Key::Up,
    Key::Down,
    Key::Down,
    Key::Left,
    Key::Esc,
    Key::CtrlC,
    Key::CtrlR,
    Key::AltC,
    Key::CtrlU,
    Key::Backspace,
    Key::CtrlL,
    Key::AltEnter,
    Key::CtrlT,
    Key::F2,
    Key::AltDot,
    Key::Space,
    Key::Up,
];

/// Random resize targets. `1x1` only appears inside [`resize_storm`], where the
/// next step immediately grows the terminal again. `vt100` 0.15.2 (the oracle)
/// panics on tiny grids: `Grid::col_wrap` underflows whenever text wraps on a
/// single-row grid, and a saved cursor (`DECSC`, `?1049`) is not clamped when
/// the grid shrinks below a few columns, so sustained output there would crash
/// the oracle rather than exercise `zdeck`.
const SIZES: &[(u16, u16)] = &[
    (80, 24),
    (40, 10),
    (20, 4),
    (120, 40),
    (19, 4),
    (30, 5),
    (12, 3),
];

/// Programs that legitimately move the cursor over existing rows (for example
/// `DECSTBM` homes the cursor), after which sentinel rows may be overwritten
/// by the program itself rather than by `zdeck`.
const CURSOR_MOVING_COMMANDS: &[&str] = &["leak-modes"];

fn pick<T: Copy>(rng: &mut SimRng, items: &[T], fallback: T) -> T {
    rng.choose(items).copied().unwrap_or(fallback)
}

fn random_size(rng: &mut SimRng) -> Size {
    let (cols, rows) = pick(rng, SIZES, (80, 24));
    Size::new(cols, rows)
}

/// Generates the scenario for `seed`.
#[must_use]
pub fn generate(seed: u64) -> Scenario {
    let mut rng = SimRng::new(seed ^ 0x5ce1_a210_dd57_0001);
    let initial = pick(
        &mut rng,
        &[(80, 24), (40, 10), (20, 4), (120, 40)],
        (80, 24),
    );
    let config = ScenarioConfig {
        size: Size::new(initial.0, initial.1),
        io_jitter_max: if rng.gen_bool(1, 3) {
            Micros(rng.gen_between_u64(1, 3_000))
        } else {
            Micros(0)
        },
        auto_answer_dsr: !rng.gen_bool(1, 25),
        dsr_latency: if rng.gen_bool(1, 10) {
            Micros::from_millis(rng.gen_between_u64(50, 400))
        } else {
            Micros::from_millis(1)
        },
        late_boot: rng.gen_bool(1, 40),
        spoof_on_boot: rng.gen_bool(1, 10),
        motd: rng
            .gen_bool(1, 8)
            .then(|| String::from("Welcome to sim\nno trailing newline")),
        sentinels: 3,
        provider_errors: rng.gen_bool(1, 5),
        check_scrollback: false,
        // Exactly half of all seeds exercise Up-key recall.
        up_key_mode: if seed.is_multiple_of(2) {
            UpKeyMode::Search
        } else {
            UpKeyMode::Cycle
        },
        late_replies: rng.gen_bool(1, 3),
        files_error: rng.gen_bool(1, 12),
    };
    let len = rng.gen_between_u64(6, 20);
    let mut actions = Vec::new();
    for _ in 0..len {
        push_random_action(&mut rng, &mut actions);
    }
    Scenario {
        seed,
        config,
        actions,
    }
}

/// Generates the task-picker and output-action scenario for `seed`.
///
/// Starts from [`generate`] and splices two to four task or output flows into
/// its workload at seeded positions. A separate seed salt keeps the base
/// workload, and therefore every other campaign, unchanged.
#[must_use]
pub fn generate_tasks(seed: u64) -> Scenario {
    let mut scenario = generate(seed);
    let mut rng = SimRng::new(seed ^ 0x7a5c_0f3e_a17d_0003);
    let flows = rng.gen_between_u64(2, 4);
    for _ in 0..flows {
        let mut flow = Vec::new();
        push_tasks_flow(&mut rng, &mut flow);
        let len = scenario.actions.len();
        let at = splice_point(
            &scenario.actions,
            rng.gen_range_usize(len.saturating_add(1)),
        );
        scenario.actions.splice(at..at, flow);
    }
    scenario
}

/// Moves `at` past any tiny resize: [`resize_storm`] only survives `1x1`
/// because its next step grows the terminal again (see [`SIZES`]).
fn splice_point(actions: &[Action], at: usize) -> usize {
    let mut at = at.min(actions.len());
    while at < actions.len()
        && matches!(
            actions.get(at.wrapping_sub(1)),
            Some(Action::Resize(size)) if size.rows < 2 || size.cols < 2
        )
    {
        at = at.saturating_add(1);
    }
    at
}

/// Pushes one task-picker or output-action flow.
fn push_tasks_flow(rng: &mut SimRng, actions: &mut Vec<Action>) {
    let opener =
        |rng: &mut SimRng| pick(rng, &[Key::AltT, Key::AltT, Key::F3, Key::F3Csi], Key::AltT);
    if rng.gen_bool(3, 4) {
        actions.push(Action::Quiesce);
    }
    match rng.gen_range_u64(5) {
        0 => {
            // Optional draft, open, type ahead of the delayed scan, accept or cancel.
            if rng.gen_bool(1, 2) {
                actions.push(Action::Type(
                    pick(rng, &["echo draft", "ls"], "ls").to_owned(),
                ));
            }
            actions.push(Action::Key(opener(rng)));
            if rng.gen_bool(1, 3) {
                actions.push(Action::Advance(Micros(rng.gen_between_u64(0, 12_000))));
            }
            actions.push(Action::Type(
                pick(rng, &["test", "lint", "play", "db", "zzz", "t"], "test").to_owned(),
            ));
            // Usually let the scan land; otherwise keys race the delayed result.
            if rng.gen_bool(3, 4) {
                actions.push(Action::Advance(Micros(rng.gen_between_u64(9_000, 20_000))));
            }
            if rng.gen_bool(1, 2) {
                actions.push(Action::Key(Key::Down));
            }
            match rng.gen_range_u64(4) {
                0 => actions.push(Action::Key(Key::Esc)),
                1 => actions.push(Action::Key(Key::CtrlC)),
                _ => actions.push(Action::AcceptTask {
                    undo: rng.gen_bool(1, 2),
                }),
            }
        }
        1 => {
            // Dismiss, reopen, and receive the first scan late.
            actions.push(Action::Key(opener(rng)));
            actions.push(Action::Advance(Micros(rng.gen_between_u64(0, 4_000))));
            actions.push(Action::Key(Key::Esc));
            actions.push(Action::Advance(Micros::from_millis(30)));
            actions.push(Action::Key(opener(rng)));
            actions.push(Action::LateTasksReply);
            actions.push(Action::Advance(Micros(rng.gen_between_u64(0, 12_000))));
            actions.push(Action::LateTasksReply);
            if rng.gen_bool(1, 2) {
                actions.push(Action::AcceptTask { undo: true });
            } else {
                actions.push(Action::Key(Key::Esc));
            }
        }
        2 => {
            // Short terminal while the picker is open, then a late scan.
            actions.push(Action::Key(opener(rng)));
            let (cols, rows) = pick(rng, SHORT_SIZES, (30, 5));
            actions.push(Action::Resize(Size::new(cols, rows)));
            actions.push(Action::Resize(Size::new(80, 24)));
            actions.push(Action::LateTasksReply);
        }
        _ => {
            // A failing build, then the output picker with Ctrl-E, Enter, or Esc.
            actions.push(Action::Command(String::from("compile-fail")));
            actions.push(Action::Quiesce);
            actions.push(Action::Key(Key::AltO));
            if rng.gen_bool(1, 3) {
                actions.push(Action::Type(
                    pick(rng, &["guide", "main", "dead"], "main").to_owned(),
                ));
            }
            if rng.gen_bool(1, 4) {
                actions.push(Action::Key(Key::Down));
            }
            if rng.gen_bool(1, 4) {
                actions.push(Action::Key(Key::Tab));
            }
            match rng.gen_range_u64(4) {
                0 => actions.push(Action::Enter),
                1 => actions.push(Action::Key(Key::Esc)),
                _ => actions.push(Action::PrepareOutput),
            }
        }
    }
}

fn push_random_action(rng: &mut SimRng, actions: &mut Vec<Action>) {
    match rng.gen_range_u64(125) {
        100..=124 => push_v02_flow(rng, actions),
        0..=17 => actions.push(Action::Type(pick(rng, TYPED, "g").to_owned())),
        18..=31 => actions.push(Action::Key(pick(rng, KEYS, Key::Tab))),
        32..=43 => actions.push(Action::Command(pick(rng, COMMANDS, "true").to_owned())),
        44..=49 => {
            actions.push(Action::Command(pick(rng, COMMANDS, "true").to_owned()));
            if rng.gen_bool(1, 2) {
                actions.extend(resize_storm());
            } else {
                actions.push(Action::Resize(random_size(rng)));
            }
        }
        50..=55 => actions.push(Action::Enter),
        56..=59 => actions.push(Action::Paste(String::from("echo pasted\nline two \u{e9}"))),
        60..=64 => actions.push(Action::Resize(random_size(rng))),
        65..=71 => actions.push(Action::Advance(Micros(rng.gen_between_u64(0, 60_000)))),
        72..=76 => actions.push(Action::Quiesce),
        77..=79 => actions.push(Action::SpoofMarkers),
        80..=83 => actions.push(Action::StaleReply {
            ghost: rng.gen_bool(1, 2),
        }),
        84..=86 => actions.push(Action::DuplicateReply),
        87..=88 => actions.push(Action::ErrorReply),
        89 => actions.push(Action::SigCont),
        90..=94 => actions.push(Action::CommandWithTypeahead {
            command: String::from(if rng.gen_bool(1, 2) {
                "sleep 0.05"
            } else {
                "echo busy"
            }),
            typeahead: String::from(if rng.gen_bool(1, 2) { "ls" } else { "abc" }),
        }),
        95..=97 => {
            actions.push(Action::Command(String::from("vim")));
            actions.push(Action::Advance(Micros::from_millis(2)));
            actions.push(Action::Type(String::from("q")));
        }
        _ => actions.push(Action::Command(String::from("sleep 0.03 &"))),
    }
}

/// Small drawer-height sizes that close every overlay and recall on resize.
const SHORT_SIZES: &[(u16, u16)] = &[(30, 5), (20, 4), (40, 3)];

/// Pushes one v0.2 interaction flow (pickers, recall, abbreviations, `Alt-.`).
fn push_v02_flow(rng: &mut SimRng, actions: &mut Vec<Action>) {
    let finish = |rng: &mut SimRng, actions: &mut Vec<Action>| {
        if rng.gen_bool(1, 2) {
            actions.push(Action::Enter);
        } else {
            actions.push(Action::Key(Key::Esc));
        }
    };
    // Usually start from an idle prompt so the flow reaches the v0.2 UI;
    // otherwise its keys land mid-command and exercise passthrough instead.
    if rng.gen_bool(3, 4) {
        actions.push(Action::Quiesce);
    }
    match rng.gen_range_u64(7) {
        0 => {
            // Ctrl-T while batches stream in, filter, mark, move, accept or cancel.
            actions.push(Action::Key(Key::CtrlT));
            actions.push(Action::Advance(Micros(rng.gen_between_u64(0, 12_000))));
            actions.push(Action::Type(
                pick(rng, &["target", "rs", "dk ov", "weird", "zzz"], "rs").to_owned(),
            ));
            if rng.gen_bool(1, 3) {
                actions.push(Action::Key(Key::Tab));
            }
            actions.push(Action::Key(Key::Down));
            if rng.gen_bool(1, 3) {
                actions.push(Action::LateFilesBatch);
            }
            finish(rng, actions);
        }
        1 => {
            // F2 preview, move, filter, commit or revert.
            actions.push(Action::Key(Key::F2));
            actions.push(Action::Key(pick(
                rng,
                &[Key::Down, Key::Up, Key::Tab],
                Key::Down,
            )));
            if rng.gen_bool(1, 3) {
                actions.push(Action::Type(
                    pick(rng, &["tok", "gru", "qqq"], "tok").to_owned(),
                ));
            }
            finish(rng, actions);
        }
        2 => {
            // Up-key recall over fresh history, stepping both ways.
            actions.push(Action::Command(String::from("echo alpha_one")));
            actions.push(Action::Command(String::from("echo beta_two")));
            actions.push(Action::Quiesce);
            if rng.gen_bool(1, 2) {
                actions.push(Action::Type(String::from("echo")));
            }
            actions.push(Action::Key(Key::Up));
            actions.push(Action::Key(Key::Up));
            if rng.gen_bool(1, 2) {
                actions.push(Action::Key(Key::Down));
            }
            if rng.gen_bool(1, 4) {
                actions.push(Action::Advance(Micros(rng.gen_between_u64(0, 8_000))));
            }
            finish(rng, actions);
        }
        3 => {
            // Resize below drawer height while a drawer is open, then grow back.
            let opener = pick(rng, &[Key::CtrlT, Key::F2, Key::Up, Key::CtrlR], Key::CtrlT);
            actions.push(Action::Key(opener));
            let (cols, rows) = pick(rng, SHORT_SIZES, (30, 5));
            actions.push(Action::Resize(Size::new(cols, rows)));
            actions.push(Action::Resize(Size::new(80, 24)));
            if rng.gen_bool(1, 2) {
                actions.push(Action::LateFilesBatch);
            }
        }
        4 => actions.push(Action::Abbr {
            word: pick(rng, &["gs", "gp", "gco", "gx"], "gs").to_owned(),
            enter: rng.gen_bool(1, 3),
        }),
        5 => {
            // Alt-. after a command with arguments, pressed once or twice.
            actions.push(Action::Command(String::from("echo first_arg last_arg")));
            actions.push(Action::Quiesce);
            actions.push(Action::Type(String::from("echo ")));
            actions.push(Action::Key(Key::AltDot));
            if rng.gen_bool(1, 2) {
                actions.push(Action::Key(Key::AltDot));
            }
            if rng.gen_bool(1, 2) {
                actions.push(Action::Enter);
            }
        }
        _ => {
            // Close and reopen the picker, then deliver the old walk's batch late.
            actions.push(Action::Key(Key::CtrlT));
            actions.push(Action::Advance(Micros(rng.gen_between_u64(0, 5_000))));
            actions.push(Action::Key(Key::Esc));
            actions.push(Action::Advance(Micros::from_millis(30)));
            actions.push(Action::Key(Key::CtrlT));
            actions.push(Action::Paste(String::from("src")));
            actions.push(Action::LateFilesBatch);
            finish(rng, actions);
        }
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

/// Builds a fresh world for `seed`/`config`, seeds sentinels, and boots the shell.
#[must_use]
pub fn build_world(seed: u64, config: &ScenarioConfig) -> (SimWorld, InvariantChecker) {
    build_world_with(seed, config, v02_deck_config(seed, config))
}

/// Like [`build_world`], but with an explicit deck configuration (for example
/// a disabled task picker or a different output editor).
#[must_use]
pub fn build_world_with(
    seed: u64,
    config: &ScenarioConfig,
    deck_config: DeckConfig,
) -> (SimWorld, InvariantChecker) {
    let mut sim = SimConfig {
        io_jitter_max: config.io_jitter_max,
        auto_answer_dsr: config.auto_answer_dsr,
        dsr_latency: config.dsr_latency,
        ..SimConfig::default()
    };
    sim.zsh.spoof_on_boot = config.spoof_on_boot;
    sim.zsh.motd.clone_from(&config.motd);
    let mut world = SimWorld::with_config(seed, config.size, deck_config, sim);
    world.providers.set_reply(
        SourceId::Carapace,
        Ok(QueryData::Candidates(vec![
            candidate("git", SourceId::Carapace),
            candidate("gitk", SourceId::Carapace),
            candidate("grep", SourceId::Carapace),
        ])),
    );
    world.providers.set_reply(
        SourceId::Cobra,
        Ok(QueryData::Candidates(vec![
            candidate("get", SourceId::Cobra),
            candidate("describe", SourceId::Cobra),
            candidate("pr", SourceId::Cobra),
        ])),
    );
    world.providers.cobra_latency = Micros::from_millis(15);
    world.providers.files = REPO_FILES
        .iter()
        .map(|path| FileEntry {
            path: (*path).to_owned(),
            is_dir: path.ends_with('/'),
        })
        .collect();
    world.providers.file_batches = 3;
    world.providers.tasks = project_tasks();
    world.providers.tasks_latency = TASKS_LATENCY;
    world.providers.history = ATUIN_HISTORY
        .iter()
        .map(|command| HistoryEntry {
            command: (*command).to_owned(),
            cwd: Some(String::from("/home/sim")),
            exit_code: Some(0),
            duration_ms: Some(12),
            age_secs: Some(60),
        })
        .collect();
    if config.late_replies {
        world.providers.late_reply_one_in = 3;
    }
    if config.files_error {
        world
            .providers
            .set_reply(SourceId::Files, Err(QueryError::Io(String::from("EACCES"))));
    }
    if config.provider_errors {
        world
            .providers
            .set_reply(SourceId::PathCommands, Err(QueryError::Timeout));
        world
            .providers
            .set_reply(SourceId::Zoxide, Err(QueryError::Unavailable));
        world.providers.set_reply(
            SourceId::Atuin,
            Err(QueryError::Io(String::from("db locked"))),
        );
    }
    let mut checker = InvariantChecker::new(&world);
    checker.seed_sentinels(&mut world, config.sentinels);
    if config.late_boot {
        world.stdin(b"x");
        let timeout = world.deck.config().boot_timeout;
        world.advance_time(Micros(timeout.0.saturating_add(1_000)));
    }
    world.boot();
    (world, checker)
}

/// Returns the v0.2 deck configuration simulated for `seed`: the scenario's
/// Up-key mode, realistic abbreviations, and a small theme list.
#[must_use]
pub fn v02_deck_config(seed: u64, config: &ScenarioConfig) -> DeckConfig {
    DeckConfig {
        session_nonce: seed_nonce(seed),
        home: Some(String::from("/home/sim")),
        up_key_mode: config.up_key_mode,
        abbrs: ABBRS
            .iter()
            .map(|(word, expansion)| ((*word).to_owned(), (*expansion).to_owned()))
            .collect::<BTreeMap<_, _>>(),
        available_themes: THEMES
            .iter()
            .map(|(name, subtitle)| ((*name).to_owned(), (*subtitle).to_owned()))
            .collect(),
        active_theme: String::from("catppuccin-mocha"),
        ..DeckConfig::default()
    }
}

/// Replays `actions` for `seed`/`config` and audits invariants after every step.
#[must_use]
pub fn run_actions(seed: u64, config: &ScenarioConfig, actions: &[Action]) -> RunOutcome {
    let (mut world, mut checker) = build_world(seed, config);
    let mut actions_run = 0_usize;
    let mut result = checker.observe(&world);
    if result.is_ok() {
        for action in actions {
            if world.exit_code().is_some() {
                break;
            }
            actions_run = actions_run.saturating_add(1);
            result =
                execute(&mut world, &mut checker, action).and_then(|()| checker.observe(&world));
            if result.is_err() {
                break;
            }
        }
    }
    let mut prompt_verified = false;
    if result.is_ok() {
        match checker.check_quiescent_prompt(&mut world) {
            Ok(applied) => prompt_verified = applied,
            Err(violation) => result = Err(violation),
        }
    }
    if result.is_ok() && config.check_scrollback {
        result = checker.check_scrollback(&world);
    }
    RunOutcome {
        world,
        checker,
        result,
        actions_run,
        prompt_verified,
    }
}

/// Generates and replays the scenario for `seed`.
#[must_use]
pub fn run_seed(seed: u64) -> RunOutcome {
    let scenario = generate(seed);
    run_actions(scenario.seed, &scenario.config, &scenario.actions)
}

/// Runs a basic seeded smoke simulation (boot only).
#[must_use]
pub fn run_seed_smoke(seed: u64) -> SimWorld {
    build_world(seed, &ScenarioConfig::default()).0
}

/// Replays `scenario`; on failure returns the violation and a minimal
/// action list that still reproduces a violation of the same invariant.
#[must_use]
pub fn minimize_failure(scenario: &Scenario) -> Option<(InvariantViolation, Vec<Action>)> {
    let first = run_actions(scenario.seed, &scenario.config, &scenario.actions);
    let violation = first.result.err()?;
    let id = violation.id;
    let minimal = minimize_steps(&scenario.actions, |steps| {
        run_actions(scenario.seed, &scenario.config, steps)
            .result
            .is_err_and(|v| v.id == id)
    });
    Some((violation, minimal))
}

/// Returns whether `vt100` 0.15.2 (the oracle) survives this resize.
///
/// `vt100` does not clamp the main screen's saved cursor when the grid shrinks
/// under an alternate-screen app, and it underflows when text wraps on a
/// one-row (or wide text on a one-column) grid. Such resizes would crash the
/// oracle, not `zdeck`, so they are skipped: while the alternate screen is
/// active, and to sub-2 sizes unless the deck idles at the prompt with no
/// pending output.
fn resize_is_oracle_safe(world: &SimWorld, size: Size) -> bool {
    if world.vterm.in_alt_screen() {
        return false;
    }
    let tiny = size.rows < 2 || size.cols < 2;
    !tiny
        || (world.deck.mode() == Mode::Prompt
            && world.pending_deliveries() == 0
            && world.zsh.background_jobs() == 0)
}

fn fire_pending_esc(world: &mut SimWorld) {
    if let Some(at) = world.timers.deadline(TimerId::ESC_DISAMBIGUATE) {
        world.advance_time(Micros(at.0.saturating_sub(world.now().0)));
    }
}

fn press_enter(world: &mut SimWorld, checker: &mut InvariantChecker) -> Check {
    fire_pending_esc(world);
    checker.observe(world)?;
    let before = PromptSnapshot::capture(world);
    world.stdin(b"\r");
    checker.check_enter(world, &before)
}

fn type_command(world: &mut SimWorld, command: &str) {
    if world.deck.mode() == Mode::Prompt && !world.deck.editor_text().is_empty() {
        world.stdin(Key::CtrlU.bytes());
    }
    world.stdin_chunked(command.as_bytes());
}

fn check_spoofed_markers(world: &mut SimWorld, checker: &mut InvariantChecker) -> Check {
    world.settle();
    checker.observe(world)?;
    if world.pending_deliveries() == 0 {
        let before = PromptSnapshot::capture(world);
        let spoof = world.zsh.spoofed_markers();
        world.step_event(Event::Pty(spoof));
        checker.check_mode_unchanged(world, &before)?;
    }
    Ok(())
}

fn execute(world: &mut SimWorld, checker: &mut InvariantChecker, action: &Action) -> Check {
    match action {
        Action::Type(text) => world.stdin_chunked(text.as_bytes()),
        Action::Key(key) => {
            if *key == Key::CtrlL {
                checker.disarm_sentinels();
            }
            world.stdin(key.bytes());
        }
        Action::Paste(text) => {
            let mut bytes = b"\x1b[200~".to_vec();
            bytes.extend_from_slice(text.as_bytes());
            bytes.extend_from_slice(b"\x1b[201~");
            world.stdin_chunked(&bytes);
        }
        Action::Enter => press_enter(world, checker)?,
        Action::Command(command) => {
            if CURSOR_MOVING_COMMANDS.contains(&command.as_str()) {
                checker.disarm_sentinels();
            }
            type_command(world, command);
            press_enter(world, checker)?;
        }
        Action::CommandWithTypeahead { command, typeahead } => {
            run_with_typeahead(world, checker, command, typeahead)?;
        }
        Action::Resize(size) => {
            if resize_is_oracle_safe(world, *size) {
                checker.disarm_sentinels();
                world.resize(*size);
            }
        }
        Action::Advance(delta) => world.advance_time(*delta),
        Action::Quiesce => world.run_until_quiet(Micros::from_secs(5)),
        Action::SpoofMarkers => check_spoofed_markers(world, checker)?,
        Action::StaleReply { ghost } => {
            let current = world.deck.generation();
            if current.0 > 0 {
                world.settle();
                checker.observe(world)?;
                let before = PromptSnapshot::capture(world);
                let outcome = if *ghost {
                    Ok(QueryData::Ghost(Some(String::from("STALE ghost"))))
                } else {
                    Ok(QueryData::Candidates(vec![candidate(
                        "STALE",
                        SourceId::Carapace,
                    )]))
                };
                world.step_event(Event::Query(QueryReply {
                    generation: Generation(current.0.saturating_sub(1)),
                    source: SourceId::Carapace,
                    outcome,
                }));
                checker.check_reply_ignored(world, &before)?;
            }
        }
        Action::DuplicateReply => {
            world.settle();
            checker.observe(world)?;
            let reply = QueryReply {
                generation: world.deck.generation(),
                source: SourceId::Carapace,
                outcome: Ok(QueryData::Candidates(vec![
                    candidate("git", SourceId::Carapace),
                    candidate("grep", SourceId::Carapace),
                ])),
            };
            world.step_event(Event::Query(reply.clone()));
            let before = PromptSnapshot::capture(world);
            world.step_event(Event::Query(reply));
            checker.check_reply_ignored(world, &before)?;
        }
        Action::ErrorReply => {
            world.settle();
            checker.observe(world)?;
            let before = PromptSnapshot::capture(world);
            world.step_event(Event::Query(QueryReply {
                generation: world.deck.generation(),
                source: SourceId::Carapace,
                outcome: Err(QueryError::Timeout),
            }));
            checker.check_reply_ignored(world, &before)?;
        }
        Action::SigCont => world.step_event(Event::Signal(SignalKind::SigCont)),
        Action::Abbr { word, enter } => type_abbr(world, checker, word, *enter)?,
        Action::LateFilesBatch => deliver_late_files_batch(world, checker)?,
        Action::LateTasksReply => deliver_late_tasks_reply(world, checker)?,
        Action::AcceptTask { undo } => accept_task(world, checker, *undo)?,
        Action::PrepareOutput => {
            fire_pending_esc(world);
            world.settle();
            checker.observe(world)?;
            let before = PromptSnapshot::capture(world);
            world.stdin(Key::CtrlE.bytes());
            checker.check_output_prepare(world, &before)?;
        }
    }
    Ok(())
}

/// Presses Enter (I1/I15 through [`InvariantChecker::check_enter`]); when the
/// task picker was open and replaced the draft, optionally proves that one undo
/// restores the draft and one redo reinstalls the task (I15).
fn accept_task(world: &mut SimWorld, checker: &mut InvariantChecker, undo: bool) -> Check {
    fire_pending_esc(world);
    world.settle();
    checker.observe(world)?;
    let draft = world.deck.editor_text().to_owned();
    let was_tasks = world.deck.mode() == Mode::Prompt
        && world
            .deck
            .overlay()
            .map(zdeck_core::overlay::OverlayState::kind)
            == Some(OverlayKind::Tasks);
    press_enter(world, checker)?;
    let accepted = world.deck.editor_text().to_owned();
    if !undo || !was_tasks || accepted == draft || world.deck.mode() != Mode::Prompt {
        return Ok(());
    }
    world.stdin(Key::Undo.bytes());
    let after_undo = world.deck.editor_text().to_owned();
    world.stdin(Key::Redo.bytes());
    let after_redo = world.deck.editor_text().to_owned();
    checker.check_task_undo(world, &draft, &accepted, &after_undo, &after_redo)
}

/// Marker command carried by injected late `ProjectTasks` scans.
pub const LATE_TASK_MARKER: &str = "mise run LATE_STALE_SCAN";

/// Delivers a `ProjectTasks` scan for a generation that is not the open
/// picker's newest scan and checks it never reaches the picker (I7).
fn deliver_late_tasks_reply(world: &mut SimWorld, checker: &mut InvariantChecker) -> Check {
    world.settle();
    checker.observe(world)?;
    let picker_open = world
        .deck
        .overlay()
        .map(zdeck_core::overlay::OverlayState::kind)
        == Some(OverlayKind::Tasks);
    let newest = world.last_tasks_scan();
    let stale = world
        .providers
        .started()
        .iter()
        .rev()
        .filter(|request| matches!(request.kind, QueryKind::ProjectTasks { .. }))
        .map(|request| request.generation)
        .find(|generation| !picker_open || Some(*generation) != newest);
    let Some(generation) = stale else {
        return Ok(());
    };
    world.step_event(Event::Query(QueryReply {
        generation,
        source: SourceId::Plugin,
        outcome: Ok(QueryData::ProjectTasks {
            entries: vec![ProjectTask {
                workspace: None,
                preview: None,
                command: LATE_TASK_MARKER.to_owned(),
                description: None,
            }],
            truncated: false,
        }),
    }));
    let leaked = match &world.deck.view().drawer {
        zdeck_core::DrawerView::Overlay(view) => view
            .rows
            .iter()
            .any(|row| row.primary.contains(LATE_TASK_MARKER)),
        _ => false,
    };
    ensure(!leaked, "I7", || {
        format!("late ProjectTasks scan {generation:?} reached the task picker")
    })
}

/// Clears the line, types `abbr`, then presses Space (I1: expands) or Enter
/// (I1: submits the literal word).
fn type_abbr(
    world: &mut SimWorld,
    checker: &mut InvariantChecker,
    abbr: &str,
    enter: bool,
) -> Check {
    fire_pending_esc(world);
    world.settle();
    checker.observe(world)?;
    type_command(world, "");
    let before = PromptSnapshot::capture(world);
    world.stdin_chunked(abbr.as_bytes());
    if enter {
        press_enter(world, checker)
    } else {
        world.stdin(Key::Space.bytes());
        checker.check_abbr_space(world, &before, abbr)
    }
}

/// Marker path carried by injected late `Files` batches.
pub const LATE_FILE_MARKER: &str = "LATE_STALE_BATCH.rs";

/// Delivers a `Files` batch for the newest walk that is not the open one and
/// checks it never reaches the overlay (I7).
fn deliver_late_files_batch(world: &mut SimWorld, checker: &mut InvariantChecker) -> Check {
    world.settle();
    checker.observe(world)?;
    let open_walk = world
        .deck
        .overlay()
        .filter(|o| o.kind() == OverlayKind::Files)
        .map(zdeck_core::overlay::OverlayState::open_generation);
    let stale = world
        .providers
        .started()
        .iter()
        .rev()
        .filter(|request| matches!(request.kind, QueryKind::FileWalk { .. }))
        .map(|request| request.generation)
        .find(|generation| Some(*generation) != open_walk);
    let Some(generation) = stale else {
        return Ok(());
    };
    world.step_event(Event::Query(QueryReply {
        generation,
        source: SourceId::Files,
        outcome: Ok(QueryData::Files {
            entries: vec![FileEntry {
                path: LATE_FILE_MARKER.to_owned(),
                is_dir: false,
            }],
            done: true,
            truncated: false,
        }),
    }));
    let leaked = world
        .deck
        .overlay()
        .is_some_and(|o| o.file_entries().iter().any(|e| e.path == LATE_FILE_MARKER));
    ensure(!leaked, "I7", || {
        format!("late Files batch for walk {generation:?} reached the open overlay")
    })
}

fn run_with_typeahead(
    world: &mut SimWorld,
    checker: &mut InvariantChecker,
    command: &str,
    typeahead: &str,
) -> Check {
    world.run_until_quiet(Micros::from_secs(5));
    checker.observe(world)?;
    let clean_prompt = world.deck.mode() == Mode::Prompt
        && world.deck.editor_text().is_empty()
        && world.deck.overlay().is_none()
        && !world.deck.is_menu_open();
    type_command(world, command);
    let commands_before = world.zsh.commands_run().len();
    press_enter(world, checker)?;
    if !clean_prompt || !matches!(world.deck.mode(), Mode::Submitting | Mode::Running) {
        world.stdin_chunked(typeahead.as_bytes());
        return Ok(());
    }
    world.stdin_chunked(typeahead.as_bytes());
    checker.observe(world)?;
    world.run_until_quiet(Micros::from_secs(5));
    checker.observe(world)?;
    if world.deck.mode() == Mode::Prompt && world.exit_code().is_none() {
        checker.check_typeahead(world, typeahead, commands_before, &[command.to_owned()])?;
    }
    Ok(())
}
