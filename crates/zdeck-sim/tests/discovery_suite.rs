//! Deterministic simulation of command validity that converges to the live
//! `$PATH` (`ResolveCommand`) and of subcommands learned from `--help`
//! (`SourceId::Discovery`), with the usual invariants audited after every step.

use std::collections::{BTreeMap, BTreeSet};

use zdeck_core::{
    Candidate, CandidateKind, CommandInfoData, DeckConfig, DrawerView, Event, Micros, Mode,
    QueryData, QueryError, QueryKind, Role, ShellFrame, ShellNames, Size, SourceId, Suffix,
};
use zdeck_sim::invariants::{InvariantChecker, PromptSnapshot, menu_values};
use zdeck_sim::world::{DiscoveredCommand, SimConfig, SimWorld, seed_nonce};

const DOWN: &[u8] = b"\x1b[B";
const SEEDS: u64 = 16;

fn known(commands: &[&str]) -> Vec<String> {
    commands.iter().map(|name| (*name).to_owned()).collect()
}

fn learned_candidate(value: &str, kind: CandidateKind) -> Candidate {
    Candidate {
        value: value.into(),
        display: value.into(),
        description: Some(format!("{value} (from --help)")),
        tag: Some(
            if kind == CandidateKind::Flag {
                "flags"
            } else {
                "subcommands"
            }
            .into(),
        ),
        kind,
        source: SourceId::Discovery,
        weight: None,
        suffix: Suffix::Space,
    }
}

fn file(path: &str) -> Candidate {
    Candidate {
        value: path.into(),
        display: path.into(),
        description: None,
        tag: Some("files".into()),
        kind: if path.ends_with('/') {
            CandidateKind::Directory
        } else {
            CandidateKind::File
        },
        source: SourceId::Filesystem,
        weight: None,
        suffix: Suffix::None,
    }
}

fn agent_help() -> DiscoveredCommand {
    DiscoveredCommand {
        candidates: vec![
            learned_candidate("about", CandidateKind::Subcommand),
            learned_candidate("agent", CandidateKind::Subcommand),
            learned_candidate("agent-host", CandidateKind::Subcommand),
            learned_candidate("update", CandidateKind::Subcommand),
            learned_candidate("--help", CandidateKind::Flag),
            learned_candidate("--print", CandidateKind::Flag),
        ],
        info: CommandInfoData {
            synopsis: "agent [options] [command] [prompt...]".into(),
            summary: "Start the Cursor Agent".into(),
            active_flag: None,
            expected_arg: None,
            examples: Vec::new(),
        },
    }
}

struct Sim {
    world: SimWorld,
    checker: InvariantChecker,
}

impl Sim {
    /// Boots to a prompt where Zsh's (stale) hash knows `git`, `grep`, and
    /// `ls`, while `agent` and `cursor-agent` are installed on the live `$PATH`.
    fn boot(seed: u64, deck: DeckConfig, sim: SimConfig) -> Self {
        let mut sim = sim;
        sim.zsh.names.commands = known(&["git", "grep", "ls"]);
        sim.io_jitter_max = Micros::from_millis(1);
        let deck = DeckConfig {
            session_nonce: seed_nonce(seed),
            home: Some("/home/sim".into()),
            ..deck
        };
        let mut world = SimWorld::with_config(seed, Size::new(100, 24), deck, sim);
        world.providers.installed = BTreeSet::from(["agent".to_owned(), "cursor-agent".to_owned()]);
        world.providers.discovered = BTreeMap::from([("agent".to_owned(), agent_help())]);
        world.providers.set_reply(
            SourceId::Filesystem,
            Ok(QueryData::Candidates(vec![
                file("Backups/"),
                file("Desktop/"),
                file("notes.txt"),
            ])),
        );
        // Carapace has no spec for these commands.
        world
            .providers
            .set_reply(SourceId::Carapace, Err(QueryError::Unavailable));
        let checker = InvariantChecker::new(&world);
        world.boot();
        let mut sim = Self { world, checker };
        sim.world.advance_time(Micros::from_millis(50));
        sim.observe();
        assert_eq!(sim.world.deck.mode(), Mode::Prompt);
        sim
    }

    fn default(seed: u64) -> Self {
        Self::boot(seed, DeckConfig::default(), SimConfig::default())
    }

    fn observe(&mut self) {
        let checked = self.checker.observe(&self.world);
        assert!(checked.is_ok(), "seed {}: {checked:?}", self.world.seed());
    }

