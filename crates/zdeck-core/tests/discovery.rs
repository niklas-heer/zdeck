//! Command validity that converges to the live `$PATH`, and subcommands and
//! flags learned from a command's own `--help` (`SourceId::Discovery`).

use zdeck_core::{
    Candidate, CandidateKind, CommandInfoData, CursorContext, Deck, DeckConfig, DrawerView, Effect,
    Event, Generation, Mode, PresentOp, QueryData, QueryError, QueryKind, QueryReply, QueryRequest,
    Role, Seq, ShellFrame, ShellMeta, ShellNames, Size, SourceId, Suffix, TimerId,
};

const NONCE: &str = "6c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6f";
const DOWN: &[u8] = b"\x1b[B";
const CTRL_U: &[u8] = b"\x15";

struct H {
    deck: Deck,
}

fn names(commands: &[&str]) -> ShellNames {
    ShellNames {
        aliases: vec!["ag".into(), "aw".into()],
        alias_values: [
            ("ag".to_owned(), "agent --verbose".to_owned()),
            ("aw".to_owned(), "agent $(pwd)".to_owned()),
        ]
        .into(),
        functions: vec!["mkcd".into()],
        builtins: vec!["cd".into(), "echo".into()],
        commands: commands.iter().map(|name| (*name).to_owned()).collect(),
        ..ShellNames::default()
    }
}

impl H {
    fn boot_with(config: DeckConfig, commands: &[&str]) -> Self {
        let mut h = Self {
            deck: Deck::new(
                DeckConfig {
                    session_nonce: NONCE.into(),
                    output_editor: String::new(),
                    ..config
                },
                Size::new(100, 24),
            ),
        };
        h.finish_command(1, 0);
        h.feed(Event::Shell(ShellFrame::Names(names(commands))));
        h
    }

    /// Boots with `git` and `rg` known; the info panel is hidden.
    fn boot() -> Self {
        Self::boot_with(
            DeckConfig {
                show_info_panel: false,
                ..DeckConfig::default()
            },
            &["git", "rg"],
        )
    }

    fn feed(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        effects
    }

    fn stdin(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Stdin(bytes.to_vec()))
    }

    fn marker(&mut self, body: &str) {
        self.feed(Event::Pty(
            format!("\x1b]7734;{NONCE};{body}\x07").into_bytes(),
        ));
    }

    fn finish_command(&mut self, seq: u64, names_stamp: u64) {
        self.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(seq),
            cwd: "/home/me".into(),
            names_stamp,
            ..ShellMeta::default()
        })));
        self.marker(&format!("end;{seq};0;1000.000000"));
        self.marker(&format!("ready;{seq}"));
        self.feed(Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }));
        self.stdin(b"\x1b[5;1R");
        assert_eq!(self.deck.mode(), Mode::Prompt);
    }

    fn debounce(&mut self) -> Vec<Effect> {
        self.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE))
    }

    fn reply(&mut self, generation: Generation, source: SourceId, data: QueryData) -> Vec<Effect> {
        self.feed(Event::Query(QueryReply {
            generation,
            source,
            outcome: Ok(data),
        }))
    }

    fn resolved(&mut self, generation: Generation, name: &str, found: bool) -> Vec<Effect> {
        self.reply(
            generation,
            SourceId::PathCommands,
            QueryData::CommandResolved {
                name: name.into(),
                path: found.then(|| format!("/opt/bin/{name}")),
            },
        )
    }

    fn candidates(&mut self, source: SourceId, items: Vec<Candidate>) -> Vec<Effect> {
        let generation = self.deck.generation();
        self.reply(generation, source, QueryData::Candidates(items))
    }

    fn menu(&self) -> Vec<&str> {
        self.deck
            .menu()
            .items()
            .iter()
            .map(|ranked| ranked.candidate.value.as_str())
            .collect()
    }

    fn role_of(&self, word: &str) -> Option<Role> {
        self.deck
            .view()
            .editor
            .lines
            .iter()
            .flat_map(|line| &line.spans)
            .find(|span| span.text.starts_with(word))
            .map(|span| span.role)
    }

    const fn info(&self) -> Option<&zdeck_core::InfoView> {
        match &self.deck.view().drawer {
            DrawerView::Completion { info, .. } => info.as_ref(),
            DrawerView::InfoOnly(info) => Some(info),
            _ => None,
        }
    }
}

