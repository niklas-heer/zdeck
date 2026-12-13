//! `TestBackend` tests for the project task picker (`Alt-T` / `F3`): aligned
//! command and description columns, highlights in both, narrow widths, Unicode,
//! `NO_COLOR`, and the tinted selection bar.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic,
    reason = "test helpers may unwrap, index, panic, and do small cell arithmetic; a failure is a failed test"
)]

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;
use zdeck_core::{OverlayKind, OverlayRowView, OverlayView, Role, RowMeta};
use zdeck_tui::Theme;
use zdeck_tui::overlays::render_overlay;

/// Inner column where row content starts: border, then the two-cell gutter.
const CONTENT_X: u16 = 3;

fn task(command: &str, description: Option<&str>, selected: bool) -> OverlayRowView {
    OverlayRowView {
        primary: command.to_owned(),
        secondary: description.map(str::to_owned),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta::default(),
        marked: false,
        is_dir: false,
    }
}

fn tasks(query: &str, rows: Vec<OverlayRowView>) -> OverlayView {
    let total = rows.len();
    OverlayView {
        kind: OverlayKind::Tasks,
        query: query.to_owned(),
        rows,
        selected: 0,
        total_count: total,
        empty_hint: None,
        loading: false,
        truncated: false,
        marked_count: 0,
        footer_hint: None,
    }
}

fn sample() -> Vec<OverlayRowView> {
    vec![
        task("just test", Some("Run the test suite"), true),
        task("mise run check", Some("Format, lint, and test"), false),
        task("npm run build", None, false),
    ]
}

fn draw(overlay: &OverlayView, width: u16, height: u16, theme: &Theme) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_overlay(frame, area, overlay, theme);
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

/// The text of row `y` between the borders, trailing blanks trimmed, wide
/// characters read once.
fn inner(buf: &Buffer, y: u16) -> String {
    let mut text = String::new();
    let mut x = 1;
    while x < buf.area.width.saturating_sub(1) {
        let symbol = buf[(x, y)].symbol();
        text.push_str(symbol);
        x += if UnicodeWidthStr::width(symbol) == 2 {
            2
        } else {
            1
        };
    }
    text.trim_end().to_owned()
}

/// The whole row `y`, border included.
fn full(buf: &Buffer, y: u16) -> String {
    (0..buf.area.width)
        .map(|x| buf[(x, y)].symbol())
        .collect::<String>()
}

/// Cell column where `needle` starts on row `y`, counting cells.
fn col_of(buf: &Buffer, y: u16, needle: &str) -> u16 {
    let first = needle.chars().next().unwrap().to_string();
    (0..buf.area.width)
        .find(|x| {
            buf[(*x, y)].symbol() == first
                && (0..buf.area.width.saturating_sub(*x))
                    .map(|dx| buf[(*x + dx, y)].symbol())
                    .collect::<String>()
                    .starts_with(needle)
        })
        .unwrap_or_else(|| panic!("{needle:?} not on row {y}: {:?}", full(buf, y)))
}

/// Whether the cell at `(x, y)` shows `role`'s foreground and modifiers.
///
/// Cells report unset colors as [`Color::Reset`], so `None` and `Reset` match.
fn has_role(buf: &Buffer, x: u16, y: u16, theme: &Theme, role: Role) -> bool {
    let cell: Style = buf[(x, y)].style();
    let want = theme.style(role);
    cell.fg.unwrap_or(Color::Reset) == want.fg.unwrap_or(Color::Reset)
        && cell.add_modifier == want.add_modifier
}

#[test]
fn title_footer_and_prompt_name_the_picker() {
    let buf = draw(&tasks("te", sample()), 60, 8, &Theme::default_ansi());
    let top = full(&buf, 0);
    assert!(top.contains(" Project tasks 1/3 "), "{top:?}");
    let bottom = full(&buf, 7);
    assert!(
        bottom.contains(" Enter edit · Up/Down navigate · Esc cancel "),
        "{bottom:?}"
    );
    assert_eq!(inner(&buf, 1), "> te");
}

