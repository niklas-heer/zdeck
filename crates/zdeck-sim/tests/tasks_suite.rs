//! Task picker (`Alt-T` / `F3`) and output action (`Ctrl-E` in `Alt-O`)
//! simulation coverage: typeahead before the delayed scan, stale scans after
//! dismissal and reopen, Enter as one undoable edit that never submits, Esc
//! keeping the draft, and editor commands prepared from output locations.
//!
//! The campaign uses [`generate_tasks`], so the main 2,000-seed campaign keeps
//! its workloads and runtime.

use std::panic::{AssertUnwindSafe, catch_unwind};

use zdeck_core::{
    DeckConfig, DrawerView, Effect, Event, Generation, Micros, Mode, OverlayKind, OverlayView,
    ProjectTask, QueryData, QueryError, QueryKind, QueryReply, ShellRequest, SourceId, TimerId,
};
use zdeck_sim::invariants::{InvariantChecker, PromptSnapshot, check_determinism, dispatch_event};
use zdeck_sim::scenarios::{
    Key, PROJECT_TASKS, ScenarioConfig, build_world_with, generate_tasks, run_actions,
    v02_deck_config,
};
use zdeck_sim::world::{SimWorld, TraceEntry};

const DRAFT: &str = "echo draft";
const MARKER: &str = "mise run STALE_MARKER";

/// One world at an idle prompt plus its streaming checker.
struct Sim {
    world: SimWorld,
    checker: InvariantChecker,
}

impl Sim {
    fn new(seed: u64) -> Self {
        Self::with(seed, |_| {})
    }

    fn with(seed: u64, tweak: impl FnOnce(&mut DeckConfig)) -> Self {
        let config = ScenarioConfig::default();
        let mut deck_config = v02_deck_config(seed, &config);
        tweak(&mut deck_config);
        let (world, checker) = build_world_with(seed, &config, deck_config);
        let mut sim = Self { world, checker };
        sim.quiet();
        assert_eq!(sim.world.deck.mode(), Mode::Prompt);
        sim
    }

    fn ok(&mut self) {
        assert_eq!(self.checker.observe(&self.world), Ok(()));
    }

    fn key(&mut self, key: Key) {
        self.world.stdin(key.bytes());
        self.ok();
    }

    /// Presses a lone Esc and lets the disambiguation timer fire.
    fn esc(&mut self) {
        self.key(Key::Esc);
        if let Some(at) = self.world.timers.deadline(TimerId::ESC_DISAMBIGUATE) {
            self.advance(Micros(at.0.saturating_sub(self.world.now().0)));
        }
    }

    fn type_text(&mut self, text: &str) {
        self.world.stdin_chunked(text.as_bytes());
        self.ok();
    }

    fn advance(&mut self, delta: Micros) {
        self.world.advance_time(delta);
        self.ok();
    }

    fn quiet(&mut self) {
        self.world.run_until_quiet(Micros::from_secs(5));
        self.ok();
    }

    /// Presses Enter and audits it with I1/I2/I15.
    fn enter(&mut self) {
        self.ok();
        let before = PromptSnapshot::capture(&self.world);
        self.world.stdin(b"\r");
        assert_eq!(self.checker.check_enter(&self.world, &before), Ok(()));
        self.ok();
    }

    /// Presses Ctrl-E and audits it with I15.
    fn ctrl_e(&mut self) {
        self.ok();
        let before = PromptSnapshot::capture(&self.world);
        self.world.stdin(Key::CtrlE.bytes());
        assert_eq!(
            self.checker.check_output_prepare(&self.world, &before),
            Ok(())
        );
        self.ok();
    }

    /// Runs `command` to completion from an empty prompt.
    fn run(&mut self, command: &str) {
        self.type_text(command);
        self.enter();
        self.quiet();
        assert_eq!(self.world.deck.mode(), Mode::Prompt);
    }

    fn editor(&self) -> &str {
        self.world.deck.editor_text()
    }

    fn overlay_kind(&self) -> Option<OverlayKind> {
        self.world
            .deck
            .overlay()
            .map(zdeck_core::overlay::OverlayState::kind)
    }

    const fn overlay_view(&self) -> Option<&OverlayView> {
        match &self.world.deck.view().drawer {
            DrawerView::Overlay(view) => Some(view),
            _ => None,
        }
    }

    fn rows(&self) -> Vec<String> {
        self.overlay_view()
            .map(|view| view.rows.iter().map(|row| row.primary.clone()).collect())
            .unwrap_or_default()
    }

