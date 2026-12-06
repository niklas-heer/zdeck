//! Acceptance tests for the pure view builder, formatters, and height budget.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::missing_const_for_fn,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

use zdeck_core::editor::Editor;
use zdeck_core::proto::{
    ByteSpan, CandidateKind, DeckConfig, DrawerView, EditorView, HighlightSpan, InfoView,
    MenuRowView, MenuView, Mode, OverlayKind, OverlayRowView, OverlayView, Role, Size, StatusView,
    StyledLine, ViewModel,
};
use zdeck_core::syntax::highlight;
use zdeck_core::view::{
    build_editor_view, build_view_model, compute_desired_height, drawer_rows, empty_view,
    format_committed_lines, format_duration, shorten_cwd, signal_name,
};

fn config() -> DeckConfig {
    DeckConfig::default()
}

/// Concatenates the text of each line, dropping styling.
fn line_texts(lines: &[StyledLine]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
        .collect()
}

fn span(start: usize, end: usize, role: Role) -> HighlightSpan {
    HighlightSpan {
        span: ByteSpan::new(start, end).unwrap(),
        role,
    }
}

fn menu_row(display: &str) -> MenuRowView {
    MenuRowView {
        display: display.to_owned(),
        description: None,
        group: None,
        kind: CandidateKind::Command,
        match_indices: Vec::new(),
        selected: false,
    }
}

fn completion_drawer(rows: usize) -> DrawerView {
    DrawerView::Completion {
        menu: MenuView {
            rows: (0..rows).map(|i| menu_row(&format!("cmd{i}"))).collect(),
            selected: None,
            total_count: rows,
            scroll_offset: 0,
        },
        info: None,
    }
}

fn overlay_drawer(rows: usize) -> DrawerView {
    DrawerView::Overlay(OverlayView {
        kind: OverlayKind::History,
        query: String::new(),
        rows: (0..rows)
            .map(|i| OverlayRowView {
                primary: format!("entry{i}"),
                secondary: None,
                selected: false,
            })
            .collect(),
        selected: 0,
        total_count: rows,
        empty_hint: None,
    })
}

fn editor_with(text: &str) -> Editor {
    let mut editor = Editor::new();
    editor.set_text(text);
    editor
}

// --- shorten_cwd -----------------------------------------------------------

#[test]
fn shorten_cwd_replaces_home_prefix_on_path_boundaries() {
    assert_eq!(
        shorten_cwd("/home/nik/src/zdeck", Some("/home/nik")),
        "~/src/zdeck"
    );
    assert_eq!(shorten_cwd("/home/nik/", Some("/home/nik")), "~/");
    assert_eq!(
        shorten_cwd("/home/nik2/src", Some("/home/nik")),
        "/home/nik2/src"
    );
    assert_eq!(shorten_cwd("/srv/app", Some("/home/nik")), "/srv/app");
}

#[test]
fn shorten_cwd_maps_exact_home_to_tilde_and_keeps_root() {
    assert_eq!(shorten_cwd("/home/nik", Some("/home/nik")), "~");
    assert_eq!(shorten_cwd("/", Some("/home/nik")), "/");
    assert_eq!(shorten_cwd("/", None), "/");
}

#[test]
fn shorten_cwd_ignores_trailing_slash_and_absent_or_root_home() {
    assert_eq!(shorten_cwd("/home/nik/x", Some("/home/nik/")), "~/x");
    assert_eq!(shorten_cwd("/home/nik/x", None), "/home/nik/x");
    assert_eq!(shorten_cwd("/home/nik/x", Some("")), "/home/nik/x");
    assert_eq!(shorten_cwd("/home/nik/x", Some("/")), "/home/nik/x");
}

// --- signal_name -----------------------------------------------------------

#[test]
fn signal_name_maps_shell_signal_exit_codes() {
    let expected = [
        (129, "HUP"),
        (130, "INT"),
        (131, "QUIT"),
        (134, "ABRT"),
        (137, "KILL"),
        (139, "SEGV"),
        (141, "PIPE"),
        (142, "ALRM"),
        (143, "TERM"),
        (146, "TSTP"),
    ];
    for (code, name) in expected {
        assert_eq!(signal_name(code), Some(name), "code {code}");
    }
}

#[test]
fn signal_name_rejects_plain_and_unknown_codes() {
    for code in [0, 1, 2, 127, 128, 133, 255, -1] {
        assert_eq!(signal_name(code), None, "code {code}");
    }
}

// --- format_duration -------------------------------------------------------

#[test]
fn format_duration_is_none_below_threshold() {
    assert_eq!(format_duration(999, 1_000), None);
    assert_eq!(format_duration(0, 1), None);
}

