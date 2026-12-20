//! Acceptance tests for the keymap contract, completion `MenuState`, and `GhostState`.

use zdeck_core::complete::{RankedCandidate, merge_and_rank};
use zdeck_core::keymap::{KeymapContext, resolve};
use zdeck_core::menu::{GhostState, MenuState};
use zdeck_core::{
    Action, Candidate, CandidateKind, CursorPositionKind, InputEvent, Key, KeyCode, Modifiers,
    SourceId, Suffix,
};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const fn key(code: KeyCode) -> InputEvent {
    InputEvent::Key(Key::plain(code))
}

const fn ctrl(ch: char) -> InputEvent {
    InputEvent::Key(Key::ctrl(ch))
}

const fn alt(ch: char) -> InputEvent {
    InputEvent::Key(Key::alt(ch))
}

const fn with_mods(code: KeyCode, modifiers: Modifiers) -> InputEvent {
    InputEvent::Key(Key { code, modifiers })
}

const fn ch(c: char) -> InputEvent {
    InputEvent::Key(Key::char(c))
}

const PROMPT: KeymapContext = KeymapContext {
    overlay_open: false,
    menu_open: false,
    menu_has_selection: false,
    has_ghost_at_eol: false,
    buffer_empty: false,
    multiline: false,
};

const MENU_SPECULATIVE: KeymapContext = KeymapContext {
    menu_open: true,
    ..PROMPT
};

const MENU_SELECTED: KeymapContext = KeymapContext {
    menu_open: true,
    menu_has_selection: true,
    ..PROMPT
};

const GHOST: KeymapContext = KeymapContext {
    has_ghost_at_eol: true,
    ..PROMPT
};

const OVERLAY: KeymapContext = KeymapContext {
    overlay_open: true,
    ..PROMPT
};

/// Every combination of the six context flags.
fn all_contexts() -> Vec<KeymapContext> {
    (0u8..64)
        .map(|bits| KeymapContext {
            overlay_open: bits & 1 != 0,
            menu_open: bits & 2 != 0,
            menu_has_selection: bits & 4 != 0,
            has_ghost_at_eol: bits & 8 != 0,
            buffer_empty: bits & 16 != 0,
            multiline: bits & 32 != 0,
        })
        .collect()
}

fn check(table: &[(InputEvent, KeymapContext, Action)]) {
    for (event, ctx, expected) in table {
        assert_eq!(
            &resolve(event, *ctx),
            expected,
            "event {event:?} in context {ctx:?}"
        );
    }
}

fn candidate(value: &str, kind: CandidateKind, tag: Option<&str>) -> Candidate {
    Candidate {
        value: value.into(),
        display: value.into(),
        description: Some(format!("about {value}")),
        tag: tag.map(str::to_owned),
        kind,
        source: SourceId::Carapace,
        weight: None,
        suffix: Suffix::Space,
    }
}

fn ranked(value: &str) -> RankedCandidate {
    ranked_kind(value, CandidateKind::Subcommand)
}

fn ranked_kind(value: &str, kind: CandidateKind) -> RankedCandidate {
    RankedCandidate {
        candidate: candidate(value, kind, None),
        match_indices: Vec::new(),
        class: zdeck_core::complete::MatchClass::Prefix,
    }
}

fn ranked_tag(value: &str, tag: &str) -> RankedCandidate {
    RankedCandidate {
        candidate: candidate(value, CandidateKind::Subcommand, Some(tag)),
        match_indices: Vec::new(),
        class: zdeck_core::complete::MatchClass::Prefix,
    }
}

fn list(values: &[&str]) -> Vec<RankedCandidate> {
    values.iter().map(|value| ranked(value)).collect()
}

fn numbered(count: usize) -> Vec<RankedCandidate> {
    (0..count)
        .map(|index| ranked(&format!("item{index:02}")))
        .collect()
}

fn selected_value(menu: &MenuState) -> Option<&str> {
    menu.selected_candidate()
        .map(|item| item.candidate.value.as_str())
}

// ---------------------------------------------------------------------------
// Keymap: Enter invariant
// ---------------------------------------------------------------------------

#[test]
fn enter_with_speculative_menu_submits() {
    check(&[
        (key(KeyCode::Enter), PROMPT, Action::Submit),
        (key(KeyCode::Enter), MENU_SPECULATIVE, Action::Submit),
        (key(KeyCode::Enter), MENU_SELECTED, Action::MenuAccept),
        (key(KeyCode::Enter), GHOST, Action::Submit),
        (ctrl('m'), PROMPT, Action::Submit),
        (ctrl('j'), MENU_SELECTED, Action::MenuAccept),
        // A stale selection flag without an open menu must not swallow Enter.
        (
            key(KeyCode::Enter),
            KeymapContext {
                menu_has_selection: true,
                ..PROMPT
            },
            Action::Submit,
        ),
    ]);
}

#[test]
fn enter_is_never_dropped_in_any_prompt_context() {
    for ctx in all_contexts() {
        let action = resolve(&key(KeyCode::Enter), ctx);
        let expected = if ctx.overlay_open || (ctx.menu_open && ctx.menu_has_selection) {
            Action::MenuAccept
        } else {
            Action::Submit
        };
        assert_eq!(action, expected, "context {ctx:?}");
    }
}