#[test]
fn descriptions_align_after_the_widest_described_command() {
    let buf = draw(&tasks("", sample()), 60, 8, &Theme::default_ansi());
    // Widest described command is "mise run check" (14 cells), plus a two-cell gap.
    assert_eq!(inner(&buf, 2), "▎ just test       Run the test suite");
    assert_eq!(inner(&buf, 3), "  mise run check  Format, lint, and test");
    assert_eq!(inner(&buf, 4), "  npm run build");
    assert_eq!(
        col_of(&buf, 2, "Run the"),
        col_of(&buf, 3, "Format,"),
        "descriptions share one column"
    );
}

#[test]
fn commands_and_descriptions_use_distinct_roles() {
    let theme = Theme::default_ansi();
    let buf = draw(&tasks("", sample()), 60, 8, &theme);
    assert_ne!(
        theme.style(Role::MenuItem),
        theme.style(Role::MenuDescription)
    );
    let command_x = CONTENT_X;
    let description_x = col_of(&buf, 3, "Format,");
    assert!(has_role(&buf, command_x, 3, &theme, Role::MenuItem));
    assert!(has_role(
        &buf,
        description_x,
        3,
        &theme,
        Role::MenuDescription
    ));
}

#[test]
fn matches_highlight_in_both_command_and_description() {
    let theme = Theme::default_ansi();
    // Searched text: "mise run check Format, lint, and test" (command is 14 chars).
    // "check" sits at 9..14 in the command; "lint" at 8..12 in the description,
    // which is 15 + 8 = 23..27 in the searched text.
    let mut row = task("mise run check", Some("Format, lint, and test"), false);
    row.match_indices = vec![9, 10, 11, 12, 13, 23, 24, 25, 26];
    let rows = vec![task("just test", Some("Run the test suite"), true), row];
    let buf = draw(&tasks("check lint", rows), 60, 8, &theme);

    let check_x = col_of(&buf, 3, "check");
    for x in check_x..check_x + 5 {
        assert!(
            has_role(&buf, x, 3, &theme, Role::MenuMatchHighlight),
            "command cell {x}"
        );
    }
    assert!(has_role(&buf, check_x - 1, 3, &theme, Role::MenuItem));

    let lint_x = col_of(&buf, 3, "lint");
    for x in lint_x..lint_x + 4 {
        assert!(
            has_role(&buf, x, 3, &theme, Role::MenuMatchHighlight),
            "description cell {x}"
        );
    }
    assert!(has_role(&buf, lint_x - 1, 3, &theme, Role::MenuDescription));

    // The separator space is never highlighted, even if an index lands on it.
    let mut on_separator = task("ab", Some("cd"), false);
    on_separator.match_indices = vec![2];
    let buf = draw(&tasks("", vec![on_separator]), 30, 4, &theme);
    let description_x = col_of(&buf, 2, "cd");
    assert!(has_role(
        &buf,
        description_x,
        2,
        &theme,
        Role::MenuDescription
    ));
}

#[test]
fn narrow_widths_drop_descriptions_before_cutting_commands() {
    let theme = Theme::default_ansi();
    // 24 cells: 19 content cells leave too little room for a description.
    let buf = draw(&tasks("", sample()), 24, 8, &theme);
    assert_eq!(inner(&buf, 2), "▎ just test");
    assert_eq!(inner(&buf, 3), "  mise run check");
    assert_eq!(inner(&buf, 4), "  npm run build");

    // 12 cells: the command itself is cut with an ellipsis.
    let buf = draw(&tasks("", sample()), 12, 8, &theme);
    assert_eq!(inner(&buf, 3), "  mise r…");

    // Tiny widths never panic.
    for width in 0..8 {
        let _ = draw(&tasks("", sample()), width, 6, &theme);
    }
}

#[test]
fn a_long_command_keeps_priority_without_breaking_the_column() {
    let long = "docker compose run --rm app bundle exec rake db:migrate";
    let rows = vec![
        task("just test", Some("Run the test suite"), true),
        task(long, Some("Migrate the database"), false),
        task("mise run check", Some("Format, lint, and test"), false),
    ];
    let buf = draw(&tasks("", rows), 60, 8, &Theme::default_ansi());
    // The column caps at two thirds of the 55 content cells, so short rows keep
    // their descriptions aligned.
    assert_eq!(col_of(&buf, 2, "Run the"), col_of(&buf, 4, "Format,"));
    assert_eq!(col_of(&buf, 2, "Run the"), CONTENT_X + 37 + 2);
    // The outlier shows its whole command and drops its description.
    assert_eq!(inner(&buf, 3), format!("  {long}"));
}