fn candidate(value: &str, kind: CandidateKind, source: SourceId) -> Candidate {
    Candidate {
        value: value.into(),
        display: value.into(),
        description: Some(format!("{value} help")),
        tag: None,
        kind,
        source,
        weight: None,
        suffix: if kind == CandidateKind::Directory {
            Suffix::Slash
        } else {
            Suffix::Space
        },
    }
}

fn learned() -> Vec<Candidate> {
    vec![
        candidate("about", CandidateKind::Subcommand, SourceId::Discovery),
        candidate("agent-host", CandidateKind::Subcommand, SourceId::Discovery),
        candidate("update", CandidateKind::Subcommand, SourceId::Discovery),
        candidate("--help", CandidateKind::Flag, SourceId::Discovery),
        candidate("--model", CandidateKind::Flag, SourceId::Discovery),
    ]
}

fn files() -> Vec<Candidate> {
    vec![
        candidate("Backups", CandidateKind::Directory, SourceId::Filesystem),
        candidate("notes.txt", CandidateKind::File, SourceId::Filesystem),
    ]
}

/// Names asked about with `ResolveCommand`.
fn resolve_asks(effects: &[Effect]) -> Vec<&str> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartQuery(QueryRequest {
                source: SourceId::PathCommands,
                kind: QueryKind::ResolveCommand { name },
                ..
            }) => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

/// Discovery completion contexts requested.
fn discovery_completions(effects: &[Effect]) -> Vec<&CursorContext> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartQuery(QueryRequest {
                source: SourceId::Discovery,
                kind: QueryKind::Complete { context, .. },
                ..
            }) => Some(context),
            _ => None,
        })
        .collect()
}

/// Discovery info requests as `(command, subcommands)`.
fn discovery_infos(effects: &[Effect]) -> Vec<(&str, &[String])> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartQuery(QueryRequest {
                source: SourceId::Discovery,
                kind:
                    QueryKind::CommandInfo {
                        command,
                        subcommands,
                        ..
                    },
                ..
            }) => Some((command.as_str(), subcommands.as_slice())),
            _ => None,
        })
        .collect()
}

fn any_discovery(effects: &[Effect]) -> bool {
    effects.iter().any(|effect| {
        matches!(
            effect,
            Effect::StartQuery(QueryRequest {
                source: SourceId::Discovery,
                ..
            })
        )
    })
}

// ----- validity converges to the live `$PATH` --------------------------------

#[test]
fn installed_command_turns_valid_once_resolved_without_a_prompt() {
    let mut h = H::boot();
    h.stdin(b"cursor-agent update");
    assert_eq!(h.role_of("cursor-agent"), Some(Role::SyntaxCommandInvalid));
    let asked_at = h.deck.generation();
    let fx = h.debounce();
    assert_eq!(resolve_asks(&fx), ["cursor-agent"]);

    // The answer counts even after more typing moved the generation on.
    h.stdin(b"x");
    let fx = h.resolved(asked_at, "cursor-agent", true);
    assert_eq!(h.role_of("cursor-agent"), Some(Role::SyntaxCommand));
    assert!(
        fx.iter()
            .any(|effect| matches!(effect, Effect::Present(PresentOp::Draw))),
        "the corrected color must reach the screen"
    );
    assert!(
        h.deck
            .names()
            .commands
            .iter()
            .any(|name| name == "cursor-agent")
    );
}

#[test]
fn submitted_line_is_committed_with_the_corrected_color() {
    let mut h = H::boot();
    h.stdin(b"agent about");
    h.debounce();
    h.resolved(h.deck.generation(), "agent", true);
    let fx = h.stdin(b"\r");
    let committed = fx
        .iter()
        .find_map(|effect| match effect {
            Effect::Present(PresentOp::Commit(lines)) => Some(lines),
            _ => None,
        })
        .expect("Enter commits the line");
    let agent = committed
        .iter()
        .flat_map(|line| &line.spans)
        .find(|span| span.text.starts_with("agent"))
        .expect("command span");
    assert_eq!(agent.role, Role::SyntaxCommand);
}

