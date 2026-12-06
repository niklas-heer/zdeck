//! Acceptance tests feeding every byte the inline presenter emits into a `vt100` emulator.
//!
//! The central invariant: no sequence of presenter operations ever changes a single cell of
//! the shell output above the viewport, including rows that have scrolled into scrollback.

// The harness helpers live outside `#[test]` functions, where the `clippy.toml` test allowances
// do not reach. Allow the same relaxations for this test-only file.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::arithmetic_side_effects,
    reason = "test harness helpers; failures should panic loudly"
)]

use zdeck_core::{CursorPos, PresentOp, Role, Size, StyledLine, StyledSpan, ViewModel};
use zdeck_tui::Theme;
use zdeck_tui::presenter::{Presenter, emit_partial_line_fix};

/// Snapshot of one emulator cell: contents plus visible attributes.
type CellSnap = (String, vt100::Color, vt100::Color, bool, bool, bool, bool);

/// Deterministic xorshift PRNG so simulations need no extra dependency.
struct Rng(u64);

impl Rng {
    const fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    const fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

/// Splits `text` into the screen rows it occupies at `cols` (single-width characters only).
fn wrap_rows(text: &str, cols: u16) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(usize::from(cols))
        .map(|chunk| chunk.iter().collect())
        .collect()
}

fn row_snap(screen: &vt100::Screen, row: u16, cols: u16) -> Vec<CellSnap> {
    (0..cols)
        .map(|col| {
            let cell = screen.cell(row, col).unwrap();
            (
                cell.contents(),
                cell.fgcolor(),
                cell.bgcolor(),
                cell.bold(),
                cell.italic(),
                cell.underline(),
                cell.inverse(),
            )
        })
        .collect()
}

fn row_text(cells: &[CellSnap]) -> String {
    let text: String = cells
        .iter()
        .map(|cell| {
            if cell.0.is_empty() {
                " ".to_string()
            } else {
                cell.0.clone()
            }
        })
        .collect();
    text.trim_end().to_string()
}

/// Returns `(ESC [ row ; col H)` targets (one-based) found in `bytes`.
fn cup_targets(bytes: &[u8]) -> Vec<(u32, u32)> {
    let text = String::from_utf8_lossy(bytes);
    let mut targets = Vec::new();
    for chunk in text.split("\x1b[").skip(1) {
        let Some(end) = chunk.find(|c: char| !(c.is_ascii_digit() || c == ';')) else {
            continue;
        };
        if !chunk[end..].starts_with('H') {
            continue;
        }
        let params: Vec<u32> = chunk[..end]
            .split(';')
            .map(|p| p.parse().unwrap_or(1))
            .collect();
        targets.push((params[0], params.get(1).copied().unwrap_or(1)));
    }
    targets
}

struct Harness {
    parser: vt100::Parser,
    presenter: Presenter,
    view: ViewModel,
    size: Size,
    /// Text rows that must appear, in order, at the very start of the history.
    expected: Vec<String>,
    /// Cell snapshots of the seeded sentinel rows.
    sentinels: Vec<Vec<CellSnap>>,
    /// Rows that scrolled off the top of the screen, oldest first.
    ///
    /// `vt100` 0.15 panics when the scrollback offset exceeds the screen height, so rows are
    /// archived one at a time as they scroll off instead of being read back later.
    archive: Vec<Vec<CellSnap>>,
}

impl Harness {
    fn new(cols: u16, rows: u16, sentinel_count: usize) -> Self {
        let size = Size::new(cols, rows);
        let mut harness = Self {
            parser: vt100::Parser::new(size.rows, size.cols, 100_000),
            presenter: Presenter::new(Theme::default_ansi(), size),
            view: ViewModel {
                size,
                ..ViewModel::default()
            },
            size,
            expected: Vec::new(),
            sentinels: Vec::new(),
            archive: Vec::new(),
        };
        for index in 0..sentinel_count {
            // `vt100` 0.15 underflows when a soft wrap scrolls a one-row screen, so sentinels
            // are kept within the width.
            let text: String = format!("s{index}")
                .chars()
                .take(usize::from(cols))
                .collect();
            // Colored and bold so attribute corruption is detectable too.
            harness.feed(format!("\x1b[1;32m{text}\x1b[0m\r\n").as_bytes());
            harness.expected.extend(wrap_rows(&text, cols));
        }
        harness.sync_anchor();
        let history = harness.history();
        harness.sentinels = history[..harness.expected.len()].to_vec();
        harness
    }

