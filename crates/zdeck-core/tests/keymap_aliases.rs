//! `[keys]` aliases and the low-distraction preset.
//!
//! A seeded simulation checks that no alias set can change a built-in binding,
//! drop `Enter`, or reach an action outside the `F4` catalog. Deck-level tests
//! drive real stdin bytes through [`Deck::handle`].

#![allow(
    clippy::arithmetic_side_effects,
    clippy::missing_const_for_fn,
    clippy::indexing_slicing,
    clippy::panic
)]

use zdeck_core::keymap::{
    KeyAliasProblem, KeyAliases, KeymapContext, MAX_KEY_ALIASES, Shortcut, parse_key, resolve,
    resolve_with,
};
use zdeck_core::overlay::OverlayState;
use zdeck_core::{
    Action, Deck, DeckConfig, DrawerView, Effect, Event, InputEvent, Key, KeyCode, Mode, Modifiers,
    OverlayKind, Seq, ShellFrame, ShellMeta, ShellRequest, Size, TimerId,
};

const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";
const F4: &[u8] = b"\x1bOS";
const F5: &[u8] = b"\x1b[15~";
const DOWN: &[u8] = b"\x1b[B";
const RIGHT: &[u8] = b"\x1b[C";

/// Every spelling the simulation draws aliases from: free keys, reserved
/// keys, built-in keys, and invalid spellings.
const SPECS: &[&str] = &[
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "ctrl-a",
    "ctrl-c",
    "ctrl-d",
    "ctrl-e",
    "ctrl-g",
    "ctrl-h",
    "ctrl-i",
    "ctrl-j",
    "ctrl-m",
    "ctrl-n",
    "ctrl-q",
    "ctrl-r",
    "ctrl-s",
    "ctrl-v",
    "ctrl-x",
    "ctrl-z",
    "alt-a",
    "alt-c",
    "alt-f",
    "alt-g",
    "alt-r",
    "alt-s",
    "alt-x",
    "alt-1",
    "alt-9",
    "enter",
    "tab",
    "esc",
    "up",
    "x",
    "shift-tab",
    "ctrl-[",
    "",
    "f13",
];

/// Small deterministic generator (`SplitMix64`) so failures replay from the seed.
struct Rng(u64);

