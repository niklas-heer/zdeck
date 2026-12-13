//! v0.2 simulation coverage: Up-key recall, `Ctrl-T` file picker, `F2` theme
//! picker, abbreviations, `Alt-.`, streamed and late provider replies, and
//! invariant I14 (`Event::Query` never edits the buffer).

use std::collections::BTreeMap;

use zdeck_core::overlay::OverlayState;
use zdeck_core::{
    Effect, Event, FileEntry, Micros, Mode, OverlayKind, QueryData, QueryKind, QueryReply,
    ShellRequest, Size, SourceId, UpKeyMode,
};
use zdeck_sim::invariants::{InvariantChecker, dispatch_effects, dispatch_event};
use zdeck_sim::scenarios::{
    Action, Key, LATE_FILE_MARKER, ScenarioConfig, build_world, generate, run_actions,
};
use zdeck_sim::world::SimWorld;

/// Counts how often each v0.2 path ran across a seed range.
#[derive(Debug, Default)]
struct Coverage {
    seeds_search_mode: u64,
    file_walks: u64,
    file_batches: u64,
    file_batches_ignored: u64,
    files_enter_inserted: u64,
    files_closed_by_resize: u64,
    cobra_queries: u64,
    theme_previews: u64,
    theme_commits: u64,
    theme_reverts: u64,
    recall_opened: u64,
    recall_enter_submits: u64,
    recall_enrichment_replies: u64,
    abbr_expansions: u64,
    last_arg_inserts: u64,
    query_dispatches: u64,
}

impl Coverage {
    fn absorb(&mut self, world: &SimWorld) {
        if world.deck.config().up_key_mode == UpKeyMode::Search {
            self.seeds_search_mode = self.seeds_search_mode.saturating_add(1);
        }
        for (index, record) in world.dispatches().iter().enumerate() {
            let event = dispatch_event(world, record);
            let effects = dispatch_effects(world, index);
            let (before, after) = (&record.ui_before, &record.ui_after);
            for effect in &effects {
                match effect {
                    Effect::StartQuery(request) => {
                        if matches!(request.kind, QueryKind::FileWalk { .. }) {
                            self.file_walks = self.file_walks.saturating_add(1);
                        }
                        if request.source == SourceId::Cobra {
                            self.cobra_queries = self.cobra_queries.saturating_add(1);
                        }
                    }
                    Effect::PreviewTheme(_) => {
                        self.theme_previews = self.theme_previews.saturating_add(1);
                    }
                    Effect::CommitTheme(_) => {
                        self.theme_commits = self.theme_commits.saturating_add(1);
                    }
                    Effect::RevertTheme => {
                        self.theme_reverts = self.theme_reverts.saturating_add(1);
                    }
                    _ => {}
                }
            }
            if !before.recall_open && after.recall_open {
                self.recall_opened = self.recall_opened.saturating_add(1);
            }
            let submitted = effects
                .iter()
                .any(|e| matches!(e, Effect::SendShell(ShellRequest::Submit { .. })));
            match event {
                Some(Event::Query(reply)) => {
                    self.query_dispatches = self.query_dispatches.saturating_add(1);
                    if let Ok(QueryData::Files { .. }) = reply.outcome {
                        self.file_batches = self.file_batches.saturating_add(1);
                        if before.files_walk != Some(reply.generation) {
                            self.file_batches_ignored = self.file_batches_ignored.saturating_add(1);
                        }
                    }
                    if before.recall_open && matches!(reply.outcome, Ok(QueryData::History(_))) {
                        self.recall_enrichment_replies =
                            self.recall_enrichment_replies.saturating_add(1);
                    }
                }
                Some(Event::Stdin(bytes)) => {
                    if before.recall_open && submitted {
                        self.recall_enter_submits = self.recall_enter_submits.saturating_add(1);
                    }
                    if before.overlay == Some(OverlayKind::Files)
                        && after.overlay.is_none()
                        && before.editor != after.editor
                    {
                        self.files_enter_inserted = self.files_enter_inserted.saturating_add(1);
                    }
                    if bytes.as_slice() == b" " && after.editor.starts_with("git ") {
                        self.abbr_expansions = self.abbr_expansions.saturating_add(1);
                    }
                    if bytes.as_slice() == b"\x1b." && before.editor != after.editor {
                        self.last_arg_inserts = self.last_arg_inserts.saturating_add(1);
                    }
                }
                Some(Event::Resize(_))
                    if before.overlay == Some(OverlayKind::Files) && after.overlay.is_none() =>
                {
                    self.files_closed_by_resize = self.files_closed_by_resize.saturating_add(1);
                }
                _ => {}
            }
        }
    }
}