    /// Reports the emulator's cursor as the presenter's anchor, like a `CSI 6n` reply.
    fn sync_anchor(&mut self) {
        let (row, col) = self.parser.screen().cursor_position();
        self.presenter.set_cursor_anchor(CursorPos { row, col });
    }

    /// Feeds bytes one at a time, archiving each row as it scrolls into scrollback.
    fn feed(&mut self, bytes: &[u8]) {
        let cols = self.size.cols;
        for byte in bytes {
            self.parser.process(std::slice::from_ref(byte));
            let depth = self.scrollback_depth();
            if depth > self.archive.len() {
                assert_eq!(
                    depth,
                    self.archive.len() + 1,
                    "one byte scrolled several rows"
                );
                self.parser.set_scrollback(1);
                self.archive.push(row_snap(self.parser.screen(), 0, cols));
                self.parser.set_scrollback(0);
            }
        }
    }

    fn scrollback_depth(&mut self) -> usize {
        self.parser.set_scrollback(usize::MAX);
        let depth = self.parser.screen().scrollback();
        self.parser.set_scrollback(0);
        depth
    }

    /// All rows from the oldest scrollback line to the bottom of the screen.
    fn history(&self) -> Vec<Vec<CellSnap>> {
        let (rows, cols) = self.parser.screen().size();
        let mut lines = self.archive.clone();
        for row in 0..rows {
            lines.push(row_snap(self.parser.screen(), row, cols));
        }
        lines
    }

    fn apply(&mut self, op: &PresentOp) -> Vec<u8> {
        let mut bytes = Vec::new();
        self.presenter.apply(op, &self.view, &mut bytes).unwrap();
        for (row, col) in cup_targets(&bytes) {
            assert!(
                (1..=u32::from(self.size.rows)).contains(&row)
                    && (1..=u32::from(self.size.cols)).contains(&col),
                "out-of-bounds cursor move to ({row};{col}) for {op:?} on {:?}",
                self.size
            );
        }
        let text = String::from_utf8_lossy(&bytes);
        for forbidden in [
            "\x1b[J",
            "\x1b[0J",
            "\x1b[1J",
            "\x1b[2J",
            "\x1b[3J",
            "\x1b[?1049",
        ] {
            assert!(
                !text.contains(forbidden),
                "{op:?} emitted screen-wide sequence {forbidden:?}"
            );
        }
        if let PresentOp::InsertAbove(lines) | PresentOp::Commit(lines) = op {
            for line in lines {
                let text: String = line.spans.iter().map(|s| s.text.as_str()).collect();
                self.expected.extend(wrap_rows(&text, self.size.cols));
            }
        }
        self.feed(&bytes);
        bytes
    }

    /// Simulates the shell printing output while no viewport is open.
    fn shell_output(&mut self, text: &str, newline: bool) {
        assert_eq!(self.presenter.active_height(), None);
        if self.parser.screen().cursor_position().1 > 0 {
            // Output after an unterminated line continues on a fresh row, as a shell would.
            self.feed(b"\r\n");
        }
        self.feed(text.as_bytes());
        if newline {
            self.feed(b"\r\n");
        }
        self.expected.extend(wrap_rows(text, self.size.cols));
        self.sync_anchor();
    }

