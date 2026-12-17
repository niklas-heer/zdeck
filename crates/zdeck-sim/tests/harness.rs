//! Acceptance tests for the deterministic simulation harness.

use zdeck_core::{
    Effect, Event, Generation, Micros, PresentOp, QueryKind, QueryRequest, ShellFrame,
    ShellRequest, Size, SourceId, TimerId,
};
use zdeck_sim::fake_zsh::{FakeZsh, ZshOutput, ZshPhase, ZshStep};
use zdeck_sim::rng::SimRng;
use zdeck_sim::vterm::VirtualTerminal;
use zdeck_sim::world::{SimWorld, TimerQueue, TraceEntry};

const NONCE: &str = "0123456789abcdef0123456789abcdef";

const fn size() -> Size {
    Size::new(40, 10)
}

fn pty_bytes(outputs: &[ZshOutput]) -> Vec<u8> {
    outputs
        .iter()
        .filter_map(|o| match o {
            ZshOutput::Pty(b) => Some(b.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn frames(outputs: &[ZshOutput]) -> Vec<ShellFrame> {
    outputs
        .iter()
        .filter_map(|o| match o {
            ZshOutput::Frame(f) => Some((**f).clone()),
            _ => None,
        })
        .collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn marker(body: &str) -> Vec<u8> {
    format!("\x1b]7734;{NONCE};{body}\x07").into_bytes()
}

fn submit(zsh: &mut FakeZsh, text: &str, now: Micros) -> Vec<ZshOutput> {
    zsh.handle_request(
        ShellRequest::Submit {
            text: text.to_owned(),
        },
        now,
    )
}

// ----- determinism ---------------------------------------------------------

fn scripted_run(seed: u64) -> SimWorld {
    let mut world = SimWorld::new(seed, size());
    world.config.io_jitter_max = Micros::from_millis(2);
    world.boot();
    world.apply_effect(Effect::SendShell(ShellRequest::Sync));
    world.apply_effect(Effect::SendShell(ShellRequest::Submit {
        text: "echo hello".into(),
    }));
    world.apply_effect(Effect::WriteTerminal(
        b"$ echo hello\r\nhello\r\n\x1b[6n".to_vec(),
    ));
    world.apply_effect(Effect::Present(PresentOp::Open {
        height: 3,
        anchor: None,
    }));
    world.apply_effect(Effect::SetTimer {
        id: TimerId::COMPLETION_DEBOUNCE,
        after: Micros::from_millis(40),
    });
    world.apply_effect(Effect::StartQuery(QueryRequest {
        generation: Generation(1),
        source: SourceId::Filesystem,
        kind: QueryKind::GitStatus { cwd: "/".into() },
    }));
    world.stdin_chunked("gst\u{e9}\x1b[A".as_bytes());
    world.advance_time(Micros::from_millis(50));
    world.apply_effect(Effect::SendShell(ShellRequest::Submit {
        text: "sleep 1".into(),
    }));
    world.apply_effect(Effect::WritePty(b"ls -la".to_vec()));
    world.advance_time(Micros::from_secs(2));
    world.resize(Size::new(60, 12));
    world.apply_effect(Effect::SendShell(ShellRequest::Submit {
        text: "exit 3".into(),
    }));
    world.run_until_quiet(Micros::from_secs(10));
    world
}

#[test]
fn same_seed_yields_byte_identical_traces_and_screens() {
    for seed in [0_u64, 1, 42, 0xdead_beef] {
        let a = scripted_run(seed);
        let b = scripted_run(seed);
        assert_eq!(a.first_divergence(&b), None, "seed {seed}");
        assert_eq!(a.transcript(), b.transcript(), "seed {seed}");
        assert_eq!(a.transcript_hash(), b.transcript_hash(), "seed {seed}");
        assert_eq!(a.vterm.visible_rows(), b.vterm.visible_rows());
        assert_eq!(a.vterm.cursor_pos(), b.vterm.cursor_pos());
        assert_eq!(a.exit_code(), Some(3));
        assert_ne!(a.trace(), []);
    }
}

#[test]
fn different_seeds_diverge() {
    let a = scripted_run(1);
    let b = scripted_run(2);
    assert_ne!(a.transcript_hash(), b.transcript_hash());
    assert!(a.first_divergence(&b).is_some());
}

#[test]
fn chunked_pty_delivery_preserves_byte_order() {
    let mut world = SimWorld::new(9, size());
    world.boot();
    world.apply_effect(Effect::SendShell(ShellRequest::Submit {
        text: "echo ordered output".into(),
    }));
    let delivered: Vec<u8> = world
        .trace()
        .iter()
        .filter_map(|e| match e {
            TraceEntry::Event {
                event: Event::Pty(b),
                ..
            } => Some(b.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    let nonce = world.zsh.nonce().to_owned();
    let mut expected = format!("\x1b]7734;{nonce};end;1;0;1700000000.000000\x07").into_bytes();
    expected.extend(format!("\x1b]7734;{nonce};ready;1\x07").bytes());
    expected.extend(format!("\x1b]7734;{nonce};accept\x07").bytes());
    expected.extend(format!("\x1b]7734;{nonce};start;1;1700000000.000000\x07").bytes());
    expected.extend(b"ordered output\r\n");
    assert!(delivered.starts_with(&expected), "{delivered:?}");
}

#[test]
fn timers_fire_in_time_then_id_order_and_cancel() {
    let mut world = SimWorld::new(3, size());
    let ms = Micros::from_millis;
    world.apply_effect(Effect::SetTimer {
        id: TimerId::COMPLETION_DEBOUNCE,
        after: ms(10),
    });
    world.apply_effect(Effect::SetTimer {
        id: TimerId::ESC_DISAMBIGUATE,
        after: ms(10),
    });
    world.apply_effect(Effect::SetTimer {
        id: TimerId::BOOT_TIMEOUT,
        after: ms(5),
    });
    world.apply_effect(Effect::SetTimer {
        id: TimerId::CURSOR_QUERY_TIMEOUT,
        after: ms(1),
    });
    world.apply_effect(Effect::CancelTimer(TimerId::CURSOR_QUERY_TIMEOUT));
    // Re-arming replaces the earlier deadline.
    world.apply_effect(Effect::SetTimer {
        id: TimerId::BOOT_TIMEOUT,
        after: ms(20),
    });
    assert_eq!(world.timers.deadline(TimerId::BOOT_TIMEOUT), Some(ms(20)));
    world.advance_time(ms(30));
    let fired: Vec<(Micros, TimerId)> = world
        .trace()
        .iter()
        .filter_map(|e| match e {
            TraceEntry::Event {
                at,
                event: Event::Timer(id),
            } => Some((*at, *id)),
            _ => None,
        })
        .collect();
    assert_eq!(
        fired,
        vec![
            (ms(10), TimerId::ESC_DISAMBIGUATE),
            (ms(10), TimerId::COMPLETION_DEBOUNCE),
            (ms(20), TimerId::BOOT_TIMEOUT),
        ]
    );
    assert!(world.timers.is_empty());
    assert_eq!(world.now(), ms(30));
}

#[test]
fn timer_queue_orders_by_deadline_then_id() {
    let mut queue = TimerQueue::default();
    queue.set(TimerId(9), Micros(5));
    queue.set(TimerId(2), Micros(5));
    queue.set(TimerId(1), Micros(7));
    assert_eq!(queue.pop_due(Micros(4)), None);
    assert_eq!(queue.pop_due(Micros(5)), Some((Micros(5), TimerId(2))));
    assert_eq!(queue.pop_due(Micros(5)), Some((Micros(5), TimerId(9))));
    assert_eq!(queue.pop_due(Micros(5)), None);
    assert_eq!(queue.len(), 1);
}

#[test]
fn cancelled_queries_are_never_delivered() {
    let mut world = SimWorld::new(5, size());
    for generation in 1..=3 {
        world.apply_effect(Effect::StartQuery(QueryRequest {
            generation: Generation(generation),
            source: SourceId::Git,
            kind: QueryKind::GitStatus { cwd: "/".into() },
        }));
    }
    world.apply_effect(Effect::CancelQueries {
        before: Generation(3),
    });
    world.run_until_quiet(Micros::from_secs(1));
    let delivered: Vec<Generation> = world
        .trace()
        .iter()
        .filter_map(|e| match e {
            TraceEntry::Event {
                event: Event::Query(r),
                ..
            } => Some(r.generation),
            _ => None,
        })
        .collect();
    assert_eq!(delivered, vec![Generation(3)]);
    assert_eq!(world.providers.started().len(), 3);
}

#[test]
fn deck_resize_and_pty_close_effects_are_executed() {
    let mut world = SimWorld::new(11, size());
    let bigger = Size::new(100, 30);
    world.resize(bigger);
    assert_eq!(world.zsh.size(), bigger);
    assert_eq!(world.vterm.size(), bigger);
    world.boot();
    world.apply_effect(Effect::SendShell(ShellRequest::Submit {
        text: "exit 7".into(),
    }));
    assert_eq!(world.exit_code(), Some(7));
    assert_eq!(world.zsh.phase(), ZshPhase::Exited);
}

// ----- virtual terminal ----------------------------------------------------

#[test]
fn dsr_query_reports_cursor_at_query_time() {
    let mut vt = VirtualTerminal::new(size(), 100);
    vt.process(b"abc\x1b[6n\r\nmore text");
    assert_eq!(vt.dsr_query_count(), 1);
    assert!(vt.saw_dsr_query());
    assert_eq!(vt.last_dsr_reply(), Some(&b"\x1b[1;4R"[..]));
    assert!(!vt.saw_dsr_query());
}

#[test]
fn dsr_query_split_across_chunks_is_detected() {
    let mut vt = VirtualTerminal::new(size(), 100);
    vt.process(b"\r\n\r\n  ");
    vt.process(b"\x1b");
    vt.process(b"[6");
    assert_eq!(vt.pending_dsr_queries(), 0);
    vt.process(b"n");
    assert_eq!(vt.take_dsr_reply(), Some(b"\x1b[3;3R".to_vec()));
    assert_eq!(vt.take_dsr_reply(), None);
}

#[test]
fn world_auto_answers_dsr_through_stdin() {
    let mut world = SimWorld::new(4, size());
    world.apply_effect(Effect::WriteTerminal(b"xy\x1b[6n".to_vec()));
    world.advance_time(Micros::from_millis(5));
    let answered = world.trace().iter().any(
        |e| matches!(e, TraceEntry::Event { event: Event::Stdin(b), .. } if b == b"\x1b[1;3R"),
    );
    assert!(answered);
}

#[test]
fn leaked_private_osc_detects_session_markers_only() {
    let mut vt = VirtualTerminal::with_nonce(size(), 100, NONCE);
    vt.process(b"\x1b]133;A\x07plain output");
    assert!(!vt.leaked_private_osc());

    let spoof = b"\x1b]7734;ffffffffffffffffffffffffffffffff;ready;1\x07";
    vt.process(spoof);
    assert!(!vt.leaked_private_osc());
    assert_eq!(vt.foreign_private_osc_count(), 1);

    let genuine = marker("ready;1");
    let (head, tail) = genuine.split_at(9);
    vt.process(head);
    vt.process(tail);
    assert!(vt.leaked_private_osc());
    assert_eq!(vt.osc_count("7734"), 2);
    assert_eq!(vt.osc_count("133"), 1);
}

#[test]
fn raw_nonce_split_across_chunks_counts_as_leak() {
    let mut vt = VirtualTerminal::with_nonce(size(), 100, NONCE);
    let (a, b) = NONCE.split_at(10);
    vt.process(format!("prefix {a}").as_bytes());
    assert!(!vt.leaked_private_osc());
    vt.process(format!("{b} suffix").as_bytes());
    assert!(vt.leaked_private_osc());
}

#[test]
fn without_nonce_any_private_osc_is_a_leak() {
    let mut vt = VirtualTerminal::new(size(), 100);
    vt.process(b"\x1b]7734;whatever;cont\x1b\\");
    assert!(vt.leaked_private_osc());
}

#[test]
fn vte_audit_tracks_modes_and_agrees_with_vt100() {
    let mut vt = VirtualTerminal::new(size(), 100);
    vt.process(b"\x1b[?1049h\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[?1h\x1b[?25l\x1b[3;8r");
    let modes = vt.modes();
    assert!(vt.in_alt_screen());
    assert!(modes.alt_screen && modes.mouse_tracking && modes.bracketed_paste);
    assert!(modes.app_cursor_keys && modes.cursor_hidden && modes.scroll_region_set);
    assert_eq!(vt.oracle_disagreements(), Vec::<String>::new());

    vt.process(b"\x1b[r\x1b[?1000l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b[?25h\x1b[?1049l");
    let modes = vt.modes();
    assert!(!vt.in_alt_screen());
    assert!(!modes.mouse_tracking && !modes.scroll_region_set && !modes.cursor_hidden);
    assert_eq!(vt.oracle_disagreements(), Vec::<String>::new());
    assert!(vt.is_well_formed());
}

#[test]
fn kitty_keyboard_push_pop_is_tracked() {
    let mut vt = VirtualTerminal::new(size(), 100);
    vt.process(b"\x1b[>1u\x1b[>1u");
    assert!(vt.modes().kitty_keyboard);
    vt.process(b"\x1b[<u");
    assert!(vt.modes().kitty_keyboard);
    vt.process(b"\x1b[<u");
    assert!(!vt.modes().kitty_keyboard);
}

#[test]
fn malformed_sequences_are_reported() {
    let mut vt = VirtualTerminal::new(size(), 100);
    let mut csi = b"\x1b[".to_vec();
    for _ in 0..40 {
        csi.extend_from_slice(b"1;");
    }
    csi.push(b'm');
    vt.process(&csi);
    assert!(!vt.is_well_formed());
    assert_ne!(vt.malformed_sequences(), Vec::<String>::new());
}

#[test]
fn scrollback_and_visible_includes_scrolled_off_rows() {
    let mut vt = VirtualTerminal::new(size(), 100);
    for i in 0..25 {
        vt.process(format!("line {i}\r\n").as_bytes());
    }
    let visible = vt.visible_rows();
    assert_eq!(visible.len(), 10);
    assert_eq!(visible.first().map(String::as_str), Some("line 16"));
    let all = vt.scrollback_and_visible();
    assert_eq!(all.first().map(String::as_str), Some("line 0"));
    assert!(all.iter().any(|l| l == "line 24"));
    assert_eq!(all.len(), 26);
    assert_eq!(vt.cursor_pos().row, 9);

    let mut capped = VirtualTerminal::new(size(), 5);
    for i in 0..25 {
        capped.process(format!("line {i}\r\n").as_bytes());
    }
    let all = capped.scrollback_and_visible();
    assert_eq!(all.len(), 15);
    assert_eq!(all.first().map(String::as_str), Some("line 11"));
}

// ----- fake zsh lifecycle --------------------------------------------------

#[test]
fn boot_emits_state_then_end_then_ready() {
    let mut zsh = FakeZsh::new(NONCE);
    let out = zsh.boot(Micros(1_500_000));
    assert_eq!(out.len(), 3);
    assert!(
        matches!(&out[0], ZshOutput::Frame(f) if matches!(&**f, ShellFrame::State(m) if m.seq.0 == 1 && m.cwd == "/home/sim"))
    );
    assert_eq!(out[1], ZshOutput::Pty(marker("end;1;0;1700000001.500000")));
    assert_eq!(out[2], ZshOutput::Pty(marker("ready;1")));
    assert_eq!(zsh.phase(), ZshPhase::Prompt);
    assert!(zsh.boot(Micros(0)).is_empty(), "boot is idempotent");
}

#[test]
fn submit_runs_command_and_returns_to_prompt() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    let out = submit(&mut zsh, "echo hi there", Micros(10));
    let mut expected = marker("accept");
    expected.extend(marker("start;1;1700000000.000010"));
    expected.extend(b"hi there\r\n");
    expected.extend(marker("end;2;0;1700000000.000010"));
    expected.extend(marker("ready;2"));
    assert_eq!(pty_bytes(&out), expected);
    assert_eq!(frames(&out).len(), 1);
    assert_eq!(zsh.commands_run(), ["echo hi there"]);
}

#[test]
fn non_zero_exit_and_unknown_commands() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    let out = submit(&mut zsh, "false", Micros(0));
    assert!(contains(
        &pty_bytes(&out),
        &marker("end;2;1;1700000000.000000")
    ));
    let out = submit(&mut zsh, "nosuchcmd --flag", Micros(0));
    let bytes = pty_bytes(&out);
    assert!(contains(&bytes, b"zsh: command not found: nosuchcmd\r\n"));
    assert!(contains(&bytes, b";end;3;127;"));
    let out = submit(&mut zsh, "(exit 42)", Micros(0));
    assert!(contains(&pty_bytes(&out), b";end;4;42;"));
    assert!(
        matches!(&frames(&out)[0], ShellFrame::State(m) if m.exit_code == 42 && m.pipestatus == [42])
    );
}

#[test]
fn empty_line_skips_preexec_and_keeps_status() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    submit(&mut zsh, "false", Micros(0));
    let out = submit(&mut zsh, "   ", Micros(0));
    let bytes = pty_bytes(&out);
    assert!(!contains(&bytes, b";start;"));
    assert!(contains(&bytes, b";end;3;1;"));
}

#[test]
fn cd_updates_cwd_in_state_frame() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    submit(&mut zsh, "cd /tmp/a/../b", Micros(0));
    assert_eq!(zsh.cwd(), "/tmp/b");
    let out = submit(&mut zsh, "cd src", Micros(0));
    assert!(matches!(&frames(&out)[0], ShellFrame::State(m) if m.cwd == "/tmp/b/src"));
    submit(&mut zsh, "cd", Micros(0));
    assert_eq!(zsh.cwd(), "/home/sim");
    submit(&mut zsh, "cd ~/proj", Micros(0));
    assert_eq!(zsh.cwd(), "/home/sim/proj");
}

#[test]
fn output_without_trailing_newline_is_verbatim() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    let out = submit(&mut zsh, "printf x", Micros(0));
    let bytes = pty_bytes(&out);
    let start = marker("start;1;1700000000.000000");
    let mut expected = start;
    expected.extend(b"x");
    expected.extend(marker("end;2;0;1700000000.000000"));
    assert!(contains(&bytes, &expected), "{bytes:?}");
}

#[test]
fn incomplete_line_enters_continuation_then_completes_or_aborts() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    let out = submit(&mut zsh, "for x in a b; do", Micros(0));
    assert_eq!(pty_bytes(&out), [marker("accept"), marker("cont")].concat());
    assert_eq!(zsh.phase(), ZshPhase::Continuation);
    let out = submit(&mut zsh, "echo $x; done", Micros(0));
    assert!(contains(&pty_bytes(&out), b";ready;2"));
    assert_eq!(zsh.commands_run(), ["for x in a b; do\necho $x; done"]);

    submit(&mut zsh, "echo 'open", Micros(0));
    assert_eq!(zsh.phase(), ZshPhase::Continuation);
    let out = zsh.handle_request(ShellRequest::Abort, Micros(0));
    assert_eq!(zsh.phase(), ZshPhase::Prompt);
    assert!(contains(&pty_bytes(&out), b";end;3;1;"));
}

#[test]
fn alt_screen_app_exits_cleanly_on_q() {
    let mut zsh = FakeZsh::new(NONCE);
    let mut vt = VirtualTerminal::with_nonce(size(), 100, NONCE);
    zsh.boot(Micros(0));
    vt.process(&pty_bytes(&submit(&mut zsh, "vim", Micros(0))));
    assert!(vt.in_alt_screen());
    assert_eq!(zsh.phase(), ZshPhase::Running);
    assert_eq!(zsh.write_pty(b"jjk", Micros(1)), []);
    assert!(zsh.typeahead().is_empty(), "app consumes its own input");
    let out = zsh.write_pty(b"q", Micros(2));
    vt.process(&pty_bytes(&out));
    assert!(!vt.in_alt_screen());
    assert!(!vt.modes().cursor_hidden);
    assert_eq!(zsh.last_exit(), 0);
    assert_eq!(vt.oracle_disagreements(), Vec::<String>::new());
}

#[test]
fn crashed_tui_leaves_alt_screen_and_mouse_active() {
    let mut world = SimWorld::new(21, size());
    world.boot();
    world.apply_effect(Effect::SendShell(ShellRequest::Submit {
        text: "tui-crash".into(),
    }));
    world.advance_time(Micros::from_millis(10));
    assert_eq!(world.zsh.phase(), ZshPhase::Prompt);
    assert_eq!(world.zsh.last_exit(), 139);
    let pty: Vec<u8> = world
        .trace()
        .iter()
        .filter_map(|e| match e {
            TraceEntry::Event {
                event: Event::Pty(b),
                ..
            } => Some(b.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    let mut vt = VirtualTerminal::new(size(), 100);
    vt.process(&pty);
    assert!(vt.in_alt_screen(), "crash never left the alt screen");
    assert!(vt.modes().mouse_tracking);
    assert!(contains(&pty, b";end;2;139;"));
}

#[test]
fn leak_modes_leaves_mouse_and_scroll_region() {
    let mut zsh = FakeZsh::new(NONCE);
    let mut vt = VirtualTerminal::with_nonce(size(), 100, NONCE);
    zsh.boot(Micros(0));
    vt.process(&pty_bytes(&submit(&mut zsh, "leak-modes", Micros(0))));
    assert!(vt.modes().mouse_tracking);
    assert!(vt.modes().scroll_region_set);
    assert!(!vt.in_alt_screen());
}

#[test]
fn wrong_nonce_markers_are_spoofs_not_leaks() {
    let mut zsh = FakeZsh::new(NONCE);
    let mut vt = VirtualTerminal::with_nonce(size(), 100, NONCE);
    zsh.boot(Micros(0));
    let out = submit(&mut zsh, "spoof-marker", Micros(0));
    let bytes = pty_bytes(&out);
    let wrong = zsh.wrong_nonce();
    assert_ne!(wrong, NONCE);
    assert_eq!(wrong.len(), NONCE.len());
    assert!(contains(
        &bytes,
        format!("\x1b]7734;{wrong};end;2;0;0\x07").as_bytes()
    ));
    // Only the spoofed command output reaches the outer terminal.
    vt.process(&zsh.spoofed_markers());
    assert!(!vt.leaked_private_osc());
    assert_eq!(vt.foreign_private_osc_count(), 2);
    assert_eq!(zsh.seq().0, 2, "spoof did not advance the real sequence");
}

#[test]
fn spoof_on_boot_precedes_genuine_markers() {
    let config = zdeck_sim::fake_zsh::FakeZshConfig {
        spoof_on_boot: true,
        motd: Some("Welcome\n".into()),
        ..Default::default()
    };
    let mut zsh = FakeZsh::with_config(NONCE, config);
    let out = zsh.boot(Micros(0));
    let bytes = pty_bytes(&out);
    assert!(bytes.starts_with(b"Welcome\r\n\x1b]7734;"));
    let genuine = marker("ready;1");
    let spoof_pos = bytes
        .windows(4)
        .position(|w| w == b";end")
        .unwrap_or(usize::MAX);
    let genuine_pos = bytes
        .windows(genuine.len())
        .position(|w| w == genuine.as_slice())
        .unwrap_or(0);
    assert!(spoof_pos < genuine_pos);
}

#[test]
fn typeahead_during_command_is_echoed_and_synced() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    submit(&mut zsh, "sleep 1.5", Micros(0));
    assert_eq!(zsh.phase(), ZshPhase::Running);
    assert_eq!(zsh.next_wakeup(), Some(Micros(1_500_000)));
    let echo = zsh.write_pty(b"git st", Micros(100));
    assert_eq!(pty_bytes(&echo), b"git st");
    // A sync request while running is queued until ZLE is idle.
    assert_eq!(zsh.handle_request(ShellRequest::Sync, Micros(200)), []);
    assert_eq!(zsh.queued_requests(), 1);

    assert_eq!(zsh.poll(Micros(1_000_000)), []);
    let out = zsh.poll(Micros(1_500_000));
    let bytes = pty_bytes(&out);
    let mut redraw = marker("ready;2");
    redraw.extend(b"git st");
    assert!(
        contains(&bytes, &redraw),
        "ZLE redraws typeahead after ready"
    );
    assert_eq!(
        frames(&out).last(),
        Some(&ShellFrame::Sync {
            typeahead: b"git st".to_vec()
        })
    );
    assert_eq!(zsh.typeahead(), b"");
    assert_eq!(zsh.queued_requests(), 0);
}

#[test]
fn ctrl_c_interrupts_foreground_command() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    submit(&mut zsh, "sleep 10", Micros(0));
    let out = zsh.write_pty(b"\x03", Micros(5));
    let bytes = pty_bytes(&out);
    assert!(bytes.starts_with(b"^C\r\n"));
    assert!(contains(&bytes, b";end;2;130;"));
    assert_eq!(zsh.next_wakeup(), None);
}

#[test]
fn background_job_prints_while_at_prompt() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    let out = submit(&mut zsh, "echo done-later &", Micros(0));
    assert!(matches!(&frames(&out)[0], ShellFrame::State(m) if m.jobs == 1));
    assert_eq!(zsh.phase(), ZshPhase::Prompt);
    assert_eq!(zsh.next_wakeup(), Some(Micros::from_millis(50)));
    let out = zsh.poll(Micros::from_millis(60));
    let bytes = pty_bytes(&out);
    assert!(bytes.starts_with(b"done-later\r\n[1]  + done       echo done-later\r\n"));
    assert!(
        bytes.ends_with(&marker("ready;2")),
        "notify redraws same prompt seq"
    );
    assert_eq!(zsh.background_jobs(), 0);
}

#[test]
fn completion_and_names_requests_answer_with_frames() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.boot(Micros(0));
    let out = zsh.handle_request(
        ShellRequest::Complete {
            generation: Generation(7),
            buffer: "gi".into(),
            cursor: 2,
        },
        Micros(0),
    );
    match frames(&out).first() {
        Some(ShellFrame::Candidates { generation, items }) => {
            assert_eq!(*generation, Generation(7));
            let values: Vec<&str> = items.iter().map(|c| c.value.as_str()).collect();
            assert_eq!(values, ["git"]);
        }
        other => panic!("unexpected {other:?}"),
    }
    let out = zsh.handle_request(ShellRequest::Names, Micros(0));
    assert!(matches!(frames(&out).first(), Some(ShellFrame::Names(n)) if n.aliases == ["ll"]));
}

#[test]
fn registered_programs_override_builtins() {
    let mut zsh = FakeZsh::new(NONCE);
    zsh.register_command(
        "build",
        vec![
            ZshStep::Output(b"compiling".to_vec()),
            ZshStep::Sleep(Micros::from_millis(30)),
            ZshStep::Output(b" ok\r\n".to_vec()),
            ZshStep::Finish(0),
        ],
    );
    zsh.boot(Micros(0));
    let first = submit(&mut zsh, "build", Micros(0));
    assert!(pty_bytes(&first).ends_with(b"compiling"));
    let rest = zsh.poll(Micros::from_millis(30));
    assert!(pty_bytes(&rest).starts_with(b" ok\r\n"));
    assert_eq!(zsh.phase(), ZshPhase::Prompt);
}

#[test]
fn rng_split_chunks_is_seed_deterministic() {
    let data = marker("end;1;0;1700000000.000000");
    let a: Vec<Vec<u8>> = SimRng::new(77)
        .split_chunks(&data)
        .into_iter()
        .map(<[u8]>::to_vec)
        .collect();
    let b: Vec<Vec<u8>> = SimRng::new(77)
        .split_chunks(&data)
        .into_iter()
        .map(<[u8]>::to_vec)
        .collect();
    assert_eq!(a, b);
    assert_eq!(a.concat(), data);
}
