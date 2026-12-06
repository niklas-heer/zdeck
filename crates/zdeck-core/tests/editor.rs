//! Seeded deterministic simulation of the inline editor against a reference model.
//!
//! The reference model stores the buffer as a plain vector of grapheme strings
//! and a grapheme-index cursor. Random operation sequences run against both;
//! after every step the editor's text, byte cursor, row/column, and kill ring
//! must match the model, and the cursor must sit on a grapheme boundary.
//!
//! Inserted text is drawn from atoms that never join their neighbours into a
//! larger cluster (ASCII, combining sequences, CJK, emoji ZWJ families, and
//! newlines), so concatenations segment back into exactly those atoms.
//!
//! Undo and redo are checked by invariant instead of by re-modelling their
//! grouping: each must restore a state that was observed earlier in the run,
//! and undoing everything then redoing everything must return to the start
//! and end states.

// Test-only arithmetic and indexing over small, bounded model vectors.
#![allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::similar_names,
    clippy::too_many_lines
)]

use std::collections::HashSet;

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
use zdeck_core::ByteSpan;
use zdeck_core::editor::{Editor, KILL_RING_CAPACITY};

const SEEDS: u64 = 300;
const STEPS: usize = 200;

const ATOMS: &[&str] = &[
    "a",
    "b",
    "z",
    "_",
    "7",
    " ",
    " ",
    "/",
    "-",
    ".",
    "|",
    "=",
    "e\u{301}",
    "n\u{303}\u{323}",
    "中",
    "文",
    "👨\u{200d}👩\u{200d}👧",
    "🙂",
    "\n",
];

const SEPARATORS: &[char] = &[
    '/', '|', '&', ';', '<', '>', '(', ')', '{', '}', '[', ']', '$', '\'', '"', '`', '=', ':', ',',
    '@',
];

/// `SplitMix64`, a tiny reproducible PRNG.
struct Rng(u64);

impl Rng {
    const fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }
}