    fn assert_invariants(&mut self, context: &str) {
        let history = self.history();
        let depth = self.scrollback_depth();
        let rows: Vec<String> = history.iter().map(|cells| row_text(cells)).collect();
        assert!(
            rows.len() >= self.expected.len(),
            "{context}: history shorter than expected output\n{rows:#?}"
        );
        assert_eq!(
            rows[..self.expected.len()],
            self.expected[..],
            "{context}: rows above the viewport changed"
        );
        assert_eq!(
            history[..self.sentinels.len()],
            self.sentinels[..],
            "{context}: sentinel cells were corrupted"
        );
        let (cursor_row, cursor_col) = self.parser.screen().cursor_position();
        assert!(cursor_row < self.size.rows && cursor_col <= self.size.cols);

        if let Some(height) = self.presenter.active_height() {
            let top = depth + usize::from(self.presenter.viewport_top());
            assert!(
                top >= self.expected.len(),
                "{context}: viewport top {top} overlaps output ending at {}",
                self.expected.len()
            );
            assert!(height >= 1 && height <= self.size.rows.saturating_sub(1).max(1));
            assert!(self.presenter.viewport_top() + height <= self.size.rows);
            for (index, row) in rows.iter().enumerate().skip(top + usize::from(height)) {
                assert_eq!(row, "", "{context}: stale row {index} below viewport");
            }
        } else {
            for (index, row) in rows.iter().enumerate().skip(self.expected.len()) {
                assert_eq!(row, "", "{context}: stale row {index} after close");
            }
            let anchor = self.presenter.cursor_anchor();
            assert_eq!(
                (anchor.row, anchor.col),
                (cursor_row, cursor_col),
                "{context}: presenter anchor disagrees with the real cursor"
            );
        }
    }
}

fn prompt_line(command: &str) -> StyledLine {
    StyledLine::new(vec![
        StyledSpan::new("❯ ", Role::PromptSymbol),
        StyledSpan::new(command, Role::Default),
    ])
}

#[test]
fn every_op_preserves_rows_above_the_viewport() {
    let mut h = Harness::new(40, 10, 4);
    let ops = [
        PresentOp::Open {
            height: 3,
            anchor: None,
        },
        PresentOp::Draw,
        PresentOp::Grow { height: 6 },
        PresentOp::InsertAbove(vec![StyledLine::plain("job 1 done")]),
        PresentOp::Draw,
        PresentOp::Grow { height: 9 },
        PresentOp::InsertAbove(vec![StyledLine::plain("a"), StyledLine::plain("b")]),
        PresentOp::Grow { height: 2 },
        PresentOp::Commit(vec![prompt_line("ls")]),
        PresentOp::Open {
            height: 4,
            anchor: None,
        },
        PresentOp::Close,
    ];
    for op in &ops {
        h.apply(op);
        h.assert_invariants(&format!("{op:?}"));
    }
}

#[test]
fn open_near_bottom_scrolls_instead_of_overwriting() {
    let mut h = Harness::new(20, 6, 5);
    assert_eq!(h.parser.screen().cursor_position(), (5, 0));
    h.apply(&PresentOp::Open {
        height: 4,
        anchor: None,
    });
    h.assert_invariants("open near bottom");
    assert_eq!(h.presenter.viewport_top(), 2);
    assert_eq!(h.presenter.active_height(), Some(4));
}

#[test]
fn open_clamps_height_to_leave_one_row() {
    let mut h = Harness::new(20, 6, 1);
    h.apply(&PresentOp::Open {
        height: 50,
        anchor: None,
    });
    assert_eq!(h.presenter.active_height(), Some(5));
    h.apply(&PresentOp::Grow { height: 0 });
    assert_eq!(h.presenter.active_height(), Some(1));
    h.assert_invariants("clamped");
}

#[test]
fn commit_leaves_prompt_intact_and_cursor_below() {
    let mut h = Harness::new(30, 8, 3);
    h.apply(&PresentOp::Open {
        height: 5,
        anchor: None,
    });
    h.apply(&PresentOp::Draw);
    h.apply(&PresentOp::Commit(vec![prompt_line("echo hi")]));
    h.assert_invariants("commit");

    let depth = h.scrollback_depth();
    let history = h.history();
    let committed_row = h.expected.len() - 1;
    assert_eq!(row_text(&history[committed_row]), "❯ echo hi");
    let (row, col) = h.parser.screen().cursor_position();
    assert_eq!((usize::from(row) + depth, col), (committed_row + 1, 0));
    assert!(!h.parser.screen().hide_cursor(), "cursor must be visible");
    assert_eq!(h.presenter.active_height(), None);
}

