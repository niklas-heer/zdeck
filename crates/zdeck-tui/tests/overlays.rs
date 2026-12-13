//! `TestBackend` snapshot tests for the history (`Ctrl-R`) and directory (`Alt-C`) overlays.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers may unwrap; a failed unwrap is a failed test"
)]

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use unicode_width::UnicodeWidthStr;
use zdeck_core::{OverlayKind, OverlayRowView, OverlayView, RowMeta};
use zdeck_tui::Theme;
use zdeck_tui::overlays::render_overlay;

fn row(primary: &str, secondary: Option<&str>, selected: bool) -> OverlayRowView {
    OverlayRowView {
        primary: primary.to_owned(),
        secondary: secondary.map(str::to_owned),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta::default(),
        marked: false,
        is_dir: false,
    }
}

fn history(query: &str, rows: Vec<OverlayRowView>, selected: usize, total: usize) -> OverlayView {
    OverlayView {
        kind: OverlayKind::History,
        query: query.to_owned(),
        rows,
        selected,
        total_count: total,
        empty_hint: None,
        loading: false,
        truncated: false,
        marked_count: 0,
        footer_hint: None,
        title: None,
        accent_steps: 0,
        preview: Vec::new(),
    }
}

fn directory(query: &str, rows: Vec<OverlayRowView>, selected: usize, total: usize) -> OverlayView {
    OverlayView {
        kind: OverlayKind::Directory,
        ..history(query, rows, selected, total)
    }
}

fn history_rows() -> Vec<OverlayRowView> {
    vec![
        row("git status", Some("exit 0"), true),
        row("git log --oneline", Some("exit 0"), false),
        row("git commit -m wip", None, false),
    ]
}

fn directory_rows() -> Vec<OverlayRowView> {
    vec![
        row("~/projects/zdeck", Some("12"), true),
        row("~/projects/dotfiles", Some("7"), false),
        row("/var/log", None, false),
    ]
}

/// Draws `overlay` over a `width` x `height` terminal, returning the buffer and cursor.
fn draw(overlay: &OverlayView, width: u16, height: u16) -> (Buffer, Position) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_overlay(frame, area, overlay, &Theme::default_ansi());
        })
        .unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    (terminal.backend().buffer().clone(), cursor)
}

/// The text of cells `x0..x1` on row `y`, with trailing blanks trimmed.
///
/// A wide character occupies two cells; the second one is skipped so it is not
/// read back as an extra space.
fn cells(buf: &Buffer, y: u16, x0: u16, x1: u16) -> String {
    let mut text = String::new();
    let mut x = x0;
    while x < x1 {
        let symbol = buf[(x, y)].symbol();
        text.push_str(symbol);
        x = x.saturating_add(if UnicodeWidthStr::width(symbol) == 2 {
            2
        } else {
            1
        });
    }
    text.trim_end().to_owned()
}

/// The text inside the border, one entry per inner row, from the top.
fn inner_lines(buf: &Buffer) -> Vec<String> {
    let (width, height) = (buf.area.width, buf.area.height);
    (1..height.saturating_sub(1))
        .map(|y| cells(buf, y, 1, width.saturating_sub(1)))
        .collect()
}

/// Asserts that the listed inner rows hold the given text and every other row is blank.
fn assert_inner(lines: &[String], expected: &[(usize, String)]) {
    for (index, line) in lines.iter().enumerate() {
        let want = expected
            .iter()
            .find(|(i, _)| *i == index)
            .map_or("", |(_, text)| text.as_str());
        assert_eq!(line, want, "inner row {index}");
    }
}

/// Places `left` and `right` at the two ends of a `width`-cell row.
fn justified(left: &str, right: &str, width: usize) -> String {
    let gap = width
        .saturating_sub(left.chars().count())
        .saturating_sub(right.chars().count());
    format!("{left}{}{right}", " ".repeat(gap))
}

fn assert_rounded_border(buf: &Buffer) {
    let (width, height) = (buf.area.width, buf.area.height);
    assert_eq!(buf[(0, 0)].symbol(), "╭");
    assert_eq!(buf[(width.saturating_sub(1), 0)].symbol(), "╮");
    assert_eq!(buf[(0, height.saturating_sub(1))].symbol(), "╰");
    assert_eq!(
        buf[(width.saturating_sub(1), height.saturating_sub(1))].symbol(),
        "╯"
    );
}