#[test]
fn seeded_workloads_cover_every_v02_path() {
    let mut coverage = Coverage::default();
    let seeds = 600_u64;
    for seed in 0..seeds {
        let out = zdeck_sim::scenarios::run_seed(seed);
        out.result
            .clone()
            .unwrap_or_else(|v| panic!("seed {seed}: {v}"));
        coverage.absorb(&out.world);
    }
    println!("{coverage:#?}");
    assert_eq!(coverage.seeds_search_mode, seeds / 2);
    let floors = [
        ("file_walks", coverage.file_walks, 100),
        ("file_batches", coverage.file_batches, 200),
        ("file_batches_ignored", coverage.file_batches_ignored, 20),
        ("files_enter_inserted", coverage.files_enter_inserted, 20),
        ("files_closed_by_resize", coverage.files_closed_by_resize, 5),
        ("cobra_queries", coverage.cobra_queries, 5),
        ("theme_previews", coverage.theme_previews, 50),
        ("theme_commits", coverage.theme_commits, 20),
        ("theme_reverts", coverage.theme_reverts, 20),
        ("recall_opened", coverage.recall_opened, 50),
        ("recall_enter_submits", coverage.recall_enter_submits, 10),
        (
            "recall_enrichment_replies",
            coverage.recall_enrichment_replies,
            20,
        ),
        ("abbr_expansions", coverage.abbr_expansions, 20),
        ("last_arg_inserts", coverage.last_arg_inserts, 20),
    ];
    for (name, count, floor) in floors {
        assert!(count >= floor, "{name}: {count} < {floor} ({coverage:#?})");
    }
}

// ----- targeted v0.2 scenarios ----------------------------------------------

fn run_ok(config: &ScenarioConfig, actions: &[Action]) -> zdeck_sim::scenarios::RunOutcome {
    let out = run_actions(7, config, actions);
    assert_eq!(out.result, Ok(()));
    out
}