#[test]
fn enter_never_waits_for_a_pending_lookup() {
    let mut h = H::boot();
    h.stdin(b"agent");
    assert_eq!(resolve_asks(&h.debounce()), ["agent"]);
    let fx = h.stdin(b"\r");
    assert!(
        fx.iter().any(|effect| matches!(
            effect,
            Effect::SendShell(zdeck_core::ShellRequest::Submit { text }) if text == "agent"
        )),
        "Enter submits at once"
    );
    // A late answer after the submit is harmless.
    h.resolved(Generation(0), "agent", true);
    assert_eq!(h.deck.mode(), Mode::Submitting);
}

#[test]
fn unknown_name_is_asked_once_per_names_epoch() {
    let mut h = H::boot();
    h.stdin(b"nope one");
    assert_eq!(resolve_asks(&h.debounce()), ["nope"]);
    h.resolved(h.deck.generation(), "nope", false);
    assert_eq!(h.role_of("nope"), Some(Role::SyntaxCommandInvalid));

    for key in [&b" two"[..], b" three", b"\x7f"] {
        h.stdin(key);
        assert_eq!(resolve_asks(&h.debounce()), Vec::<&str>::new());
    }

    // A new names frame starts a new epoch, so the name is asked again.
    let fx = h.feed(Event::Shell(ShellFrame::Names(names(&["git", "rg"]))));
    assert_eq!(resolve_asks(&fx), ["nope"]);
    h.resolved(h.deck.generation(), "nope", false);
    assert_eq!(resolve_asks(&h.debounce()), Vec::<&str>::new());
}

#[test]
fn a_lost_answer_is_asked_again_but_only_a_few_times() {
    let mut h = H::boot();
    h.stdin(b"lost");
    let mut asks = 0_usize;
    for _ in 0..6 {
        asks += resolve_asks(&h.debounce()).len();
        // Nothing answers; the same generation never asks twice.
        assert_eq!(resolve_asks(&h.debounce()), Vec::<&str>::new());
        h.stdin(b" x");
    }
    assert_eq!(asks, 3);
}

#[test]
fn every_unknown_command_on_the_line_is_asked_once() {
    let mut h = H::boot();
    h.stdin(b"foo a | bar b && foo c; git x");
    let fx = h.debounce();
    let mut asked = resolve_asks(&fx);
    asked.sort_unstable();
    assert_eq!(asked, ["bar", "foo"]);
}

#[test]
fn a_word_still_being_typed_is_not_asked() {
    let mut h = H::boot();
    // `gi` prefixes `git`: the word may still become valid.
    h.stdin(b"gi");
    assert_eq!(resolve_asks(&h.debounce()), Vec::<&str>::new());
    assert_eq!(h.role_of("gi"), Some(Role::Default));
    // `gix` prefixes nothing, so the pause asks even while the cursor is in it.
    h.stdin(b"x");
    assert_eq!(resolve_asks(&h.debounce()), ["gix"]);
}

#[test]
fn paths_expansions_and_keywords_are_never_asked() {
    let mut h = H::boot();
    h.stdin(b"./run a; $EDITOR b; if true; then echo; fi");
    let fx = h.debounce();
    assert_eq!(resolve_asks(&fx), ["true"]);
}

#[test]
fn a_stale_names_frame_never_hides_a_scanned_command() {
    let mut h = H::boot();
    h.feed(Event::ExternalCommands(vec![
        "agent".into(),
        "git".into(),
        "rg".into(),
    ]));
    h.stdin(b"agent about");
    assert_eq!(h.role_of("agent"), Some(Role::SyntaxCommand));

    // Zsh's command hash misses `agent` until a `rehash`.
    h.feed(Event::Shell(ShellFrame::Names(names(&["git", "rg"]))));
    assert_eq!(h.role_of("agent"), Some(Role::SyntaxCommand));
    assert_eq!(h.deck.names().commands, ["agent", "git", "rg"]);
}

#[test]
fn a_resolved_command_survives_a_stale_names_frame_until_the_next_scan() {
    let mut h = H::boot();
    h.stdin(b"agent");
    h.debounce();
    h.resolved(h.deck.generation(), "agent", true);
    h.feed(Event::Shell(ShellFrame::Names(names(&["git", "rg"]))));
    assert_eq!(h.role_of("agent"), Some(Role::SyntaxCommand));

    // A scan without it means it is gone again.
    h.feed(Event::ExternalCommands(vec!["git".into(), "rg".into()]));
    assert_eq!(h.role_of("agent"), Some(Role::SyntaxCommandInvalid));
}