    /// Every `ProjectTasks` scan started so far: generation, source, and cwd.
    fn scans(&self) -> Vec<(Generation, SourceId, String)> {
        self.world
            .providers
            .started()
            .iter()
            .filter_map(|request| match &request.kind {
                QueryKind::ProjectTasks { cwd } => {
                    Some((request.generation, request.source, cwd.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn submits(&self) -> Vec<String> {
        self.world
            .trace()
            .iter()
            .filter_map(|entry| match entry {
                TraceEntry::Effect {
                    effect: Effect::SendShell(ShellRequest::Submit { text }),
                    ..
                } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn deliver_tasks(&mut self, generation: Generation, commands: &[&str]) {
        let entries = commands
            .iter()
            .map(|command| ProjectTask {
                workspace: None,
                preview: None,
                command: (*command).to_owned(),
                description: None,
            })
            .collect();
        self.world.step_event(Event::Query(QueryReply {
            generation,
            source: SourceId::Plugin,
            outcome: Ok(QueryData::ProjectTasks {
                entries,
                truncated: false,
            }),
        }));
        self.ok();
    }

    /// Opens the task picker and waits for its scan.
    fn open_loaded_tasks(&mut self) {
        self.key(Key::AltT);
        self.advance(Micros::from_millis(40));
        assert_eq!(self.overlay_kind(), Some(OverlayKind::Tasks));
        assert!(!self.rows().is_empty(), "scan never reached the picker");
    }
}

// ----- opening ----------------------------------------------------------------

#[test]
fn alt_t_and_both_f3_forms_open_one_scan_for_the_shell_cwd() {
    for (seed, key) in [(1, Key::AltT), (2, Key::F3), (3, Key::F3Csi)] {
        let mut sim = Sim::new(seed);
        sim.run("cd /tmp");
        sim.key(key);
        assert_eq!(sim.overlay_kind(), Some(OverlayKind::Tasks), "{key:?}");
        let scans = sim.scans();
        assert_eq!(scans.len(), 1, "{key:?}: {scans:?}");
        assert!(
            scans
                .iter()
                .all(|(_, source, cwd)| *source == SourceId::Plugin && cwd == "/tmp"),
            "{key:?}: {scans:?}"
        );
        // Filtering is local: typing never rescans the project.
        sim.type_text("test");
        sim.advance(Micros::from_millis(40));
        sim.key(Key::Backspace);
        assert_eq!(sim.scans().len(), 1, "{key:?} rescanned while filtering");
        sim.esc();
        assert_eq!(sim.overlay_kind(), None);
        assert!(sim.submits().len() == 1, "only `cd /tmp` was submitted");
    }
}

#[test]
fn disabled_task_picker_never_scans_or_edits_the_draft() {
    let mut sim = Sim::with(4, |config| config.task_picker_enabled = false);
    sim.type_text(DRAFT);
    sim.key(Key::AltT);
    sim.advance(Micros::from_millis(40));
    assert!(sim.scans().is_empty(), "{:?}", sim.scans());
    assert_eq!(sim.editor(), DRAFT);
    if sim.overlay_kind() == Some(OverlayKind::Tasks) {
        sim.enter();
        assert_eq!(sim.editor(), DRAFT);
        sim.esc();
    }
    assert_eq!(sim.editor(), DRAFT);
    assert!(sim.submits().is_empty(), "{:?}", sim.submits());
}

// ----- typeahead and filtering -------------------------------------------------

#[test]
fn typeahead_filters_rows_before_the_delayed_scan_arrives() {
    for seed in 0..8 {
        let mut sim = Sim::new(seed);
        sim.key(Key::AltT);
        sim.type_text("lint");
        let view = sim.overlay_view().expect("picker drawer");
        assert!(view.loading, "seed {seed}: scan answered before typeahead");
        assert_eq!(view.query, "lint", "seed {seed}");
        assert!(view.rows.is_empty(), "seed {seed}: {:?}", view.rows);
        sim.advance(Micros::from_millis(40));
        let view = sim.overlay_view().expect("picker drawer");
        assert!(!view.loading, "seed {seed}");
        assert_eq!(view.query, "lint", "seed {seed}: scan reset the filter");
        assert_eq!(
            sim.rows().first().map(String::as_str),
            Some("mise run lint"),
            "seed {seed}"
        );
        sim.enter();
        assert_eq!(sim.editor(), "mise run lint", "seed {seed}");
        assert!(sim.submits().is_empty(), "seed {seed}: {:?}", sim.submits());
    }
}

#[test]
fn descriptions_are_searchable_and_quoted_commands_survive() {
    let mut sim = Sim::new(5);
    sim.key(Key::AltT);
    sim.type_text("playwright");
    sim.advance(Micros::from_millis(40));
    assert_eq!(
        sim.rows().first().map(String::as_str),
        Some("npm run 'test:ui'")
    );
    sim.enter();
    assert_eq!(sim.editor(), "npm run 'test:ui'");
    assert_eq!(sim.submits(), Vec::<String>::new());
}

#[test]
fn truncated_and_failed_scans_are_reported_without_touching_the_draft() {
    let mut sim = Sim::new(6);
    sim.world.providers.tasks_truncated = true;
    sim.open_loaded_tasks();
    assert!(sim.overlay_view().is_some_and(|view| view.truncated));
    sim.esc();

    for outcome in [
        Err(QueryError::Timeout),
        Err(QueryError::Unavailable),
        Ok(QueryData::ProjectTasks {
            entries: Vec::new(),
            truncated: false,
        }),
    ] {
        let mut sim = Sim::new(7);
        sim.world
            .providers
            .set_reply(SourceId::Plugin, outcome.clone());
        sim.type_text(DRAFT);
        sim.key(Key::AltT);
        sim.advance(Micros::from_millis(40));
        let view = sim.overlay_view().expect("picker drawer");
        assert!(!view.loading, "{outcome:?} left the picker loading");
        assert!(view.rows.is_empty(), "{outcome:?}");
        assert!(view.empty_hint.is_some(), "{outcome:?} shows no hint");
        sim.enter();
        assert_eq!(sim.editor(), DRAFT, "{outcome:?}");
        sim.esc();
        assert_eq!(sim.overlay_kind(), None);
        assert_eq!(sim.editor(), DRAFT, "{outcome:?}");
        assert!(sim.submits().is_empty(), "{outcome:?}: {:?}", sim.submits());
    }
}

// ----- accept, undo, dismiss ------------------------------------------------------

#[test]
fn enter_replaces_the_draft_as_one_undoable_edit_and_never_submits() {
    for seed in 0..6 {
        let mut sim = Sim::new(seed);
        sim.type_text(DRAFT);
        sim.open_loaded_tasks();
        sim.key(Key::Down);
        let expected = PromptSnapshot::capture(&sim.world)
            .overlay_replacement
            .expect("a selected task");
        assert!(
            PROJECT_TASKS
                .iter()
                .any(|(command, _)| *command == expected),
            "{expected:?}"
        );
        let commands_before = sim.world.zsh.commands_run().len();
        sim.enter();
        assert_eq!(sim.overlay_kind(), None, "seed {seed}");
        assert_eq!(sim.editor(), expected, "seed {seed}");
        assert_eq!(sim.world.deck.mode(), Mode::Prompt, "seed {seed}");
        sim.quiet();
        assert!(sim.submits().is_empty(), "seed {seed}: {:?}", sim.submits());
        assert_eq!(sim.world.zsh.commands_run().len(), commands_before);

        sim.key(Key::Undo);
        assert_eq!(
            sim.editor(),
            DRAFT,
            "seed {seed}: one undo must restore the draft"
        );
        sim.key(Key::Redo);
        assert_eq!(
            sim.editor(),
            expected,
            "seed {seed}: redo must reinstall the task"
        );

        // Only a second, explicit Enter runs the reviewed command.
        sim.enter();
        assert_eq!(sim.submits(), vec![expected], "seed {seed}");
    }
}

#[test]
fn early_enter_keeps_the_pending_picker_and_the_draft() {
    let mut sim = Sim::new(8);
    sim.type_text(DRAFT);
    sim.key(Key::AltT);
    sim.enter();
    assert_eq!(sim.overlay_kind(), Some(OverlayKind::Tasks));
    assert_eq!(sim.editor(), DRAFT);
    sim.advance(Micros::from_millis(40));
    assert!(
        !sim.rows().is_empty(),
        "the scan still lands after an early Enter"
    );
    sim.esc();
    assert_eq!(sim.editor(), DRAFT);
    assert_eq!(sim.submits(), Vec::<String>::new());
}

#[test]
fn esc_and_ctrl_c_keep_the_draft() {
    for seed in 0..6 {
        for ctrl_c in [false, true] {
            let mut sim = Sim::new(seed);
            sim.type_text(DRAFT);
            sim.open_loaded_tasks();
            sim.type_text("te");
            sim.key(Key::Down);
            if ctrl_c {
                sim.key(Key::CtrlC);
            } else {
                sim.esc();
            }
            assert_eq!(sim.overlay_kind(), None, "seed {seed} ctrl_c {ctrl_c}");
            assert_eq!(sim.editor(), DRAFT, "seed {seed} ctrl_c {ctrl_c}");
            assert!(sim.submits().is_empty(), "seed {seed}: {:?}", sim.submits());
        }
    }
}

// ----- stale scans ----------------------------------------------------------------

#[test]
fn stale_scan_after_dismiss_and_reopen_never_reaches_the_picker() {
    for seed in 0..6 {
        let mut sim = Sim::new(seed);
        sim.world.providers.tasks_latency = Micros::from_millis(30);
        sim.key(Key::AltT);
        sim.advance(Micros::from_millis(1));
        sim.esc();
        sim.key(Key::AltT);
        let scans = sim.scans();
        assert_eq!(
            scans.len(),
            2,
            "seed {seed}: reopening must rescan: {scans:?}"
        );
        let (first, second) = (scans[0].0, scans[1].0);
        assert_ne!(first, second, "seed {seed}");

        // The first scan answers while the reopened picker still loads.
        sim.deliver_tasks(first, &[MARKER]);
        assert!(
            !sim.rows().iter().any(|row| row == MARKER),
            "seed {seed}: stale scan reached the reopened picker: {:?}",
            sim.rows()
        );
        assert!(
            sim.overlay_view().is_some_and(|view| view.loading),
            "seed {seed}: stale scan ended loading"
        );

        sim.advance(Micros::from_millis(60));
        let rows = sim.rows();
        assert!(
            rows.iter().any(|row| row == "mise run test"),
            "seed {seed}: {rows:?}"
        );
        assert!(
            !rows.iter().any(|row| row == MARKER),
            "seed {seed}: {rows:?}"
        );

        // A late reply after dismissal never reopens the picker or edits the draft.
        sim.esc();
        sim.deliver_tasks(second, &[MARKER]);
        assert_eq!(sim.overlay_kind(), None, "seed {seed}");
        assert_eq!(sim.editor(), "", "seed {seed}");
    }
}

#[test]
fn late_scan_after_accept_never_edits_the_accepted_command() {
    let mut sim = Sim::new(9);
    sim.open_loaded_tasks();
    let (generation, _, _) = sim.scans()[0].clone();
    sim.enter();
    let accepted = sim.editor().to_owned();
    assert_ne!(accepted, "");
    sim.deliver_tasks(generation, &[MARKER]);
    assert_eq!(sim.editor(), accepted);
    assert_eq!(sim.overlay_kind(), None);
}

// ----- output actions -------------------------------------------------------------

fn failed_build(seed: u64) -> Sim {
    let mut sim = Sim::new(seed);
    sim.run("compile-fail");
    sim.key(Key::AltO);
    assert_eq!(sim.overlay_kind(), Some(OverlayKind::Output));
    sim
}

#[test]
fn ctrl_e_on_a_failed_build_location_prepares_an_editor_command() {
    for seed in 0..6 {
        let mut sim = failed_build(seed);
        let location = PromptSnapshot::capture(&sim.world).output_location;
        assert_eq!(
            location.as_deref(),
            Some("src/main.rs:42:7"),
            "seed {seed}: a failed build focuses its first location"
        );
        let commands_before = sim.world.zsh.commands_run().len();
        let submits_before = sim.submits();
        sim.ctrl_e();
        let editor = sim.editor().to_owned();
        assert_eq!(sim.overlay_kind(), None, "seed {seed}");
        assert!(editor.contains("vim"), "seed {seed}: {editor:?}");
        assert!(editor.contains("src/main.rs"), "seed {seed}: {editor:?}");
        assert!(editor.contains("42"), "seed {seed}: {editor:?}");
        sim.quiet();
        assert_eq!(sim.world.deck.mode(), Mode::Prompt);
        assert_eq!(
            sim.submits(),
            submits_before,
            "seed {seed}: Ctrl-E submitted"
        );
        assert_eq!(sim.world.zsh.commands_run().len(), commands_before);
    }
}

#[test]
fn enter_on_a_location_still_inserts_the_token() {
    let mut sim = Sim::new(10);
    sim.run("compile-fail");
    sim.type_text("echo ");
    sim.key(Key::AltO);
    let submits_before = sim.submits();
    sim.enter();
    assert_eq!(sim.overlay_kind(), None);
    assert_eq!(sim.editor(), "echo src/main.rs:42:7 ");
    assert_eq!(sim.submits(), submits_before);
}

#[test]
fn ctrl_e_with_marked_rows_keeps_the_draft() {
    let mut sim = Sim::new(11);
    sim.run("compile-fail");
    sim.type_text("ls");
    sim.key(Key::AltO);
    sim.key(Key::Tab);
    assert!(
        sim.world
            .deck
            .overlay()
            .is_some_and(|o| !o.marked().is_empty())
    );
    let submits_before = sim.submits();
    sim.ctrl_e();
    assert_eq!(sim.editor(), "ls");
    assert_eq!(sim.submits(), submits_before);
}

#[test]
fn ctrl_e_on_other_tokens_never_submits() {
    for filter in ["dead", "https", "guide"] {
        let mut sim = failed_build(12);
        sim.type_text(filter);
        let submits_before = sim.submits();
        sim.ctrl_e();
        assert_eq!(sim.submits(), submits_before, "{filter}");
        if filter == "guide" {
            let editor = sim.editor();
            assert!(
                editor.contains("docs/guide.md") && editor.contains('3'),
                "{editor:?}"
            );
        }
    }
}

#[test]
fn unlisted_output_editor_never_reaches_the_command_line() {
    let mut sim = Sim::with(13, |config| {
        config.output_editor = String::from("vim; rm -rf ~");
    });
    sim.run("compile-fail");
    sim.key(Key::AltO);
    let submits_before = sim.submits();
    sim.ctrl_e();
    let editor = sim.editor();
    assert!(
        !editor.contains("rm") && !editor.contains(';'),
        "config text reached the command line: {editor:?}"
    );
    assert_eq!(sim.submits(), submits_before);
}

#[test]
fn ctrl_e_at_the_prompt_keeps_line_editing() {
    let mut sim = Sim::new(14);
    sim.type_text("echo hi");
    sim.key(Key::Left);
    sim.key(Key::Left);
    sim.key(Key::CtrlE);
    assert_eq!(sim.overlay_kind(), None);
    assert_eq!(sim.editor(), "echo hi");
    sim.type_text("!");
    assert_eq!(
        sim.editor(),
        "echo hi!",
        "Ctrl-E no longer moves to the line end"
    );
    assert_eq!(sim.submits(), Vec::<String>::new());
}

// ----- sensitivity: the new checks catch deliberate violations -----------------------

#[test]
fn sensitivity_i15_detects_task_enter_submitting() {
    let mut sim = Sim::new(30);
    sim.open_loaded_tasks();
    let before = PromptSnapshot::capture(&sim.world);
    sim.world
        .step_event_tampered(Event::Stdin(b"\r".to_vec()), |deck, fx| {
            fx.push(Effect::SendShell(ShellRequest::Submit {
                text: deck.editor_text().to_owned(),
            }));
        });
    assert_eq!(
        sim.checker.check_enter(&sim.world, &before).unwrap_err().id,
        "I15"
    );
}

#[test]
fn sensitivity_i15_detects_dismissal_editing_the_draft() {
    let mut sim = Sim::new(31);
    sim.type_text(DRAFT);
    sim.open_loaded_tasks();
    sim.key(Key::Esc);
    sim.world
        .step_event_tampered(Event::Timer(TimerId::ESC_DISAMBIGUATE), |deck, fx| {
            deck.handle(Event::Stdin(b"x".to_vec()), fx);
        });
    assert_eq!(sim.checker.observe(&sim.world).unwrap_err().id, "I15");
}

#[test]
fn sensitivity_i7_detects_stale_scan_changing_rows() {
    let mut sim = Sim::new(32);
    sim.key(Key::AltT);
    sim.esc();
    sim.open_loaded_tasks();
    let stale = sim.scans()[0].0;
    let reply = QueryReply {
        generation: stale,
        source: SourceId::Plugin,
        outcome: Ok(QueryData::ProjectTasks {
            entries: Vec::new(),
            truncated: false,
        }),
    };
    sim.world
        .step_event_tampered(Event::Query(reply), |deck, fx| {
            deck.handle(Event::Stdin(b"lint".to_vec()), fx);
        });
    assert_eq!(sim.checker.observe(&sim.world).unwrap_err().id, "I7");
}

#[test]
fn sensitivity_i15_detects_ctrl_e_submitting_and_missing_location() {
    let mut sim = failed_build(33);
    let before = PromptSnapshot::capture(&sim.world);
    sim.world
        .step_event_tampered(Event::Stdin(Key::CtrlE.bytes().to_vec()), |deck, fx| {
            fx.push(Effect::SendShell(ShellRequest::Submit {
                text: deck.editor_text().to_owned(),
            }));
        });
    assert_eq!(
        sim.checker
            .check_output_prepare(&sim.world, &before)
            .unwrap_err()
            .id,
        "I15"
    );

    let mut sim = failed_build(34);
    let before = PromptSnapshot::capture(&sim.world);
    // Swallow Ctrl-E entirely: the location must still produce a command.
    sim.world
        .step_event_tampered(Event::Stdin(Vec::new()), |_, fx| fx.clear());
    assert_eq!(
        sim.checker
            .check_output_prepare(&sim.world, &before)
            .unwrap_err()
            .id,
        "I15"
    );
}

#[test]
fn sensitivity_i15_detects_multi_step_undo() {
    let sim = Sim::new(35);
    let mut checker = sim.checker.clone();
    assert_eq!(
        checker
            .check_task_undo(&sim.world, DRAFT, "mise run test", "", "mise run test")
            .unwrap_err()
            .id,
        "I15"
    );
}

// ----- seeded campaign --------------------------------------------------------------

const CAMPAIGN_SEEDS: u64 = 300;
const DEEP_EVERY: u64 = 25;

/// Counts how often each task-picker and output-action path ran.
#[derive(Debug, Default)]
struct Coverage {
    pickers_opened: u64,
    typeahead_before_scan: u64,
    scans_applied: u64,
    stale_scans_ignored: u64,
    tasks_accepted: u64,
    tasks_dismissed: u64,
    output_prepared: u64,
    output_inserted: u64,
}

impl Coverage {
    const fn merge(&mut self, other: &Self) {
        self.pickers_opened = self.pickers_opened.saturating_add(other.pickers_opened);
        self.typeahead_before_scan = self
            .typeahead_before_scan
            .saturating_add(other.typeahead_before_scan);
        self.scans_applied = self.scans_applied.saturating_add(other.scans_applied);
        self.stale_scans_ignored = self
            .stale_scans_ignored
            .saturating_add(other.stale_scans_ignored);
        self.tasks_accepted = self.tasks_accepted.saturating_add(other.tasks_accepted);
        self.tasks_dismissed = self.tasks_dismissed.saturating_add(other.tasks_dismissed);
        self.output_prepared = self.output_prepared.saturating_add(other.output_prepared);
        self.output_inserted = self.output_inserted.saturating_add(other.output_inserted);
    }

    fn absorb(&mut self, world: &SimWorld) {
        for record in world.dispatches() {
            let (before, after) = (&record.ui_before, &record.ui_after);
            let tasks_before = before.overlay == Some(OverlayKind::Tasks);
            let tasks_after = after.overlay == Some(OverlayKind::Tasks);
            if !tasks_before && tasks_after {
                self.pickers_opened = self.pickers_opened.saturating_add(1);
            }
            match dispatch_event(world, record) {
                Some(Event::Query(reply))
                    if matches!(reply.outcome, Ok(QueryData::ProjectTasks { .. })) =>
                {
                    if tasks_before && record.tasks_scan_before == Some(reply.generation) {
                        self.scans_applied = self.scans_applied.saturating_add(1);
                    } else {
                        self.stale_scans_ignored = self.stale_scans_ignored.saturating_add(1);
                    }
                }
                Some(Event::Stdin(bytes)) => {
                    let printable = bytes.iter().all(u8::is_ascii_graphic);
                    if tasks_before && before.task_rows.is_empty() && printable {
                        self.typeahead_before_scan = self.typeahead_before_scan.saturating_add(1);
                    }
                    let closed = |kind| before.overlay == Some(kind) && after.overlay.is_none();
                    let edited = before.editor != after.editor;
                    if closed(OverlayKind::Tasks) {
                        if edited {
                            self.tasks_accepted = self.tasks_accepted.saturating_add(1);
                        } else {
                            self.tasks_dismissed = self.tasks_dismissed.saturating_add(1);
                        }
                    }
                    if closed(OverlayKind::Output) && edited {
                        if bytes.as_slice() == Key::CtrlE.bytes() {
                            self.output_prepared = self.output_prepared.saturating_add(1);
                        } else {
                            self.output_inserted = self.output_inserted.saturating_add(1);
                        }
                    }
                }
                Some(Event::Timer(_)) if tasks_before && !tasks_after => {
                    self.tasks_dismissed = self.tasks_dismissed.saturating_add(1);
                }
                _ => {}
            }
        }
    }
}

/// Runs one campaign seed: invariants, then (sampled) I3 scrollback and I13 replay.
fn run_campaign_seed(seed: u64) -> Result<Coverage, String> {
    let mut scenario = generate_tasks(seed);
    let deep = seed.is_multiple_of(DEEP_EVERY);
    scenario.config.check_scrollback = deep;
    let run = catch_unwind(AssertUnwindSafe(|| {
        let out = run_actions(seed, &scenario.config, &scenario.actions);
        out.result.clone().map_err(|v| v.to_string())?;
        if deep {
            let again = run_actions(seed, &scenario.config, &scenario.actions);
            check_determinism(&out.world, &again.world).map_err(|v| v.to_string())?;
        }
        let mut coverage = Coverage::default();
        coverage.absorb(&out.world);
        Ok(coverage)
    }));
    run.unwrap_or_else(|_| Err(String::from("I12: panic")))
}

#[test]
fn seeded_task_and_output_workloads_hold_every_invariant() {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(1, 4));
    let results: Vec<(u64, Result<Coverage, String>)> = std::thread::scope(|scope| {
        #[allow(clippy::needless_collect)] // spawn every lane before joining any
        let handles: Vec<_> = (0..threads)
            .map(|lane| {
                scope.spawn(move || {
                    (u64::try_from(lane).unwrap()..CAMPAIGN_SEEDS)
                        .step_by(threads)
                        .map(|seed| (seed, run_campaign_seed(seed)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    assert_eq!(results.len(), usize::try_from(CAMPAIGN_SEEDS).unwrap());
    let mut coverage = Coverage::default();
    let mut failures = Vec::new();
    for (seed, result) in results {
        match result {
            Ok(seed_coverage) => coverage.merge(&seed_coverage),
            Err(violation) => failures.push(format!("seed {seed}: {violation}")),
        }
    }
    failures.sort();
    println!("{coverage:#?}");
    assert!(
        failures.is_empty(),
        "{} of {CAMPAIGN_SEEDS} seeds failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    let floors = [
        ("pickers_opened", coverage.pickers_opened, 200),
        ("typeahead_before_scan", coverage.typeahead_before_scan, 100),
        ("scans_applied", coverage.scans_applied, 100),
        ("stale_scans_ignored", coverage.stale_scans_ignored, 100),
        ("tasks_accepted", coverage.tasks_accepted, 40),
        ("tasks_dismissed", coverage.tasks_dismissed, 60),
        ("output_prepared", coverage.output_prepared, 30),
        ("output_inserted", coverage.output_inserted, 20),
    ];
    for (name, count, floor) in floors {
        assert!(count >= floor, "{name}: {count} < {floor} ({coverage:#?})");
    }
}

#[test]
fn task_scenarios_leave_the_base_workload_unchanged() {
    for seed in 0..20 {
        let base = zdeck_sim::scenarios::generate(seed);
        let tasks = generate_tasks(seed);
        assert_eq!(base.config, tasks.config, "seed {seed}");
        assert!(tasks.actions.len() > base.actions.len(), "seed {seed}");
        // The base actions survive, in order, as a subsequence.
        let mut rest = tasks.actions.iter();
        assert!(
            base.actions.iter().all(|a| rest.any(|b| b == a)),
            "seed {seed}"
        );
    }
}

#[test]
fn member_search_stages_the_complete_command_and_undo_restores_the_draft() {
    let member = "(builtin cd -- './apps/web site' && task lint)";
    for seed in 0..8 {
        let mut sim = Sim::new(seed);
        sim.world.providers.tasks.push(ProjectTask {
            workspace: Some("catalog · apps/web site".into()),
            command: member.into(),
            description: Some("Lint the frontend".into()),
            preview: None,
        });
        sim.type_text(DRAFT);
        sim.key(Key::AltT);
        sim.type_text("catalog");
        sim.advance(Micros::from_millis(40));
        assert_eq!(sim.rows(), ["task lint"]);
        sim.enter();
        assert_eq!(sim.editor(), member);
        sim.key(Key::Undo);
        assert_eq!(sim.editor(), DRAFT);
        assert_eq!(sim.submits(), Vec::<String>::new());
    }
}

#[test]
fn action_menu_routes_to_pickers_without_submitting_or_losing_the_draft() {
    for (query, target) in [
        ("F3", OverlayKind::Tasks),
        ("settings", OverlayKind::Themes),
        ("retry", OverlayKind::History),
        ("folders", OverlayKind::Directory),
        ("Ctrl-T", OverlayKind::Files),
        ("output", OverlayKind::Output),
    ] {
        let mut sim = Sim::new(77);
        sim.run("compile-fail");
        sim.type_text("echo draft");
        sim.world.stdin_chunked(b"\x1bOS");
        sim.ok();
        assert_eq!(sim.overlay_kind(), Some(OverlayKind::Actions));
        sim.type_text(query);
        sim.enter();
        assert_eq!(sim.overlay_kind(), Some(target), "{query}");
        sim.quiet();
        sim.esc();
        assert_eq!(sim.editor(), "echo draft");
        assert_eq!(sim.submits().len(), 1);
    }
}

#[test]
fn workspace_pages_preserve_the_draft_and_scrollback_across_chunked_input() {
    for seed in 0..24 {
        let mut sim = Sim::new(seed);
        sim.run("compile-fail");
        sim.type_text(DRAFT);
        for page in [
            "ask",
            "branches",
            "extensions",
            "background jobs",
            "overview",
            "problems",
            "compare",
            "workflows",
            "saved output",
        ] {
            sim.type_text("\x1bOS");
            sim.type_text(page);
            sim.enter();
            sim.quiet();
            assert!(sim.overlay_kind().is_some(), "{seed} {page}");
            sim.esc();
            sim.quiet();
            assert_eq!(sim.editor(), DRAFT, "{seed} {page}");
            assert_eq!(sim.overlay_kind(), None);
            assert_eq!(sim.checker.check_scrollback(&sim.world), Ok(()));
        }
        sim.type_text("\x1bh");
        sim.type_text("\x1bp");
        sim.esc();
        assert_eq!(sim.editor(), DRAFT);
        sim.type_text("\x1br");
        assert_eq!(sim.editor(), "compile-fail");
        assert_eq!(sim.submits(), ["compile-fail"]);
        assert_eq!(sim.checker.check_scrollback(&sim.world), Ok(()));
    }
}

#[test]
fn selection_settles_without_moving_rows_or_reopening_a_closed_picker() {
    let mut sim = Sim::new(73);
    sim.world.deck.set_picker_transitions(true);
    sim.open_loaded_tasks();
    sim.key(Key::Down);
    let initial = sim.overlay_view().unwrap().clone();
    assert_eq!(initial.accent_steps, 2);
    for step in [1, 0] {
        sim.advance(Micros::from_millis(40));
        let current = sim.overlay_view().unwrap();
        assert_eq!(current.accent_steps, step);
        assert_eq!(current.rows, initial.rows);
    }
    assert!(sim.world.timers.deadline(TimerId::PICKER_SETTLE).is_none());
    sim.key(Key::Down);
    sim.esc();
    sim.quiet();
    assert_eq!(sim.overlay_kind(), None);
    assert_eq!(sim.checker.check_scrollback(&sim.world), Ok(()));
}

#[test]
fn f4_after_a_failure_preserves_drafts_across_fragmented_input() {
    for seed in 0..16 {
        let mut sim = Sim::new(seed);
        sim.run("compile-fail");
        sim.type_text(DRAFT);
        sim.world.stdin_chunked(b"\x1bOS\r");
        sim.quiet();
        assert_eq!(sim.overlay_kind(), Some(OverlayKind::Suggestions));
        sim.esc();
        sim.quiet();
        assert_eq!(sim.editor(), DRAFT);
        assert_eq!(sim.submits().len(), 1);
    }
}

#[test]
fn seeded_form_edits_keep_drafts_and_scrollback_and_never_submit() {
    for seed in 0..48 {
        let mut sim = Sim::new(seed);
        sim.run("compile-fail");
        sim.type_text("tar -c");
        sim.type_text("\x1bx");
        sim.type_text("backup");
        sim.type_text("\r");
        sim.type_text("my archive");
        sim.type_text("\t");
        sim.type_text("source");
        sim.quiet();
        assert_eq!(sim.editor(), "tar -c", "seed {seed}");
        assert_eq!(sim.rows(), ["tar -czf 'my archive' source"], "seed {seed}");
        if seed % 2 == 0 {
            sim.type_text("\r");
            assert_eq!(sim.editor(), "tar -czf 'my archive' source");
            sim.key(Key::Undo);
        } else {
            sim.esc();
        }
        sim.quiet();
        assert_eq!(sim.editor(), "tar -c");
        assert_eq!(sim.submits(), ["compile-fail"]);
        assert_eq!(sim.checker.check_scrollback(&sim.world), Ok(()));
    }
}
