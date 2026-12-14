//! Focused responsive rendering tests across small, standard, ultrawide, and
//! `NO_COLOR` terminals: dynamic footer hints, unclipped controls/titles,
//! selected-row windowing, contextual preview layouts, and scrollback safety.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic,
    reason = "test helpers may unwrap, index, and do small cell arithmetic"
)]

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier};
use unicode_width::UnicodeWidthStr;
use zdeck_core::{
    CandidateKind, CursorPos, DrawerView, EditorView, InfoView, MenuRowView, MenuView, Mode,
    OverlayKind, OverlayRowView, OverlayView, PresentOp, RecallView, Role, RowMeta, Size,
    StatusView, StyledLine, StyledSpan, ViewModel,
};
use zdeck_tui::Theme;
use zdeck_tui::overlays::render_overlay;
use zdeck_tui::presenter::Presenter;
use zdeck_tui::widgets::render_deck;

fn row_text(buf: &Buffer, y: u16) -> String {
    let mut text = String::new();
    let mut x = 0;
    while x < buf.area.width {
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

fn all_rows(buf: &Buffer) -> Vec<String> {
    (0..buf.area.height).map(|y| row_text(buf, y)).collect()
}

fn find_col(buf: &Buffer, y: u16, needle: &str) -> Option<u16> {
    let chars: Vec<char> = needle.chars().collect();
    (0..buf.area.width).find(|&x| {
        chars.iter().enumerate().all(|(offset, ch)| {
            let col = x + u16::try_from(offset).unwrap();
            col < buf.area.width && buf[(col, y)].symbol() == ch.to_string()
        })
    })
}

fn draw_overlay(overlay: &OverlayView, width: u16, height: u16, theme: &Theme) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_overlay(frame, area, overlay, theme);
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

fn draw_deck(view: &ViewModel, width: u16, height: u16, theme: &Theme) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_deck(frame, area, view, theme);
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

fn action_row(name: &str, label: &str, selected: bool) -> OverlayRowView {
    OverlayRowView {
        primary: name.to_owned(),
        secondary: Some(label.to_owned()),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta {
            label: Some(label.to_owned()),
            ..RowMeta::default()
        },
        marked: false,
        is_dir: false,
    }
}

fn actions_overlay(selected: usize) -> OverlayView {
    let items = [
        ("Find project tasks", "F3 / Alt-T"),
        ("Search command history", "Ctrl-R"),
        ("Jump to a directory", "Alt-C"),
        ("Reuse output or edit a location", "Ctrl-O / Alt-O"),
        ("Ask local AI", "Offline"),
        ("Toggle focus mode", "Distraction free"),
    ];
    let rows = items
        .iter()
        .enumerate()
        .map(|(index, (name, label))| action_row(name, label, index == selected))
        .collect();
    OverlayView {
        kind: OverlayKind::Actions,
        query: String::new(),
        rows,
        selected,
        total_count: items.len(),
        empty_hint: None,
        loading: false,
        truncated: false,
        marked_count: 0,
        footer_hint: Some("Enter choose · Up/Down navigate · Esc cancel".to_owned()),
        title: None,
        accent_steps: 0,
        preview: Vec::new(),
    }
}

fn diff_preview() -> Vec<Vec<StyledSpan>> {
    vec![
        vec![StyledSpan::new("src/main.rs", Role::MenuHeader)],
        vec![StyledSpan::new(
            "-    let old = compute_legacy_layout(area);",
            Role::StatusExitError,
        )],
        vec![StyledSpan::new(
            "+    let responsive = compute_responsive_layout(area, width);",
            Role::StatusExitOk,
        )],
        vec![StyledSpan::new(
            "     render_frame(buf, responsive, theme);",
            Role::Default,
        )],
        vec![StyledSpan::new(
            "     // trailing context",
            Role::SyntaxComment,
        )],
    ]
}

fn output_overlay_with_preview(selected: usize) -> OverlayView {
    let tokens = [
        ("src/main.rs:42:7", "location"),
        ("src/lib.rs:19:3", "location"),
        ("Cargo.toml", "path"),
        ("a1b2c3d", "hex"),
        ("https://example.com/docs", "url"),
    ];
    let rows = tokens
        .iter()
        .enumerate()
        .map(|(index, (val, label))| OverlayRowView {
            primary: (*val).to_owned(),
            secondary: Some((*label).to_owned()),
            selected: index == selected,
            match_indices: Vec::new(),
            meta: RowMeta {
                label: Some((*label).to_owned()),
                ..RowMeta::default()
            },
            marked: false,
            is_dir: false,
        })
        .collect();
    OverlayView {
        kind: OverlayKind::Output,
        query: String::new(),
        rows,
        selected,
        total_count: tokens.len(),
        empty_hint: None,
        loading: false,
        truncated: false,
        marked_count: 0,
        footer_hint: Some(
            "Enter insert · Ctrl-E nvim · Tab mark · Esc cancel · Alt-R retry".to_owned(),
        ),
        title: Some("Output tokens".to_owned()),
        accent_steps: 0,
        preview: diff_preview(),
    }
}

#[test]
fn action_picker_adapts_across_small_standard_and_ultrawide_terminals() {
    let theme = Theme::default_ansi();
    let overlay = actions_overlay(0);

    // Small (36x8): drops redundant Up/Down hint but keeps primary + Esc controls.
    let small = draw_overlay(&overlay, 36, 8, &theme);
    let bottom = row_text(&small, 7);
    assert!(bottom.starts_with("╰─"), "{bottom:?}");
    assert!(
        bottom.ends_with("Enter choose · Esc cancel ╯"),
        "{bottom:?}"
    );
    assert!(row_text(&small, 0).contains("Actions 1/6"));

    // Very narrow (24x6): compacts Esc verb so both Enter and Esc stay legible.
    let tiny = draw_overlay(&overlay, 24, 6, &theme);
    let tiny_bottom = row_text(&tiny, 5);
    assert!(
        tiny_bottom.ends_with("Enter choose · Esc ╯"),
        "{tiny_bottom:?}"
    );
    assert_eq!(tiny[(23, 0)].symbol(), "╮");
    assert_eq!(tiny[(23, 5)].symbol(), "╯");

    // Standard (80x10): full footer, shortcut pills use accent/tag role while
    // descriptive labels stay muted.
    let std = draw_overlay(&overlay, 80, 10, &theme);
    assert!(
        row_text(&std, 9).ends_with("Enter choose · Up/Down navigate · Esc cancel ╯"),
        "{:?}",
        row_text(&std, 9)
    );
    let shortcut_x = find_col(&std, 3, "Ctrl-R").expect("shortcut pill");
    let desc_x = find_col(&std, 6, "Offline").expect("descriptive pill");
    assert_eq!(
        Some(std[(shortcut_x, 3)].fg),
        theme.style(Role::MenuTagUser).fg
    );
    assert_eq!(
        Some(std[(desc_x, 6)].fg),
        theme.style(Role::MenuDescription).fg
    );

    // Ultrawide (220x12): anchored left with bounded width (104 cols) so
    // shortcuts and footers stay near the action names instead of 180 cols away.
    let wide = draw_overlay(&overlay, 220, 12, &theme);
    assert_eq!(wide[(0, 0)].symbol(), "╭");
    assert_eq!(wide[(103, 0)].symbol(), "╮");
    assert_eq!(wide[(103, 11)].symbol(), "╯");
    for x in 104..220 {
        assert_eq!(wide[(x, 2)].symbol(), " ", "ultrawide tail cell {x}");
    }
    let wide_shortcut = find_col(&wide, 3, "Ctrl-R").expect("shortcut pill on ultrawide");
    assert!(
        wide_shortcut < 103,
        "shortcut should stay inside capped box"
    );
}

#[test]
fn narrow_footers_keep_useful_shortcuts_and_no_color_distinguishes_keys() {
    let no_color = Theme::no_color();
    let overlay = output_overlay_with_preview(0);

    // At 48 cols, full 64-char footer doesn't fit, so Enter, Ctrl-E, and Esc survive.
    let buf = draw_overlay(&overlay, 48, 8, &no_color);
    let bottom = row_text(&buf, 7);
    assert!(
        bottom.contains("Enter insert · Ctrl-E nvim · Esc cancel"),
        "{bottom:?}"
    );

    // Under NO_COLOR, key tokens are BOLD, action verbs are DIM, and no cell carries color.
    let enter_x = find_col(&buf, 7, "Enter").unwrap();
    let insert_x = find_col(&buf, 7, "insert").unwrap();
    let ctrl_x = find_col(&buf, 7, "Ctrl-E").unwrap();
    let esc_x = find_col(&buf, 7, "Esc").unwrap();
    assert!(buf[(enter_x, 7)].modifier.contains(Modifier::BOLD));
    assert!(buf[(ctrl_x, 7)].modifier.contains(Modifier::BOLD));
    assert!(buf[(esc_x, 7)].modifier.contains(Modifier::BOLD));
    assert!(buf[(insert_x, 7)].modifier.contains(Modifier::DIM));

    for cell in buf.content() {
        assert_eq!(cell.fg, Color::Reset, "NO_COLOR fg leaked: {cell:?}");
        assert_eq!(cell.bg, Color::Reset, "NO_COLOR bg leaked: {cell:?}");
    }
}

#[test]
fn default_overlay_titles_and_selected_rows_never_clip_on_small_viewports() {
    let theme = Theme::default_ansi();

    // Long default kind name ("Suggested commands") on a 22-col terminal keeps count visible.
    let suggestions = OverlayView {
        kind: OverlayKind::Suggestions,
        query: String::new(),
        rows: vec![action_row("cargo test", "Run tests", true)],
        selected: 0,
        total_count: 12,
        empty_hint: None,
        loading: false,
        truncated: false,
        marked_count: 0,
        footer_hint: None,
        title: None,
        accent_steps: 0,
        preview: Vec::new(),
    };
    let buf = draw_overlay(&suggestions, 22, 6, &theme);
    let top = row_text(&buf, 0);
    assert!(top.contains("1/12"), "count clipped in {top:?}");
    assert!(top.ends_with('╮'), "right corner clipped in {top:?}");

    // Selected row at index 5 stays visible in a 6-row box (only 3 list rows fit).
    let buf = draw_overlay(&actions_overlay(5), 40, 6, &theme);
    let lines = all_rows(&buf);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("▎ Toggle focus mode")),
        "selected last row clipped: {lines:#?}"
    );
}

