//! Acceptance tests for the pure view builder, formatters, and height budget.

#![allow(
    clippy::arithmetic_side_effects,
    clippy::missing_const_for_fn,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing
)]

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
use zdeck_core::editor::Editor;
use zdeck_core::proto::{
    ByteSpan, CandidateKind, DeckConfig, DrawerView, EditorView, HighlightSpan, InfoView,
    MenuRowView, MenuView, Mode, OverlayKind, OverlayRowView, OverlayView, Role, RowMeta, Size,
    StatusView, StyledLine, ViewModel,
};
use zdeck_core::syntax::highlight;
use zdeck_core::view::{
    PROMPT_PREFIX_CELLS, build_editor_view, build_view_model, compute_desired_height, drawer_rows,
    empty_view, format_committed_lines, format_duration, shorten_cwd, signal_name,
    wrap_editor_view,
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
        title: None,
        accent_steps: 0,
        preview: Vec::new(),
        kind: OverlayKind::History,
        query: String::new(),
        rows: (0..rows)
            .map(|i| OverlayRowView {
                primary: format!("entry{i}"),
                secondary: None,
                selected: false,
                match_indices: Vec::new(),
                meta: RowMeta::default(),
                marked: false,
                is_dir: false,
            })
            .collect(),
        selected: 0,
        total_count: rows,
        empty_hint: None,
        loading: false,
        truncated: false,
        marked_count: 0,
        footer_hint: None,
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

// --- soft wrapping ---------------------------------------------------------

/// Builds the view model for `text` with the cursor at byte `cursor`, as the deck does.
fn wrapped_view(text: &str, cursor: usize, cols: u16, config: &DeckConfig) -> ViewModel {
    let mut editor = editor_with(text);
    editor.set_cursor(cursor);
    let editor_view = build_editor_view(
        &editor,
        &highlight(text),
        None,
        false,
        config.max_editor_lines,
    );
    build_view_model(
        Mode::Prompt,
        Size::new(cols, 24),
        StatusView::default(),
        editor_view,
        DrawerView::None,
        config,
    )
}

fn row_width(line: &StyledLine) -> usize {
    line.spans
        .iter()
        .map(|span| UnicodeWidthStr::width(span.text.as_str()))
        .sum()
}

#[test]
fn prompt_prefix_is_two_cells() {
    assert_eq!(PROMPT_PREFIX_CELLS, 2);
}

#[test]
fn long_line_wraps_to_width_minus_prompt() {
    // 12 columns leave 10 cells per row after the prompt.
    let text = "echo abcdefghijklmnop";
    let view = wrapped_view(text, text.len(), 12, &config());
    assert_eq!(
        line_texts(&view.editor.lines),
        ["echo abcde", "fghijklmno", "p"]
    );
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (2, 1));
    // Status row + three wrapped editor rows.
    assert_eq!(view.desired_height, 4);
}

#[test]
fn lines_that_fit_are_left_untouched() {
    let text = "ls -la\ngit status";
    let editor = build_editor_view(&editor_with(text), &highlight(text), None, false, 8);
    let wrapped = wrap_editor_view(editor.clone(), 80, 8);
    assert_eq!(wrapped, editor);
}

#[test]
fn cursor_in_the_middle_maps_onto_its_wrapped_row() {
    let text = "abcdefghij";
    // Width 4: rows "abcd", "efgh", "ij". Byte 5 is "f": row 1, column 1.
    let view = wrapped_view(text, 5, 6, &config());
    assert_eq!(line_texts(&view.editor.lines), ["abcd", "efgh", "ij"]);
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (1, 1));

    // Byte 4 is the first cell of row 1, not the end of row 0.
    let view = wrapped_view(text, 4, 6, &config());
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (1, 0));

    let view = wrapped_view(text, 0, 6, &config());
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (0, 0));
}

#[test]
fn cursor_after_an_exactly_full_row_moves_to_a_fresh_row() {
    let view = wrapped_view("abcd", 4, 6, &config());
    assert_eq!(line_texts(&view.editor.lines), ["abcd", ""]);
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (1, 0));
    assert_eq!(view.desired_height, 3);

    // Without the cursor on that line no extra row appears.
    let view = wrapped_view("abcd\nx", 6, 6, &config());
    assert_eq!(line_texts(&view.editor.lines), ["abcd", "x"]);
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (1, 1));
}

#[test]
fn wide_graphemes_never_straddle_the_edge() {
    // Width 5: "日本" fills four cells and "語" would need cells five and six.
    let text = "日本語";
    let view = wrapped_view(text, text.len(), 7, &config());
    assert_eq!(line_texts(&view.editor.lines), ["日本", "語"]);
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (1, 2));

    // Cursor before "語" sits at the start of the second row.
    let view = wrapped_view(text, "日本".len(), 7, &config());
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (1, 0));
}

#[test]
fn a_wide_grapheme_wider_than_the_row_gets_its_own_row() {
    // Three columns leave a single cell; two-cell graphemes overflow alone.
    let text = "a日b";
    let view = wrapped_view(text, text.len(), 3, &config());
    assert_eq!(line_texts(&view.editor.lines), ["a", "日", "b", ""]);
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (3, 0));
}

#[test]
fn emoji_and_combining_graphemes_are_never_split() {
    let family = "👨\u{200d}👩\u{200d}👧";
    let accented = "e\u{301}";
    let text = format!("ab{family}{accented}{accented}{family}");
    for cols in 3_u16..12 {
        let view = wrapped_view(&text, text.len(), cols, &config());
        let joined: String = line_texts(&view.editor.lines).concat();
        assert_eq!(joined, text, "cols {cols}");
        for row in line_texts(&view.editor.lines) {
            for grapheme in row.graphemes(true) {
                assert!(
                    text.graphemes(true).any(|original| original == grapheme),
                    "cols {cols}: split grapheme {grapheme:?}"
                );
            }
        }
    }
}

