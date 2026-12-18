//! Simulation world wiring `Deck`, `Presenter`, `VirtualTerminal`, `FakeZsh`, and virtual clock.
//!
//! [`SimWorld`] is the deterministic stand-in for the real reactor. It feeds
//! [`Event`]s into the production [`Deck`] and executes every emitted
//! [`Effect`] against simulated peers:
//!
//! | Effect                         | Simulated by                                         |
//! |--------------------------------|------------------------------------------------------|
//! | `WriteTerminal`                | [`VirtualTerminal::process`]                         |
//! | `Present`                      | [`Presenter::apply`] then [`VirtualTerminal::process`] |
//! | `WritePty` / `SendShell`       | [`FakeZsh`]                                          |
//! | `ResizePty`                    | [`FakeZsh::resize`]                                  |
//! | `SetTimer` / `CancelTimer`     | [`TimerQueue`]                                       |
//! | `StartQuery` / `CancelQueries` | [`FakeProviders`] (multi-batch `FileWalk` streaming, delayed `ProjectTasks` scans) |
//! | `CancelSource`                 | drops that source's queued replies                    |
//! | `PreviewTheme` / `CommitTheme` / `RevertTheme` | [`Presenter::set_theme`] with the preset |
//! | `Exit`                         | recorded in [`SimWorld::exit_code`]                  |
//!
//! Peer output is delivered back as events through a single scheduler keyed
//! by `(virtual time, insertion order)`. PTY bytes are split into random
//! chunks and every channel (PTY, FIFO, stdin) stays internally ordered, while
//! optional jitter lets channels interleave differently per seed. Every event
//! and effect is appended to a [`TraceEntry`] log so identical seeds can be
//! proven to produce byte-identical transcripts.

use std::collections::{BTreeMap, BTreeSet};

use zdeck_core::{
    Candidate, CandidateKind, CommandInfoData, CursorContext, CursorPositionKind, Deck, DeckConfig,
    DrawerView, Effect, Event, FileEntry, Generation, HistoryEntry, Micros, Mode, OverlayKind,
    PresentOp, ProjectTask, QueryData, QueryError, QueryKind, QueryReply, QueryRequest, ShellFrame,
    Size, SourceId, Suffix, TerminalModes, TimerId,
};
use zdeck_tui::{Presenter, Theme};

use crate::fake_zsh::{FakeZsh, FakeZshConfig, ZshOutput};
use crate::rng::SimRng;
use crate::vterm::VirtualTerminal;

/// Monotonic virtual clock. Time only moves when the simulator advances it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VirtualClock {
    now: Micros,
}

impl VirtualClock {
    /// Returns the current virtual time.
    #[must_use]
    pub const fn now(self) -> Micros {
        self.now
    }

    /// Moves the clock forward to `at`; earlier instants are ignored.
    pub fn advance_to(&mut self, at: Micros) {
        self.now = self.now.max(at);
    }
}

/// Deterministic logical timer queue ordered by `(fire_at, TimerId)`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimerQueue {
    by_id: BTreeMap<TimerId, Micros>,
    ordered: BTreeSet<(Micros, TimerId)>,
}

impl TimerQueue {
    /// Arms (or re-arms) `id` to fire at `fire_at`.
    pub fn set(&mut self, id: TimerId, fire_at: Micros) {
        self.cancel(id);
        self.by_id.insert(id, fire_at);
        self.ordered.insert((fire_at, id));
    }

    /// Disarms `id` if armed.
    pub fn cancel(&mut self, id: TimerId) {
        if let Some(at) = self.by_id.remove(&id) {
            self.ordered.remove(&(at, id));
        }
    }

    /// Returns the earliest armed timer.
    #[must_use]
    pub fn peek(&self) -> Option<(Micros, TimerId)> {
        self.ordered.first().copied()
    }

    /// Removes and returns the earliest timer if it is due at or before `now`.
    pub fn pop_due(&mut self, now: Micros) -> Option<(Micros, TimerId)> {
        let (at, id) = self.peek().filter(|(at, _)| *at <= now)?;
        self.cancel(id);
        Some((at, id))
    }

    /// Returns the fire time of `id`, if armed.
    #[must_use]
    pub fn deadline(&self, id: TimerId) -> Option<Micros> {
        self.by_id.get(&id).copied()
    }

    /// Returns the number of armed timers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Returns `true` if no timers are armed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }
}