#[test]
fn commit_at_bottom_scrolls_to_a_fresh_row() {
    let mut h = Harness::new(30, 4, 3);
    h.apply(&PresentOp::Open {
        height: 3,
        anchor: None,
    });
    h.apply(&PresentOp::Commit(vec![
        prompt_line("make"),
        prompt_line("test"),
    ]));
    h.assert_invariants("commit at bottom");
    assert_eq!(h.parser.screen().cursor_position(), (3, 0));
}

#[test]
fn close_restores_cursor_at_viewport_top() {
    let mut h = Harness::new(30, 8, 2);
    h.apply(&PresentOp::Open {
        height: 4,
        anchor: None,
    });
    let top = h.presenter.viewport_top();
    let bytes = h.apply(&PresentOp::Close);
    h.assert_invariants("close");
    assert_eq!(h.parser.screen().cursor_position(), (top, 0));
    assert!(!h.parser.screen().hide_cursor());
    // The frame ends with the synchronized-output terminator, after the cursor restore.
    assert!(String::from_utf8_lossy(&bytes).ends_with("\x1b[?25h\x1b[0m\x1b[?2026l"));
}

#[test]
fn open_after_partial_line_keeps_the_partial_output() {
    let mut h = Harness::new(30, 6, 2);
    h.shell_output("no newline", false);
    h.apply(&PresentOp::Open {
        height: 3,
        anchor: None,
    });
    h.assert_invariants("partial line");
    assert_eq!(h.presenter.viewport_top(), 3);
}

#[test]
fn draw_stays_inside_the_viewport() {
    let mut h = Harness::new(30, 10, 3);
    h.apply(&PresentOp::Open {
        height: 4,
        anchor: None,
    });
    let top = u32::from(h.presenter.viewport_top());
    let bytes = h.apply(&PresentOp::Draw);
    for (row, _) in cup_targets(&bytes) {
        assert!(
            (top + 1..=top + 4).contains(&row),
            "draw moved to row {row}"
        );
    }
}

#[test]
fn every_emitted_frame_is_wrapped_in_synchronized_output() {
    const BEGIN: &[u8] = b"\x1b[?2026h";
    const END: &[u8] = b"\x1b[?2026l";
    let mut h = Harness::new(30, 10, 2);
    let ops = [
        PresentOp::Open {
            height: 4,
            anchor: None,
        },
        PresentOp::Draw,
        PresentOp::InsertAbove(vec![StyledLine::plain("above")]),
        PresentOp::Grow { height: 3 },
        PresentOp::Commit(vec![StyledLine::plain("done")]),
        PresentOp::Close,
    ];
    for op in &ops {
        let bytes = h.apply(op);
        assert!(bytes.starts_with(BEGIN), "{op:?} missing begin marker");
        assert!(bytes.ends_with(END), "{op:?} missing end marker");
        assert_eq!(
            bytes.windows(BEGIN.len()).filter(|w| *w == BEGIN).count(),
            1,
            "{op:?} wrapped more than once"
        );
        h.assert_invariants(&format!("{op:?} framed"));
    }
}

#[test]
fn empty_presenter_output_is_not_wrapped() {
    // A draw with no open viewport writes nothing, so it must not emit a stray frame.
    let mut h = Harness::new(30, 10, 1);
    assert_eq!(h.apply(&PresentOp::Draw), Vec::<u8>::new());
}

#[test]
fn cramped_terminals_degrade_without_panics() {
    for (cols, rows) in [(20, 1), (3, 1), (1, 1), (1, 2), (2, 2)] {
        let mut h = Harness::new(cols, rows, 2);
        let ops = [
            PresentOp::Open {
                height: 5,
                anchor: None,
            },
            PresentOp::Draw,
            PresentOp::Grow { height: 3 },
            PresentOp::InsertAbove(vec![StyledLine::plain("x")]),
            PresentOp::Draw,
            PresentOp::Commit(vec![StyledLine::plain("c")]),
            PresentOp::Draw,
            PresentOp::Grow { height: 2 },
            PresentOp::Close,
            PresentOp::Close,
        ];
        for op in &ops {
            h.apply(op);
            h.assert_invariants(&format!("{cols}x{rows} {op:?}"));
            if let Some(height) = h.presenter.active_height() {
                assert_eq!(height, 1.max(rows.saturating_sub(1)));
            }
        }
    }
}