#[test]
fn contextual_preview_adapts_from_narrow_tall_stacked_to_ultrawide_side_pane() {
    let theme = Theme::default_ansi();
    let overlay = output_overlay_with_preview(4);

    // Narrow-tall (44x12): stacks preview below horizontal divider and keeps
    // selected row (index 4) visible inside the windowed list above.
    let stacked = draw_overlay(&overlay, 44, 12, &theme);
    let lines = all_rows(&stacked);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("▎ https://example.com/docs")),
        "selected row missing above stacked preview: {lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains(&"─".repeat(20)) && line.starts_with('│')),
        "missing horizontal divider: {lines:#?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("src/main.rs")),
        "stacked preview content missing: {lines:#?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("⋯ 3 more")),
        "stacked preview overflow marker missing: {lines:#?}"
    );

    // Standard (80x10): side-by-side preview leaves a 1-cell right margin before the border.
    let standard = draw_overlay(&overlay, 80, 10, &theme);
    assert_eq!(standard[(79, 3)].symbol(), "│");
    assert_eq!(
        standard[(78, 3)].symbol(),
        " ",
        "preview line should keep 1-cell breathing room before right border: {:?}",
        row_text(&standard, 3)
    );

    // Ultrawide (220x12): box caps at 160 cols, list caps at 64, preview gets >80 cols
    // so long diff lines render in full without ellipsis truncation.
    let wide = draw_overlay(&overlay, 220, 12, &theme);
    assert_eq!(wide[(159, 0)].symbol(), "╮");
    assert_eq!(wide[(160, 0)].symbol(), " ");
    let diff_row = row_text(&wide, 4);
    assert!(
        diff_row.contains("+    let responsive = compute_responsive_layout(area, width);"),
        "ultrawide preview should fit full diff line without clipping: {diff_row:?}"
    );
}