/// Deterministic stand-in for the provider pool.
///
/// Replies default to an empty successful payload matching the query kind;
/// tests may script per-source outcomes with [`FakeProviders::set_reply`].
/// `HistorySearch` filters [`FakeProviders::history`] by substring, and a
/// `FileWalk` streams [`FakeProviders::files`] in up to
/// [`FakeProviders::file_batches`] batches spaced by
/// [`FakeProviders::file_batch_interval`], so batches keep arriving across
/// later keystrokes, closes, and reopens. A `ProjectTasks` scan answers once
/// with [`FakeProviders::tasks`] after the extra [`FakeProviders::tasks_latency`],
/// so typing in the task picker usually races ahead of its result.
///
/// `ResolveCommand` finds a name when it is in [`FakeProviders::installed`],
/// and [`SourceId::Discovery`] answers from [`FakeProviders::discovered`]
/// (`Unavailable` for commands it knows nothing about).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeProviders {
    /// Base reply latency.
    pub latency: Micros,
    /// Maximum extra random latency per reply.
    pub jitter_max: Micros,
    /// Extra latency for the Cobra probe (it runs the command binary).
    pub cobra_latency: Micros,
    /// Paths a `FileWalk` streams, relative to the walk root.
    pub files: Vec<FileEntry>,
    /// Maximum number of streamed `FileWalk` batches.
    pub file_batches: usize,
    /// Delay between consecutive `FileWalk` batches.
    pub file_batch_interval: Micros,
    /// History records answering `HistorySearch` queries.
    pub history: Vec<HistoryEntry>,
    /// Tasks answering `ProjectTasks` scans, in discovery order.
    pub tasks: Vec<ProjectTask>,
    /// Whether `ProjectTasks` scans report that discovery hit its limit.
    pub tasks_truncated: bool,
    /// Extra latency of a `ProjectTasks` scan (it reads project manifests).
    pub tasks_latency: Micros,
    /// When non-zero, each queued reply survives a cancellation with
    /// probability `1 / late_reply_one_in`, modelling replies already in
    /// flight when the provider pool cancelled them.
    pub late_reply_one_in: u64,
    /// Commands a `ResolveCommand` lookup finds on the live `$PATH`.
    pub installed: BTreeSet<String>,
    /// What Discovery learned from each command's `--help`, by command name.
    pub discovered: BTreeMap<String, DiscoveredCommand>,
    scripted: BTreeMap<SourceId, Result<QueryData, QueryError>>,
    started: Vec<QueryRequest>,
    cancelled_before: Generation,
}

impl Default for FakeProviders {
    fn default() -> Self {
        Self {
            latency: Micros::from_millis(2),
            jitter_max: Micros::from_millis(3),
            cobra_latency: Micros(0),
            files: Vec::new(),
            file_batches: 1,
            file_batch_interval: Micros::from_millis(4),
            history: Vec::new(),
            tasks: Vec::new(),
            tasks_truncated: false,
            tasks_latency: Micros(0),
            late_reply_one_in: 0,
            installed: BTreeSet::new(),
            discovered: BTreeMap::new(),
            scripted: BTreeMap::new(),
            started: Vec::new(),
            cancelled_before: Generation(0),
        }
    }
}

impl FakeProviders {
    /// Scripts the outcome returned for every query to `source`.
    pub fn set_reply(&mut self, source: SourceId, outcome: Result<QueryData, QueryError>) {
        self.scripted.insert(source, outcome);
    }

    /// Returns every query started so far.
    #[must_use]
    pub fn started(&self) -> &[QueryRequest] {
        &self.started
    }

    /// Returns the highest cancellation watermark received.
    #[must_use]
    pub const fn cancelled_before(&self) -> Generation {
        self.cancelled_before
    }

    fn record_cancel(&mut self, before: Generation) {
        self.cancelled_before = self.cancelled_before.max(before);
    }