#[test]
fn resize_while_open_refits_the_viewport() {
    let mut h = Harness::new(30, 10, 2);
    h.apply(&PresentOp::Open {
        height: 8,
        anchor: None,
    });
    let smaller = Size::new(30, 4);
    h.presenter.set_size(smaller);
    let mut bytes = Vec::new();
    h.presenter
        .apply(&PresentOp::Draw, &h.view, &mut bytes)
        .unwrap();
    assert_eq!(h.presenter.active_height(), Some(3));
    assert!(h.presenter.viewport_top() + 3 <= 4);
    for (row, col) in cup_targets(&bytes) {
        assert!(row <= 4 && col <= 30);
    }
}

#[test]
fn output_is_byte_deterministic() {
    let run = || {
        let mut presenter = Presenter::new(Theme::default_ansi(), Size::new(24, 6));
        presenter.set_cursor_anchor(CursorPos { row: 4, col: 2 });
        let view = ViewModel::default();
        let mut bytes = Vec::new();
        for op in [
            PresentOp::Open {
                height: 3,
                anchor: None,
            },
            PresentOp::Grow { height: 5 },
            PresentOp::InsertAbove(vec![prompt_line("bg")]),
            PresentOp::Commit(vec![prompt_line("done")]),
        ] {
            presenter.apply(&op, &view, &mut bytes).unwrap();
        }
        bytes
    };
    assert_eq!(run(), run());
}

#[test]
fn partial_line_fix_marks_unterminated_output() {
    let mut parser = vt100::Parser::new(5, 10, 0);
    parser.process(b"partial");
    let mut bytes = Vec::new();
    emit_partial_line_fix(&mut bytes, 10).unwrap();
    parser.process(&bytes);
    let rows: Vec<String> = parser.screen().rows(0, 10).collect();
    assert_eq!(rows[0].trim_end(), "partial%");
    assert_eq!(rows[1], "");
    assert_eq!(parser.screen().cursor_position(), (1, 0));
    assert!(parser.screen().cell(0, 7).unwrap().inverse());
}

#[test]
fn partial_line_fix_is_invisible_at_column_zero() {
    let mut parser = vt100::Parser::new(5, 10, 0);
    parser.process(b"done\r\n");
    let mut bytes = Vec::new();
    emit_partial_line_fix(&mut bytes, 10).unwrap();
    parser.process(&bytes);
    let rows: Vec<String> = parser.screen().rows(0, 10).collect();
    assert_eq!(rows[0], "done");
    assert_eq!(rows[1], "");
    assert_eq!(parser.screen().cursor_position(), (1, 0));
}

#[test]
fn seeded_simulation_never_corrupts_scrollback() {
    let sizes = [(80, 24), (40, 8), (12, 4), (8, 2), (6, 3), (8, 1)];
    for seed in 0..120_u64 {
        let (cols, rows) = sizes[usize::try_from(seed).unwrap() % sizes.len()];
        let mut rng = Rng::new(seed);
        let sentinels = usize::try_from(rng.below(u64::from(rows) + 3)).unwrap();
        let mut h = Harness::new(cols, rows, sentinels);
        let mut counter = 0_u32;
        let mut text = |rng: &mut Rng| {
            counter += 1;
            // `vt100` 0.15 cannot soft-wrap on a one-row screen without panicking.
            let long = rows > 1 && rng.below(5) == 0;
            let base = format!("t{counter}");
            if long {
                base.repeat(usize::from(cols) / base.len() + 2)
            } else {
                base
            }
        };
        for step in 0..40 {
            let max = u64::from(rows) + 3;
            let op = match rng.below(8) {
                0 => PresentOp::Open {
                    height: u16::try_from(rng.below(max)).unwrap(),
                    anchor: None,
                },
                1 | 2 => PresentOp::Draw,
                3 => PresentOp::Grow {
                    height: u16::try_from(rng.below(max)).unwrap(),
                },
                4 => PresentOp::InsertAbove(
                    (0..=rng.below(2))
                        .map(|_| StyledLine::plain(text(&mut rng)))
                        .collect(),
                ),
                5 => PresentOp::Commit(
                    (0..=rng.below(1))
                        .map(|_| prompt_line(&text(&mut rng)))
                        .collect(),
                ),
                6 => PresentOp::Close,
                _ => {
                    if h.presenter.active_height().is_none() {
                        let output = text(&mut rng);
                        let newline = rng.below(2) == 0;
                        h.shell_output(&output, newline);
                        h.assert_invariants(&format!("seed {seed} step {step} shell output"));
                    }
                    continue;
                }
            };
            h.apply(&op);
            h.assert_invariants(&format!("seed {seed} step {step} {cols}x{rows} {op:?}"));
        }
    }
}