#[test]
fn unicode_commands_align_by_display_width_and_highlight_exact_chars() {
    let theme = Theme::default_ansi();
    // "make 日本" is 7 chars but 9 cells; the description starts at index 8.
    let mut wide = task("make 日本", Some("ビルド all"), false);
    wide.match_indices = vec![5, 8];
    let rows = vec![task("just x", Some("short"), true), wide];
    let buf = draw(&tasks("", rows), 40, 6, &theme);

    assert_eq!(inner(&buf, 2), "▎ just x     short");
    assert_eq!(inner(&buf, 3), "  make 日本  ビルド all");
    let ni_x = col_of(&buf, 3, "日");
    assert!(has_role(&buf, ni_x, 3, &theme, Role::MenuMatchHighlight));
    assert!(has_role(&buf, ni_x + 2, 3, &theme, Role::MenuItem));
    let bi_x = col_of(&buf, 3, "ビ");
    assert_eq!(bi_x, col_of(&buf, 2, "short"));
    assert!(has_role(&buf, bi_x, 3, &theme, Role::MenuMatchHighlight));
    assert!(has_role(&buf, bi_x + 2, 3, &theme, Role::MenuDescription));
}

#[test]
fn control_characters_and_blank_descriptions_stay_on_one_row() {
    let rows = vec![
        task("echo\ta", Some("line one\nline two"), false),
        task("echo b", Some("   "), false),
    ];
    let buf = draw(&tasks("", rows), 50, 6, &Theme::default_ansi());
    assert_eq!(inner(&buf, 2), "  echo a  line one line two");
    assert_eq!(inner(&buf, 3), "  echo b");
}

#[test]
fn no_color_dims_descriptions_and_keeps_selection_and_matches_legible() {
    let theme = Theme::no_color();
    let mut row = task("mise run check", Some("Format, lint, and test"), false);
    row.match_indices = vec![0, 23];
    let rows = vec![task("just test", Some("Run the test suite"), true), row];
    let buf = draw(&tasks("", rows), 60, 8, &theme);

    let description_x = col_of(&buf, 3, "Format,");
    assert!(
        buf[(description_x, 3)]
            .style()
            .add_modifier
            .contains(Modifier::DIM)
    );
    assert!(
        !buf[(CONTENT_X + 1, 3)]
            .style()
            .add_modifier
            .contains(Modifier::DIM),
        "commands stay at full intensity"
    );
    let underlined = |x: u16| {
        buf[(x, 3)]
            .style()
            .add_modifier
            .contains(Modifier::UNDERLINED)
    };
    assert!(underlined(CONTENT_X), "command match");
    assert!(underlined(col_of(&buf, 3, "lint")), "description match");
    assert!(
        buf[(CONTENT_X, 2)]
            .style()
            .add_modifier
            .contains(Modifier::REVERSED),
        "selected row is reversed"
    );
    assert!(
        buf[(col_of(&buf, 2, "Run"), 2)]
            .style()
            .add_modifier
            .contains(Modifier::REVERSED),
        "selected description stays on the bar"
    );
}

#[test]
fn tinted_selection_keeps_command_description_and_matches_on_one_bar() {
    let theme = Theme::preset("tokyo-night").expect("preset");
    let bar = theme.style(Role::MenuItemSelected).bg.expect("tinted bar");
    let mut selected = task("mise run check", Some("Format, lint, and test"), true);
    selected.match_indices = vec![0, 23];
    let rows = vec![
        selected,
        task("just test", Some("Run the test suite"), false),
    ];
    let buf = draw(&tasks("", rows), 60, 8, &theme);

    for x in 1..59 {
        assert_eq!(buf[(x, 2)].style().bg, Some(bar), "selected cell {x}");
    }
    let accent = theme.style(Role::MenuMatchHighlight).fg;
    assert_eq!(buf[(CONTENT_X, 2)].style().fg, accent, "command match");
    assert_eq!(
        buf[(col_of(&buf, 2, "lint"), 2)].style().fg,
        accent,
        "description match"
    );
    // Unselected rows never paint a background.
    for x in 1..59 {
        assert!(
            matches!(buf[(x, 3)].style().bg, None | Some(Color::Reset)),
            "unselected cell {x}"
        );
    }
}