#[test]
fn history_overlay_snapshots_at_every_size() {
    let overlay = history("git", history_rows(), 0, 3);

    let (buf, _) = draw(&overlay, 80, 12);
    assert_inner(
        &inner_lines(&buf),
        &[
            (0, "? git".to_owned()),
            (1, justified("▎ git status", "exit 0", 77)),
            (2, justified("  git log --oneline", "exit 0", 77)),
            (3, "  git commit -m wip".to_owned()),
        ],
    );

    let (buf, _) = draw(&overlay, 40, 8);
    assert_inner(
        &inner_lines(&buf),
        &[
            (0, "? git".to_owned()),
            (1, justified("▎ git status", "exit 0", 37)),
            (2, justified("  git log --oneline", "exit 0", 37)),
            (3, "  git commit -m wip".to_owned()),
        ],
    );

    // Only one result row fits; the metadata drops so the primary text stays whole.
    let (buf, _) = draw(&overlay, 20, 4);
    assert_inner(
        &inner_lines(&buf),
        &[(0, "? git".to_owned()), (1, "▎ git status".to_owned())],
    );

    // Border only: no room for the search bar or rows.
    let (buf, _) = draw(&overlay, 10, 2);
    assert_rounded_border(&buf);
    assert_inner(&inner_lines(&buf), &[]);
}

#[test]
fn directory_overlay_snapshots_at_every_size() {
    let overlay = directory("proj", directory_rows(), 0, 3);

    let (buf, _) = draw(&overlay, 80, 12);
    assert_inner(
        &inner_lines(&buf),
        &[
            (0, "> proj".to_owned()),
            (1, justified("▎ ~/projects/zdeck", "12", 77)),
            (2, justified("  ~/projects/dotfiles", "7", 77)),
            (3, "  /var/log".to_owned()),
        ],
    );

    let (buf, _) = draw(&overlay, 40, 8);
    assert_inner(
        &inner_lines(&buf),
        &[
            (0, "> proj".to_owned()),
            (1, justified("▎ ~/projects/zdeck", "12", 37)),
            (2, justified("  ~/projects/dotfiles", "7", 37)),
            (3, "  /var/log".to_owned()),
        ],
    );

    let (buf, _) = draw(&overlay, 20, 4);
    assert_inner(
        &inner_lines(&buf),
        &[
            (0, "> proj".to_owned()),
            (1, justified("▎ ~/projects…", "12", 17)),
        ],
    );

    let (buf, _) = draw(&overlay, 10, 2);
    assert_rounded_border(&buf);
    assert_inner(&inner_lines(&buf), &[]);
}

#[test]
fn titles_show_kind_and_selection_position() {
    // The top border is 78 cells between the corners: the title, then dashes.
    let title_and_dashes =
        |title: &str| format!("{title}{}", "─".repeat(78 - title.chars().count()));

    let (buf, _) = draw(&history("", history_rows(), 1, 3), 80, 12);
    assert_eq!(cells(&buf, 0, 1, 79), title_and_dashes(" ↺ History 2/3 "));

    let (buf, _) = draw(&directory("", directory_rows(), 0, 3), 80, 12);
    assert_eq!(
        cells(&buf, 0, 1, 79),
        title_and_dashes(" ▸ Directories 1/3 ")
    );
}

#[test]
fn empty_results_show_centred_no_matches() {
    // 80x12: nine list rows, so the message sits in the middle one (inner row 5).
    // Inner width 78, message width 10, so it starts at column (78 - 10) / 2 = 34.
    let centred = format!("{}No matches", " ".repeat(34));
    for (overlay, prompt) in [
        (history("zzz", Vec::new(), 0, 0), "? zzz"),
        (directory("zzz", Vec::new(), 0, 0), "> zzz"),
    ] {
        let (buf, _) = draw(&overlay, 80, 12);
        assert_inner(
            &inner_lines(&buf),
            &[(0, prompt.to_owned()), (5, centred.clone())],
        );
    }

    // 40x8: inner width 38, five list rows, message on inner row 3.
    let (buf, _) = draw(&history("zzz", Vec::new(), 0, 0), 40, 8);
    assert_inner(
        &inner_lines(&buf),
        &[
            (0, "? zzz".to_owned()),
            (3, format!("{}No matches", " ".repeat(14))),
        ],
    );

    // 20x4: one list row, message on inner row 1 at column (18 - 10) / 2 = 4.
    let (buf, _) = draw(&directory("zzz", Vec::new(), 0, 0), 20, 4);
    assert_inner(
        &inner_lines(&buf),
        &[
            (0, "> zzz".to_owned()),
            (1, format!("{}No matches", " ".repeat(4))),
        ],
    );
}