#[test]
fn modified_enter_inserts_newline() {
    for ctx in all_contexts().into_iter().filter(|ctx| !ctx.overlay_open) {
        assert_eq!(
            resolve(&with_mods(KeyCode::Enter, Modifiers::ALT), ctx),
            Action::InsertNewline
        );
        assert_eq!(
            resolve(&with_mods(KeyCode::Enter, Modifiers::SHIFT), ctx),
            Action::InsertNewline
        );
    }
}

#[test]
fn paste_never_submits() {
    for ctx in all_contexts() {
        assert_eq!(
            resolve(&InputEvent::Paste("ls\n".into()), ctx),
            Action::Paste("ls\n".into())
        );
    }
}

// ---------------------------------------------------------------------------
// Keymap: completion and menu navigation
// ---------------------------------------------------------------------------

#[test]
fn tab_and_backtab_drive_completion() {
    for ctx in [PROMPT, MENU_SPECULATIVE, MENU_SELECTED, GHOST] {
        check(&[
            (key(KeyCode::Tab), ctx, Action::TabComplete),
            (key(KeyCode::BackTab), ctx, Action::TabCompletePrev),
            (
                with_mods(KeyCode::Tab, Modifiers::SHIFT),
                ctx,
                Action::TabCompletePrev,
            ),
            (
                with_mods(KeyCode::BackTab, Modifiers::SHIFT),
                ctx,
                Action::TabCompletePrev,
            ),
        ]);
    }
}

#[test]
fn open_menu_captures_vertical_navigation() {
    for ctx in [
        MENU_SPECULATIVE,
        MENU_SELECTED,
        KeymapContext {
            multiline: true,
            ..MENU_SPECULATIVE
        },
    ] {
        check(&[
            (key(KeyCode::Down), ctx, Action::MenuNext),
            (ctrl('n'), ctx, Action::MenuNext),
            (key(KeyCode::PageDown), ctx, Action::MenuPageDown),
            (key(KeyCode::PageUp), ctx, Action::MenuPageUp),
        ]);
    }
    check(&[
        (key(KeyCode::Up), MENU_SELECTED, Action::MenuPrev),
        (ctrl('p'), MENU_SELECTED, Action::MenuPrev),
        (
            key(KeyCode::Up),
            KeymapContext {
                multiline: true,
                ..MENU_SELECTED
            },
            Action::MenuPrev,
        ),
    ]);
}

#[test]
fn up_reaches_history_while_speculative_menu_has_no_selection() {
    let multi = KeymapContext {
        multiline: true,
        ..MENU_SPECULATIVE
    };
    check(&[
        (key(KeyCode::Up), MENU_SPECULATIVE, Action::HistoryPrev),
        (ctrl('p'), MENU_SPECULATIVE, Action::HistoryPrev),
        (key(KeyCode::Up), multi, Action::MoveUp),
        (ctrl('p'), multi, Action::MoveUp),
        // Down enters the speculative menu instead of walking history.
        (key(KeyCode::Down), MENU_SPECULATIVE, Action::MenuNext),
        (ctrl('n'), MENU_SPECULATIVE, Action::MenuNext),
        (key(KeyCode::Down), multi, Action::MenuNext),
    ]);
}

#[test]
fn up_is_never_menu_prev_without_a_selection() {
    for ctx in all_contexts() {
        if ctx.overlay_open || ctx.menu_has_selection {
            continue;
        }
        for event in [key(KeyCode::Up), ctrl('p')] {
            let action = resolve(&event, ctx);
            let expected = if ctx.multiline {
                Action::MoveUp
            } else {
                Action::HistoryPrev
            };
            assert_eq!(action, expected, "event {event:?} in context {ctx:?}");
        }
    }
}

#[test]
fn down_from_speculative_menu_selects_first_row() {
    let mut menu = MenuState::new();
    menu.open_with(list(&["alpha", "beta"]), false);
    let ctx = KeymapContext {
        menu_open: menu.is_open(),
        menu_has_selection: menu.selected().is_some(),
        ..PROMPT
    };
    assert_eq!(resolve(&key(KeyCode::Down), ctx), Action::MenuNext);
    menu.select_next(5);
    assert_eq!(selected_value(&menu), Some("alpha"));
}

#[test]
fn up_down_with_menu_closed_depend_on_multiline() {
    let multi = KeymapContext {
        multiline: true,
        ..PROMPT
    };
    check(&[
        (key(KeyCode::Up), PROMPT, Action::HistoryPrev),
        (ctrl('p'), PROMPT, Action::HistoryPrev),
        (key(KeyCode::Down), PROMPT, Action::HistoryNext),
        (ctrl('n'), PROMPT, Action::HistoryNext),
        (key(KeyCode::Up), multi, Action::MoveUp),
        (ctrl('p'), multi, Action::MoveUp),
        (key(KeyCode::Down), multi, Action::MoveDown),
        (ctrl('n'), multi, Action::MoveDown),
        (key(KeyCode::PageUp), PROMPT, Action::Noop),
        (key(KeyCode::PageDown), PROMPT, Action::Noop),
    ]);
}

#[test]
fn escape_dismisses_and_never_edits() {
    for ctx in all_contexts() {
        assert_eq!(resolve(&key(KeyCode::Escape), ctx), Action::Dismiss);
    }
}

// ---------------------------------------------------------------------------
// Keymap: ghost text
// ---------------------------------------------------------------------------