    /// Lets every timer and reply due within a second fire.
    fn settle(&mut self) {
        self.world.run_until_quiet(Micros::from_secs(1));
        self.observe();
    }

    fn type_text(&mut self, text: &str) {
        self.world.stdin_chunked(text.as_bytes());
        self.observe();
    }

    fn press(&mut self, bytes: &[u8]) {
        self.world.stdin(bytes);
        self.observe();
    }

    fn enter(&mut self) {
        let before = PromptSnapshot::capture(&self.world);
        self.world.stdin(b"\r");
        let checked = self.checker.check_enter(&self.world, &before);
        assert!(checked.is_ok(), "seed {}: {checked:?}", self.world.seed());
        self.observe();
    }

    fn role_of(&self, word: &str) -> Option<Role> {
        self.world
            .deck
            .view()
            .editor
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .find(|span| span.text.starts_with(word))
            .map(|span| span.role)
    }

    fn resolve_asks(&self, name: &str) -> usize {
        self.world
            .providers
            .started()
            .iter()
            .filter(|request| {
                matches!(&request.kind, QueryKind::ResolveCommand { name: asked } if asked == name)
            })
            .count()
    }

    fn discovery_queries(&self) -> usize {
        self.world
            .providers
            .started()
            .iter()
            .filter(|request| request.source == SourceId::Discovery)
            .count()
    }
}

#[test]
fn command_installed_after_the_last_scan_turns_valid_mid_prompt() {
    for seed in 0..SEEDS {
        let mut sim = Sim::default(seed);
        let seq = sim.world.zsh.seq();
        sim.type_text("cursor-agent update");
        assert_eq!(
            sim.role_of("cursor-agent"),
            Some(Role::SyntaxCommandInvalid),
            "seed {seed}: unknown before the lookup"
        );
        sim.settle();
        assert_eq!(
            sim.role_of("cursor-agent"),
            Some(Role::SyntaxCommand),
            "seed {seed}: the lookup corrects the color"
        );
        assert_eq!(sim.world.zsh.seq(), seq, "seed {seed}: no prompt boundary");
        assert_eq!(sim.resolve_asks("cursor-agent"), 1, "seed {seed}");

        // The committed line keeps the corrected color, and Enter still submits.
        sim.enter();
        sim.settle();
        assert_eq!(
            sim.world.zsh.commands_run().last().map(String::as_str),
            Some("cursor-agent update")
        );
    }
}

#[test]
fn a_stale_names_frame_never_turns_a_scanned_command_red() {
    for seed in 0..SEEDS {
        let mut sim = Sim::default(seed);
        sim.world.step_event(Event::ExternalCommands(known(&[
            "agent", "git", "grep", "ls",
        ])));
        sim.type_text("agent about");
        sim.settle();
        assert_eq!(
            sim.role_of("agent"),
            Some(Role::SyntaxCommand),
            "seed {seed}"
        );

        // Zsh's hash table has not seen `agent` yet.
        let stale = sim.world.zsh.config().names.clone();
        sim.world.step_event(Event::Shell(ShellFrame::Names(stale)));
        sim.settle();
        assert_eq!(
            sim.role_of("agent"),
            Some(Role::SyntaxCommand),
            "seed {seed}"
        );
        assert_eq!(sim.resolve_asks("agent"), 0, "seed {seed}: nothing to ask");
    }
}

#[test]
fn unknown_names_are_asked_once_per_epoch() {
    for seed in 0..SEEDS {
        let mut sim = Sim::default(seed);
        sim.type_text("nosuchtool");
        sim.settle();
        for word in [" --flag", " value", " more"] {
            sim.type_text(word);
            sim.settle();
        }
        assert_eq!(sim.resolve_asks("nosuchtool"), 1, "seed {seed}");
        assert_eq!(
            sim.role_of("nosuchtool"),
            Some(Role::SyntaxCommandInvalid),
            "seed {seed}"
        );

        // A new names frame starts a new epoch: one more ask.
        let names: ShellNames = sim.world.zsh.config().names.clone();
        sim.world.step_event(Event::Shell(ShellFrame::Names(names)));
        sim.settle();
        assert_eq!(sim.resolve_asks("nosuchtool"), 2, "seed {seed}");
    }
}

