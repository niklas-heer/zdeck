//! 2,000-seed deterministic simulation suite, targeted fault scenarios,
//! invariant-sensitivity tests, and minimizer tests.

use std::panic::{AssertUnwindSafe, catch_unwind};

use zdeck_core::{
    Candidate, CandidateKind, Effect, Event, Generation, Micros, Mode, QueryData, QueryReply,
    ShellRequest, Size, SourceId, Suffix,
};
use zdeck_sim::invariants::{
    InvariantChecker, KNOWN_BUG_CONT_RACE, KNOWN_BUG_INVISIBLE_OVERLAY, PromptSnapshot,
    check_determinism, menu_values, strip_session_markers,
};
use zdeck_sim::minimize::{minimize_steps, minimize_with_stats};
use zdeck_sim::scenarios::{
    Action, Key, Scenario, ScenarioConfig, build_world, generate, minimize_failure, resize_storm,
    run_actions, run_seed,
};
use zdeck_sim::world::SimWorld;

const SEEDS: u64 = 2_000;
/// Every Nth seed is replayed a second time to prove I13 and gets the full
/// scrollback audit (I3); both replay the whole run, so they are sampled.
const DEEP_EVERY: u64 = 20;

fn run_seed_deep(seed: u64) -> Result<(), String> {
    let mut scenario = generate(seed);
    scenario.config.check_scrollback = true;
    let a = run_actions(seed, &scenario.config, &scenario.actions);
    a.result.clone().map_err(|v| v.to_string())?;
    let b = run_actions(seed, &scenario.config, &scenario.actions);
    check_determinism(&a.world, &b.world).map_err(|v| v.to_string())
}

/// Outcome of one seed in the main suite.
enum SeedResult {
    Pass { prompt_verified: bool, checks: u64 },
    KnownBug(&'static str),
    Fail(String),
}

fn run_one(seed: u64) -> SeedResult {
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        if seed.is_multiple_of(DEEP_EVERY) {
            run_seed_deep(seed).map(|()| (true, 0))
        } else {
            let out = run_seed(seed);
            out.result
                .map(|()| (out.prompt_verified, out.checker.checks()))
                .map_err(|v| v.to_string())
        }
    }));
    match outcome {
        Ok(Ok((prompt_verified, checks))) => SeedResult::Pass {
            prompt_verified,
            checks,
        },
        // Known core bugs with ignored regression tests below: tracked and
        // printed, never silently passed, and they must stay a minority.
        Ok(Err(v)) if v.contains(KNOWN_BUG_INVISIBLE_OVERLAY) => {
            SeedResult::KnownBug(KNOWN_BUG_INVISIBLE_OVERLAY)
        }
        Ok(Err(v)) if v.contains(KNOWN_BUG_CONT_RACE) => SeedResult::KnownBug(KNOWN_BUG_CONT_RACE),
        Ok(Err(v)) => SeedResult::Fail(v),
        Err(_) => SeedResult::Fail(String::from("I12: panic")),
    }
}