#[test]
fn ghost_accept_only_at_end_of_line() {
    check(&[
        (key(KeyCode::Right), GHOST, Action::AcceptGhost),
        (key(KeyCode::End), GHOST, Action::AcceptGhost),
        (ctrl('e'), GHOST, Action::AcceptGhost),
        (alt('f'), GHOST, Action::AcceptGhostWord),
        // Without ghost at EOL (mid-line or no suggestion) they move the cursor.
        (key(KeyCode::Right), PROMPT, Action::MoveRight),
        (key(KeyCode::End), PROMPT, Action::MoveLineEnd),
        (ctrl('e'), PROMPT, Action::MoveLineEnd),
        (alt('f'), PROMPT, Action::MoveWordRight),
        // Ctrl-Right is plain word motion even with ghost text.
        (
            with_mods(KeyCode::Right, Modifiers::CTRL),
            GHOST,
            Action::MoveWordRight,
        ),
        // Left never accepts.
        (key(KeyCode::Left), GHOST, Action::MoveLeft),
    ]);
}

#[test]
fn open_menu_does_not_block_ghost_or_editing_keys() {
    let ctx = KeymapContext {
        has_ghost_at_eol: true,
        ..MENU_SELECTED
    };
    check(&[
        (key(KeyCode::Right), ctx, Action::AcceptGhost),
        (ch('x'), ctx, Action::InsertChar('x')),
        (key(KeyCode::Backspace), ctx, Action::DeleteBackward),
    ]);
}

// ---------------------------------------------------------------------------
// Keymap: overlay precedence
// ---------------------------------------------------------------------------

#[test]
fn overlay_takes_precedence() {
    for ctx in all_contexts().into_iter().filter(|ctx| ctx.overlay_open) {
        check(&[
            (key(KeyCode::Escape), ctx, Action::Dismiss),
            (ctrl('c'), ctx, Action::Dismiss),
            (key(KeyCode::Enter), ctx, Action::MenuAccept),
            (key(KeyCode::Up), ctx, Action::MenuPrev),
            (ctrl('p'), ctx, Action::MenuPrev),
            (key(KeyCode::Down), ctx, Action::MenuNext),
            (ctrl('n'), ctx, Action::MenuNext),
            (key(KeyCode::PageUp), ctx, Action::MenuPageUp),
            (key(KeyCode::PageDown), ctx, Action::MenuPageDown),
            (key(KeyCode::Backspace), ctx, Action::DeleteBackward),
            (ctrl('h'), ctx, Action::DeleteBackward),
            (ctrl('u'), ctx, Action::KillToStart),
            (ch('a'), ctx, Action::InsertChar('a')),
            (
                with_mods(KeyCode::Char('A'), Modifiers::SHIFT),
                ctx,
                Action::InsertChar('A'),
            ),
            (
                InputEvent::Paste("foo".into()),
                ctx,
                Action::Paste("foo".into()),
            ),
            // Prompt-only bindings are swallowed while the overlay is open.
            (key(KeyCode::Right), ctx, Action::Noop),
            (key(KeyCode::Tab), ctx, Action::OverlayToggleMark),
            (ctrl('r'), ctx, Action::Noop),
            (ctrl('t'), ctx, Action::Noop),
            (key(KeyCode::F(2)), ctx, Action::Noop),
            (ctrl('z'), ctx, Action::Noop),
            (ctrl('k'), ctx, Action::Noop),
        ]);
    }
}

#[test]
fn overlay_open_with_empty_buffer_does_not_suspend() {
    let ctx = KeymapContext {
        buffer_empty: true,
        ..OVERLAY
    };
    assert_eq!(resolve(&ctrl('z'), ctx), Action::Noop);
}

// ---------------------------------------------------------------------------
// Keymap: line editor contract
// ---------------------------------------------------------------------------

#[test]
fn control_shortcuts_table() {
    check(&[
        (ctrl('c'), PROMPT, Action::CancelLine),
        (ctrl('c'), MENU_SELECTED, Action::CancelLine),
        (ctrl('r'), PROMPT, Action::OpenHistoryOverlay),
        (alt('c'), PROMPT, Action::OpenDirectoryOverlay),
        (ctrl('l'), PROMPT, Action::ClearScreen),
        (ctrl('a'), PROMPT, Action::MoveLineStart),
        (key(KeyCode::Home), PROMPT, Action::MoveLineStart),
        (ctrl('e'), PROMPT, Action::MoveLineEnd),
        (key(KeyCode::End), PROMPT, Action::MoveLineEnd),
        (ctrl('b'), PROMPT, Action::MoveLeft),
        (key(KeyCode::Left), PROMPT, Action::MoveLeft),
        (ctrl('f'), PROMPT, Action::MoveRight),
        (key(KeyCode::Right), PROMPT, Action::MoveRight),
        (alt('b'), PROMPT, Action::MoveWordLeft),
        (
            with_mods(KeyCode::Left, Modifiers::CTRL),
            PROMPT,
            Action::MoveWordLeft,
        ),
        (alt('f'), PROMPT, Action::MoveWordRight),
        (
            with_mods(KeyCode::Right, Modifiers::CTRL),
            PROMPT,
            Action::MoveWordRight,
        ),
        (ctrl('d'), PROMPT, Action::DeleteForward),
        (key(KeyCode::Delete), PROMPT, Action::DeleteForward),
        (ctrl('h'), PROMPT, Action::DeleteBackward),
        (key(KeyCode::Backspace), PROMPT, Action::DeleteBackward),
        (ctrl('w'), PROMPT, Action::DeleteWordBackward),
        (
            with_mods(KeyCode::Backspace, Modifiers::ALT),
            PROMPT,
            Action::DeletePathSegmentBackward,
        ),
        (ctrl('k'), PROMPT, Action::KillToEnd),
        (ctrl('u'), PROMPT, Action::KillToStart),
        (ctrl('y'), PROMPT, Action::Yank),
        (alt('y'), PROMPT, Action::YankPop),
        (ctrl('_'), PROMPT, Action::Undo),
        (ctrl('/'), PROMPT, Action::Undo),
        (alt('_'), PROMPT, Action::Redo),
        (key(KeyCode::F(1)), PROMPT, Action::ToggleInfoPanel),
        (key(KeyCode::F(2)), PROMPT, Action::OpenThemeOverlay),
        (key(KeyCode::F(3)), PROMPT, Action::OpenTasksOverlay),
        (alt('t'), PROMPT, Action::OpenTasksOverlay),
        (ctrl('t'), PROMPT, Action::OpenFilesOverlay),
        (alt('.'), PROMPT, Action::InsertLastArg),
        (ctrl('q'), PROMPT, Action::Noop),
    ]);
}