#[test]
fn accepting_a_command_shows_its_learned_subcommands_above_files() {
    for seed in 0..SEEDS {
        let mut sim = Sim::default(seed);
        sim.type_text("agen");
        sim.settle();
        assert_eq!(menu_values(&sim.world), ["agent"], "seed {seed}");
        sim.press(DOWN);
        sim.enter();
        assert_eq!(sim.world.deck.editor_text(), "agent ", "seed {seed}");
        assert_eq!(
            sim.role_of("agent"),
            Some(Role::SyntaxCommand),
            "seed {seed}"
        );

        sim.settle();
        assert_eq!(
            menu_values(&sim.world),
            [
                "about",
                "agent",
                "agent-host",
                "update",
                "Backups/",
                "Desktop/",
                "notes.txt"
            ],
            "seed {seed}: subcommands first, no flags yet"
        );
        let DrawerView::Completion {
            info: Some(info), ..
        } = &sim.world.deck.view().drawer
        else {
            panic!("seed {seed}: expected the menu with the info panel");
        };
        assert_eq!(info.summary, "Start the Cursor Agent");
        assert_eq!(info.expected_arg.as_deref(), Some("4 subcommands"));

        // Highlighting a subcommand describes it.
        sim.press(DOWN);
        let DrawerView::Completion {
            info: Some(info), ..
        } = &sim.world.deck.view().drawer
        else {
            panic!("seed {seed}: expected the info panel");
        };
        assert_eq!(info.summary, "about (from --help)");
    }
}

#[test]
fn learned_flags_appear_only_after_a_dash() {
    for seed in 0..SEEDS {
        let mut sim = Sim::default(seed);
        sim.world
            .step_event(Event::ExternalCommands(known(&["agent", "git"])));
        sim.type_text("agent -");
        sim.settle();
        assert_eq!(
            menu_values(&sim.world),
            ["--help", "--print"],
            "seed {seed}"
        );

        sim.press(b"\x7f");
        sim.settle();
        let menu = menu_values(&sim.world);
        assert!(
            !menu.iter().any(|value| value.starts_with('-')),
            "seed {seed}: {menu:?}"
        );
        assert_eq!(
            menu.first().map(String::as_str),
            Some("about"),
            "seed {seed}"
        );
    }
}

#[test]
fn speculative_discovery_waits_for_pending_names() {
    for seed in 0..SEEDS {
        let mut sim = Sim::boot(
            seed,
            DeckConfig::default(),
            SimConfig {
                names_latency: Micros::from_millis(300),
                ..SimConfig::default()
            },
        );
        // The first names frame is still on its way; the last scan knows `agent`.
        assert!(sim.world.deck.names_pending(), "seed {seed}");
        sim.world
            .step_event(Event::ExternalCommands(known(&["agent", "git"])));
        sim.type_text("agent ");
        sim.world.advance_time(Micros::from_millis(100));
        sim.observe();
        assert!(sim.world.deck.names_pending(), "seed {seed}");
        assert_eq!(sim.discovery_queries(), 0, "seed {seed}: deferred");

        sim.settle();
        assert!(!sim.world.deck.names_pending(), "seed {seed}");
        assert!(sim.discovery_queries() > 0, "seed {seed}: flushed");
        assert_eq!(
            menu_values(&sim.world).first().map(String::as_str),
            Some("about"),
            "seed {seed}"
        );
    }
}

#[test]
fn disabled_discovery_never_asks() {
    for seed in 0..SEEDS {
        let mut sim = Sim::boot(
            seed,
            DeckConfig {
                command_discovery: false,
                ..DeckConfig::default()
            },
            SimConfig::default(),
        );
        sim.world
            .step_event(Event::ExternalCommands(known(&["agent", "git"])));
        sim.type_text("agent ");
        sim.settle();
        sim.press(b"\t");
        sim.settle();
        sim.type_text("-");
        sim.settle();
        assert_eq!(sim.discovery_queries(), 0, "seed {seed}");
        assert!(
            !menu_values(&sim.world).iter().any(|value| value == "about"),
            "seed {seed}"
        );
    }
}

#[test]
fn enter_is_never_dropped_while_lookups_and_probes_are_in_flight() {
    for seed in 0..SEEDS {
        let mut sim = Sim::default(seed);
        sim.world.providers.latency = Micros::from_millis(500);
        for line in ["cursor-agent update", "agent about", "nosuchtool x"] {
            sim.type_text(line);
            sim.world.advance_time(Micros::from_millis(60));
            sim.observe();
            sim.enter();
            sim.settle();
            assert_eq!(
                sim.world.zsh.commands_run().last().map(String::as_str),
                Some(line),
                "seed {seed}"
            );
        }
    }
}