#[test]
fn format_duration_uses_concise_units() {
    assert_eq!(format_duration(1_000, 1_000).as_deref(), Some("1.0s"));
    assert_eq!(format_duration(2_400, 1_000).as_deref(), Some("2.4s"));
    assert_eq!(format_duration(12_449, 1_000).as_deref(), Some("12.4s"));
    assert_eq!(format_duration(74_000, 1_000).as_deref(), Some("1m 14s"));
    assert_eq!(format_duration(65_000, 0).as_deref(), Some("1m 05s"));
    assert_eq!(format_duration(7_500_000, 1_000).as_deref(), Some("2h 05m"));
}

#[test]
fn format_duration_shows_milliseconds_for_sub_second_durations() {
    assert_eq!(format_duration(850, 0).as_deref(), Some("850ms"));
    assert_eq!(format_duration(0, 0).as_deref(), Some("0ms"));
}

#[test]
fn format_duration_never_prints_sixty_seconds() {
    assert_eq!(format_duration(59_960, 0).as_deref(), Some("1m 00s"));
    assert_eq!(format_duration(9_960, 0).as_deref(), Some("10.0s"));
}

#[test]
fn format_duration_does_not_overflow_on_extreme_input() {
    assert!(format_duration(u64::MAX, 0).is_some());
}

// --- build_editor_view -----------------------------------------------------

#[test]
fn empty_buffer_still_yields_one_editor_line() {
    let view = build_editor_view(&Editor::new(), &highlight(""), None, false, 5);
    assert_eq!(view.lines.len(), 1);
    assert_eq!(view.cursor_row, 0);
    assert_eq!(view.cursor_col, 0);
}

#[test]
fn highlight_spans_split_cleanly_across_newlines() {
    // "ab\ncd": the span covers "ab\nc", so "c" is the tail of line two and "d" is a gap.
    let editor = editor_with("ab\ncd");
    let spans = [span(0, 4, Role::SyntaxString)];
    let view = build_editor_view(&editor, &spans, None, false, 10);

    assert_eq!(view.lines.len(), 2);
    assert_eq!(
        view.lines[0].spans,
        vec![zdeck_core::proto::StyledSpan::new("ab", Role::SyntaxString)]
    );
    assert_eq!(
        view.lines[1].spans,
        vec![
            zdeck_core::proto::StyledSpan::new("c", Role::SyntaxString),
            zdeck_core::proto::StyledSpan::new("d", Role::Default),
        ]
    );
}

#[test]
fn real_highlighting_preserves_every_buffer_line() {
    let text = "echo 'a\nb' | wc -l\nls -la";
    let view = build_editor_view(&editor_with(text), &highlight(text), None, false, 10);
    let expected: Vec<&str> = text.split('\n').collect();
    assert_eq!(line_texts(&view.lines), expected);
}