#[test]
fn completion_menu_shows_footer_at_standard_80_side_by_side_and_caps_on_ultrawide() {
    let theme = Theme::default_ansi();
    let menu = MenuView {
        rows: vec![
            MenuRowView {
                display: "checkout".to_owned(),
                description: Some("Switch branches".to_owned()),
                group: Some("Commands".to_owned()),
                kind: CandidateKind::Subcommand,
                match_indices: vec![0],
                selected: false,
            },
            MenuRowView {
                display: "cherry-pick".to_owned(),
                description: Some("Apply commits".to_owned()),
                group: None,
                kind: CandidateKind::Subcommand,
                match_indices: vec![],
                selected: false,
            },
            MenuRowView {
                display: "--amend".to_owned(),
                description: Some("Amend previous commit".to_owned()),
                group: Some("Flags".to_owned()),
                kind: CandidateKind::Flag,
                match_indices: vec![2],
                selected: true,
            },
        ],
        selected: Some(2),
        total_count: 3,
        scroll_offset: 0,
    };
    let info = InfoView {
        title: "git commit --amend --no-edit --signoff".to_owned(),
        summary: "Record changes to the repository.".to_owned(),
        ..InfoView::default()
    };
    let model = ViewModel {
        status: StatusView {
            cwd: "~/zdeck".to_owned(),
            ..StatusView::default()
        },
        editor: EditorView {
            lines: vec![StyledLine::new(vec![StyledSpan::new(
                "git ",
                Role::SyntaxCommand,
            )])],
            cursor_row: 0,
            cursor_col: 4,
            ..EditorView::default()
        },
        drawer: DrawerView::Completion {
            menu,
            info: Some(info),
        },
        ..ViewModel::default()
    };

    // Standard 80x10: side-by-side menu (43 cols) now shows a responsive footer
    // AND windows around the selected row even in short height.
    let std = draw_deck(&model, 80, 10, &theme);
    let lines = all_rows(&std);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("⏎ accept · F1 info · Esc close")),
        "80-col side-by-side menu lost footer: {lines:#?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("▎ --amend")),
        "selected row missing: {lines:#?}"
    );

    // Narrow 30x6: menu only, selected row at bottom stays visible (windowed),
    // and footer compacts cleanly without clipping.
    let narrow = draw_deck(&model, 30, 6, &theme);
    let narrow_lines = all_rows(&narrow);
    assert!(
        narrow_lines.iter().any(|l| l.contains("▎ --amend")),
        "selected row clipped on 30x6: {narrow_lines:#?}"
    );
    assert!(
        narrow_lines
            .iter()
            .any(|l| l.contains("⏎ accept · Esc close")),
        "narrow menu footer missing: {narrow_lines:#?}"
    );

    // Ultrawide 220x12: completion + info caps at 148 cols.
    let wide = draw_deck(&model, 220, 12, &theme);
    assert_eq!(wide[(147, 2)].symbol(), "╮");
    assert_eq!(wide[(148, 2)].symbol(), " ");
}