impl Rng {
    const fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap_or(1)).unwrap_or(0)
    }

    fn flip(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

fn random_key(rng: &mut Rng) -> Key {
    let codes = [
        KeyCode::Enter,
        KeyCode::Tab,
        KeyCode::BackTab,
        KeyCode::Escape,
        KeyCode::Backspace,
        KeyCode::Up,
        KeyCode::Down,
        KeyCode::Right,
        KeyCode::End,
        KeyCode::F(u8::try_from(rng.below(12) + 1).unwrap_or(1)),
        KeyCode::Char(char::from(b'a' + u8::try_from(rng.below(26)).unwrap_or(0))),
        KeyCode::Char(char::from(b'0' + u8::try_from(rng.below(10)).unwrap_or(0))),
    ];
    Key {
        code: codes[rng.below(codes.len())],
        modifiers: Modifiers {
            ctrl: rng.flip(),
            alt: rng.flip(),
            shift: rng.below(4) == 0,
        },
    }
}

fn random_context(rng: &mut Rng) -> KeymapContext {
    let menu_open = rng.flip();
    KeymapContext {
        overlay_open: rng.below(4) == 0,
        menu_open,
        menu_has_selection: menu_open && rng.flip(),
        has_ghost_at_eol: rng.flip(),
        buffer_empty: rng.flip(),
        multiline: rng.flip(),
    }
}

fn is_enter(key: &Key) -> bool {
    let only_ctrl = key.modifiers.ctrl && !key.modifiers.alt && !key.modifiers.shift;
    let plain = key.modifiers == Modifiers::NONE;
    (key.code == KeyCode::Enter && (plain || only_ctrl))
        || (only_ctrl && matches!(key.code, KeyCode::Char('m' | 'j')))
}

#[test]
fn seeded_alias_sets_never_hijack_builtin_keys() {
    for seed in 0..200_u64 {
        let mut rng = Rng(seed);
        let entries: Vec<(&str, &str)> = (0..rng.below(24))
            .map(|_| {
                let shortcut = Shortcut::ALL[rng.below(Shortcut::ALL.len())].name();
                let name = if rng.below(10) == 0 { "nope" } else { shortcut };
                (name, SPECS[rng.below(SPECS.len())])
            })
            .collect();
        let (aliases, issues) = KeyAliases::build(entries.iter().copied());
        assert_eq!(
            aliases.bindings().len() + issues.len(),
            entries.len(),
            "seed {seed}: every entry is accepted or reported"
        );
        assert!(aliases.bindings().len() <= MAX_KEY_ALIASES);

        for (key, shortcut) in aliases.bindings() {
            let action = shortcut.action();
            assert!(
                OverlayState::is_catalog_action(&action) || action == Action::OpenActionsOverlay,
                "seed {seed}: {shortcut} must stay a navigation action"
            );
            let prompt = resolve_with(&InputEvent::Key(*key), KeymapContext::default(), &aliases);
            assert_eq!(prompt, action, "seed {seed}: alias {key:?} resolves");
        }

        for _ in 0..200 {
            let key = random_key(&mut rng);
            let ctx = random_context(&mut rng);
            let event = InputEvent::Key(key);
            let builtin = resolve(&event, ctx);
            let with_aliases = resolve_with(&event, ctx, &aliases);
            if builtin != Action::Noop || ctx.overlay_open {
                assert_eq!(with_aliases, builtin, "seed {seed}: {key:?} in {ctx:?}");
            }
            if is_enter(&key) && !ctx.overlay_open && !ctx.menu_has_selection {
                assert_eq!(
                    with_aliases,
                    Action::Submit,
                    "seed {seed}: Enter never drops"
                );
            }
        }

        let paste = InputEvent::Paste("ls\n".into());
        let ctx = random_context(&mut rng);
        assert_eq!(
            resolve_with(&paste, ctx, &aliases),
            Action::Paste("ls\n".into())
        );
    }
}

#[test]
fn enter_and_critical_keys_are_refused() {
    let (aliases, issues) = KeyAliases::build([
        ("history", "enter"),
        ("history", "ctrl-m"),
        ("history", "ctrl-j"),
        ("history", "ctrl-c"),
        ("history", "ctrl-d"),
        ("history", "ctrl-z"),
        ("history", "ctrl-i"),
        ("history", "ctrl-s"),
        ("history", "tab"),
        ("history", "esc"),
    ]);
    assert!(aliases.is_empty());
    assert_eq!(issues.len(), 10);
    assert!(
        issues.iter().all(|issue| matches!(
            issue.problem,
            KeyAliasProblem::Reserved { .. } | KeyAliasProblem::InvalidKey
        )),
        "{issues:?}"
    );
}

#[test]
fn builtin_unknown_and_duplicate_entries_are_reported() {
    let (aliases, issues) = KeyAliases::build([
        ("files", "F5"),
        ("tasks", "f5"),
        ("history", "F3"),
        ("explode", "F6"),
        ("runs", "alt-r"),
    ]);
    assert_eq!(aliases.bindings().len(), 1);
    let problems: Vec<_> = issues.iter().map(|issue| issue.problem.clone()).collect();
    let f5 = parse_key("F5").expect("F5 parses");
    let f3 = parse_key("F3").expect("F3 parses");
    let alt_r = parse_key("alt-r").expect("Alt-R parses");
    assert_eq!(
        problems,
        [
            KeyAliasProblem::Duplicate {
                key: f5,
                first: Shortcut::Files,
            },
            KeyAliasProblem::Builtin {
                key: f3,
                action: Action::OpenTasksOverlay,
            },
            KeyAliasProblem::UnknownShortcut,
            KeyAliasProblem::Builtin {
                key: alt_r,
                action: Action::Retry,
            },
        ]
    );
}

#[test]
fn every_shortcut_is_navigation_only() {
    for shortcut in Shortcut::ALL {
        let action = shortcut.action();
        assert!(
            OverlayState::is_catalog_action(&action) || action == Action::OpenActionsOverlay,
            "{shortcut}"
        );
        assert_eq!(Shortcut::from_name(shortcut.name()), Some(shortcut));
    }
}

// ---------------------------------------------------------------------------
// Deck harness
// ---------------------------------------------------------------------------

fn marker(body: &str) -> Vec<u8> {
    format!("\x1b]7734;{NONCE};{body}\x07").into_bytes()
}

struct H {
    deck: Deck,
    seq: u64,
}

impl H {
    fn boot(config: DeckConfig) -> Self {
        let config = DeckConfig {
            session_nonce: NONCE.into(),
            show_info_panel: false,
            ..config
        };
        let mut h = Self {
            deck: Deck::new(config, Size::new(80, 24)),
            seq: 0,
        };
        h.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(1),
            cwd: "/home/me".into(),
            ..ShellMeta::default()
        })));
        h.seq = 1;
        h.pty(&marker("end;1;0;1000.000000"));
        h.pty(&marker("ready;1"));
        h.feed(Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        }));
        h.stdin(b"\x1b[5;1R");
        assert_eq!(h.deck.mode(), Mode::Prompt);
        h
    }

    fn feed(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        effects
    }

    fn stdin(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Stdin(bytes.to_vec()))
    }

    fn pty(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Pty(bytes.to_vec()))
    }

    fn esc(&mut self) {
        self.stdin(b"\x1b");
        self.feed(Event::Timer(TimerId::ESC_DISAMBIGUATE));
    }

    fn overlay_kind(&self) -> Option<OverlayKind> {
        self.deck.overlay().map(OverlayState::kind)
    }

    fn overlay_view(&self) -> zdeck_core::OverlayView {
        match &self.deck.view().drawer {
            DrawerView::Overlay(view) => view.clone(),
            other => panic!("expected an overlay, got {other:?}"),
        }
    }
}