#[test]
fn deck_backend_renders_styled_widgets_inside_a_fixed_viewport() {
    use ratatui::layout::Rect;
    use ratatui::style::{Color, Modifier, Style};
    use ratatui::text::{Line, Span};
    use ratatui::widgets::Paragraph;
    use ratatui::{Terminal, TerminalOptions, Viewport};
    use zdeck_tui::backend::DeckBackend;

    let size = Size::new(20, 6);
    let mut parser = vt100::Parser::new(size.rows, size.cols, 0);
    parser.process(b"above-0\r\nabove-1\r\n");
    let backend = DeckBackend::new(Vec::new(), size, CursorPos { row: 2, col: 0 });
    let area = Rect::new(0, 2, 20, 3);
    let mut terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )
    .unwrap();

    let styled = Line::from(vec![
        Span::styled("bold", Style::new().add_modifier(Modifier::BOLD)),
        Span::raw(" "),
        Span::styled("red", Style::new().fg(Color::Red)),
        Span::raw(" "),
        Span::styled(
            "rgb",
            Style::new().fg(Color::Rgb(1, 2, 3)).bg(Color::Indexed(17)),
        ),
    ]);
    let long = Paragraph::new(vec![styled, Line::raw("second row text")]);
    terminal
        .draw(|frame| frame.render_widget(long, frame.area()))
        .unwrap();
    let first = std::mem::take(terminal.backend_mut().writer_mut());
    parser.process(&first);

    let screen = parser.screen();
    let rows: Vec<String> = screen.rows(0, 20).collect();
    assert_eq!(rows[0], "above-0");
    assert_eq!(rows[1], "above-1");
    assert_eq!(rows[2], "bold red rgb");
    assert_eq!(rows[3], "second row text");
    assert!(screen.cell(2, 0).unwrap().bold());
    assert_eq!(screen.cell(2, 5).unwrap().fgcolor(), vt100::Color::Idx(1));
    assert_eq!(
        screen.cell(2, 9).unwrap().fgcolor(),
        vt100::Color::Rgb(1, 2, 3)
    );
    assert_eq!(screen.cell(2, 9).unwrap().bgcolor(), vt100::Color::Idx(17));
    assert!(
        !screen.cell(2, 4).unwrap().bold(),
        "style leaked past its span"
    );
    assert!(
        !String::from_utf8_lossy(&first).contains("  "),
        "trailing blanks were written"
    );

    // A shorter redraw diffs against the previous frame and must erase leftover text.
    terminal
        .draw(|frame| frame.render_widget(Paragraph::new("short"), frame.area()))
        .unwrap();
    let second = std::mem::take(terminal.backend_mut().writer_mut());
    parser.process(&second);
    let rows: Vec<String> = parser.screen().rows(0, 20).collect();
    assert_eq!(rows[..5], ["above-0", "above-1", "short", "", ""]);
    for (row, _) in cup_targets(&second) {
        assert!(
            (3..=5).contains(&row),
            "redraw moved outside the viewport to row {row}"
        );
    }
}
