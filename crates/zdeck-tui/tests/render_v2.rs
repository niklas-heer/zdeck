//! End-to-end rendering tests for the v0.2 drawers through the real `DeckBackend`
//! and a `vt100` screen: file and theme overlays, the recall drawer, fuzzy match
//! alignment, narrow layouts, `NO_COLOR`, and icon-mode cursor alignment.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic,
    reason = "test harness helpers; failures should panic loudly"
)]

use ratatui::{Frame, Terminal};
use zdeck_core::{
    CandidateKind, CursorPos, DrawerView, EditorView, GitStatusInfo, MenuRowView, MenuView,
    OverlayKind, OverlayRowView, OverlayView, RecallView, Role, RowMeta, Size, StatusView,
    StyledLine, StyledSpan, ViewModel,
};
use zdeck_tui::Theme;
use zdeck_tui::backend::DeckBackend;
use zdeck_tui::icons::IconMode;
use zdeck_tui::overlays::render_overlay;
use zdeck_tui::widgets::render_deck;

/// Renders through `DeckBackend` into a `cols` x `rows` vt100 screen.
fn screen(cols: u16, rows: u16, draw: impl FnOnce(&mut Frame<'_>)) -> vt100::Parser {
    let backend = DeckBackend::new(
        Vec::new(),
        Size { cols, rows },
        CursorPos { row: 0, col: 0 },
    );
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(draw).unwrap();
    let mut parser = vt100::Parser::new(rows, cols, 0);
    parser.process(terminal.backend().writer());
    parser
}

fn overlay_screen(overlay: &OverlayView, cols: u16, rows: u16, theme: &Theme) -> vt100::Parser {
    screen(cols, rows, |frame| {
        let area = frame.area();
        render_overlay(frame, area, overlay, theme);
    })
}

fn deck_screen(view: &ViewModel, cols: u16, rows: u16, theme: &Theme) -> vt100::Parser {
    screen(cols, rows, |frame| {
        let area = frame.area();
        render_deck(frame, area, view, theme);
    })
}

/// The text of screen row `row`, trailing blanks trimmed.
fn line(parser: &vt100::Parser, row: u16) -> String {
    let (_, cols) = parser.screen().size();
    parser
        .screen()
        .rows(0, cols)
        .nth(usize::from(row))
        .unwrap_or_default()
        .trim_end()
        .to_owned()
}

fn lines(parser: &vt100::Parser) -> Vec<String> {
    let (rows, _) = parser.screen().size();
    (0..rows).map(|row| line(parser, row)).collect()
}

fn cell(parser: &vt100::Parser, row: u16, col: u16) -> &vt100::Cell {
    parser.screen().cell(row, col).unwrap()
}

/// Column of the first cell on `row` whose contents equal `text`.
fn col_of(parser: &vt100::Parser, row: u16, text: &str) -> u16 {
    let (_, cols) = parser.screen().size();
    (0..cols)
        .find(|col| cell(parser, row, *col).contents() == text)
        .unwrap_or_else(|| panic!("{text:?} not on row {row}: {:?}", line(parser, row)))
}

/// Contents of every underlined, non-empty cell on `row`, left to right.
fn underlined(parser: &vt100::Parser, row: u16) -> Vec<String> {
    let (_, cols) = parser.screen().size();
    (0..cols)
        .map(|col| cell(parser, row, col))
        .filter(|cell| cell.underline() && cell.has_contents())
        .map(vt100::Cell::contents)
        .collect()
}

fn overlay_row(primary: &str, selected: bool) -> OverlayRowView {
    OverlayRowView {
        primary: primary.to_owned(),
        secondary: None,
        selected,
        match_indices: Vec::new(),
        meta: RowMeta::default(),
        marked: false,
        is_dir: false,
    }
}

const fn overlay(kind: OverlayKind, rows: Vec<OverlayRowView>, total: usize) -> OverlayView {
    OverlayView {
        kind,
        query: String::new(),
        rows,
        selected: 0,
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

fn editor(text: &str) -> EditorView {
    EditorView {
        lines: vec![StyledLine::new(vec![StyledSpan::new(
            text,
            Role::SyntaxCommand,
        )])],
        cursor_row: 0,
        cursor_col: u16::try_from(text.chars().count()).unwrap(),
        ghost_suffix: None,
        prompt_error: false,
        continuation_prefix: String::new(),
    }
}

fn status() -> StatusView {
    StatusView {
        cwd: "~/zdeck".to_owned(),
        git: Some(GitStatusInfo {
            branch: "main".to_owned(),
            detached: false,
            staged: 0,
            unstaged: 0,
            untracked: 0,
            ahead: 0,
            behind: 0,
        }),
        ..StatusView::default()
    }
}

fn deck(drawer: DrawerView) -> ViewModel {
    ViewModel {
        status: status(),
        editor: editor("git"),
        drawer,
        ..ViewModel::default()
    }
}

fn recall_rows() -> Vec<OverlayRowView> {
    vec![
        OverlayRowView {
            match_indices: vec![0, 1, 2],
            meta: RowMeta {
                exit_code: Some(1),
                duration_ms: Some(1_400),
                cwd: Some("~/projects/zdeck".to_owned()),
                age_secs: Some(240),
                label: None,
            },
            ..overlay_row("git push origin main", true)
        },
        OverlayRowView {
            match_indices: vec![0, 1, 2],
            meta: RowMeta {
                exit_code: Some(0),
                duration_ms: Some(340),
                cwd: None,
                age_secs: Some(7_200),
                label: None,
            },
            ..overlay_row("git status", false)
        },
        overlay_row("git log --oneline", false),
    ]
}

fn recall(loading: bool) -> DrawerView {
    DrawerView::Recall(RecallView {
        seed: "git".to_owned(),
        rows: recall_rows(),
        selected: 0,
        total_count: 48,
        loading,
    })
}

fn files_overlay() -> OverlayView {
    OverlayView {
        query: "s".to_owned(),
        loading: true,
        truncated: true,
        marked_count: 2,
        footer_hint: Some("2 marked · Enter insert · Tab mark · Esc cancel".to_owned()),
        ..overlay(
            OverlayKind::Files,
            vec![
                OverlayRowView {
                    match_indices: vec![0],
                    marked: true,
                    is_dir: true,
                    ..overlay_row("src", true)
                },
                OverlayRowView {
                    match_indices: vec![6],
                    marked: true,
                    ..overlay_row("Cargo.toml", false)
                },
                OverlayRowView {
                    match_indices: vec![6],
                    ..overlay_row("README.md", false)
                },
            ],
            420,
        )
    }
}

#[test]
fn files_overlay_shows_badges_marks_icons_highlights_and_footer() {
    let parser = overlay_screen(&files_overlay(), 80, 10, &Theme::no_color());
    let screen = lines(&parser);

    let title = &screen[0];
    for needle in ["· Files 1/420", "2 marked", "capped", "scanning…"] {
        assert!(title.contains(needle), "missing {needle:?} in {title:?}");
    }
    assert!(
        screen[9].contains("Tab mark · Esc cancel"),
        "{:?}",
        screen[9]
    );
    assert!(screen[9].starts_with("╰──"), "footer is right-aligned");
    assert!(screen[9].ends_with("Esc cancel ╯"), "{:?}", screen[9]);

    // Row anatomy: accent, mark, icon, path; directories get a trailing slash.
    assert!(screen[2].starts_with("│▎ ● ▸ src/"), "{:?}", screen[2]);
    assert!(
        screen[3].starts_with("│  ● · Cargo.toml"),
        "{:?}",
        screen[3]
    );
    assert!(screen[4].starts_with("│  ○ · README.md"), "{:?}", screen[4]);

    // Matches land on the exact characters, on and off the selection bar.
    assert_eq!(underlined(&parser, 2), vec!["s"]);
    assert_eq!(underlined(&parser, 3), vec!["t"]);
    assert_eq!(underlined(&parser, 4), vec!["."]);
    assert!(cell(&parser, 3, col_of(&parser, 3, "●")).bold());
}

#[test]
fn themes_overlay_has_subtitles_and_a_seamless_tinted_selection_bar() {
    let theme = Theme::preset("tokyo-night").expect("preset");
    let bar_bg = theme.style(Role::MenuItemSelected).bg.expect("tinted bar");
    let label = |text: &str| RowMeta {
        label: Some(text.to_owned()),
        ..RowMeta::default()
    };
    let rows = vec![
        OverlayRowView {
            meta: label("dark"),
            ..overlay_row("tokyo-night", false)
        },
        OverlayRowView {
            meta: label("light"),
            match_indices: vec![0, 1],
            ..overlay_row("catppuccin-latte", true)
        },
        OverlayRowView {
            meta: label("omarchy"),
            ..overlay_row("omarchy", false)
        },
    ];
    let mut themes = overlay(OverlayKind::Themes, rows, 17);
    themes.selected = 1;
    let parser = overlay_screen(&themes, 60, 8, &theme);
    let screen = lines(&parser);

    assert!(screen[0].contains("◐ Themes 2/17"), "{:?}", screen[0]);
    assert!(screen[2].starts_with("│  ◐ tokyo-night"), "{:?}", screen[2]);
    assert!(screen[2].ends_with("dark │"), "{:?}", screen[2]);
    assert!(
        screen[3].starts_with("│▎ ◐ catppuccin-latte"),
        "{:?}",
        screen[3]
    );
    assert!(screen[3].ends_with("light │"), "{:?}", screen[3]);
    assert!(screen[4].ends_with("omarchy │"), "{:?}", screen[4]);

    let rgb = |color: ratatui::style::Color| match color {
        ratatui::style::Color::Rgb(r, g, b) => vt100::Color::Rgb(r, g, b),
        other => panic!("expected rgb, got {other:?}"),
    };
    // Every inner cell of the selected row, accent and pill included, shares the bar tint.
    for col in 1..59 {
        assert_eq!(cell(&parser, 3, col).bgcolor(), rgb(bar_bg), "col {col}");
    }
    // No other cell paints a background, so the terminal stays translucent.
    for row in [0, 1, 2, 4, 7] {
        for col in 0..60 {
            assert_eq!(
                cell(&parser, row, col).bgcolor(),
                vt100::Color::Default,
                "row {row} col {col}"
            );
        }
    }
    // Matches keep the bar underneath.
    assert_eq!(
        cell(&parser, 3, col_of(&parser, 3, "c")).bgcolor(),
        rgb(bar_bg)
    );
}

#[test]
fn recall_pins_the_selected_entry_below_the_prompt_with_meta_and_hints() {
    let parser = deck_screen(&deck(recall(true)), 100, 12, &Theme::default_ansi());
    let screen = lines(&parser);

    assert_eq!(screen[1], "❯ git");
    let title = &screen[2];
    for needle in ["History Recall", "filter: \"git\"", "1/48", "syncing…"] {
        assert!(title.contains(needle), "missing {needle:?} in {title:?}");
    }
    // Row 0 sits right below the live prompt with its accent bar and meta pills.
    let pinned = &screen[3];
    assert!(pinned.starts_with("│▎ git push origin main"), "{pinned:?}");
    for needle in ["~/projects/zdeck", "4m", "1.4s", "✗ 1"] {
        assert!(pinned.contains(needle), "missing {needle:?} in {pinned:?}");
    }
    assert!(
        pinned.ends_with("✗ 1 │"),
        "exit status sits on the right edge"
    );
    // A passing entry shows a quiet check; entries without meta show none.
    assert!(screen[4].ends_with("2h  340ms  ✓ │"), "{:?}", screen[4]);
    assert!(
        screen[5]
            .trim_end_matches(['│', ' '])
            .ends_with("--oneline"),
        "{:?}",
        screen[5]
    );
    let footer = &screen[11];
    assert!(
        footer.contains("Enter run · Up/Down browse · Right edit · Ctrl-R search · Esc restore"),
        "{footer:?}"
    );
    assert_eq!(underlined(&parser, 3), Vec::<String>::new());
    // The reverse-video bar spans the row; the accent cell stays un-reversed.
    assert!(cell(&parser, 3, 5).inverse());
    assert!(cell(&parser, 3, 97).inverse());
    assert!(!cell(&parser, 3, 1).inverse());
    assert!(!cell(&parser, 4, 5).inverse());
}

#[test]
fn recall_keeps_the_pinned_row_visible_in_a_six_row_terminal() {
    let parser = deck_screen(&deck(recall(false)), 40, 6, &Theme::default_ansi());
    let screen = lines(&parser);
    assert_eq!(screen[1], "❯ git");
    assert!(screen[2].starts_with("╭"), "{:?}", screen[2]);
    assert!(
        screen[3].starts_with("│▎ git push origin main"),
        "{:?}",
        screen[3]
    );
    assert!(screen[5].starts_with("╰"), "{:?}", screen[5]);
}

#[test]
fn match_indices_survive_control_chars_multibyte_and_clipping() {
    // char indices: é=0 \t=1 g=2 r=3 ü=4 ß=5 ' '=6 日=7 本=8 ' '=9 o=10 k=11
    let primary = "é\tgrüß 日本 ok";
    let rows = vec![OverlayRowView {
        match_indices: vec![10, 2, 4, 7],
        ..overlay_row(primary, false)
    }];
    let history = overlay(OverlayKind::History, rows, 1);

    let parser = overlay_screen(&history, 40, 5, &Theme::no_color());
    assert!(
        line(&parser, 2).starts_with("│  é grüß 日本 ok"),
        "{:?}",
        line(&parser, 2)
    );
    assert_eq!(underlined(&parser, 2), vec!["g", "ü", "日", "o"]);

    // Clipped to 10 content cells: the wide 本 cannot fit beside the ellipsis and is
    // dropped whole; the highlights before the cut stay on their characters.
    let parser = overlay_screen(&history, 15, 5, &Theme::no_color());
    assert_eq!(line(&parser, 2), "│  é grüß 日… │");
    assert_eq!(underlined(&parser, 2), vec!["g", "ü", "日"]);
}

#[test]
fn narrow_terminals_drop_meta_before_clipping_the_command() {
    let parser = deck_screen(&deck(recall(false)), 40, 10, &Theme::default_ansi());
    let pinned = line(&parser, 3);
    assert!(pinned.contains("git push origin main"), "{pinned:?}");
    assert!(pinned.contains("✗ 1"), "{pinned:?}");
    assert!(!pinned.contains("zdeck"), "cwd goes first: {pinned:?}");

    // Only the command fits: every pill goes before a single character is cut.
    let parser = deck_screen(&deck(recall(false)), 26, 10, &Theme::default_ansi());
    let pinned = line(&parser, 3);
    assert_eq!(pinned, "│▎ git push origin main  │");

    // A command longer than the row is cut anyway, so it keeps its exit status.
    let mut long = deck(recall(false));
    if let DrawerView::Recall(recall) = &mut long.drawer {
        recall.rows[0].primary = "cargo test --workspace --all-features -- --nocapture".to_owned();
    }
    let parser = deck_screen(&long, 40, 10, &Theme::default_ansi());
    let pinned = line(&parser, 3);
    assert!(pinned.contains("cargo test"), "{pinned:?}");
    assert!(pinned.contains("…"), "{pinned:?}");
    assert!(pinned.ends_with("✗ 1 │"), "{pinned:?}");

    // Every width renders inside the screen without panicking.
    for cols in 1..=40 {
        for rows in [1, 3, 6, 10] {
            for drawer in [recall(true), DrawerView::Overlay(files_overlay())] {
                let parser = deck_screen(&deck(drawer), cols, rows, &Theme::default_ansi());
                for text in lines(&parser) {
                    assert!(
                        unicode_width::UnicodeWidthStr::width(text.as_str()) <= usize::from(cols),
                        "{cols}x{rows}: {text:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn no_color_keeps_errors_selection_and_matches_legible() {
    let parser = deck_screen(&deck(recall(false)), 100, 12, &Theme::no_color());
    let pinned = line(&parser, 3);
    assert!(pinned.contains("✗ 1"), "{pinned:?}");

    let x = col_of(&parser, 3, "✗");
    assert!(cell(&parser, 3, x).bold() && cell(&parser, 3, x).underline());
    // Selection is reverse video; matches add an underline on top of it.
    assert!(cell(&parser, 3, 5).inverse(), "'p' of push");
    assert!(cell(&parser, 3, 3).inverse() && cell(&parser, 3, 3).underline());
    assert_eq!(underlined(&parser, 3)[..3], ["g", "i", "t"]);
    assert_eq!(underlined(&parser, 4), vec!["g", "i", "t"]);
    assert!(!cell(&parser, 4, 3).inverse());
    for row in 0..12 {
        for col in 0..100 {
            let cell = cell(&parser, row, col);
            assert_eq!(cell.fgcolor(), vt100::Color::Default, "fg at {row},{col}");
            assert_eq!(cell.bgcolor(), vt100::Color::Default, "bg at {row},{col}");
        }
    }
}

#[test]
fn every_icon_mode_keeps_the_prompt_two_cells_and_the_cursor_exact() {
    for (mode, prompt, branch) in [
        (IconMode::Unicode, "❯ ", "⎇"),
        (IconMode::NerdFont, "❯ ", "\u{e0a0}"),
        (IconMode::Ascii, "> ", "@"),
    ] {
        let theme = Theme::default_ansi().with_icon_mode(mode);
        let mut view = deck(DrawerView::None);
        view.editor = editor("ls -la");
        let parser = deck_screen(&view, 40, 4, &theme);
        assert_eq!(line(&parser, 1), format!("{prompt}ls -la"), "{mode:?}");
        assert_eq!(parser.screen().cursor_position(), (1, 8), "{mode:?}");
        assert!(
            line(&parser, 0).contains(&format!("{branch} main")),
            "{mode:?}"
        );
    }
}

#[test]
fn nerd_font_menu_rows_carry_kind_icons_with_aligned_names() {
    let row = |display: &str, kind, selected| MenuRowView {
        display: display.to_owned(),
        description: None,
        group: None,
        kind,
        match_indices: vec![0],
        selected,
    };
    let menu = MenuView {
        rows: vec![
            row("checkout", CandidateKind::Subcommand, true),
            row("src", CandidateKind::Directory, false),
            row("ripgrep", CandidateKind::Package, false),
        ],
        selected: Some(0),
        total_count: 3,
        scroll_offset: 0,
    };
    let view = deck(DrawerView::Completion { menu, info: None });

    let nerd = Theme::default_ansi().with_icon_mode(IconMode::NerdFont);
    let parser = deck_screen(&view, 50, 8, &nerd);
    assert!(
        line(&parser, 3).starts_with("│▎ \u{f489} checkout"),
        "{:?}",
        line(&parser, 3)
    );
    assert!(
        line(&parser, 4).starts_with("│  \u{f07b} src"),
        "{:?}",
        line(&parser, 4)
    );
    assert!(
        line(&parser, 5).starts_with("│  \u{f03d7} ripgrep"),
        "{:?}",
        line(&parser, 5)
    );
    assert_eq!(col_of(&parser, 3, "c"), col_of(&parser, 4, "s"));
    assert_eq!(col_of(&parser, 3, "c"), col_of(&parser, 5, "r"));

    // Unicode mode keeps the compact icon-free layout.
    let parser = deck_screen(&view, 50, 8, &Theme::default_ansi());
    assert!(
        line(&parser, 3).starts_with("│▎ checkout"),
        "{:?}",
        line(&parser, 3)
    );
}