    /// Returns every reply for `request` with its delay after the first one.
    fn replies_for(&mut self, request: QueryRequest) -> Vec<(Micros, QueryReply)> {
        let generation = request.generation;
        let source = request.source;
        let extra = match (source, &request.kind) {
            (SourceId::Cobra, _) => self.cobra_latency,
            (_, QueryKind::ProjectTasks { .. }) => self.tasks_latency,
            _ => Micros(0),
        };
        let outcomes: Vec<(Micros, Result<QueryData, QueryError>)> =
            match (self.scripted.get(&source), &request.kind) {
                (Some(outcome), _) => vec![(extra, outcome.clone())],
                (None, QueryKind::FileWalk { limit, .. }) => self.file_walk_batches(*limit),
                (None, QueryKind::HistorySearch { query, limit, .. }) => {
                    vec![(extra, Ok(self.history_matches(query, *limit)))]
                }
                (None, QueryKind::ProjectTasks { .. }) => vec![(
                    extra,
                    Ok(QueryData::ProjectTasks {
                        entries: self.tasks.clone(),
                        truncated: self.tasks_truncated,
                    }),
                )],
                (None, QueryKind::ResolveCommand { name }) => vec![(
                    extra,
                    Ok(QueryData::CommandResolved {
                        name: name.clone(),
                        path: self
                            .installed
                            .contains(name)
                            .then(|| format!("/usr/local/bin/{name}")),
                    }),
                )],
                (None, QueryKind::Complete { context, .. })
                    if source == SourceId::PathCommands && !self.installed.is_empty() =>
                {
                    vec![(extra, Ok(self.path_command_candidates(context)))]
                }
                (None, kind) if source == SourceId::Discovery => {
                    vec![(extra, self.discovery_answer(kind))]
                }
                (None, kind) => vec![(extra, Ok(default_data(kind)))],
            };
        self.started.push(request);
        outcomes
            .into_iter()
            .map(|(delay, outcome)| {
                (
                    delay,
                    QueryReply {
                        generation,
                        source,
                        outcome,
                    },
                )
            })
            .collect()
    }

    /// Installed commands extending the command word, like the `PATH` provider.
    fn path_command_candidates(&self, context: &CursorContext) -> QueryData {
        if !matches!(
            context.position_kind,
            CursorPositionKind::CommandPosition | CursorPositionKind::Empty
        ) {
            return QueryData::Candidates(Vec::new());
        }
        QueryData::Candidates(
            self.installed
                .iter()
                .filter(|name| name.starts_with(&context.current_word))
                .map(|name| Candidate {
                    value: name.clone(),
                    display: name.clone(),
                    description: None,
                    tag: Some(String::from("commands")),
                    kind: CandidateKind::Command,
                    source: SourceId::PathCommands,
                    weight: None,
                    suffix: Suffix::Space,
                })
                .collect(),
        )
    }

    /// Answers a Discovery query from [`FakeProviders::discovered`].
    fn discovery_answer(&self, kind: &QueryKind) -> Result<QueryData, QueryError> {
        let (command, info) = match kind {
            QueryKind::Complete { context, .. } => (context.command.as_deref(), false),
            QueryKind::CommandInfo { command, .. } => (Some(command.as_str()), true),
            _ => (None, false),
        };
        let learned = command
            .and_then(|name| self.discovered.get(name))
            .ok_or(QueryError::Unavailable)?;
        Ok(if info {
            QueryData::CommandInfo(Some(learned.info.clone()))
        } else {
            QueryData::Candidates(learned.candidates.clone())
        })
    }

    fn history_matches(&self, query: &str, limit: usize) -> QueryData {
        QueryData::History(
            self.history
                .iter()
                .filter(|entry| entry.command.contains(query))
                .take(limit)
                .cloned()
                .collect(),
        )
    }

    /// Splits the walk into streamed batches; only the last one is `done`.
    fn file_walk_batches(&self, limit: usize) -> Vec<(Micros, Result<QueryData, QueryError>)> {
        let truncated = self.files.len() > limit;
        let walked = self.files.get(..limit).unwrap_or(&self.files);
        let batches = self.file_batches.max(1);
        let per_batch = walked.len().div_ceil(batches).max(1);
        let mut chunks: Vec<&[FileEntry]> = walked.chunks(per_batch).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        let last = chunks.len().saturating_sub(1);
        let mut delay = Micros(0);
        let mut out = Vec::with_capacity(chunks.len());
        for (index, chunk) in chunks.into_iter().enumerate() {
            let done = index == last;
            out.push((
                delay,
                Ok(QueryData::Files {
                    entries: chunk.to_vec(),
                    done,
                    truncated: done && truncated,
                }),
            ));
            delay = Micros(delay.0.saturating_add(self.file_batch_interval.0));
        }
        out
    }
}

/// What the fake Discovery provider learned about one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredCommand {
    /// Subcommand and flag candidates returned for every argument position.
    pub candidates: Vec<Candidate>,
    /// Command info returned for `CommandInfo` queries.
    pub info: CommandInfoData,
}