#[test]
fn an_answer_nobody_asked_for_is_ignored() {
    let mut h = H::boot();
    h.stdin(b"agent");
    h.resolved(h.deck.generation(), "agent", true);
    assert_eq!(h.role_of("agent"), Some(Role::SyntaxCommandInvalid));
}

#[test]
fn an_answer_from_before_a_path_change_is_ignored() {
    let mut h = H::boot();
    let mut with_path = names(&["git", "rg"]);
    with_path.path = Some("/usr/bin:/repo/bin".into());
    h.feed(Event::Shell(ShellFrame::Names(with_path.clone())));
    h.stdin(b"repo-tool build");
    let asked_at = h.deck.generation();
    assert_eq!(resolve_asks(&h.debounce()), ["repo-tool"]);

    // Leaving the repository changes `$PATH` before the lookup answers. The
    // stale question is still in flight, so the same generation must not ask
    // again: its answer would be indistinguishable from the stale one.
    with_path.path = Some("/usr/bin".into());
    let fx = h.feed(Event::Shell(ShellFrame::Names(with_path)));
    assert_eq!(resolve_asks(&fx), Vec::<&str>::new());
    h.resolved(asked_at, "repo-tool", true);
    assert_eq!(h.role_of("repo-tool"), Some(Role::SyntaxCommandInvalid));
    assert!(
        !h.deck
            .names()
            .commands
            .iter()
            .any(|name| name == "repo-tool")
    );

    // The next pause asks against the new `$PATH`, and that answer counts.
    h.stdin(b" x");
    let fresh = h.deck.generation();
    assert_eq!(resolve_asks(&h.debounce()), ["repo-tool"]);
    h.resolved(fresh, "repo-tool", false);
    assert_eq!(h.role_of("repo-tool"), Some(Role::SyntaxCommandInvalid));
}

#[test]
fn an_older_answer_after_a_new_epoch_ask_is_ignored() {
    let mut h = H::boot();
    h.stdin(b"agent");
    let old = h.deck.generation();
    assert_eq!(resolve_asks(&h.debounce()), ["agent"]);

    // Typing moves on, then a names frame starts a new epoch and asks anew.
    h.stdin(b" run");
    let fx = h.feed(Event::Shell(ShellFrame::Names(names(&["git", "rg"]))));
    assert_eq!(resolve_asks(&fx), ["agent"]);
    let fresh = h.deck.generation();

    h.resolved(old, "agent", true);
    assert_eq!(h.role_of("agent"), Some(Role::SyntaxCommandInvalid));
    h.resolved(fresh, "agent", true);
    assert_eq!(h.role_of("agent"), Some(Role::SyntaxCommand));
}

#[test]
fn a_changed_path_drops_the_previous_scan() {
    let mut h = H::boot();
    let mut with_path = names(&["git", "rg"]);
    with_path.path = Some("/usr/bin:/repo/bin".into());
    h.feed(Event::Shell(ShellFrame::Names(with_path.clone())));
    h.feed(Event::ExternalCommands(vec![
        "git".into(),
        "repo-tool".into(),
    ]));
    assert!(
        h.deck
            .names()
            .commands
            .iter()
            .any(|name| name == "repo-tool")
    );

    // Leaving the repository changes `$PATH`; its tool must not stay valid.
    with_path.path = Some("/usr/bin".into());
    h.feed(Event::Shell(ShellFrame::Names(with_path)));
    assert_eq!(h.deck.names().commands, ["git", "rg"]);
}

#[test]
fn accepting_a_path_command_marks_it_installed() {
    let mut h = H::boot();
    h.stdin(b"curs");
    h.debounce();
    h.candidates(
        SourceId::PathCommands,
        vec![candidate(
            "cursor-agent",
            CandidateKind::Command,
            SourceId::PathCommands,
        )],
    );
    assert_eq!(h.menu(), ["cursor-agent"]);
    h.stdin(DOWN);
    h.stdin(b"\r");
    assert_eq!(h.deck.editor_text(), "cursor-agent ");
    assert_eq!(h.role_of("cursor-agent"), Some(Role::SyntaxCommand));
    // Known now, so no lookup is needed.
    assert_eq!(resolve_asks(&h.debounce()), Vec::<&str>::new());
}