#[derive(Debug, Clone, Copy)]
enum Op {
    Insert(&'static str),
    Newline,
    Left,
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    Up,
    Down,
    DeleteBackward,
    DeleteForward,
    DeleteWordBackward,
    DeletePathSegmentBackward,
    KillToEnd,
    KillToStart,
    Yank,
    YankPop,
    Undo,
    Redo,
}

fn random_op(rng: &mut Rng) -> Op {
    match rng.below(32) {
        0..=10 => Op::Insert(ATOMS[rng.below(ATOMS.len())]),
        11 => Op::Newline,
        12 | 13 => Op::Left,
        14 | 15 => Op::Right,
        16 => Op::WordLeft,
        17 => Op::WordRight,
        18 => Op::LineStart,
        19 => Op::LineEnd,
        20 => Op::Up,
        21 => Op::Down,
        22 => Op::DeleteBackward,
        23 => Op::DeleteForward,
        24 => Op::DeleteWordBackward,
        25 => Op::DeletePathSegmentBackward,
        26 => Op::KillToEnd,
        27 => Op::KillToStart,
        28 => Op::Yank,
        29 => Op::YankPop,
        30 => Op::Undo,
        _ => Op::Redo,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punct,
}

fn class(g: &str) -> Class {
    let ch = g.chars().next().unwrap();
    if ch.is_whitespace() {
        Class::Space
    } else if ch.is_alphanumeric() || ch == '_' || !ch.is_ascii() {
        Class::Word
    } else {
        Class::Punct
    }
}

fn is_separator(g: &str) -> bool {
    let ch = g.chars().next().unwrap();
    ch.is_whitespace() || SEPARATORS.contains(&ch)
}

fn split(text: &str) -> Vec<String> {
    text.graphemes(true).map(str::to_owned).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Last {
    Other,
    Kill,
    Yank {
        start: usize,
        len: usize,
        index: usize,
    },
    Vertical {
        goal: usize,
    },
}

#[derive(Debug, Clone)]
struct Model {
    g: Vec<String>,
    cur: usize,
    ring: Vec<String>,
    last: Last,
}

impl Model {
    const fn new() -> Self {
        Self {
            g: Vec::new(),
            cur: 0,
            ring: Vec::new(),
            last: Last::Other,
        }
    }

    fn text(&self) -> String {
        self.g.concat()
    }

    fn byte_cursor(&self) -> usize {
        self.g[..self.cur].iter().map(String::len).sum()
    }

    fn line_start(&self, mut i: usize) -> usize {
        while i > 0 && self.g[i - 1] != "\n" {
            i -= 1;
        }
        i
    }

    fn line_end(&self, mut i: usize) -> usize {
        while i < self.g.len() && self.g[i] != "\n" {
            i += 1;
        }
        i
    }

    fn width(&self, from: usize, to: usize) -> usize {
        self.g[from..to].iter().map(|g| g.width()).sum()
    }

    fn offset_for_column(&self, start: usize, end: usize, goal: usize) -> usize {
        let mut column = 0;
        let mut i = start;
        while i < end {
            let w = self.g[i].width();
            if column + w > goal {
                break;
            }
            column += w;
            i += 1;
        }
        i
    }

    fn row_col(&self) -> (u16, u16) {
        let start = self.line_start(self.cur);
        let row = self.g[..start].iter().filter(|g| *g == "\n").count();
        (
            u16::try_from(row).unwrap(),
            u16::try_from(self.width(start, self.cur)).unwrap(),
        )
    }

    fn goal(&self) -> usize {
        match self.last {
            Last::Vertical { goal } => goal,
            _ => self.width(self.line_start(self.cur), self.cur),
        }
    }

    fn kill(&mut self, start: usize, end: usize, backward: bool) {
        let chained = self.last == Last::Kill;
        if start == end {
            if !chained {
                self.last = Last::Other;
            }
            return;
        }
        let text: String = self.g.drain(start..end).collect();
        self.cur = start;
        if chained && !self.ring.is_empty() {
            if backward {
                self.ring[0].insert_str(0, &text);
            } else {
                self.ring[0].push_str(&text);
            }
        } else {
            self.ring.insert(0, text);
            self.ring.truncate(KILL_RING_CAPACITY);
        }
        self.last = Last::Kill;
    }

    fn insert(&mut self, at: usize, text: &str) -> usize {
        let parts = split(text);
        let len = parts.len();
        self.g.splice(at..at, parts);
        len
    }

    /// Applies an op; returns the expected result of `move_up`/`move_down`.
    fn apply(&mut self, op: Op) -> Option<bool> {
        let mut moved = None;
        let mut last = Last::Other;
        match op {
            Op::Insert(atom) => {
                let n = self.insert(self.cur, atom);
                self.cur += n;
            }
            Op::Newline => {
                self.g.insert(self.cur, "\n".to_owned());
                self.cur += 1;
            }
            Op::Left => self.cur = self.cur.saturating_sub(1),
            Op::Right => self.cur = (self.cur + 1).min(self.g.len()),
            Op::WordLeft => {
                while self.cur > 0 && class(&self.g[self.cur - 1]) != Class::Word {
                    self.cur -= 1;
                }
                while self.cur > 0 && class(&self.g[self.cur - 1]) == Class::Word {
                    self.cur -= 1;
                }
            }
            Op::WordRight => {
                while self.cur < self.g.len() && class(&self.g[self.cur]) != Class::Word {
                    self.cur += 1;
                }
                while self.cur < self.g.len() && class(&self.g[self.cur]) == Class::Word {
                    self.cur += 1;
                }
            }
            Op::LineStart => self.cur = self.line_start(self.cur),
            Op::LineEnd => self.cur = self.line_end(self.cur),
            Op::Up => {
                let start = self.line_start(self.cur);
                moved = Some(start > 0);
                if start > 0 {
                    let goal = self.goal();
                    let prev_start = self.line_start(start - 1);
                    self.cur = self.offset_for_column(prev_start, start - 1, goal);
                    last = Last::Vertical { goal };
                }
            }
            Op::Down => {
                let end = self.line_end(self.cur);
                moved = Some(end < self.g.len());
                if end < self.g.len() {
                    let goal = self.goal();
                    let next_end = self.line_end(end + 1);
                    self.cur = self.offset_for_column(end + 1, next_end, goal);
                    last = Last::Vertical { goal };
                }
            }
            Op::DeleteBackward => {
                if self.cur > 0 {
                    self.cur -= 1;
                    self.g.remove(self.cur);
                }
            }
            Op::DeleteForward => {
                if self.cur < self.g.len() {
                    self.g.remove(self.cur);
                }
            }
            Op::DeleteWordBackward => {
                let mut start = self.cur;
                while start > 0 && class(&self.g[start - 1]) == Class::Space {
                    start -= 1;
                }
                while start > 0 && class(&self.g[start - 1]) != Class::Space {
                    start -= 1;
                }
                self.kill(start, self.cur, true);
                return None;
            }
            Op::DeletePathSegmentBackward => {
                let mut start = self.cur;
                while start > 0 && is_separator(&self.g[start - 1]) {
                    start -= 1;
                }
                while start > 0 && !is_separator(&self.g[start - 1]) {
                    start -= 1;
                }
                self.kill(start, self.cur, true);
                return None;
            }
            Op::KillToEnd => {
                let end = self.line_end(self.cur);
                let end = if end == self.cur {
                    (self.cur + 1).min(self.g.len())
                } else {
                    end
                };
                self.kill(self.cur, end, false);
                return None;
            }
            Op::KillToStart => {
                let start = self.line_start(self.cur);
                let start = if start == self.cur {
                    self.cur.saturating_sub(1)
                } else {
                    start
                };
                self.kill(start, self.cur, true);
                return None;
            }
            Op::Yank => {
                if let Some(text) = self.ring.first().cloned() {
                    let len = self.insert(self.cur, &text);
                    last = Last::Yank {
                        start: self.cur,
                        len,
                        index: 0,
                    };
                    self.cur += len;
                }
            }
            Op::YankPop => {
                if let Last::Yank { start, len, index } = self.last
                    && !self.ring.is_empty()
                {
                    let next = (index + 1) % self.ring.len();
                    self.g.drain(start..start + len);
                    let text = self.ring[next].clone();
                    let len = self.insert(start, &text);
                    self.cur = start + len;
                    last = Last::Yank {
                        start,
                        len,
                        index: next,
                    };
                }
            }
            Op::Undo | Op::Redo => unreachable!("undo/redo are checked by invariant"),
        }
        self.last = last;
        moved
    }

    /// Re-derives the model buffer from the editor after undo/redo.
    fn resync(&mut self, editor: &Editor) {
        self.g = split(editor.text());
        self.cur = editor
            .text()
            .grapheme_indices(true)
            .take_while(|(i, _)| *i < editor.cursor())
            .count();
        self.last = Last::Other;
    }
}

fn apply_editor(editor: &mut Editor, op: Op) -> Option<bool> {
    match op {
        Op::Insert(atom) => {
            if atom.chars().count() == 1 {
                editor.insert_char(atom.chars().next().unwrap());
            } else {
                editor.insert_str(atom);
            }
        }
        Op::Newline => editor.insert_newline(),
        Op::Left => {
            editor.move_left();
        }
        Op::Right => {
            editor.move_right();
        }
        Op::WordLeft => {
            editor.move_word_left();
        }
        Op::WordRight => {
            editor.move_word_right();
        }
        Op::LineStart => {
            editor.move_line_start();
        }
        Op::LineEnd => {
            editor.move_line_end();
        }
        Op::Up => return Some(editor.move_up()),
        Op::Down => return Some(editor.move_down()),
        Op::DeleteBackward => {
            editor.delete_backward();
        }
        Op::DeleteForward => {
            editor.delete_forward();
        }
        Op::DeleteWordBackward => {
            editor.delete_word_backward();
        }
        Op::DeletePathSegmentBackward => {
            editor.delete_path_segment_backward();
        }
        Op::KillToEnd => {
            editor.kill_to_end();
        }
        Op::KillToStart => {
            editor.kill_to_start();
        }
        Op::Yank => {
            editor.yank();
        }
        Op::YankPop => {
            editor.yank_pop();
        }
        Op::Undo => {
            editor.undo();
        }
        Op::Redo => {
            editor.redo();
        }
    }
    None
}

fn state(editor: &Editor) -> (String, usize) {
    (editor.text().to_owned(), editor.cursor())
}

fn assert_boundary(editor: &Editor, context: &str) {
    let text = editor.text();
    let on_boundary = editor.cursor() == text.len()
        || text
            .grapheme_indices(true)
            .any(|(i, _)| i == editor.cursor());
    assert!(
        on_boundary,
        "{context}: cursor {} not on a grapheme boundary of {text:?}",
        editor.cursor()
    );
}

fn assert_matches(editor: &Editor, model: &Model, context: &str) {
    assert_eq!(editor.text(), model.text(), "{context}: text");
    assert_eq!(editor.cursor(), model.byte_cursor(), "{context}: cursor");
    assert_eq!(
        editor.cursor_row_col(),
        model.row_col(),
        "{context}: row/col"
    );
    let newlines = model.g.iter().filter(|g| *g == "\n").count();
    assert_eq!(editor.line_count(), newlines + 1, "{context}: line_count");
    assert_eq!(
        editor.lines().len(),
        editor.line_count(),
        "{context}: lines"
    );
    assert_eq!(editor.is_multiline(), newlines > 0, "{context}: multiline");
    assert_eq!(editor.is_empty(), model.g.is_empty(), "{context}: empty");
    assert_eq!(
        editor.is_at_end(),
        model.cur == model.g.len(),
        "{context}: at_end"
    );
    assert_eq!(
        editor.kill_ring().collect::<Vec<_>>(),
        model.ring,
        "{context}: kill ring"
    );
    assert_boundary(editor, context);
}

/// Runs one seeded simulation and returns the final editor.
fn simulate(seed: u64) -> Editor {
    let mut rng = Rng(seed);
    let mut editor = Editor::new();
    let mut model = Model::new();
    let mut seen: HashSet<(String, usize)> = HashSet::new();
    seen.insert(state(&editor));
    let mut trace: Vec<Op> = Vec::with_capacity(STEPS);

    for step in 0..STEPS {
        let op = random_op(&mut rng);
        trace.push(op);
        let context = format!("seed {seed} step {step} op {op:?}\ntrace: {trace:?}");
        match op {
            Op::Undo | Op::Redo => {
                apply_editor(&mut editor, op);
                assert!(
                    seen.contains(&state(&editor)),
                    "{context}: {op:?} restored a state never observed: {:?}",
                    state(&editor)
                );
                model.resync(&editor);
            }
            _ => {
                let actual = apply_editor(&mut editor, op);
                let expected = model.apply(op);
                assert_eq!(actual, expected, "{context}: vertical move result");
            }
        }
        assert_matches(&editor, &model, &context);
        seen.insert(state(&editor));
    }

    // Undo everything, then redo everything: both ends must be exact.
    let final_state = state(&editor);
    let had_redo = editor.can_redo();
    let mut undone = 0_usize;
    while editor.undo() {
        assert_boundary(&editor, &format!("seed {seed} undo-all"));
        undone += 1;
    }
    assert_eq!(
        state(&editor),
        (String::new(), 0),
        "seed {seed}: undo-all must reach the initial state\ntrace: {trace:?}"
    );
    for _ in 0..undone {
        assert!(editor.redo(), "seed {seed}: redo-all ran out early");
    }
    assert_eq!(
        editor.can_redo(),
        had_redo,
        "seed {seed}: redo-all must leave the earlier redo stack intact"
    );
    assert_eq!(
        state(&editor),
        final_state,
        "seed {seed}: redo-all must reach the final state\ntrace: {trace:?}"
    );
    editor
}

#[test]
fn editor_matches_reference_model_across_seeds() {
    for seed in 0..SEEDS {
        simulate(seed);
    }
}

#[test]
fn simulation_replays_identically_for_a_seed() {
    for seed in [0, 7, 42, 1337] {
        assert_eq!(simulate(seed), simulate(seed), "seed {seed} diverged");
    }
}

#[test]
fn undo_then_redo_is_identity_for_every_prefix() {
    let mut editor = Editor::new();
    for ch in "echo héllo 中文 👨\u{200d}👩\u{200d}👧".chars() {
        editor.insert_char(ch);
    }
    editor.insert_newline();
    editor.insert_str("| grep x");
    editor.move_word_left();
    editor.delete_word_backward();
    editor.yank();
    editor.kill_to_start();
    let reference = editor.clone();
    let mut depth = 0;
    while editor.undo() {
        depth += 1;
        let at_depth = state(&editor);
        assert!(editor.redo());
        assert!(editor.undo());
        assert_eq!(state(&editor), at_depth, "undo/redo/undo at depth {depth}");
    }
    for _ in 0..depth {
        assert!(editor.redo());
    }
    assert_eq!(state(&editor), state(&reference));
}

#[test]
fn replace_span_is_safe_at_every_byte_pair() {
    let base = "a é\n中👨\u{200d}👩\u{200d}👧e\u{301}";
    let len = base.len();
    for start in 0..=len + 1 {
        for end in 0..=len + 1 {
            let mut editor = Editor::new();
            editor.set_text(base);
            let before = editor.clone();
            let span = ByteSpan { start, end };
            let valid = start <= end
                && end <= len
                && base.is_char_boundary(start)
                && base.is_char_boundary(end);
            assert_eq!(editor.replace_span(span, "x"), valid, "{start}..{end}");
            if valid {
                let mut expected = base.to_owned();
                expected.replace_range(start..end, "x");
                assert_eq!(editor.text(), expected);
                assert!(editor.cursor() > start);
                assert_boundary(&editor, &format!("{start}..{end}"));
            } else {
                assert_eq!(editor, before, "{start}..{end} must not mutate");
            }
        }
    }
}