#[test]
fn two_thousand_seeds_hold_every_invariant() {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().clamp(1, 8));
    let threads = u64::try_from(threads).unwrap();
    let results: Vec<(u64, SeedResult)> = std::thread::scope(|scope| {
        #[allow(clippy::needless_collect)] // spawn every lane before joining any
        let handles: Vec<_> = (0..threads)
            .map(|lane| {
                scope.spawn(move || {
                    (lane..SEEDS)
                        .step_by(usize::try_from(threads).unwrap())
                        .map(|seed| (seed, run_one(seed)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    assert_eq!(results.len(), usize::try_from(SEEDS).unwrap());
    let mut failures = Vec::new();
    let mut known: Vec<(u64, &str)> = Vec::new();
    let mut prompts_verified = 0_u64;
    let mut checks = 0_u64;
    for (seed, result) in results {
        match result {
            SeedResult::Pass {
                prompt_verified,
                checks: n,
            } => {
                prompts_verified += u64::from(prompt_verified);
                checks += n;
            }
            SeedResult::KnownBug(tag) => known.push((seed, tag)),
            SeedResult::Fail(v) => failures.push(format!("seed {seed}: {v}")),
        }
    }
    failures.sort();
    known.sort_unstable();
    assert!(
        failures.is_empty(),
        "{} of {SEEDS} seeds failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(
        known.is_empty(),
        "{} of {SEEDS} seeds hit known core bugs: {known:?}",
        known.len()
    );
    // The quiescent-prompt check (I9) must actually apply to most seeds.
    assert!(
        prompts_verified > SEEDS / 2,
        "only {prompts_verified} seeds reached I9"
    );
    assert!(checks > SEEDS * 20, "only {checks} assertions ran");
}

// ----- I13 determinism ------------------------------------------------------

#[test]
fn same_seed_replays_byte_identically() {
    for seed in [0_u64, 7, 99, 1_234, 0xdead_beef] {
        let scenario = generate(seed);
        let a = run_actions(seed, &scenario.config, &scenario.actions);
        let b = run_actions(seed, &scenario.config, &scenario.actions);
        check_determinism(&a.world, &b.world).unwrap();
        assert_eq!(a.world.transcript_hash(), b.world.transcript_hash());
    }
}

#[test]
fn determinism_checker_detects_divergence() {
    let s = generate(5);
    let a = run_actions(5, &s.config, &s.actions);
    let mut actions = s.actions.clone();
    actions.push(Action::Type(String::from("divergent")));
    let b = run_actions(5, &s.config, &actions);
    let err = check_determinism(&a.world, &b.world).unwrap_err();
    assert_eq!(err.id, "I13");
}

// ----- targeted fault scenarios --------------------------------------------

fn run_targeted(config: &ScenarioConfig, actions: &[Action]) -> zdeck_sim::scenarios::RunOutcome {
    let out = run_actions(42, config, actions);
    assert!(
        out.result.is_ok(),
        "{:?}\n{}",
        out.result,
        out.world.transcript()
    );
    out
}

fn full_config() -> ScenarioConfig {
    ScenarioConfig {
        check_scrollback: true,
        ..ScenarioConfig::default()
    }
}

#[test]
fn boot_reaches_prompt_and_preserves_sentinels() {
    let out = run_targeted(&full_config(), &[]);
    assert!(out.prompt_verified);
    assert_eq!(out.world.deck.mode(), Mode::Prompt);
}

#[test]
fn plain_submit_runs_command_and_returns_to_prompt() {
    let out = run_targeted(&full_config(), &[Action::Command("echo hi".into())]);
    assert_eq!(out.world.zsh.commands_run(), ["echo hi"]);
    assert!(out.prompt_verified);
}

#[test]
fn one_byte_and_random_chunk_splits_across_utf8_osc_csi_and_paste() {
    for seed in 0..40 {
        let config = ScenarioConfig {
            io_jitter_max: Micros(seed * 37),
            ..full_config()
        };
        let actions = vec![
            Action::Type("h\u{e9}\u{65e5}".into()),
            Action::Key(Key::Left),
            Action::Paste("p\u{e4}ste\nline".into()),
            Action::Key(Key::CtrlU),
            Action::Command("echo h\u{e9}llo \u{65e5}\u{672c}".into()),
            Action::Command("spoof-marker".into()),
        ];
        let out = run_actions(seed, &config, &actions);
        out.result.unwrap();
        assert!(out.prompt_verified, "seed {seed}");
    }
}

#[test]
fn resize_storm_including_mid_submitting() {
    for seed in 0..20 {
        let config = ScenarioConfig {
            io_jitter_max: Micros::from_millis(2),
            ..ScenarioConfig::default()
        };
        let mut actions = vec![Action::Type("g".into()), Action::Key(Key::Tab)];
        actions.extend(resize_storm());
        actions.push(Action::Command("sleep 0.01".into()));
        actions.extend(resize_storm());
        actions.push(Action::Resize(Size::new(20, 4)));
        actions.extend(resize_storm());
        let out = run_actions(seed, &config, &actions);
        out.result.unwrap();
        assert!(out.prompt_verified, "seed {seed}");
    }
}

#[test]
fn provider_replies_delayed_errored_stale_and_duplicated() {
    let config = ScenarioConfig {
        provider_errors: true,
        ..full_config()
    };
    let actions = vec![
        Action::Type("g".into()),
        Action::Key(Key::Tab),
        Action::Advance(Micros::from_millis(1)),
        Action::StaleReply { ghost: false },
        Action::StaleReply { ghost: true },
        Action::DuplicateReply,
        Action::ErrorReply,
        Action::Advance(Micros::from_millis(100)),
        Action::Type("i".into()),
        Action::StaleReply { ghost: false },
        Action::Quiesce,
    ];
    run_targeted(&config, &actions);
}

#[test]
fn alt_screen_clean_exit_crash_and_leaked_modes() {
    let actions = vec![
        Action::Command("vim".into()),
        Action::Advance(Micros::from_millis(3)),
        Action::Type("q".into()),
        Action::Quiesce,
        Action::Command("tui-crash".into()),
        Action::Quiesce,
        Action::Command("leak-modes".into()),
        Action::Quiesce,
    ];
    let out = run_targeted(&full_config(), &actions);
    assert!(!out.world.vterm.in_alt_screen());
    let modes = out.world.vterm.modes();
    assert!(!modes.mouse_tracking && !modes.scroll_region_set);
}

#[test]
fn printf_without_newline_background_output_ps2_blank_enter_and_ctrl_c() {
    let actions = vec![
        Action::Command("printf x".into()),
        Action::Command("sleep 0.01 &".into()),
        Action::Type("g".into()),
        Action::Key(Key::Tab),
        Action::Advance(Micros::from_millis(80)),
        Action::Key(Key::CtrlC),
        Action::Command("echo 'open".into()),
        Action::Key(Key::CtrlC),
        Action::Command("for x in a; do".into()),
        Action::Key(Key::CtrlC),
        Action::Enter,
        Action::Command("sleep 0.05".into()),
        Action::Key(Key::CtrlC),
        Action::Quiesce,
    ];
    run_targeted(&full_config(), &actions);
}

#[test]
fn ctrl_r_and_alt_c_overlays() {
    let actions = vec![
        Action::Command("echo one".into()),
        Action::Key(Key::CtrlR),
        Action::Type("ec".into()),
        Action::Key(Key::Down),
        Action::Key(Key::Esc),
        Action::Advance(Micros::from_millis(100)),
        Action::Key(Key::AltC),
        Action::Advance(Micros::from_millis(5)),
        Action::Enter,
        Action::Quiesce,
    ];
    run_targeted(&full_config(), &actions);
}

#[test]
fn spoofed_wrong_nonce_markers_never_change_mode() {
    let config = ScenarioConfig {
        spoof_on_boot: true,
        ..full_config()
    };
    let actions = vec![
        Action::SpoofMarkers,
        Action::Type("ls".into()),
        Action::SpoofMarkers,
        Action::Command("spoof-marker".into()),
        Action::SpoofMarkers,
    ];
    let out = run_targeted(&config, &actions);
    assert!(out.world.vterm.foreign_private_osc_count() > 0);
}

#[test]
fn missing_and_late_dsr_replies_still_reach_prompt() {
    for config in [
        ScenarioConfig {
            auto_answer_dsr: false,
            ..full_config()
        },
        ScenarioConfig {
            dsr_latency: Micros::from_millis(900),
            ..full_config()
        },
    ] {
        let out = run_targeted(&config, &[Action::Type("ls".into()), Action::Enter]);
        assert!(out.prompt_verified);
    }
}

#[test]
fn boot_timeout_degrades_and_recovers_on_authenticated_end() {
    // When a slow `.zshrc` triggers the boot timeout, the deck degrades cleanly
    // and then recovers into Prompt once the authenticated bridge finishes booting.
    let config = ScenarioConfig {
        late_boot: true,
        ..ScenarioConfig::default()
    };
    let out = run_targeted(&config, &[Action::Type("echo hi\r".into())]);
    assert_eq!(out.world.deck.mode(), Mode::Prompt);

    // When no authenticated bridge ever arrives, the deck stays Degraded and
    // forwards input transparently.
    let mut world = SimWorld::new(99, Size::default());
    let mut checker = InvariantChecker::new(&world);
    world.stdin(b"hello");
    world.advance_time(Micros::from_secs(6));
    checker.observe(&world).unwrap();
    assert_eq!(world.deck.mode(), Mode::Degraded);
}

#[test]
fn typeahead_while_running_reappears_in_editor() {
    for seed in 0..10 {
        let config = ScenarioConfig {
            io_jitter_max: Micros(seed * 300),
            ..ScenarioConfig::default()
        };
        let actions = vec![Action::CommandWithTypeahead {
            command: "sleep 0.05".into(),
            typeahead: "abc".into(),
        }];
        let out = run_actions(seed, &config, &actions);
        out.result.unwrap();
        assert_eq!(out.world.zsh.commands_run(), ["sleep 0.05"], "seed {seed}");
    }
}

#[test]
fn shell_exit_shuts_down_cleanly() {
    let out = run_targeted(&full_config(), &[Action::Command("exit 3".into())]);
    assert_eq!(out.world.exit_code(), Some(3));
    assert_eq!(out.world.deck.mode(), Mode::Exited);
}

#[test]
fn menu_order_is_independent_of_provider_arrival_order() {
    fn batch(generation: Generation, source: SourceId, values: &[&str]) -> Event {
        Event::Query(QueryReply {
            generation,
            source,
            outcome: Ok(QueryData::Candidates(
                values
                    .iter()
                    .map(|v| Candidate {
                        value: (*v).to_owned(),
                        display: (*v).to_owned(),
                        description: None,
                        tag: None,
                        kind: CandidateKind::Command,
                        source,
                        weight: None,
                        suffix: Suffix::Space,
                    })
                    .collect(),
            )),
        })
    }
    let menu_after = |order: &[usize]| {
        let (mut world, _) = build_world(1, &ScenarioConfig::default());
        world.run_until_quiet(Micros::from_secs(5));
        world.providers.latency = Micros::from_secs(100);
        world.stdin(b"g");
        world.stdin(b"\t");
        let generation = world.deck.generation();
        let batches = [
            batch(generation, SourceId::Carapace, &["git", "gitk"]),
            batch(generation, SourceId::PathCommands, &["grep", "gzip", "git"]),
            batch(generation, SourceId::Builtin, &["getopts", "g++"]),
        ];
        for &i in order {
            world.step_event(batches[i].clone());
        }
        menu_values(&world)
    };
    let reference = menu_after(&[0, 1, 2]);
    assert_ne!(reference, Vec::<String>::new());
    for order in [[0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        assert_eq!(menu_after(&order), reference, "order {order:?}");
    }
}

// ----- known bugs found by the suite ----------------------------------------

/// Found by seed 66 (minimized to `[Key(AltC)]` at `20x4`): on short terminals
/// the overlay opens with `view().drawer == DrawerView::None`, yet it still
/// captures every keystroke, so the user types into an invisible modal.
#[test]
fn bug_overlay_invisible_on_short_terminal() {
    for key in [Key::AltC, Key::CtrlR] {
        let config = ScenarioConfig {
            size: Size::new(20, 4),
            ..ScenarioConfig::default()
        };
        let out = run_actions(66, &config, &[Action::Key(key)]);
        out.result.unwrap();
    }
}

/// Regression for seed 990 (minimized by `ddmin` from the generated workload):
/// typed-ahead Enter held across a `cont` marker used to re-submit before Zsh
/// processed `Abort`, desyncing the deck (`Prompt`) from Zsh (`PS2`) and
/// dropping subsequent commands.
#[test]
fn bug_continuation_abort_race_drops_next_command() {
    let scenario = generate(990);
    let actions = vec![
        Action::Type("ls -la".into()),
        Action::Command("for x in a; do".into()),
        Action::Command("cd /tmp".into()),
        Action::CommandWithTypeahead {
            command: "echo busy".into(),
            typeahead: "ls".into(),
        },
        Action::Key(Key::CtrlC),
        Action::Command("echo recovered".into()),
    ];
    let out = run_actions(990, &scenario.config, &actions);
    out.result.unwrap();
    assert_eq!(out.world.deck.mode(), Mode::Prompt);
    assert_eq!(out.world.zsh.phase(), zdeck_sim::fake_zsh::ZshPhase::Prompt);
    assert!(
        out.world
            .zsh
            .commands_run()
            .iter()
            .any(|c| c == "echo recovered"),
        "expected recovery command to run, got {:?}",
        out.world.zsh.commands_run()
    );
}

// ----- invariant sensitivity (checkers catch deliberate violations) --------

fn prompt_world() -> (SimWorld, InvariantChecker) {
    let (mut world, mut checker) = build_world(3, &ScenarioConfig::default());
    world.run_until_quiet(Micros::from_secs(5));
    assert_eq!(checker.observe(&world), Ok(()));
    assert_eq!(world.deck.mode(), Mode::Prompt);
    (world, checker)
}

#[test]
fn sensitivity_i1_detects_missing_submit() {
    let (mut world, mut checker) = prompt_world();
    world.stdin(b"ls");
    let before = PromptSnapshot::capture(&world);
    // Deliberately deliver something other than Enter: nothing is submitted.
    world.stdin(b"x");
    assert_eq!(checker.check_enter(&world, &before).unwrap_err().id, "I1");
}

#[test]
fn sensitivity_i2_detects_submit_with_selection() {
    let (mut world, mut checker) = prompt_world();
    let mut before = PromptSnapshot::capture(&world);
    before.has_selection = true;
    world.stdin(b"\r");
    assert_eq!(checker.check_enter(&world, &before).unwrap_err().id, "I2");
}

#[test]
fn sensitivity_i3_detects_lost_sentinel() {
    let (mut world, mut checker) = prompt_world();
    checker.check_scrollback(&world).unwrap();
    // Erase the whole screen including sentinel rows behind zdeck's back.
    world.vterm.process(b"\x1b[2J\x1b[H");
    assert_eq!(checker.check_scrollback(&world).unwrap_err().id, "I3");
}

#[test]
fn sensitivity_i4_detects_mangled_running_output() {
    let (mut world, mut checker) = prompt_world();
    world.zsh.register_command(
        "slow",
        vec![zdeck_sim::fake_zsh::ZshStep::Sleep(Micros::from_secs(1))],
    );
    world.stdin(b"slow\r");
    checker.observe(&world).unwrap();
    assert_eq!(world.deck.mode(), Mode::Running);
    // Feed program output while Running, then forge an extra terminal write
    // in the trace by appending a bogus effect via apply_effect after a PTY event.
    world.step_event(Event::Pty(b"real".to_vec()));
    checker.observe(&world).unwrap();
    world.step_event(Event::Pty(b"more".to_vec()));
    world.apply_effect(Effect::WriteTerminal(b"INJECTED".to_vec()));
    assert_eq!(checker.observe(&world).unwrap_err().id, "I4");
}

#[test]
fn sensitivity_i5_detects_marker_leak() {
    let (mut world, mut checker) = prompt_world();
    let marker = world.zsh.ready_marker();
    world.vterm.process(&marker);
    assert_eq!(checker.observe(&world).unwrap_err().id, "I5");
}

#[test]
fn sensitivity_i5_detects_prompt_keystroke_reaching_pty() {
    let (mut world, mut checker) = prompt_world();
    world.stdin(b"a");
    world.apply_effect(Effect::WritePty(b"a".to_vec()));
    assert_eq!(checker.observe(&world).unwrap_err().id, "I5");
}

#[test]
fn sensitivity_i6_detects_alt_screen_at_prompt_entry() {
    let (mut world, mut checker) = build_world(4, &ScenarioConfig::default());
    world.vterm.process(b"\x1b[?1049h");
    world.run_until_quiet(Micros::from_secs(5));
    assert_eq!(checker.observe(&world).unwrap_err().id, "I6");
}

#[test]
fn sensitivity_i7_detects_changed_state() {
    let (mut world, mut checker) = prompt_world();
    let before = PromptSnapshot::capture(&world);
    world.stdin(b"g");
    assert_eq!(
        checker.check_reply_ignored(&world, &before).unwrap_err().id,
        "I7"
    );
}

#[test]
fn sensitivity_i9_detects_stuck_deck() {
    // DSR never answered and the cursor timeout never fires: the deck is
    // stuck in Syncing while Zsh idles at its prompt.
    let config = ScenarioConfig {
        auto_answer_dsr: false,
        ..ScenarioConfig::default()
    };
    let (mut world, mut checker) = build_world(5, &config);
    world.settle();
    world
        .timers
        .cancel(zdeck_core::TimerId::CURSOR_QUERY_TIMEOUT);
    world.timers.cancel(zdeck_core::TimerId::BOOT_TIMEOUT);
    assert_eq!(world.deck.mode(), Mode::Syncing);
    let err = checker.check_quiescent_prompt(&mut world).unwrap_err();
    assert_eq!(err.id, "I9");
}

#[test]
fn sensitivity_i10_detects_mode_change() {
    let (mut world, mut checker) = prompt_world();
    let before = PromptSnapshot::capture(&world);
    world.stdin(b"true\r");
    assert_eq!(
        checker
            .check_mode_unchanged(&world, &before)
            .unwrap_err()
            .id,
        "I10"
    );
}

#[test]
fn sensitivity_i11_detects_lost_typeahead() {
    let (world, mut checker) = prompt_world();
    let err = checker.check_typeahead(&world, "abc", 0, &[]).unwrap_err();
    assert_eq!(err.id, "I11");
}

#[test]
fn sensitivity_i12_detects_faults() {
    let (mut world, mut checker) = prompt_world();
    world.config.max_steps_per_advance = 0;
    world.advance_time(Micros::from_millis(1));
    assert_eq!(checker.observe(&world).unwrap_err().id, "I12");
}

#[test]
fn sensitivity_i8_bound_matches_view_contract() {
    // I8 is enforced by the core's own clamping; prove the checker reads the
    // record by observing a 1x1 terminal at every dispatch.
    let config = ScenarioConfig {
        size: Size::new(1, 1),
        ..ScenarioConfig::default()
    };
    let out = run_targeted(&config, &[Action::Type("abc".into())]);
    assert!(out.world.dispatches().iter().all(|r| r.desired_height <= 1));
}

// ----- minimizer -------------------------------------------------------------

#[test]
fn minimize_steps_reduces_to_one_minimal_sequence() {
    let steps: Vec<u32> = (0..50).collect();
    let fails = |s: &[u32]| s.contains(&10) && s.contains(&33);
    assert_eq!(minimize_steps(&steps, fails), vec![10, 33]);
    assert_eq!(minimize_steps(&steps, |_| false), Vec::<u32>::new());
    let stats = minimize_with_stats(&steps, |s: &[u32]| s.contains(&49));
    assert_eq!(stats.steps, vec![49]);
}

#[test]
fn minimize_failure_shrinks_a_real_simulation_trace() {
    // Disable I8-safe sizes and inject an artificial invariant: we treat
    // "zsh ran `nosuchcmd`" as a failure to prove the minimizer drives the
    // full simulator.
    let mut actions = generate(11).actions;
    actions.insert(3, Action::Command("nosuchcmd".into()));
    actions.push(Action::Command("echo tail".into()));
    let scenario = Scenario {
        seed: 11,
        config: ScenarioConfig::default(),
        actions,
    };
    let fails = |steps: &[Action]| {
        let out = run_actions(scenario.seed, &scenario.config, steps);
        out.world
            .zsh
            .commands_run()
            .iter()
            .any(|c| c.contains("nosuchcmd"))
    };
    let minimal = minimize_steps(&scenario.actions, fails);
    assert_eq!(minimal, vec![Action::Command("nosuchcmd".into())]);
    // A passing scenario has nothing to minimize.
    assert!(minimize_failure(&generate(12)).is_none());
}

#[test]
fn strip_markers_round_trip() {
    let nonce = "n0nce";
    let mut bytes = b"a".to_vec();
    bytes.extend(format!("\x1b]7734;{nonce};start;1;0\x07").bytes());
    bytes.extend(b"b");
    assert_eq!(strip_session_markers(&bytes, nonce), b"ab");
}

#[test]
fn shell_request_submit_is_recorded_once_per_enter() {
    let (mut world, _) = prompt_world();
    world.stdin(b"echo once\r");
    world.run_until_quiet(Micros::from_secs(1));
    let submits = world
        .zsh
        .requests_seen()
        .iter()
        .filter(|r| matches!(r, ShellRequest::Submit { .. }))
        .count();
    assert_eq!(submits, 1);
}