#[test]
fn ctrl_d_is_eof_on_empty_buffer_and_delete_forward_otherwise() {
    let empty = KeymapContext {
        buffer_empty: true,
        ..PROMPT
    };
    check(&[
        (ctrl('d'), empty, Action::Eof),
        (ctrl('d'), PROMPT, Action::DeleteForward),
        (
            ctrl('d'),
            KeymapContext {
                multiline: true,
                ..PROMPT
            },
            Action::DeleteForward,
        ),
        // Delete never ends the session, even on an empty buffer.
        (key(KeyCode::Delete), empty, Action::DeleteForward),
        // An open overlay keeps the keyboard; Ctrl-D never leaks out as Eof.
        (
            ctrl('d'),
            KeymapContext {
                overlay_open: true,
                ..empty
            },
            Action::VisitOutput,
        ),
    ]);
    for ctx in all_contexts() {
        let action = resolve(&ctrl('d'), ctx);
        assert_eq!(
            action == Action::Eof,
            ctx.buffer_empty && !ctx.overlay_open,
            "context {ctx:?} resolved to {action:?}"
        );
    }
}

#[test]
fn ctrl_z_suspends_only_on_empty_buffer() {
    let empty = KeymapContext {
        buffer_empty: true,
        ..PROMPT
    };
    check(&[
        (ctrl('z'), empty, Action::SuspendOrFg),
        (ctrl('z'), PROMPT, Action::Noop),
    ]);
}

#[test]
fn printable_characters_insert() {
    check(&[
        (ch('a'), PROMPT, Action::InsertChar('a')),
        (ch(' '), PROMPT, Action::InsertChar(' ')),
        (ch('é'), MENU_SELECTED, Action::InsertChar('é')),
        (
            with_mods(KeyCode::Char('Q'), Modifiers::SHIFT),
            PROMPT,
            Action::InsertChar('Q'),
        ),
    ]);
}

#[test]
fn non_key_events_are_noops() {
    for ctx in all_contexts() {
        for event in [
            InputEvent::FocusGained,
            InputEvent::FocusLost,
            InputEvent::Raw(vec![0x1b, b'[', b'9', b'9', b'~']),
        ] {
            assert_eq!(resolve(&event, ctx), Action::Noop);
        }
    }
}

// ---------------------------------------------------------------------------
// MenuState
// ---------------------------------------------------------------------------

#[test]
fn speculative_open_has_no_selection() {
    let mut menu = MenuState::new();
    menu.open_with(list(&["checkout", "cherry-pick"]), false);
    assert!(menu.is_open());
    assert_eq!(menu.selected(), None);
    assert!(menu.selected_candidate().is_none());

    menu.open_with(list(&["checkout", "cherry-pick"]), true);
    assert_eq!(menu.selected(), Some(0));
    assert_eq!(selected_value(&menu), Some("checkout"));

    menu.close();
    assert!(!menu.is_open());
    assert_eq!(menu.selected(), None);
    assert_eq!(menu.scroll_offset(), 0);
}

#[test]
fn open_with_empty_list_stays_closed() {
    let mut menu = MenuState::new();
    menu.open_with(Vec::new(), true);
    assert!(!menu.is_open());
    assert_eq!(menu.selected(), None);
}

#[test]
fn selection_wraps_and_tracks_scroll_window() {
    let mut menu = MenuState::new();
    menu.open_with(numbered(10), false);

    menu.select_next(4);
    assert_eq!(menu.selected(), Some(0));
    for expected in 1..=3 {
        menu.select_next(4);
        assert_eq!(menu.selected(), Some(expected));
        assert_eq!(menu.scroll_offset(), 0);
    }
    menu.select_next(4);
    assert_eq!(menu.selected(), Some(4));
    assert_eq!(menu.scroll_offset(), 1);

    for _ in 0..5 {
        menu.select_next(4);
    }
    assert_eq!(menu.selected(), Some(9));
    assert_eq!(menu.scroll_offset(), 6);

    menu.select_next(4);
    assert_eq!(menu.selected(), Some(0));
    assert_eq!(menu.scroll_offset(), 0);

    menu.select_prev(4);
    assert_eq!(menu.selected(), Some(9));
    assert_eq!(menu.scroll_offset(), 6);
}