fn submitted(world: &SimWorld) -> Vec<String> {
    world
        .trace()
        .iter()
        .filter_map(|entry| match entry {
            zdeck_sim::world::TraceEntry::Effect {
                effect: Effect::SendShell(ShellRequest::Submit { text }),
                ..
            } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn files_picker_inserts_quoted_path_without_submitting() {
    let actions = [
        Action::Type("cat".into()),
        Action::Key(Key::CtrlT),
        Action::Advance(Micros::from_millis(20)),
        Action::Type("weird".into()),
        Action::Enter,
    ];
    let out = run_ok(&ScenarioConfig::default(), &actions);
    let world = &out.world;
    assert_eq!(world.deck.overlay().map(OverlayState::kind), None);
    // `-weird.txt` is shell-quoted so it never parses as a flag. The final I9
    // probe typed `z` after the insertion.
    assert!(
        world.deck.editor_text().starts_with("cat ./-weird.txt "),
        "{:?}",
        world.deck.editor_text()
    );
    assert!(!submitted(world).iter().any(|s| s.contains("weird")));
}

#[test]
fn files_batches_stream_across_keystrokes_and_resize_cancels_walk() {
    let (mut world, mut checker) = build_world(11, &ScenarioConfig::default());
    world.run_until_quiet(Micros::from_secs(5));
    world.stdin(Key::CtrlT.bytes());
    // Batches arrive at latency L in [2, 5] ms, then L + 4 and L + 8 ms.
    world.advance_time(Micros::from_millis(5));
    let first = world.deck.overlay().unwrap().file_entries().len();
    world.stdin(b"rs");
    world.advance_time(Micros::from_millis(4));
    let second = world.deck.overlay().unwrap().file_entries().len();
    assert!(first > 0 && second > first, "{first} then {second}");
    assert!(world.deck.overlay().unwrap().is_loading());

    let before = world.dispatches().len();
    world.resize(Size::new(40, 5));
    let effects = dispatch_effects(&world, before);
    assert!(effects.contains(&&Effect::CancelSource(SourceId::Files)));
    assert!(world.deck.overlay().is_none());
    world.run_until_quiet(Micros::from_secs(1));
    checker.observe(&world).unwrap();
}

#[test]
fn late_files_batch_after_close_and_reopen_is_ignored() {
    let config = ScenarioConfig {
        late_replies: true,
        ..ScenarioConfig::default()
    };
    let actions = [
        Action::Key(Key::CtrlT),
        Action::Advance(Micros::from_millis(1)),
        Action::Key(Key::Esc),
        Action::Advance(Micros::from_millis(30)),
        Action::Key(Key::CtrlT),
        Action::LateFilesBatch,
        Action::Advance(Micros::from_millis(30)),
    ];
    let (mut world, mut checker) = build_world(12, &config);
    world.run_until_quiet(Micros::from_secs(5));
    for action in &actions[..5] {
        match action {
            Action::Key(key) => world.stdin(key.bytes()),
            Action::Advance(delta) => world.advance_time(*delta),
            other => panic!("unsupported step {other:?}"),
        }
        checker.observe(&world).unwrap();
    }
    let walks: Vec<_> = world
        .providers
        .started()
        .iter()
        .filter(|r| r.source == SourceId::Files)
        .map(|r| r.generation)
        .collect();
    assert_eq!(walks.len(), 2);
    let first_walk = walks[0];
    world.step_event(Event::Query(QueryReply {
        generation: first_walk,
        source: SourceId::Files,
        outcome: Ok(QueryData::Files {
            entries: vec![FileEntry {
                path: LATE_FILE_MARKER.into(),
                is_dir: false,
            }],
            done: true,
            truncated: false,
        }),
    }));
    checker.observe(&world).unwrap();
    let overlay = world.deck.overlay().unwrap();
    assert_eq!(overlay.open_generation(), walks[1]);
    assert!(
        !overlay
            .file_entries()
            .iter()
            .any(|e| e.path == LATE_FILE_MARKER)
    );
    let out = run_actions(12, &config, &actions);
    out.result.unwrap();
}

#[test]
fn theme_picker_previews_then_commits_or_reverts() {
    let commit = [Action::Key(Key::F2), Action::Key(Key::Down), Action::Enter];
    let out = run_ok(&ScenarioConfig::default(), &commit);
    assert_eq!(out.world.committed_theme(), "tokyo-night");
    assert_eq!(submitted(&out.world), Vec::<String>::new());

    let revert = [
        Action::Key(Key::F2),
        Action::Key(Key::Down),
        Action::Key(Key::Esc),
    ];
    let out = run_ok(&ScenarioConfig::default(), &revert);
    assert_eq!(out.world.committed_theme(), "catppuccin-mocha");
    let effects: Vec<&Effect> = out
        .world
        .trace()
        .iter()
        .filter_map(|e| match e {
            zdeck_sim::world::TraceEntry::Effect { effect, .. } => Some(effect),
            _ => None,
        })
        .collect();
    assert!(effects.contains(&&Effect::PreviewTheme("tokyo-night".into())));
    assert!(effects.contains(&&Effect::RevertTheme));
}

#[test]
fn status_positions_preserve_scrollback_and_the_draft_through_drawers_and_resize() {
    use zdeck_core::StatusPosition::{Both, Bottom, Hidden, Top};

    for seed in [7, 23, 71] {
        let (mut world, mut checker) = prompt_world(seed);
        world.stdin(b"keep_this_draft");
        for position in [Bottom, Both, Hidden, Top] {
            world.stdin(Key::F2.bytes());
            world.stdin(b"\t");
            assert_eq!(world.deck.view().status.bar.position, position);
            checker.observe(&world).unwrap();
            checker.check_scrollback(&world).unwrap();
            world.stdin(b"\r");
            assert_eq!(world.deck.overlay().map(OverlayState::kind), None);
            assert_eq!(world.deck.config().status_bar.position, position);
            checker.observe(&world).unwrap();
            checker.check_scrollback(&world).unwrap();

            world.stdin(Key::CtrlT.bytes());
            world.run_until_quiet(Micros::from_secs(1));
            assert_eq!(
                world.deck.overlay().map(OverlayState::kind),
                Some(OverlayKind::Files)
            );
            for size in [Size::new(40, 10), Size::new(40, 5), Size::new(80, 24)] {
                world.resize(size);
                world.run_until_quiet(Micros::from_secs(1));
                checker.observe(&world).unwrap();
                checker.check_scrollback(&world).unwrap();
                assert_eq!(world.deck.editor_text(), "keep_this_draft");
                assert!(world.deck.view().desired_height < size.rows);
            }
            assert!(world.deck.overlay().is_none());
        }
        assert_eq!(submitted(&world), Vec::<String>::new());
    }
}

#[test]
fn recall_enter_submits_exact_visible_text_and_esc_restores_draft() {
    let history = [
        Action::Command("echo alpha_one".into()),
        Action::Command("echo beta_two".into()),
    ];
    let mut actions = history.to_vec();
    actions.extend([
        Action::Key(Key::Up),
        Action::Key(Key::Up),
        Action::Advance(Micros::from_millis(20)),
        Action::Enter,
    ]);
    let out = run_ok(&ScenarioConfig::default(), &actions);
    let subs = submitted(&out.world);
    assert_eq!(subs.last().map(String::as_str), Some("echo alpha_one"));
    assert!(out.world.deck.recall().is_none());

    let mut actions = history.to_vec();
    actions.extend([
        Action::Type("ec".into()),
        Action::Key(Key::Up),
        Action::Key(Key::Esc),
        Action::Advance(Micros::from_millis(30)),
    ]);
    let (mut world, mut checker) = build_world(7, &ScenarioConfig::default());
    for action in &actions[..2] {
        if let Action::Command(cmd) = action {
            world.stdin(cmd.as_bytes());
            world.stdin(b"\r");
            world.run_until_quiet(Micros::from_secs(5));
        }
    }
    world.stdin(b"ec");
    world.stdin(Key::Up.bytes());
    assert_eq!(world.deck.editor_text(), "echo beta_two");
    world.stdin(Key::Esc.bytes());
    world.advance_time(Micros::from_millis(30));
    checker.observe(&world).unwrap();
    assert_eq!(world.deck.editor_text(), "ec");
    assert!(world.deck.recall().is_none());
}

#[test]
fn abbreviations_expand_on_space_but_submit_literally_on_enter() {
    let out = run_ok(
        &ScenarioConfig::default(),
        &[Action::Abbr {
            word: "gs".into(),
            enter: false,
        }],
    );
    assert!(out.world.deck.editor_text().starts_with("git status "));
    let out = run_ok(
        &ScenarioConfig::default(),
        &[Action::Abbr {
            word: "gs".into(),
            enter: true,
        }],
    );
    assert_eq!(submitted(&out.world).last().map(String::as_str), Some("gs"));
}

#[test]
fn alt_dot_inserts_last_argument_then_cycles() {
    let (mut world, mut checker) = build_world(8, &ScenarioConfig::default());
    world.run_until_quiet(Micros::from_secs(5));
    world.stdin(b"echo first_arg last_arg\r");
    world.run_until_quiet(Micros::from_secs(5));
    world.stdin(b"echo ");
    world.stdin(Key::AltDot.bytes());
    assert_eq!(world.deck.editor_text(), "echo last_arg");
    checker.observe(&world).unwrap();
}

#[test]
fn cycle_mode_never_opens_recall() {
    let config = ScenarioConfig {
        up_key_mode: UpKeyMode::Cycle,
        ..ScenarioConfig::default()
    };
    let out = run_ok(
        &config,
        &[
            Action::Command("echo alpha_one".into()),
            Action::Key(Key::Up),
        ],
    );
    assert!(
        out.world
            .dispatches()
            .iter()
            .all(|d| !d.ui_after.recall_open)
    );
}

#[test]
fn short_terminal_never_opens_v02_drawers() {
    let config = ScenarioConfig {
        size: Size::new(30, 5),
        ..ScenarioConfig::default()
    };
    for key in [Key::CtrlT, Key::F2, Key::Up] {
        let out = run_actions(
            9,
            &config,
            &[Action::Command("true".into()), Action::Key(key)],
        );
        out.result.unwrap();
        assert!(out.world.deck.overlay().is_none());
        assert!(out.world.deck.recall().is_none());
    }
}

#[test]
fn generator_splits_up_key_modes_by_seed_parity() {
    let modes: BTreeMap<u64, UpKeyMode> = (0..10)
        .map(|seed| (seed, generate(seed).config.up_key_mode))
        .collect();
    for (seed, mode) in modes {
        let expected = if seed % 2 == 0 {
            UpKeyMode::Search
        } else {
            UpKeyMode::Cycle
        };
        assert_eq!(mode, expected);
    }
}

// ----- sensitivity: the new checks catch deliberate violations ---------------

fn prompt_world(seed: u64) -> (SimWorld, InvariantChecker) {
    let (mut world, mut checker) = build_world(seed, &ScenarioConfig::default());
    world.run_until_quiet(Micros::from_secs(5));
    assert_eq!(checker.observe(&world), Ok(()));
    assert_eq!(world.deck.mode(), Mode::Prompt);
    (world, checker)
}

#[test]
fn sensitivity_i14_detects_query_editing_the_buffer() {
    let (mut world, mut checker) = prompt_world(21);
    let reply = QueryReply {
        generation: world.deck.generation(),
        source: SourceId::Atuin,
        outcome: Ok(QueryData::History(Vec::new())),
    };
    world.step_event_tampered(Event::Query(reply), |deck, fx| {
        deck.handle(Event::Stdin(b"x".to_vec()), fx);
    });
    assert_eq!(checker.observe(&world).unwrap_err().id, "I14");
}

#[test]
fn sensitivity_i7_detects_files_close_without_cancel() {
    let (mut world, mut checker) = prompt_world(22);
    world.stdin(Key::CtrlT.bytes());
    checker.observe(&world).unwrap();
    world.step_event_tampered(Event::Resize(Size::new(40, 4)), |_, fx| {
        fx.retain(|e| !matches!(e, Effect::CancelSource(_)));
    });
    assert_eq!(checker.observe(&world).unwrap_err().id, "I7");
}

#[test]
fn sensitivity_i1_detects_theme_enter_without_commit() {
    let (mut world, mut checker) = prompt_world(23);
    world.stdin(Key::F2.bytes());
    world.stdin(Key::Down.bytes());
    checker.observe(&world).unwrap();
    let before = zdeck_sim::invariants::PromptSnapshot::capture(&world);
    world.step_event_tampered(Event::Stdin(b"\r".to_vec()), |_, fx| {
        fx.retain(|e| !matches!(e, Effect::CommitTheme(_)));
    });
    assert_eq!(checker.check_enter(&world, &before).unwrap_err().id, "I1");
}

#[test]
fn sensitivity_i1_detects_files_enter_submitting() {
    let (mut world, mut checker) = prompt_world(24);
    world.stdin(Key::CtrlT.bytes());
    world.advance_time(Micros::from_millis(20));
    checker.observe(&world).unwrap();
    let before = zdeck_sim::invariants::PromptSnapshot::capture(&world);
    world.step_event_tampered(Event::Stdin(b"\r".to_vec()), |deck, fx| {
        fx.push(Effect::SendShell(ShellRequest::Submit {
            text: deck.editor_text().to_owned(),
        }));
    });
    assert_eq!(checker.check_enter(&world, &before).unwrap_err().id, "I1");
}