fn aliases(entries: &[(&str, &str)]) -> KeyAliases {
    let (aliases, issues) = KeyAliases::build(entries.iter().copied());
    assert!(issues.is_empty(), "{issues:?}");
    aliases
}

fn submits(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::SendShell(ShellRequest::Submit { text }) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn alias_opens_its_picker_and_shows_in_the_action_list() {
    let mut h = H::boot(DeckConfig {
        key_aliases: aliases(&[("history", "F5"), ("history", "ctrl-g")]),
        ..DeckConfig::default()
    });
    h.stdin(F5);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::History));
    h.esc();
    assert_eq!(h.overlay_kind(), None);
    h.stdin(b"\x07");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::History));
    h.esc();

    h.stdin(F4);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Actions));
    let rows = h.overlay_view().rows;
    assert!(
        rows.iter()
            .any(|row| row.secondary.as_deref() == Some("Ctrl-R / F5 / Ctrl-G")),
        "{rows:?}"
    );
    // The alias is searchable in the action list too.
    h.stdin(b"ctrl-g");
    assert_eq!(
        h.overlay_view()
            .rows
            .first()
            .map(|row| row.primary.as_str()),
        Some("Search command history")
    );
}

#[test]
fn aliases_stay_out_of_pickers_and_never_block_enter() {
    let mut h = H::boot(DeckConfig {
        key_aliases: aliases(&[("tasks", "F5")]),
        ..DeckConfig::default()
    });
    h.stdin(b"\x12");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::History));
    h.stdin(F5);
    assert_eq!(
        h.overlay_kind(),
        Some(OverlayKind::History),
        "F5 is inert here"
    );
    h.esc();
    h.stdin(b"echo hi");
    assert_eq!(submits(&h.stdin(b"\r")), ["echo hi"]);
}

#[test]
fn low_distraction_hides_ghost_text_and_keeps_right_arrow_a_cursor_key() {
    let mut h = H::boot(DeckConfig {
        low_distraction: true,
        ..DeckConfig::default()
    });
    h.feed(Event::Shell(ShellFrame::History(vec!["git status".into()])));
    h.stdin(b"git s");
    assert_eq!(h.deck.view().editor.ghost_suffix, None);
    h.stdin(RIGHT);
    assert_eq!(h.deck.editor_text(), "git s");
    assert_eq!(submits(&h.stdin(b"\r")), ["git s"]);
}

#[test]
fn regular_mode_still_shows_ghost_text() {
    let mut h = H::boot(DeckConfig::default());
    h.feed(Event::Shell(ShellFrame::History(vec!["git status".into()])));
    h.stdin(b"git s");
    assert_eq!(h.deck.view().editor.ghost_suffix.as_deref(), Some("tatus"));
}

#[test]
fn low_distraction_suppresses_picker_transitions() {
    for (low_distraction, expect_motion) in [(false, true), (true, false)] {
        let mut h = H::boot(DeckConfig {
            low_distraction,
            ..DeckConfig::default()
        });
        h.deck.set_picker_transitions(true);
        h.stdin(F4);
        h.stdin(DOWN);
        let steps = h.overlay_view().accent_steps;
        assert_eq!(
            steps > 0,
            expect_motion,
            "low_distraction {low_distraction}"
        );
    }
}

#[test]
fn alt_s_toggles_sudo_at_the_prompt_and_saves_output_in_pickers() {
    let alt_s = InputEvent::Key(Key {
        code: KeyCode::Char('s'),
        modifiers: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
    });
    let prompt = KeymapContext::default();
    let picker = KeymapContext {
        overlay_open: true,
        ..KeymapContext::default()
    };
    assert_eq!(resolve(&alt_s, prompt), Action::ToggleSudo);
    assert_eq!(resolve(&alt_s, picker), Action::SaveOutput);
}

#[test]
fn alt_w_copies_the_line_unless_the_user_aliased_it() {
    let alt_w = InputEvent::Key(Key {
        code: KeyCode::Char('w'),
        modifiers: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
    });
    let ctx = KeymapContext::default();
    assert_eq!(resolve_with(&alt_w, ctx, &aliases(&[])), Action::CopyLine);
    assert_eq!(
        resolve_with(&alt_w, ctx, &aliases(&[("history", "alt-w")])),
        Action::OpenHistoryOverlay
    );
}