#[test]
fn select_prev_from_no_selection_picks_last() {
    let mut menu = MenuState::new();
    menu.open_with(numbered(3), false);
    menu.select_prev(10);
    assert_eq!(menu.selected(), Some(2));
}

#[test]
fn paging_clamps_to_bounds() {
    let mut menu = MenuState::new();
    menu.open_with(numbered(10), false);

    menu.page_down(4);
    assert_eq!(menu.selected(), Some(3));
    assert_eq!(menu.scroll_offset(), 0);
    menu.page_down(4);
    assert_eq!(menu.selected(), Some(7));
    assert_eq!(menu.scroll_offset(), 4);
    menu.page_down(4);
    assert_eq!(menu.selected(), Some(9));
    assert_eq!(menu.scroll_offset(), 6);

    menu.page_up(4);
    assert_eq!(menu.selected(), Some(5));
    assert_eq!(menu.scroll_offset(), 5);
    menu.page_up(4);
    assert_eq!(menu.selected(), Some(1));
    assert_eq!(menu.scroll_offset(), 1);
    menu.page_up(4);
    assert_eq!(menu.selected(), Some(0));
    assert_eq!(menu.scroll_offset(), 0);

    let mut fresh = MenuState::new();
    fresh.open_with(numbered(10), false);
    fresh.page_up(4);
    assert_eq!(fresh.selected(), Some(0));
}

#[test]
fn navigation_on_empty_menu_is_noop() {
    let mut menu = MenuState::new();
    menu.select_next(5);
    menu.select_prev(5);
    menu.page_down(5);
    menu.page_up(5);
    assert_eq!(menu.selected(), None);
    assert_eq!(menu.scroll_offset(), 0);
}

#[test]
fn zero_max_visible_never_panics() {
    let mut menu = MenuState::new();
    menu.open_with(numbered(5), false);
    menu.select_next(0);
    menu.page_down(0);
    menu.page_up(0);
    menu.select_prev(0);
    assert_eq!(menu.to_view(0).rows.len(), 0);
    assert!(menu.selected().is_some());
}

#[test]
fn update_preserves_selection_by_identity_across_reorder() {
    let mut menu = MenuState::new();
    menu.open_with(list(&["checkout", "cherry-pick", "commit"]), false);
    menu.select_next(5);
    menu.select_next(5);
    assert_eq!(selected_value(&menu), Some("cherry-pick"));

    // A late provider reply reorders the list and adds new entries.
    menu.update_candidates(
        list(&["clean", "commit", "clone", "cherry-pick", "checkout"]),
        5,
    );
    assert!(menu.is_open());
    assert_eq!(menu.selected(), Some(3));
    assert_eq!(selected_value(&menu), Some("cherry-pick"));
}

#[test]
fn update_does_not_create_selection_for_speculative_menu() {
    let mut menu = MenuState::new();
    menu.open_with(list(&["checkout"]), false);
    menu.update_candidates(list(&["checkout", "commit"]), 5);
    assert_eq!(menu.selected(), None);
    assert_eq!(resolve_enter(&menu), Action::Submit);
}

fn resolve_enter(menu: &MenuState) -> Action {
    resolve(
        &key(KeyCode::Enter),
        KeymapContext {
            menu_open: menu.is_open(),
            menu_has_selection: menu.selected().is_some(),
            ..PROMPT
        },
    )
}

#[test]
fn update_clears_selection_when_candidate_disappears() {
    let mut menu = MenuState::new();
    menu.open_with(list(&["checkout", "cherry-pick"]), true);
    menu.update_candidates(list(&["commit", "clone"]), 5);
    assert!(menu.is_open());
    assert_eq!(menu.selected(), None);
    assert_eq!(resolve_enter(&menu), Action::Submit);
}

#[test]
fn identity_includes_kind() {
    let mut menu = MenuState::new();
    menu.open_with(
        vec![
            ranked_kind("main", CandidateKind::Branch),
            ranked_kind("main", CandidateKind::File),
        ],
        false,
    );
    menu.select_prev(5);
    assert_eq!(
        menu.selected_candidate().map(|item| item.candidate.kind),
        Some(CandidateKind::File)
    );
    menu.update_candidates(
        vec![
            ranked_kind("main", CandidateKind::File),
            ranked_kind("main", CandidateKind::Directory),
            ranked_kind("main", CandidateKind::Branch),
        ],
        5,
    );
    assert_eq!(menu.selected(), Some(0));
    assert_eq!(
        menu.selected_candidate().map(|item| item.candidate.kind),
        Some(CandidateKind::File)
    );
}

#[test]
fn update_scrolls_to_keep_moved_selection_visible() {
    let mut menu = MenuState::new();
    menu.open_with(numbered(20), true);
    assert_eq!(menu.scroll_offset(), 0);

    let mut reordered = numbered(20);
    reordered.reverse();
    menu.update_candidates(reordered, 5);
    assert_eq!(selected_value(&menu), Some("item00"));
    assert_eq!(menu.selected(), Some(19));
    assert_eq!(menu.scroll_offset(), 15);

    // Moving it back to the top scrolls back up.
    menu.update_candidates(numbered(20), 5);
    assert_eq!(menu.selected(), Some(0));
    assert_eq!(menu.scroll_offset(), 0);
}

#[test]
fn update_clamps_scroll_when_list_shrinks() {
    let mut menu = MenuState::new();
    menu.open_with(numbered(20), false);
    for _ in 0..15 {
        menu.select_next(5);
    }
    assert_eq!(menu.scroll_offset(), 10);
    menu.update_candidates(numbered(3), 5);
    assert_eq!(menu.scroll_offset(), 0);
    assert_eq!(menu.selected(), None);
}