#[test]
fn span_roles_survive_wrapping() {
    let text = "echo 'hello world'";
    let editor = build_editor_view(
        &editor_with(text),
        &[
            span(0, 4, Role::SyntaxCommand),
            span(5, text.len(), Role::SyntaxString),
        ],
        None,
        false,
        8,
    );
    // Width 6: "echo '", "hello ", "world'", then a fresh row for the cursor.
    let wrapped = wrap_editor_view(editor, 8, 8);
    let rows: Vec<Vec<(String, Role)>> = wrapped
        .lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| (span.text.clone(), span.role))
                .collect()
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            vec![
                ("echo".to_owned(), Role::SyntaxCommand),
                (" ".to_owned(), Role::Default),
                ("'".to_owned(), Role::SyntaxString),
            ],
            vec![("hello ".to_owned(), Role::SyntaxString)],
            vec![("world'".to_owned(), Role::SyntaxString)],
            vec![],
        ]
    );
}

#[test]
fn wrapped_rows_are_windowed_to_max_editor_lines() {
    let config = DeckConfig {
        max_editor_lines: 3,
        ..DeckConfig::default()
    };
    let text = "a".repeat(40);
    // Width 8: five rows of eight plus a fresh row for the cursor.
    let end = wrapped_view(&text, text.len(), 10, &config);
    assert_eq!(end.editor.lines.len(), 3);
    assert_eq!((end.editor.cursor_row, end.editor.cursor_col), (2, 0));
    assert_eq!(end.desired_height, 4);

    let start = wrapped_view(&text, 0, 10, &config);
    assert_eq!(start.editor.lines.len(), 3);
    assert_eq!((start.editor.cursor_row, start.editor.cursor_col), (0, 0));

    // Byte 20 is row 2, column 4: the window starts at row 0 and keeps it.
    let middle = wrapped_view(&text, 20, 10, &config);
    assert_eq!((middle.editor.cursor_row, middle.editor.cursor_col), (2, 4));
}

#[test]
fn multiline_buffers_wrap_each_line_and_track_the_cursor() {
    let text = "first line is long\nok\nsecond long line";
    // Width 8.
    let view = wrapped_view(text, text.len(), 10, &config());
    assert_eq!(
        line_texts(&view.editor.lines),
        [
            "first li", "ne is lo", "ng", "ok", "second l", "ong line", ""
        ]
    );
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (6, 0));
    assert_eq!(view.desired_height, 8);

    let on_ok = text.find("ok").unwrap() + 1;
    let view = wrapped_view(text, on_ok, 10, &config());
    assert_eq!((view.editor.cursor_row, view.editor.cursor_col), (3, 1));
}

#[test]
fn ghost_and_flags_survive_wrapping() {
    let editor = EditorView {
        lines: vec![StyledLine::plain("git checkout")],
        cursor_col: 12,
        ghost_suffix: Some(" main".to_owned()),
        prompt_error: true,
        ..EditorView::default()
    };
    let wrapped = wrap_editor_view(editor, 8, 8);
    assert_eq!(wrapped.ghost_suffix.as_deref(), Some(" main"));
    assert!(wrapped.prompt_error);
    assert_eq!(line_texts(&wrapped.lines), ["git ch", "eckout", ""]);
}

#[test]
fn seeded_wrap_invariants_hold_for_mixed_text() {
    const ALPHABET: [&str; 9] = ["a", "b", " ", "日", "本", "é", "e\u{301}", "👍", "\n"];
    let mut state = 0x00C0_FFEE_u64;
    let mut next = |bound: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(state >> 33).unwrap() % bound
    };
    // A window tall enough that no wrapped row is scrolled away.
    let config = DeckConfig {
        max_editor_lines: 1_000,
        ..DeckConfig::default()
    };
    for _ in 0..400 {
        let len = next(40);
        let text: String = (0..len).map(|_| ALPHABET[next(ALPHABET.len())]).collect();
        let boundaries: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(index, _)| index)
            .chain([text.len()])
            .collect();
        let cursor = boundaries[next(boundaries.len())];
        let cols = u16::try_from(next(20) + 1).unwrap();
        let width = usize::from(cols.saturating_sub(PROMPT_PREFIX_CELLS).max(1));

        let view = wrapped_view(&text, cursor, cols, &config);
        let editor = &view.editor;
        let context = format!("text {text:?}, cursor {cursor}, cols {cols}");

        assert!(!editor.lines.is_empty(), "{context}");
        assert!(
            usize::from(editor.cursor_row) < editor.lines.len(),
            "{context}"
        );
        assert!(usize::from(editor.cursor_col) < width.max(2), "{context}");
        for row in &editor.lines {
            let single = row
                .spans
                .iter()
                .flat_map(|span| span.text.graphemes(true))
                .count()
                <= 1;
            assert!(row_width(row) <= width || single, "{context}: {row:?}");
        }
        let joined: String = line_texts(&editor.lines).concat();
        assert_eq!(joined, text.replace('\n', ""), "{context}");
        let editor_rows = u16::try_from(editor.lines.len()).unwrap();
        assert_eq!(
            view.desired_height,
            compute_desired_height(view.size, editor_rows, 0, &config),
            "{context}"
        );
    }
}