// ----- Discovery ------------------------------------------------------------

#[test]
fn accepted_command_shows_learned_subcommands_above_files() {
    let mut h = H::boot_with(
        DeckConfig {
            show_info_panel: false,
            ..DeckConfig::default()
        },
        &["agent", "git"],
    );
    h.stdin(b"agen");
    h.debounce();
    h.candidates(
        SourceId::PathCommands,
        vec![candidate(
            "agent",
            CandidateKind::Command,
            SourceId::PathCommands,
        )],
    );
    h.stdin(DOWN);
    h.stdin(b"\r");
    assert_eq!(h.deck.editor_text(), "agent ");

    let fx = h.debounce();
    let contexts = discovery_completions(&fx);
    assert_eq!(contexts.len(), 1);
    assert_eq!(contexts[0].command.as_deref(), Some("agent"));
    assert_eq!(contexts[0].word_index, 1);

    // Files usually answer first and open the menu speculatively.
    h.candidates(SourceId::Filesystem, files());
    assert_eq!(h.menu(), ["Backups", "notes.txt"]);
    // The learned subcommands merge into the open menu, above the files; flags
    // wait for a `-`.
    h.candidates(SourceId::Discovery, learned());
    assert_eq!(
        h.menu(),
        ["about", "agent-host", "update", "Backups", "notes.txt"]
    );
}

#[test]
fn flags_are_offered_only_after_a_dash() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent"]);
    h.stdin(b"agent -");
    h.debounce();
    h.candidates(SourceId::Discovery, learned());
    assert_eq!(h.menu(), ["--help", "--model"]);
}

#[test]
fn path_words_skip_learned_subcommands() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent"]);
    h.stdin(b"agent ./");
    h.debounce();
    h.candidates(SourceId::Discovery, learned());
    assert!(!h.deck.is_menu_open());
}

#[test]
fn nested_subcommand_context_reaches_discovery() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent"]);
    h.stdin(b"agent mcp li");
    let fx = h.debounce();
    let contexts = discovery_completions(&fx);
    assert_eq!(contexts.len(), 1);
    assert_eq!(contexts[0].words, ["agent", "mcp", "li"]);
    assert_eq!(contexts[0].word_index, 2);
    assert_eq!(discovery_infos(&fx), [("agent", &["mcp".to_owned()][..])]);
}

#[test]
fn discovery_runs_for_explicit_tab_too() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent"]);
    h.stdin(b"agent ");
    let fx = h.stdin(b"\t");
    assert_eq!(discovery_completions(&fx).len(), 1);
}

#[test]
fn discovery_skips_commands_it_cannot_or_need_not_probe() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent", "git", "mkcd", "cd"]);
    for line in [
        // Curated built-in spec.
        &b"git "[..],
        // Function, builtin, and unknown command.
        b"mkcd ",
        b"cd ",
        b"nope ",
        // Command position itself.
        b"agen",
        // An alias whose body only the shell can interpret.
        b"aw ",
        // A path to a binary.
        b"./agent ",
    ] {
        h.stdin(CTRL_U);
        h.stdin(line);
        let fx = h.debounce();
        assert!(
            !any_discovery(&fx),
            "{:?} must not ask Discovery",
            String::from_utf8_lossy(line)
        );
    }
}

#[test]
fn discovery_sees_through_wrappers_and_simple_aliases() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent", "sudo"]);
    h.stdin(b"sudo agent ab");
    let fx = h.debounce();
    let contexts = discovery_completions(&fx);
    assert_eq!(contexts[0].words, ["agent", "ab"]);
    assert_eq!(contexts[0].word_index, 1);

    h.stdin(CTRL_U);
    h.stdin(b"ag ");
    let fx = h.debounce();
    let contexts = discovery_completions(&fx);
    assert_eq!(contexts[0].command.as_deref(), Some("agent"));
    assert_eq!(contexts[0].words, ["agent", "--verbose", ""]);
    assert_eq!(contexts[0].word_index, 2);
}

#[test]
fn disabled_discovery_sends_no_queries() {
    let mut h = H::boot_with(
        DeckConfig {
            command_discovery: false,
            ..DeckConfig::default()
        },
        &["agent"],
    );
    h.stdin(b"agent ");
    let mut fx = h.debounce();
    fx.extend(h.stdin(b"\t"));
    assert!(!any_discovery(&fx));
}