const fn default_data(kind: &QueryKind) -> QueryData {
    match kind {
        QueryKind::Complete { .. } => QueryData::Candidates(Vec::new()),
        QueryKind::HistoryPrefix { .. } => QueryData::Ghost(None),
        QueryKind::HistorySearch { .. } => QueryData::History(Vec::new()),
        QueryKind::Directories { .. } => QueryData::Directories(Vec::new()),
        QueryKind::GitStatus { .. } => QueryData::GitStatus(None),
        QueryKind::CommandInfo { .. } => QueryData::CommandInfo(None),
        QueryKind::FileWalk { .. } => QueryData::Files {
            entries: Vec::new(),
            done: true,
            truncated: false,
        },
        QueryKind::TaskPreview { .. } => QueryData::TaskPreview {
            cwd: String::new(),
            task: None,
        },
        QueryKind::Preview { .. } => QueryData::Preview(Vec::new()),
        QueryKind::ProjectTasks { .. } => QueryData::ProjectTasks {
            entries: Vec::new(),
            truncated: false,
        },
        QueryKind::Packages(_) => QueryData::PackageCandidates {
            items: Vec::new(),
            truncated: false,
        },
        QueryKind::ResolveCommand { .. } => QueryData::CommandResolved {
            name: String::new(),
            path: None,
        },
    }
}

/// Tunable simulator knobs. Everything random derives from the world seed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimConfig {
    /// Virtual terminal scrollback capacity in rows.
    pub scrollback_len: usize,
    /// Split PTY output into random chunks (including 1-byte splits).
    pub chunk_pty: bool,
    /// Maximum random delivery delay added to each PTY/FIFO item.
    pub io_jitter_max: Micros,
    /// Answer `CSI 6n` queries automatically through stdin.
    pub auto_answer_dsr: bool,
    /// Delay before an automatic `CSI 6n` reply arrives.
    pub dsr_latency: Micros,
    /// Safety bound on scheduler steps per advance (detects livelock).
    pub max_steps_per_advance: usize,
    /// Extra delay of every `Names` frame (the FIFO stays ordered, so later
    /// frames wait behind it), modelling a slow symbol-table report.
    pub names_latency: Micros,
    /// Fake shell behavior.
    pub zsh: FakeZshConfig,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            scrollback_len: 1_000,
            chunk_pty: true,
            io_jitter_max: Micros(0),
            auto_answer_dsr: true,
            dsr_latency: Micros::from_millis(1),
            max_steps_per_advance: 100_000,
            names_latency: Micros(0),
            zsh: FakeZshConfig::default(),
        }
    }
}

/// One recorded step of a simulation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TraceEntry {
    /// An event was fed into `Deck::handle`.
    Event {
        /// Virtual time of delivery.
        at: Micros,
        /// Delivered event.
        event: Event,
    },
    /// `Deck::handle` emitted an effect.
    Effect {
        /// Virtual time of emission.
        at: Micros,
        /// Emitted effect.
        effect: Effect,
    },
    /// The presenter wrote bytes to the terminal.
    Presented {
        /// Virtual time of the write.
        at: Micros,
        /// Bytes produced by `Presenter::apply`.
        bytes: Vec<u8>,
    },
    /// The harness observed a fault (presenter error, livelock guard, ...).
    Fault {
        /// Virtual time of the fault.
        at: Micros,
        /// Human-readable description.
        detail: String,
    },
}

/// Per-dispatch snapshot used by the invariant checkers.
///
/// One record is appended every time an event is fed to `Deck::handle`, after
/// all of its effects have executed against the simulated peers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchRecord {
    /// Index of the [`TraceEntry::Event`] that started this dispatch.
    pub trace_index: usize,
    /// Deck mode before the event.
    pub mode_before: Mode,
    /// Deck mode after the event.
    pub mode_after: Mode,
    /// Deck size after the event.
    pub size_after: Size,
    /// `view().desired_height` after the event.
    pub desired_height: u16,
    /// Virtual terminal modes (independent `vte` audit) after the effects ran.
    pub term_modes: TerminalModes,
    /// Whether the virtual terminal shows the alternate screen after the effects ran.
    pub term_alt_screen: bool,
    /// Prompt UI state before the event.
    pub ui_before: UiSnapshot,
    /// Prompt UI state after the event.
    pub ui_after: UiSnapshot,
    /// Generation of the newest `ProjectTasks` scan started before the event.
    pub tasks_scan_before: Option<Generation>,
}

/// Editor, overlay, and recall state captured around every dispatch (I7, I8, I14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiSnapshot {
    /// Visible editor text.
    pub editor: String,
    /// Kind of the open overlay, if any.
    pub overlay: Option<OverlayKind>,
    /// Open generation of the `Files` walk while a `Files` overlay is open.
    pub files_walk: Option<Generation>,
    /// Whether the Up-key recall drawer is open.
    pub recall_open: bool,
    /// Rendered row texts while a `Tasks` overlay is open (empty otherwise).
    pub task_rows: Vec<String>,
}