#[test]
fn update_with_empty_list_closes() {
    let mut menu = MenuState::new();
    menu.open_with(numbered(3), true);
    menu.update_candidates(Vec::new(), 5);
    assert!(!menu.is_open());
    assert_eq!(menu.selected(), None);
}

#[test]
fn identity_survives_every_seeded_permutation() {
    let base = numbered(12);
    let mut state = 0x5eed_u64;
    for _ in 0..200 {
        let mut menu = MenuState::new();
        menu.open_with(base.clone(), false);
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let steps = usize::try_from(state >> 60).unwrap();
        for _ in 0..=steps {
            menu.select_next(4);
        }
        let before = selected_value(&menu).map(str::to_owned);

        let mut shuffled = base.clone();
        for i in (1..shuffled.len()).rev() {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let j = usize::try_from((state >> 33) % u64::try_from(i + 1).unwrap()).unwrap();
            shuffled.swap(i, j);
        }
        menu.update_candidates(shuffled, 4);

        assert_eq!(selected_value(&menu).map(str::to_owned), before);
        let selected = menu.selected().unwrap();
        assert!(selected >= menu.scroll_offset());
        assert!(selected < menu.scroll_offset() + 4);
        assert!(menu.scroll_offset() <= menu.items().len() - 4);
    }
}

#[test]
fn refilter_narrows_locally_and_preserves_selection() {
    let position = CursorPositionKind::SubcommandOrArg;
    let raw: Vec<Candidate> = ["checkout", "cherry-pick", "commit", "clone", "clean"]
        .iter()
        .map(|value| candidate(value, CandidateKind::Subcommand, None))
        .collect();
    let mut menu = MenuState::new();
    menu.open_with(merge_and_rank(&raw, "c", &position), false);
    assert_eq!(menu.items().len(), 5);

    while selected_value(&menu) != Some("checkout") {
        menu.select_next(3);
    }

    menu.refilter("ch", &position, 3);
    let values: Vec<_> = menu
        .items()
        .iter()
        .map(|item| item.candidate.value.as_str())
        .collect();
    assert_eq!(values, ["checkout", "cherry-pick"]);
    assert_eq!(selected_value(&menu), Some("checkout"));
    assert!(
        menu.items()
            .iter()
            .all(|item| !item.match_indices.is_empty())
    );

    menu.refilter("cherr", &position, 3);
    assert_eq!(menu.items().len(), 1);
    assert_eq!(menu.selected(), None);
    assert!(menu.is_open());

    menu.refilter("zzz", &position, 3);
    assert!(!menu.is_open());
    assert_eq!(menu.items().len(), 0);
}

#[test]
fn view_shows_scroll_window_and_selection() {
    let mut menu = MenuState::new();
    menu.open_with(numbered(10), false);
    for _ in 0..6 {
        menu.select_next(4);
    }
    let view = menu.to_view(4);
    assert_eq!(view.total_count, 10);
    assert_eq!(view.selected, Some(5));
    assert_eq!(view.scroll_offset, 2);
    let displays: Vec<_> = view.rows.iter().map(|row| row.display.as_str()).collect();
    assert_eq!(displays, ["item02", "item03", "item04", "item05"]);
    let flags: Vec<_> = view.rows.iter().map(|row| row.selected).collect();
    assert_eq!(flags, [false, false, false, true]);
    assert_eq!(view.rows[3].description.as_deref(), Some("about item05"));
    assert_eq!(view.rows[3].kind, CandidateKind::Subcommand);
}

#[test]
fn view_carries_match_indices() {
    let position = CursorPositionKind::SubcommandOrArg;
    let raw = [candidate("checkout", CandidateKind::Subcommand, None)];
    let mut menu = MenuState::new();
    menu.open_with(merge_and_rank(&raw, "ch", &position), false);
    let view = menu.to_view(5);
    assert_eq!(view.rows[0].match_indices, menu.items()[0].match_indices);
    assert_ne!(view.rows[0].match_indices.len(), 0);
    assert_eq!(view.selected, None);
    assert!(view.rows.iter().all(|row| !row.selected));
}

#[test]
fn view_marks_group_headers_and_repeats_on_scroll() {
    let mut menu = MenuState::new();
    menu.open_with(
        vec![
            ranked_tag("main", "branches"),
            ranked_tag("dev", "branches"),
            ranked_tag("v1.0", "tags"),
            ranked_tag("v2.0", "tags"),
            ranked("HEAD"),
            ranked_tag("origin", "remotes"),
        ],
        false,
    );
    let groups: Vec<_> = menu
        .to_view(10)
        .rows
        .iter()
        .map(|row| row.group.clone())
        .collect();
    assert_eq!(
        groups,
        [
            Some("branches".to_owned()),
            None,
            Some("tags".to_owned()),
            None,
            None,
            Some("remotes".to_owned()),
        ]
    );

    // Scroll into the middle of the "tags" group: its header is repeated.
    for _ in 0..5 {
        menu.select_next(3);
    }
    assert_eq!(menu.scroll_offset(), 2);
    let groups: Vec<_> = menu
        .to_view(3)
        .rows
        .iter()
        .map(|row| row.group.clone())
        .collect();
    assert_eq!(groups, [Some("tags".to_owned()), None, None]);

    menu.select_next(3);
    assert_eq!(menu.scroll_offset(), 3);
    let groups: Vec<_> = menu
        .to_view(3)
        .rows
        .iter()
        .map(|row| row.group.clone())
        .collect();
    assert_eq!(
        groups,
        [Some("tags".to_owned()), None, Some("remotes".to_owned())]
    );
}