#[test]
fn empty_hint_replaces_no_matches_when_present() {
    // Same 80x12 geometry as above: message centred on inner row 5.
    // "atuin not installed" is 19 cells wide, so it starts at column (78 - 19) / 2 = 29.
    let mut overlay = history("zzz", Vec::new(), 0, 0);
    overlay.empty_hint = Some("atuin not installed".to_owned());
    let (buf, _) = draw(&overlay, 80, 12);
    assert_inner(
        &inner_lines(&buf),
        &[
            (0, "? zzz".to_owned()),
            (5, format!("{}atuin not installed", " ".repeat(29))),
        ],
    );
    let lines = inner_lines(&buf);
    assert!(
        !lines.iter().any(|line| line.contains("No matches")),
        "hint must replace the default message: {lines:#?}"
    );
}

#[test]
fn wide_characters_truncate_without_overflowing() {
    // Inner width 18: the gutter takes 2 cells and the right pad 1, the secondary "0"
    // and its gap take 3, so the primary gets 12 cells. "ls " is 3 cells, each kanji
    // is 2, and the cut keeps "ls 日本語の" (11 cells) plus the ellipsis.
    let rows = vec![row("ls 日本語のファイル一覧.txt", Some("0"), true)];
    let overlay = history("ls", rows, 0, 1);

    let (buf, _) = draw(&overlay, 20, 4);
    assert_inner(
        &inner_lines(&buf),
        &[(0, "? ls".to_owned()), (1, "▎ ls 日本語の…  0".to_owned())],
    );
}

#[test]
fn cursor_sits_at_end_of_query() {
    // Inner column 0 is the first prompt glyph; the query starts at column 2.
    let (_, cursor) = draw(&history("git", history_rows(), 0, 3), 80, 12);
    assert_eq!(cursor, Position::new(6, 1));

    let (_, cursor) = draw(&history("", history_rows(), 0, 3), 80, 12);
    assert_eq!(cursor, Position::new(3, 1));

    // A wide query moves the cursor by its display width (2 cells per kanji).
    let (_, cursor) = draw(&directory("日本", directory_rows(), 0, 3), 80, 12);
    assert_eq!(cursor, Position::new(7, 1));
}

#[test]
fn long_query_shows_its_end_with_cursor_last_in_bar() {
    // Inner width 18: the prompt takes 2 cells, so 16 cells of query remain.
    // The end of the query stays visible and the cursor stops on the last cell.
    let overlay = history("abcdefghijklmnopqrstuvwxyz", history_rows(), 0, 3);
    let (buf, cursor) = draw(&overlay, 20, 4);
    assert_inner(
        &inner_lines(&buf),
        &[
            (0, "? klmnopqrstuvwxyz".to_owned()),
            (1, "▎ git status".to_owned()),
        ],
    );
    assert_eq!(cursor, Position::new(18, 1));
}

#[test]
fn zero_sized_area_draws_nothing() {
    let overlay = history("git", history_rows(), 0, 3);
    for area in [Rect::new(0, 0, 0, 5), Rect::new(0, 0, 5, 0)] {
        let mut terminal = Terminal::new(TestBackend::new(10, 5)).unwrap();
        terminal
            .draw(|frame| render_overlay(frame, area, &overlay, &Theme::default_ansi()))
            .unwrap();
        let buf = terminal.backend().buffer();
        for y in 0..5 {
            assert_eq!(cells(buf, y, 0, 10), "", "row {y} for area {area:?}");
        }
    }
}

#[test]
fn trust_overlay_shows_decision_path_and_audit_inline() {
    let details = "sha abcdef012345 · cmds deploy · caps git_branches · reads none";
    let overlay = OverlayView {
        kind: OverlayKind::Trust,
        footer_hint: Some("Enter decide · Up/Down select · Esc dismiss".to_owned()),
        ..history(
            "",
            vec![
                row("Deny · .zdeck/plugins/deploy.mr", Some(details), true),
                row(
                    "Allow this session · .zdeck/plugins/deploy.mr",
                    Some(details),
                    false,
                ),
            ],
            0,
            2,
        )
    };
    let (buf, _) = draw(&overlay, 120, 6);
    let lines = inner_lines(&buf);
    let header = lines.first().unwrap();
    assert!(!header.starts_with('>'), "{header:?}");
    assert!(header.contains("caps git_branches"), "{header:?}");
    let first = lines.get(1).unwrap();
    assert!(
        first.contains("Deny · .zdeck/plugins/deploy.mr"),
        "{first:?}"
    );
    assert!(first.contains("sha abcdef012345"), "{first:?}");
    assert!(first.contains("caps git_branches"), "{first:?}");
    let title = cells(&buf, 0, 0, 120);
    assert!(title.contains("Repo Plugins"), "{title:?}");
}