#[test]
fn recall_narrow_title_and_info_only_ultrawide_stay_unclipped() {
    let theme = Theme::default_ansi();
    let recall = ViewModel {
        status: StatusView {
            cwd: "~/zdeck".to_owned(),
            ..StatusView::default()
        },
        editor: EditorView {
            lines: vec![StyledLine::new(vec![StyledSpan::new(
                "git",
                Role::SyntaxCommand,
            )])],
            cursor_row: 0,
            cursor_col: 3,
            ..EditorView::default()
        },
        drawer: DrawerView::Recall(RecallView {
            seed: "git".to_owned(),
            rows: vec![
                action_row("git status", "1", false),
                action_row("git diff", "2", false),
                action_row("git push", "3", true),
            ],
            selected: 2,
            total_count: 3,
            loading: false,
        }),
        ..ViewModel::default()
    };

    // Very narrow 18x6 recall: title truncates cleanly inside corners and selected row stays visible.
    let buf = draw_deck(&recall, 18, 6, &theme);
    let top = row_text(&buf, 2);
    assert!(top.starts_with('╭') && top.ends_with('╮'), "{top:?}");
    assert!(
        all_rows(&buf).iter().any(|l| l.contains("▎ git push")),
        "selected recall row clipped: {:#?}",
        all_rows(&buf)
    );

    // Ultrawide InfoOnly caps at 104 cols so prose stays readable.
    let info_model = ViewModel {
        drawer: DrawerView::InfoOnly(InfoView {
            title: "cargo".to_owned(),
            summary: "Rust package manager and build tool.".to_owned(),
            ..InfoView::default()
        }),
        ..recall
    };
    let wide = draw_deck(&info_model, 220, 10, &theme);
    assert_eq!(wide[(103, 2)].symbol(), "╮");
    assert_eq!(wide[(104, 2)].symbol(), " ");
}