impl UiSnapshot {
    /// Captures `deck`'s current editor, overlay, and recall state.
    #[must_use]
    pub fn capture(deck: &Deck) -> Self {
        let overlay = deck.overlay();
        Self {
            editor: deck.editor_text().to_owned(),
            overlay: overlay.map(zdeck_core::overlay::OverlayState::kind),
            files_walk: overlay
                .filter(|o| o.kind() == OverlayKind::Files)
                .map(zdeck_core::overlay::OverlayState::open_generation),
            recall_open: deck.recall().is_some(),
            task_rows: task_rows(deck),
        }
    }
}

/// Returns the rendered rows of an open `Tasks` overlay, or nothing.
///
/// Only the task picker pays for this copy, so unrelated campaigns stay fast.
fn task_rows(deck: &Deck) -> Vec<String> {
    if deck.overlay().map(zdeck_core::overlay::OverlayState::kind) != Some(OverlayKind::Tasks) {
        return Vec::new();
    }
    match &deck.view().drawer {
        DrawerView::Overlay(view) => view.rows.iter().map(|row| row.primary.clone()).collect(),
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Channel {
    Pty,
    Fifo,
    Stdin,
}

/// Self-contained deterministic simulation environment.
pub struct SimWorld {
    /// Production core state machine.
    pub deck: Deck,
    /// Production inline viewport presenter.
    pub presenter: Presenter,
    /// Virtual terminal oracle.
    pub vterm: VirtualTerminal,
    /// Fake Zsh protocol peer.
    pub zsh: FakeZsh,
    /// Deterministic PRNG.
    pub rng: SimRng,
    /// Virtual clock.
    pub clock: VirtualClock,
    /// Armed logical timers.
    pub timers: TimerQueue,
    /// Fake provider pool.
    pub providers: FakeProviders,
    /// Simulator configuration.
    pub config: SimConfig,
    committed_theme: String,
    seed: u64,
    deliveries: BTreeMap<(Micros, u64), Event>,
    delivery_counter: u64,
    channel_tail: BTreeMap<Channel, Micros>,
    trace: Vec<TraceEntry>,
    dispatches: Vec<DispatchRecord>,
    exit_code: Option<i32>,
    tasks_scan: Option<Generation>,
}

impl SimWorld {
    /// Constructs a fresh simulation world for `seed` and `size`.
    ///
    /// The session nonce is derived from the seed, so different seeds also
    /// exercise different nonces.
    #[must_use]
    pub fn new(seed: u64, size: Size) -> Self {
        Self::with_sim_config(seed, size, SimConfig::default())
    }

    /// Like [`SimWorld::new`] (seed-derived nonce) but with explicit simulator knobs.
    #[must_use]
    pub fn with_sim_config(seed: u64, size: Size, config: SimConfig) -> Self {
        let deck_config = DeckConfig {
            session_nonce: seed_nonce(seed),
            ..DeckConfig::default()
        };
        Self::with_config(seed, size, deck_config, config)
    }

    /// Constructs a world with explicit core and simulator configuration.
    #[must_use]
    pub fn with_config(seed: u64, size: Size, deck_config: DeckConfig, config: SimConfig) -> Self {
        let nonce = deck_config.session_nonce.clone();
        let committed_theme = deck_config.active_theme.clone();
        Self {
            presenter: Presenter::new(theme_named(&committed_theme), size),
            deck: Deck::new(deck_config, size),
            committed_theme,
            vterm: VirtualTerminal::with_nonce(size, config.scrollback_len, &nonce),
            zsh: FakeZsh::with_config(nonce, config.zsh.clone()),
            rng: SimRng::new(seed),
            clock: VirtualClock::default(),
            timers: TimerQueue::default(),
            providers: FakeProviders::default(),
            config,
            seed,
            deliveries: BTreeMap::new(),
            delivery_counter: 0,
            channel_tail: BTreeMap::new(),
            trace: Vec::new(),
            dispatches: Vec::new(),
            exit_code: None,
            tasks_scan: None,
        }
    }

    /// Returns the theme most recently committed through `F2` (or the initial one).
    #[must_use]
    pub fn committed_theme(&self) -> &str {
        &self.committed_theme
    }

    /// Returns the seed this world was created with.
    #[must_use]
    pub const fn seed(&self) -> u64 {
        self.seed
    }

    /// Returns the current virtual time.
    #[must_use]
    pub const fn now(&self) -> Micros {
        self.clock.now()
    }

    /// Returns the recorded trace.
    #[must_use]
    pub fn trace(&self) -> &[TraceEntry] {
        &self.trace
    }

    /// Returns one [`DispatchRecord`] per event fed to the deck, in order.
    #[must_use]
    pub fn dispatches(&self) -> &[DispatchRecord] {
        &self.dispatches
    }

    /// Returns the exit code requested via [`Effect::Exit`], if any.
    #[must_use]
    pub const fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    /// Returns the generation of the newest `ProjectTasks` scan the deck started.
    #[must_use]
    pub const fn last_tasks_scan(&self) -> Option<Generation> {
        self.tasks_scan
    }

    /// Returns the number of scheduled but undelivered events.
    #[must_use]
    pub fn pending_deliveries(&self) -> usize {
        self.deliveries.len()
    }

    /// Returns the earliest instant at which anything is scheduled to happen.
    #[must_use]
    pub fn next_wakeup(&self) -> Option<Micros> {
        let candidates = [
            self.deliveries.keys().next().map(|(at, _)| *at),
            self.zsh.next_wakeup(),
            self.timers.peek().map(|(at, _)| at),
        ];
        candidates.into_iter().flatten().min()
    }

    // ----- driving -------------------------------------------------------

    /// Boots the fake shell and delivers its startup output.
    pub fn boot(&mut self) {
        let outputs = self.zsh.boot(self.now());
        self.schedule_zsh(outputs);
        self.settle();
    }

    /// Feeds `event` to the deck, executes every effect, then delivers
    /// anything already due at the current instant.
    pub fn step_event(&mut self, event: Event) {
        self.dispatch(event);
        self.settle();
    }

    /// Feeds raw outer-terminal input bytes as one [`Event::Stdin`].
    pub fn stdin(&mut self, bytes: &[u8]) {
        self.step_event(Event::Stdin(bytes.to_vec()));
    }

    /// Feeds stdin bytes split into random chunks, one event per chunk.
    pub fn stdin_chunked(&mut self, bytes: &[u8]) {
        let owned = bytes.to_vec();
        let chunks: Vec<Vec<u8>> = self
            .rng
            .split_chunks(&owned)
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect();
        for chunk in chunks {
            self.step_event(Event::Stdin(chunk));
        }
    }

    /// Resizes the outer terminal and notifies the deck.
    pub fn resize(&mut self, size: Size) {
        self.vterm.resize(size);
        self.presenter.set_size(size);
        self.step_event(Event::Resize(size));
    }

    /// Advances virtual time by `delta`, firing every due delivery, shell
    /// wakeup, and timer in strict `(time, source, insertion)` order.
    pub fn advance_time(&mut self, delta: Micros) {
        let target = Micros(self.now().0.saturating_add(delta.0));
        self.run_due(target);
        self.clock.advance_to(target);
    }

    /// Advances to each next wakeup until nothing is scheduled within `horizon`.
    pub fn run_until_quiet(&mut self, horizon: Micros) {
        let deadline = Micros(self.now().0.saturating_add(horizon.0));
        while let Some(next) = self.next_wakeup().filter(|t| *t <= deadline) {
            self.run_due(next);
            self.clock.advance_to(next);
        }
    }

    /// Delivers everything due at the current instant without moving time.
    pub fn settle(&mut self) {
        self.run_due(self.now());
    }

    fn run_due(&mut self, limit: Micros) {
        let mut steps = 0_usize;
        loop {
            if steps >= self.config.max_steps_per_advance {
                self.fault("livelock guard: step budget exhausted".to_owned());
                return;
            }
            steps = steps.saturating_add(1);

            let delivery = self.deliveries.keys().next().copied();
            let zsh_at = self.zsh.next_wakeup();
            let timer = self.timers.peek();

            // Tie-break at equal instants: I/O deliveries, then shell, then timers.
            let mut best: Option<(Micros, u8)> = None;
            for (at, rank) in [
                delivery.map(|(at, _)| (at, 0)),
                zsh_at.map(|at| (at, 1)),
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
                    let outputs = self.zsh.poll(at);
                    self.schedule_zsh(outputs);
                }
                _ => {
                    if let Some((_, id)) = self.timers.pop_due(at) {
                        self.dispatch(Event::Timer(id));
                    }
                }
            }
        }
    }

    /// Like [`SimWorld::step_event`], but runs `tamper` on the deck and its
    /// effects right after `Deck::handle`, before the effects execute.
    ///
    /// This is a fault-injection hook for invariant sensitivity tests: it lets
    /// a test forge a misbehaving dispatch (for example, an editor edit during
    /// a provider reply) and prove the checkers flag it.
    pub fn step_event_tampered(
        &mut self,
        event: Event,
        tamper: impl FnOnce(&mut Deck, &mut Vec<Effect>),
    ) {
        self.dispatch_with(event, tamper);
        self.settle();
    }

    fn dispatch(&mut self, event: Event) {
        self.dispatch_with(event, |_, _| {});
    }

    fn dispatch_with(&mut self, event: Event, tamper: impl FnOnce(&mut Deck, &mut Vec<Effect>)) {
        let at = self.now();
        let trace_index = self.trace.len();
        let mode_before = self.deck.mode();
        let ui_before = UiSnapshot::capture(&self.deck);
        let tasks_scan_before = self.tasks_scan;
        self.trace.push(TraceEntry::Event {
            at,
            event: event.clone(),
        });
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        tamper(&mut self.deck, &mut effects);
        for effect in effects {
            self.trace.push(TraceEntry::Effect {
                at,
                effect: effect.clone(),
            });
            self.execute(effect);
        }
        self.dispatches.push(DispatchRecord {
            trace_index,
            mode_before,
            mode_after: self.deck.mode(),
            size_after: self.deck.size(),
            desired_height: self.deck.view().desired_height,
            term_modes: self.vterm.modes(),
            term_alt_screen: self.vterm.in_alt_screen(),
            ui_before,
            ui_after: UiSnapshot::capture(&self.deck),
            tasks_scan_before,
        });
    }

    /// Executes `effect` exactly as if `Deck::handle` had emitted it, recording
    /// it in the trace. Lets scenarios script deck behavior and drive the
    /// simulated peers directly.
    pub fn apply_effect(&mut self, effect: Effect) {
        self.trace.push(TraceEntry::Effect {
            at: self.now(),
            effect: effect.clone(),
        });
        self.execute(effect);
        self.settle();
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
                let outputs = self.zsh.write_pty(&bytes, now);
                self.schedule_zsh(outputs);
            }
            Effect::SendShell(request) => {
                let outputs = self.zsh.handle_request(request, now);
                self.schedule_zsh(outputs);
            }
            Effect::ResizePty(size) => self.zsh.resize(size),
            Effect::StartQuery(request) => {
                if matches!(request.kind, QueryKind::ProjectTasks { .. }) {
                    self.tasks_scan = Some(request.generation);
                }
                let jitter = self.jitter(self.providers.jitter_max);
                let at = Micros(
                    now.0
                        .saturating_add(self.providers.latency.0)
                        .saturating_add(jitter.0),
                );
                for (delay, reply) in self.providers.replies_for(request) {
                    self.push_delivery(Micros(at.0.saturating_add(delay.0)), Event::Query(reply));
                }
            }
            Effect::CancelQueries { before } => {
                self.providers.record_cancel(before);
                self.cancel_deliveries(|r| r.generation < before);
            }
            Effect::CancelSource(source) => self.cancel_deliveries(|r| r.source == source),
            Effect::PreviewTheme(name) => self.presenter.set_theme(theme_named(&name)),
            Effect::CommitTheme(name) => {
                self.presenter.set_theme(theme_named(&name));
                self.committed_theme = name;
            }
            Effect::RevertTheme => {
                self.presenter.set_theme(theme_named(&self.committed_theme));
            }
            Effect::SetTimer { id, after } => {
                self.timers.set(id, Micros(now.0.saturating_add(after.0)));
            }
            Effect::CancelTimer(id) => self.timers.cancel(id),
            Effect::SyncPlugins { .. } | Effect::ResolvePluginTrust { .. } => {}
            Effect::Exit { code } => {
                if self.exit_code.is_none() {
                    self.exit_code = Some(code);
                }
            }
        }
    }

    /// Drops queued provider replies matching `cancelled`, except that with
    /// [`FakeProviders::late_reply_one_in`] some survive as late replies.
    fn cancel_deliveries(&mut self, cancelled: impl Fn(&QueryReply) -> bool) {
        let one_in = self.providers.late_reply_one_in;
        let rng = &mut self.rng;
        self.deliveries.retain(|_, event| match event {
            Event::Query(reply) if cancelled(reply) => one_in > 0 && rng.gen_bool(1, one_in),
            _ => true,
        });
    }

    fn present(&mut self, op: &PresentOp) {
        if matches!(op, PresentOp::Open { anchor: None, .. }) {
            self.presenter.set_cursor_anchor(self.vterm.cursor_pos());
        }
        let mut buf = Vec::new();
        match self.presenter.apply(op, self.deck.view(), &mut buf) {
            Ok(()) => {
                if !buf.is_empty() {
                    self.vterm.process(&buf);
                    self.trace.push(TraceEntry::Presented {
                        at: self.now(),
                        bytes: buf,
                    });
                    self.answer_dsr();
                }
            }
            Err(err) => self.fault(format!("presenter error: {err}")),
        }
    }

    fn answer_dsr(&mut self) {
        if !self.config.auto_answer_dsr {
            return;
        }
        while let Some(reply) = self.vterm.take_dsr_reply() {
            let latency = self.config.dsr_latency;
            self.schedule(Channel::Stdin, Event::Stdin(reply), latency);
        }
    }

    fn fault(&mut self, detail: String) {
        self.trace.push(TraceEntry::Fault {
            at: self.now(),
            detail,
        });
    }

    // ----- scheduling ----------------------------------------------------

    fn jitter(&mut self, max: Micros) -> Micros {
        if max.0 == 0 {
            Micros(0)
        } else {
            Micros(self.rng.gen_range_u64(max.0.saturating_add(1)))
        }
    }

    fn push_delivery(&mut self, at: Micros, event: Event) {
        self.delivery_counter = self.delivery_counter.saturating_add(1);
        self.deliveries.insert((at, self.delivery_counter), event);
    }

    fn schedule(&mut self, channel: Channel, event: Event, latency: Micros) {
        let jitter = match channel {
            Channel::Pty | Channel::Fifo => self.jitter(self.config.io_jitter_max),
            Channel::Stdin => Micros(0),
        };
        let earliest = Micros(
            self.now()
                .0
                .saturating_add(latency.0)
                .saturating_add(jitter.0),
        );
        let tail = self.channel_tail.get(&channel).copied().unwrap_or_default();
        let at = earliest.max(tail);
        self.channel_tail.insert(channel, at);
        self.push_delivery(at, event);
    }

    fn schedule_zsh(&mut self, outputs: Vec<ZshOutput>) {
        for output in outputs {
            match output {
                ZshOutput::Pty(bytes) => {
                    let chunks: Vec<Vec<u8>> = if self.config.chunk_pty {
                        self.rng
                            .split_chunks(&bytes)
                            .into_iter()
                            .map(<[u8]>::to_vec)
                            .collect()
                    } else if bytes.is_empty() {
                        Vec::new()
                    } else {
                        vec![bytes]
                    };
                    for chunk in chunks {
                        self.schedule(Channel::Pty, Event::Pty(chunk), Micros(0));
                    }
                }
                ZshOutput::Frame(frame) => {
                    let latency = if matches!(*frame, ShellFrame::Names(_)) {
                        self.config.names_latency
                    } else {
                        Micros(0)
                    };
                    self.schedule(Channel::Fifo, Event::Shell(*frame), latency);
                }
                ZshOutput::Closed { exit_code } => {
                    self.schedule(Channel::Pty, Event::PtyClosed { exit_code }, Micros(0));
                }
            }
        }
    }

    // ----- determinism proofs --------------------------------------------

    /// Renders the full trace plus final screen state as text, one entry per line.
    #[must_use]
    pub fn transcript(&self) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        for entry in &self.trace {
            let _ = writeln!(out, "{entry:?}");
        }
        let _ = writeln!(out, "screen: {:?}", self.vterm.visible_rows());
        let _ = writeln!(out, "cursor: {:?}", self.vterm.cursor_pos());
        let _ = writeln!(out, "now: {:?} exit: {:?}", self.now(), self.exit_code);
        out
    }

    /// Returns a stable 64-bit FNV-1a hash of [`SimWorld::transcript`].
    #[must_use]
    pub fn transcript_hash(&self) -> u64 {
        fnv1a(self.transcript().as_bytes())
    }

    /// Returns the index of the first trace entry that differs from `other`,
    /// or `None` when both traces are identical.
    #[must_use]
    pub fn first_divergence(&self, other: &Self) -> Option<usize> {
        let common = self.trace.len().min(other.trace.len());
        let mismatch = self
            .trace
            .iter()
            .zip(other.trace.iter())
            .position(|(a, b)| a != b);
        match mismatch {
            Some(index) => Some(index),
            None if self.trace.len() == other.trace.len() => None,
            None => Some(common),
        }
    }
}

/// Derives the 128-bit hex session nonce used for `seed`.
#[must_use]
pub fn seed_nonce(seed: u64) -> String {
    let mut nonce_rng = SimRng::new(seed ^ 0x6e6f_6e63_655f_7a64);
    format!("{:016x}{:016x}", nonce_rng.next_u64(), nonce_rng.next_u64())
}

/// Resolves a theme name like the reactor: presets by name, anything else
/// (`auto`, unknown names) falls back to the default ANSI theme.
fn theme_named(name: &str) -> Theme {
    Theme::preset(name).unwrap_or_else(Theme::default_ansi)
}

/// Stable 64-bit FNV-1a hash (independent of the Rust standard library's hasher).
#[must_use]
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
