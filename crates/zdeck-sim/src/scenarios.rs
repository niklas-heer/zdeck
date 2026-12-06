//! Randomized workload and fault-injection scenario generators.
//!
//! A [`Scenario`] is a seeded [`ScenarioConfig`] (terminal size, I/O jitter,
//! DSR behavior, boot faults, provider faults) plus an ordered list of
//! high-level [`Action`]s. [`run_actions`] replays the actions against a fresh
//! [`SimWorld`] and audits invariants I1–I12 after every step; the caller
//! proves I13 by replaying the same seed twice.
//!
//! Because every random choice derives from the seed, any failing run can be
//! handed to [`crate::minimize::minimize_steps`] together with
//! [`run_actions`] to obtain a minimal reproducing trace.

use zdeck_core::{
    Candidate, CandidateKind, Event, Generation, Micros, Mode, QueryData, QueryError, QueryReply,
    SignalKind, Size, SourceId, Suffix, TimerId,
};

use crate::invariants::{Check, InvariantChecker, InvariantViolation, PromptSnapshot};
use crate::minimize::minimize_steps;
use crate::rng::SimRng;
use crate::world::{SimConfig, SimWorld};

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
];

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

fn push_random_action(rng: &mut SimRng, actions: &mut Vec<Action>) {
    match rng.gen_range_u64(100) {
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
    let mut sim = SimConfig {
        io_jitter_max: config.io_jitter_max,
        auto_answer_dsr: config.auto_answer_dsr,
        dsr_latency: config.dsr_latency,
        ..SimConfig::default()
    };
    sim.zsh.spoof_on_boot = config.spoof_on_boot;
    sim.zsh.motd.clone_from(&config.motd);
    let mut world = SimWorld::with_sim_config(seed, config.size, sim);
    world.providers.set_reply(
        SourceId::Carapace,
        Ok(QueryData::Candidates(vec![
            candidate("git", SourceId::Carapace),
            candidate("gitk", SourceId::Carapace),
            candidate("grep", SourceId::Carapace),
        ])),
    );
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
        Action::SpoofMarkers => {
            world.settle();
            checker.observe(world)?;
            if world.pending_deliveries() == 0 {
                let before = PromptSnapshot::capture(world);
                let spoof = world.zsh.spoofed_markers();
                world.step_event(Event::Pty(spoof));
                checker.check_mode_unchanged(world, &before)?;
            }
        }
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
    }
    Ok(())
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