#[test]
fn interleaved_tags_are_grouped_so_each_header_prints_once() {
    let mut menu = MenuState::new();
    menu.open_with(
        vec![
            ranked_tag("main", "branches"),
            ranked_tag("v1.0", "tags"),
            ranked_tag("dev", "branches"),
            ranked("HEAD"),
            ranked_tag("v2.0", "tags"),
            ranked_tag("origin", "remotes"),
            ranked_tag("fix", "branches"),
        ],
        false,
    );
    let values: Vec<_> = menu
        .items()
        .iter()
        .map(|item| item.candidate.value.as_str())
        .collect();
    // Groups follow their best-ranked member; members keep rank order.
    assert_eq!(
        values,
        ["main", "dev", "fix", "v1.0", "v2.0", "HEAD", "origin"]
    );
    let headers: Vec<_> = menu
        .to_view(10)
        .rows
        .iter()
        .filter_map(|row| row.group.clone())
        .collect();
    assert_eq!(headers, ["branches", "tags", "remotes"]);
}

#[test]
fn grouping_is_stable_and_idempotent() {
    let input = vec![
        ranked_tag("a", "x"),
        ranked_tag("b", "y"),
        ranked_tag("c", "x"),
        ranked_tag("d", "y"),
    ];
    let once = zdeck_core::menu::group_by_tag(input);
    let twice = zdeck_core::menu::group_by_tag(once.clone());
    assert_eq!(once, twice);
    let values: Vec<_> = once
        .iter()
        .map(|item| item.candidate.value.as_str())
        .collect();
    assert_eq!(values, ["a", "c", "b", "d"]);
}

#[test]
fn update_candidates_regroups_and_keeps_selection_identity() {
    let mut menu = MenuState::new();
    menu.open_with(
        vec![ranked_tag("main", "branches"), ranked_tag("v1.0", "tags")],
        false,
    );
    menu.select_next(5);
    menu.select_next(5);
    assert_eq!(selected_value(&menu), Some("v1.0"));

    menu.update_candidates(
        vec![
            ranked_tag("v2.0", "tags"),
            ranked_tag("main", "branches"),
            ranked_tag("v1.0", "tags"),
        ],
        5,
    );
    let values: Vec<_> = menu
        .items()
        .iter()
        .map(|item| item.candidate.value.as_str())
        .collect();
    assert_eq!(values, ["v2.0", "v1.0", "main"]);
    assert_eq!(selected_value(&menu), Some("v1.0"));
    assert_eq!(menu.selected(), Some(1));
}

#[test]
fn refilter_keeps_groups_contiguous() {
    let position = CursorPositionKind::SubcommandOrArg;
    let raw = [
        candidate("checkout", CandidateKind::Subcommand, Some("subcommands")),
        candidate(
            "cherry-pick",
            CandidateKind::Subcommand,
            Some("subcommands"),
        ),
        candidate("c-alias", CandidateKind::Subcommand, Some("aliases")),
        candidate("ci", CandidateKind::Subcommand, Some("aliases")),
    ];
    let mut menu = MenuState::new();
    menu.open_with(merge_and_rank(&raw, "c", &position), false);
    menu.refilter("c", &position, 10);
    let view = menu.to_view(10);
    let headers = view.rows.iter().filter(|row| row.group.is_some()).count();
    assert_eq!(headers, 2);
}

// ---------------------------------------------------------------------------
// GhostState
// ---------------------------------------------------------------------------

#[test]
fn ghost_survives_matching_keystrokes_without_flicker() {
    let mut ghost = GhostState::new();
    ghost.set_suggestion("git", Some("git status --short".into()));
    let mut buffer = String::from("git");
    for ch in " status --shor".chars() {
        buffer.push(ch);
        ghost.update_for_buffer(&buffer);
        assert_eq!(
            ghost.suggestion(),
            Some("git status --short"),
            "at {buffer:?}"
        );
        assert!(ghost.suffix_for(&buffer).is_some());
    }
    assert_eq!(ghost.suffix_for(&buffer), Some("t"));
}

#[test]
fn ghost_clears_on_divergence_and_full_match() {
    let mut ghost = GhostState::new();
    ghost.set_suggestion("git", Some("git status".into()));
    ghost.update_for_buffer("git x");
    assert_eq!(ghost.suggestion(), None);
    assert_eq!(ghost.suffix_for("git x"), None);

    ghost.set_suggestion("git", Some("git status".into()));
    ghost.update_for_buffer("git status");
    assert_eq!(ghost.suggestion(), None);

    ghost.set_suggestion("git", Some("git status".into()));
    ghost.update_for_buffer("");
    assert_eq!(ghost.suggestion(), None);
}

#[test]
fn ghost_backspace_within_prefix_keeps_suggestion() {
    let mut ghost = GhostState::new();
    ghost.set_suggestion("git st", Some("git status".into()));
    ghost.update_for_buffer("git s");
    assert_eq!(ghost.suffix_for("git s"), Some("tatus"));
}