#[test]
fn responsive_overlays_preserve_scrollback_through_presenter_across_sizes() {
    for (cols, rows, theme) in [
        (32, 10, Theme::default_ansi()),
        (44, 14, Theme::no_color()),
        (80, 16, Theme::default_ansi()),
        (200, 16, Theme::preset("tokyo-night").unwrap()),
    ] {
        let size = Size::new(cols, rows);
        let mut parser = vt100::Parser::new(rows, cols, 1000);
        let mut presenter = Presenter::new(theme, size);

        // Seed colored sentinel lines into scrollback/screen above the viewport.
        let sentinels = ["sentinel-alpha", "sentinel-beta", "sentinel-gamma"];
        for line in sentinels {
            parser.process(format!("\x1b[1;32m{line}\x1b[0m\r\n").as_bytes());
        }
        let (row, col) = parser.screen().cursor_position();
        presenter.set_cursor_anchor(CursorPos { row, col });

        let view = ViewModel {
            mode: Mode::Prompt,
            size,
            status: StatusView {
                cwd: "~/projects/zdeck".to_owned(),
                ..StatusView::default()
            },
            editor: EditorView {
                lines: vec![StyledLine::new(vec![StyledSpan::new(
                    "cargo test",
                    Role::SyntaxCommand,
                )])],
                cursor_row: 0,
                cursor_col: 10,
                ..EditorView::default()
            },
            drawer: DrawerView::Overlay(output_overlay_with_preview(2)),
            desired_height: rows.saturating_sub(4).max(6),
        };

        let mut bytes = Vec::new();
        presenter
            .apply(
                &PresentOp::Open {
                    height: view.desired_height,
                    anchor: None,
                },
                &view,
                &mut bytes,
            )
            .unwrap();
        parser.process(&bytes);

        // Every sentinel line above the viewport must remain intact.
        let top = presenter.viewport_top();
        assert!(top >= 3, "{cols}x{rows}: expected sentinels above viewport");
        for (index, want) in sentinels.iter().enumerate() {
            let screen_row = u16::try_from(index).unwrap();
            let got = parser
                .screen()
                .rows(0, cols)
                .nth(usize::from(screen_row))
                .unwrap_or_default();
            assert_eq!(
                got.trim_end(),
                *want,
                "{cols}x{rows}: scrollback row {index} corrupted"
            );
            assert!(
                parser.screen().cell(screen_row, 0).unwrap().bold(),
                "{cols}x{rows}: sentinel style lost"
            );
        }
    }
}