#[test]
fn vertical_scrolling_keeps_cursor_inside_window() {
    let text = (0..10)
        .map(|i| format!("l{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut editor = editor_with(&text);

    // Cursor at the end: row 9 is the last visible row of a three-line window.
    let bottom = build_editor_view(&editor, &highlight(&text), None, false, 3);
    assert_eq!(line_texts(&bottom.lines), ["l7", "l8", "l9"]);
    assert_eq!(bottom.cursor_row, 2);

    // Cursor at the top of the buffer.
    editor.set_cursor(0);
    let top = build_editor_view(&editor, &highlight(&text), None, false, 3);
    assert_eq!(line_texts(&top.lines), ["l0", "l1", "l2"]);
    assert_eq!(top.cursor_row, 0);

    // Cursor on row 5 (byte offset 15, each line is three bytes with its newline).
    editor.set_cursor(15);
    let middle = build_editor_view(&editor, &highlight(&text), None, false, 3);
    assert_eq!(line_texts(&middle.lines), ["l3", "l4", "l5"]);
    assert_eq!(middle.cursor_row, 2);
}

#[test]
fn cursor_column_counts_terminal_cells() {
    let view = build_editor_view(&editor_with("日本"), &highlight("日本"), None, false, 5);
    assert_eq!(view.cursor_col, 4);
}

#[test]
fn ghost_suffix_and_error_flag_pass_through() {
    let view = build_editor_view(
        &editor_with("git st"),
        &highlight("git st"),
        Some("atus".to_owned()),
        true,
        5,
    );
    assert_eq!(view.ghost_suffix.as_deref(), Some("atus"));
    assert!(view.prompt_error);
    assert_eq!(view.continuation_prefix, "· ");
}

// --- format_committed_lines ------------------------------------------------

#[test]
fn committed_single_line_has_no_decoration() {
    let text = "git status";
    let lines = format_committed_lines(text, &highlight(text), false);
    assert_eq!(line_texts(&lines), ["❯ git status"]);
    assert!(lines[0].spans.iter().all(|s| s.role != Role::Dimmed));
}

#[test]
fn committed_continuation_lines_use_dot_prefix() {
    let text = "for f in *; do\n  echo $f\ndone";
    let lines = format_committed_lines(text, &highlight(text), false);
    assert_eq!(
        line_texts(&lines),
        ["❯ for f in *; do", "·   echo $f", "· done"]
    );
}

#[test]
fn cancelled_command_is_dimmed_with_interrupt_marker() {
    let text = "sleep 10";
    let lines = format_committed_lines(text, &highlight(text), true);
    assert_eq!(line_texts(&lines), ["❯ sleep 10 ^C"]);
    assert!(
        lines
            .iter()
            .flat_map(|line| &line.spans)
            .all(|s| s.role == Role::Dimmed)
    );
}

#[test]
fn cancelled_empty_command_has_no_double_space() {
    let lines = format_committed_lines("", &[], true);
    assert_eq!(line_texts(&lines), ["❯ ^C"]);
}

// --- height budget and view assembly --------------------------------------

#[test]
fn desired_height_never_exceeds_terminal_budget() {
    let config = config();
    let cols = [1_u16, 2, 3, 10, 80, 199, 200];
    let editor_counts = [0_u16, 1, 3, 10, 500];
    let drawers = [
        DrawerView::None,
        completion_drawer(0),
        completion_drawer(3),
        completion_drawer(40),
        overlay_drawer(12),
        DrawerView::InfoOnly(InfoView::default()),
    ];

    for &col in &cols {
        for rows in 1_u16..=60 {
            let size = Size::new(col, rows);
            let budget = rows.saturating_sub(1).max(1);
            for &lines in &editor_counts {
                for drawer in &drawers {
                    let view = build_view_model(
                        Mode::Prompt,
                        size,
                        StatusView::default(),
                        EditorView {
                            lines: vec![StyledLine::default(); usize::from(lines)],
                            ..EditorView::default()
                        },
                        drawer.clone(),
                        &config,
                    );
                    assert!(
                        view.desired_height <= budget,
                        "size {col}x{rows}, lines {lines}: {} > {budget}",
                        view.desired_height
                    );
                    assert!(view.desired_height >= 1);
                }
            }
        }
    }
}

#[test]
fn single_row_terminal_gets_height_one() {
    let view = build_view_model(
        Mode::Prompt,
        Size::new(1, 1),
        StatusView::default(),
        EditorView::default(),
        completion_drawer(5),
        &config(),
    );
    assert_eq!(view.desired_height, 1);
}

#[test]
fn drawer_is_suppressed_on_cramped_terminals() {
    let short = build_view_model(
        Mode::Prompt,
        Size::new(80, 5),
        StatusView::default(),
        EditorView::default(),
        completion_drawer(3),
        &config(),
    );
    assert_eq!(short.drawer, DrawerView::None);
    assert_eq!(short.desired_height, 2);

    let roomy = build_view_model(
        Mode::Prompt,
        Size::new(80, 6),
        StatusView::default(),
        EditorView::default(),
        completion_drawer(3),
        &config(),
    );
    assert_eq!(roomy.drawer, completion_drawer(3));
    assert_eq!(roomy.desired_height, 5);
}

#[test]
fn drawer_rows_respect_max_menu_rows() {
    let config = DeckConfig {
        max_menu_rows: 4,
        ..DeckConfig::default()
    };
    assert_eq!(drawer_rows(&DrawerView::None, &config), 0);
    // 2 border rows + 4 capped candidate rows.
    assert_eq!(drawer_rows(&completion_drawer(10), &config), 6);
    // 2 border rows + 1 search header row + 4 capped overlay rows.
    assert_eq!(drawer_rows(&overlay_drawer(10), &config), 7);
    // 2 border rows + 3 info panel content rows.
    assert_eq!(
        drawer_rows(&DrawerView::InfoOnly(InfoView::default()), &config),
        5
    );
}

#[test]
fn build_view_model_carries_inputs_through() {
    let status = StatusView {
        cwd: "~/src".to_owned(),
        ..StatusView::default()
    };
    let size = Size::new(100, 24);
    let view = build_view_model(
        Mode::Running,
        size,
        status.clone(),
        EditorView::default(),
        DrawerView::None,
        &config(),
    );
    assert_eq!(view.mode, Mode::Running);
    assert_eq!(view.size, size);
    assert_eq!(view.status, status);
}

#[test]
fn empty_view_keeps_baseline_height() {
    let view: ViewModel = empty_view(Mode::Prompt, Size::new(80, 24), &config());
    assert_eq!(
        view.desired_height,
        compute_desired_height(Size::new(80, 24), 1, 0, &config())
    );
    assert_eq!(view.desired_height, 2);
    assert_eq!(view.drawer, DrawerView::None);
}
