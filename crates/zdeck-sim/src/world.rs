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
//! | `StartQuery` / `CancelQueries` | [`FakeProviders`]                                    |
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
    Deck, DeckConfig, Effect, Event, Generation, Micros, Mode, PresentOp, QueryData, QueryError,
    QueryKind, QueryReply, QueryRequest, Size, SourceId, TerminalModes, TimerId,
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeProviders {
    /// Base reply latency.
    pub latency: Micros,
    /// Maximum extra random latency per reply.
    pub jitter_max: Micros,
    scripted: BTreeMap<SourceId, Result<QueryData, QueryError>>,
    started: Vec<QueryRequest>,
    cancelled_before: Generation,
}

impl Default for FakeProviders {
    fn default() -> Self {
        Self {
            latency: Micros::from_millis(2),
            jitter_max: Micros::from_millis(3),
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

    fn reply_for(&mut self, request: QueryRequest) -> QueryReply {
        let outcome = self
            .scripted
            .get(&request.source)
            .cloned()
            .unwrap_or_else(|| Ok(default_data(&request.kind)));
        let reply = QueryReply {
            generation: request.generation,
            source: request.source,
            outcome,
        };
        self.started.push(request);
        reply
    }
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
    seed: u64,
    deliveries: BTreeMap<(Micros, u64), Event>,
    delivery_counter: u64,
    channel_tail: BTreeMap<Channel, Micros>,
    trace: Vec<TraceEntry>,
    dispatches: Vec<DispatchRecord>,
    exit_code: Option<i32>,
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
        let mut nonce_rng = SimRng::new(seed ^ 0x6e6f_6e63_655f_7a64);
        let nonce = format!("{:016x}{:016x}", nonce_rng.next_u64(), nonce_rng.next_u64());
        let deck_config = DeckConfig {
            session_nonce: nonce,
            ..DeckConfig::default()
        };
        Self::with_config(seed, size, deck_config, config)
    }

    /// Constructs a world with explicit core and simulator configuration.
    #[must_use]
    pub fn with_config(seed: u64, size: Size, deck_config: DeckConfig, config: SimConfig) -> Self {
        let nonce = deck_config.session_nonce.clone();
        Self {
            deck: Deck::new(deck_config, size),
            presenter: Presenter::new(Theme::default_ansi(), size),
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
        }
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

    fn dispatch(&mut self, event: Event) {
        let at = self.now();
        let trace_index = self.trace.len();
        let mode_before = self.deck.mode();
        self.trace.push(TraceEntry::Event {
            at,
            event: event.clone(),
        });
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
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
                let jitter = self.jitter(self.providers.jitter_max);
                let at = Micros(
                    now.0
                        .saturating_add(self.providers.latency.0)
                        .saturating_add(jitter.0),
                );
                let reply = self.providers.reply_for(request);
                self.push_delivery(at, Event::Query(reply));
            }
            Effect::CancelQueries { before } => {
                self.providers.record_cancel(before);
                self.deliveries
                    .retain(|_, event| !matches!(event, Event::Query(r) if r.generation < before));
            }
            Effect::CancelSource(source) => {
                self.deliveries
                    .retain(|_, event| !matches!(event, Event::Query(r) if r.source == source));
            }
            Effect::PreviewTheme(_) | Effect::CommitTheme(_) | Effect::RevertTheme => {}
            Effect::SetTimer { id, after } => {
                self.timers.set(id, Micros(now.0.saturating_add(after.0)));
            }
            Effect::CancelTimer(id) => self.timers.cancel(id),
            Effect::Exit { code } => {
                if self.exit_code.is_none() {
                    self.exit_code = Some(code);
                }
            }
        }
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
                    self.schedule(Channel::Fifo, Event::Shell(frame), Micros(0));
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