#[test]
fn discovery_waits_for_pending_names_then_flushes() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent"]);
    h.stdin(b"cd /tmp\r");
    h.marker("start;1;1001.000000");
    h.finish_command(2, 1);
    assert!(h.deck.names_pending());

    let mut fx = h.stdin(b"agent ");
    fx.extend(h.debounce());
    assert!(!any_discovery(&fx), "no probe against a stale `$PATH`");

    let fx = h.feed(Event::Shell(ShellFrame::Names(names(&["agent"]))));
    assert_eq!(discovery_completions(&fx).len(), 1);
    assert_eq!(discovery_infos(&fx).len(), 1);
}

#[test]
fn a_command_resolved_mid_line_starts_discovery() {
    let mut h = H::boot_with(DeckConfig::default(), &["git"]);
    h.stdin(b"agent ");
    let fx = h.debounce();
    assert!(!any_discovery(&fx), "unknown commands are not probed");
    assert_eq!(resolve_asks(&fx), ["agent"]);

    let fx = h.resolved(h.deck.generation(), "agent", true);
    assert_eq!(discovery_completions(&fx).len(), 1);
    assert_eq!(discovery_infos(&fx), [("agent", &[][..])]);
    h.candidates(SourceId::Discovery, learned());
    assert_eq!(h.menu(), ["about", "agent-host", "update"]);
}

#[test]
fn discovery_answers_for_an_old_generation_are_ignored() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent"]);
    h.stdin(b"agent ");
    h.debounce();
    let old = h.deck.generation();
    h.stdin(b"u");
    h.reply(old, SourceId::Discovery, QueryData::Candidates(learned()));
    assert!(!h.deck.is_menu_open());
}

#[test]
fn info_panel_prefers_carapace_then_discovery_then_knowledge() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent"]);
    h.stdin(b"agent ");
    h.debounce();
    let generation = h.deck.generation();
    h.reply(
        generation,
        SourceId::CommandKnowledge,
        QueryData::CommandInfo(Some(CommandInfoData {
            synopsis: String::new(),
            summary: "whatis summary".into(),
            active_flag: None,
            expected_arg: Some("<file>".into()),
            examples: vec!["agent --model gpt".into()],
        })),
    );
    h.reply(
        generation,
        SourceId::Discovery,
        QueryData::CommandInfo(Some(CommandInfoData {
            synopsis: "agent [options] [command]".into(),
            summary: "Cursor agent CLI".into(),
            active_flag: None,
            expected_arg: None,
            examples: Vec::new(),
        })),
    );
    let info = h.info().expect("info panel");
    assert_eq!(info.summary, "Cursor agent CLI");
    assert_eq!(info.expected_arg.as_deref(), Some("<file>"));
    assert_eq!(info.examples, ["agent --model gpt"]);

    h.reply(
        generation,
        SourceId::Carapace,
        QueryData::CommandInfo(Some(CommandInfoData {
            synopsis: "agent".into(),
            summary: "from carapace".into(),
            active_flag: None,
            expected_arg: None,
            examples: Vec::new(),
        })),
    );
    assert_eq!(h.info().expect("info panel").summary, "from carapace");

    // An unavailable Discovery answer never wipes what is shown.
    h.feed(Event::Query(QueryReply {
        generation,
        source: SourceId::Discovery,
        outcome: Err(QueryError::Unavailable),
    }));
    assert_eq!(h.info().expect("info panel").summary, "from carapace");
}

#[test]
fn highlighted_learned_subcommand_describes_itself() {
    let mut h = H::boot_with(DeckConfig::default(), &["agent"]);
    h.stdin(b"agent ");
    h.debounce();
    let generation = h.deck.generation();
    h.reply(
        generation,
        SourceId::Discovery,
        QueryData::CommandInfo(Some(CommandInfoData {
            synopsis: "agent [options] [command]".into(),
            summary: "Cursor agent CLI".into(),
            active_flag: None,
            expected_arg: None,
            examples: Vec::new(),
        })),
    );
    h.candidates(SourceId::Discovery, learned());
    assert_eq!(h.info().expect("info").summary, "Cursor agent CLI");
    h.stdin(DOWN);
    assert_eq!(h.info().expect("info").summary, "about help");
}