#[test]
fn set_suggestion_rejects_stale_or_non_extending_text() {
    let mut ghost = GhostState::new();
    ghost.set_suggestion("git", Some("cargo test".into()));
    assert_eq!(ghost.suggestion(), None);
    ghost.set_suggestion("git", Some("git".into()));
    assert_eq!(ghost.suggestion(), None);
    ghost.set_suggestion("", Some("git".into()));
    assert_eq!(ghost.suggestion(), None);
    ghost.set_suggestion("git", Some("git log".into()));
    assert_eq!(ghost.suggestion(), Some("git log"));
    ghost.set_suggestion("git", None);
    assert_eq!(ghost.suggestion(), None);

    ghost.set_suggestion("git", Some("git log".into()));
    ghost.clear();
    assert_eq!(ghost.suffix_for("git"), None);
}

#[test]
fn suffix_for_requires_matching_buffer() {
    let mut ghost = GhostState::new();
    ghost.set_suggestion("ls", Some("ls -la".into()));
    assert_eq!(ghost.suffix_for("ls"), Some(" -la"));
    assert_eq!(ghost.suffix_for("ls -l"), Some("a"));
    assert_eq!(ghost.suffix_for("cd"), None);
    assert_eq!(ghost.suffix_for("ls -la"), None);
    assert_eq!(ghost.suffix_for(""), None);
}

#[test]
fn next_word_accepts_words_and_path_segments() {
    let mut ghost = GhostState::new();
    ghost.set_suggestion("git", Some("git checkout main".into()));
    assert_eq!(ghost.next_word_for("git"), Some(" checkout"));
    assert_eq!(ghost.next_word_for("git check"), Some("out"));
    assert_eq!(ghost.next_word_for("git checkout"), Some(" main"));
    assert_eq!(ghost.next_word_for("git checkout m"), Some("ain"));
    assert_eq!(ghost.next_word_for("nope"), None);

    ghost.set_suggestion("cd ", Some("cd ~/Projects/github.com".into()));
    assert_eq!(ghost.next_word_for("cd "), Some("~/"));
    assert_eq!(ghost.next_word_for("cd ~/"), Some("Projects/"));
    assert_eq!(ghost.next_word_for("cd ~/Projects/"), Some("github.com"));

    ghost.set_suggestion("echo", Some("echo   ".into()));
    assert_eq!(ghost.next_word_for("echo"), Some("   "));
}

#[test]
fn next_word_handles_multibyte_text() {
    let mut ghost = GhostState::new();
    ghost.set_suggestion("echo", Some("echo héllo wörld".into()));
    assert_eq!(ghost.next_word_for("echo"), Some(" héllo"));
    assert_eq!(ghost.next_word_for("echo héllo"), Some(" wörld"));
}

#[test]
fn ghost_accept_word_loop_reaches_full_suggestion() {
    let mut ghost = GhostState::new();
    let full = "git commit -m wip/ok";
    ghost.set_suggestion("g", Some(full.into()));
    let mut buffer = String::from("g");
    let mut steps = 0;
    while let Some(word) = ghost.next_word_for(&buffer) {
        buffer.push_str(word);
        ghost.update_for_buffer(&buffer);
        steps += 1;
        assert!(steps < 20);
    }
    assert_eq!(buffer, full);
    assert_eq!(ghost.suggestion(), None);
}

#[test]
fn acronym_matches_do_not_pull_a_system_group_ahead_of_your_functions() {
    let sourced = |value: &str, kind: CandidateKind, tag: &str, source: SourceId| Candidate {
        source,
        ..candidate(value, kind, Some(tag))
    };
    let candidates = vec![
        sourced(
            "gs",
            CandidateKind::Command,
            "system",
            SourceId::PathCommands,
        ),
        sourced(
            "git-shell",
            CandidateKind::Command,
            "system",
            SourceId::PathCommands,
        ),
        sourced(
            "g13-syshelp",
            CandidateKind::Command,
            "system",
            SourceId::PathCommands,
        ),
        sourced(
            "gsettings",
            CandidateKind::Command,
            "system",
            SourceId::PathCommands,
        ),
        sourced(
            "gsfunc_hello",
            CandidateKind::Function,
            "functions",
            SourceId::Builtin,
        ),
    ];
    let ranked = merge_and_rank(&candidates, "gs", &CursorPositionKind::CommandPosition);
    let mut menu = MenuState::new();
    menu.open_with(ranked, false);
    let values: Vec<_> = menu
        .items()
        .iter()
        .map(|item| item.candidate.value.as_str())
        .collect();
    // The exact match leads, your function comes before system commands that
    // merely start with `gs`, and acronym matches come last.
    assert_eq!(
        values,
        [
            "gs",
            "gsfunc_hello",
            "gsettings",
            "git-shell",
            "g13-syshelp"
        ]
    );
}

#[test]
fn an_exact_value_stays_first_when_its_label_differs() {
    let labelled = Candidate {
        display: "g-s".into(),
        ..candidate("gs", CandidateKind::Subcommand, Some("cmds"))
    };
    let candidates = vec![
        candidate("gsutil", CandidateKind::Subcommand, Some("cmds")),
        labelled,
    ];
    let ranked = merge_and_rank(&candidates, "gs", &CursorPositionKind::SubcommandOrArg);
    let mut menu = MenuState::new();
    menu.open_with(ranked, false);
    let values: Vec<_> = menu
        .items()
        .iter()
        .map(|item| item.candidate.value.as_str())
        .collect();
    assert_eq!(values, ["gs", "gsutil"]);
}
