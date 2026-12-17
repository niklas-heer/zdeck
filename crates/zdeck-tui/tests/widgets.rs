//! `TestBackend` snapshot tests for the deck widgets at cramped and comfortable sizes.

#![allow(
    clippy::unwrap_used,
    reason = "test helpers may unwrap; a failed unwrap is a failed test"
)]

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;
use zdeck_core::{
    CandidateKind, DrawerView, EditorView, GitStatusInfo, GlobPreview, InfoView, MenuRowView,
    MenuView, RiskDiagnostic, RiskSeverity, Role, StatusView, StyledLine, StyledSpan, VarPreview,
    VarStatus, ViewModel,
};
use zdeck_tui::Theme;
use zdeck_tui::widgets::{render_deck, render_editor};

fn editor_line(text: &str) -> StyledLine {
    StyledLine::new(vec![StyledSpan::new(text, Role::SyntaxCommand)])
}

fn status() -> StatusView {
    StatusView {
        cwd: "~/projects/zdeck".to_owned(),
        git: Some(GitStatusInfo {
            branch: "main".to_owned(),
            detached: false,
            staged: 1,
            unstaged: 1,
            untracked: 0,
            ahead: 2,
            behind: 0,
        }),
        last_exit: 130,
        last_signal: Some("INT".to_owned()),
        duration_label: Some("12.4s".to_owned()),
        jobs: 1,
        venv: None,
        is_ssh: false,
        risk: None,
        plugin_badge: None,
        bar: zdeck_core::StatusBar::default(),
        shortcut_hint: None,
    }
}

fn editor() -> EditorView {
    EditorView {
        lines: vec![editor_line("ls -la")],
        cursor_row: 0,
        cursor_col: 6,
        ghost_suffix: None,
        prompt_error: false,
        continuation_prefix: String::new(),
    }
}

fn row(
    display: &str,
    description: Option<&str>,
    group: Option<&str>,
    match_indices: Vec<usize>,
    selected: bool,
) -> MenuRowView {
    MenuRowView {
        display: display.to_owned(),
        description: description.map(str::to_owned),
        group: group.map(str::to_owned),
        kind: CandidateKind::Subcommand,
        match_indices,
        selected,
    }
}

fn completion_drawer() -> DrawerView {
    let menu = MenuView {
        rows: vec![
            row(
                "checkout",
                Some("switch branches"),
                Some("Subcommands"),
                vec![0],
                false,
            ),
            row("cherry-pick", Some("apply commits"), None, vec![], true),
            row("--amend", Some("amend last"), Some("Flags"), vec![2], false),
        ],
        selected: Some(1),
        total_count: 42,
        scroll_offset: 0,
    };
    let info = InfoView {
        title: "git checkout".to_owned(),
        summary: "Switch branches or restore working tree files.".to_owned(),
        active_flag: Some("-b creates a branch".to_owned()),
        expected_arg: Some("<branch>".to_owned()),
        examples: vec!["git checkout -b feat".to_owned()],
        risk: Vec::new(),
        globs: Vec::new(),
        vars: Vec::new(),
    };
    DrawerView::Completion {
        menu,
        info: Some(info),
    }
}

fn view(drawer: DrawerView) -> ViewModel {
    ViewModel {
        status: status(),
        editor: editor(),
        drawer,
        ..ViewModel::default()
    }
}

/// Draws `view` into a `width` by `height` terminal and returns the terminal.
fn draw(width: u16, height: u16, view: &ViewModel) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let theme = Theme::default_ansi();
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_deck(frame, area, view, &theme);
        })
        .unwrap();
    terminal
}

/// The text of each buffer row with trailing blanks removed.
///
/// The cell after a double-width glyph is a continuation cell and is skipped,
/// so the returned strings read as the terminal shows them.
fn rows(terminal: &Terminal<TestBackend>) -> Vec<String> {
    let buffer = terminal.backend().buffer();
    let area = buffer.area;
    (0..area.height)
        .map(|y| {
            let mut line = String::new();
            let mut continuation = false;
            for x in 0..area.width {
                let Some(cell) = buffer.cell((x, y)) else {
                    continue;
                };
                if continuation {
                    continuation = false;
                    continue;
                }
                let symbol = cell.symbol();
                continuation = UnicodeWidthStr::width(symbol) == 2;
                line.push_str(symbol);
            }
            line.trim_end().to_owned()
        })
        .collect()
}

#[test]
fn comfortable_80x24_shows_status_editor_menu_and_info_side_by_side() {
    let terminal = draw(80, 24, &view(completion_drawer()));
    let lines = rows(&terminal);

    assert!(
        lines[0].starts_with("~/projects/zdeck ⎇ main ±2 ↑2"),
        "{:?}",
        lines[0]
    );
    assert!(lines[0].ends_with("✘ 130 INT 12.4s ⚙ 1"), "{:?}", lines[0]);
    assert_eq!(lines[1], "❯ ls -la");
    assert!(lines.iter().any(|line| line.contains("2/42")));
    assert!(lines.iter().any(|line| line.contains("▎ cherry-pick")));
    assert!(lines.iter().any(|line| line.contains("Subcommands")));
    assert!(lines.iter().any(|line| line.contains("Flags")));
    assert!(lines.iter().any(|line| line.contains("git checkout")));
    assert!(lines.iter().any(|line| line.contains("tree files.")));
    assert!(
        lines
            .iter()
            .any(|line| line.contains("$ git checkout -b feat"))
    );
}

#[test]
fn comfortable_80x24_places_cursor_on_editor_row() {
    let mut terminal = draw(80, 24, &view(completion_drawer()));
    // Prompt "❯ " is two cells, then cursor_col 6.
    terminal.backend_mut().assert_cursor_position((8, 1));
}

#[test]
fn narrow_40x10_drops_info_panel_and_keeps_menu_full_width() {
    let terminal = draw(40, 10, &view(completion_drawer()));
    let lines = rows(&terminal);

    assert_eq!(lines[1], "❯ ls -la");
    assert!(lines[0].ends_with("✘ 130 INT 12.4s ⚙ 1"), "{:?}", lines[0]);
    assert!(
        lines[0].starts_with("~/projects/zdeck ⎇ …"),
        "{:?}",
        lines[0]
    );
    assert!(lines.iter().any(|line| line.contains("▎ cherry-pick")));
    assert!(lines.iter().any(|line| line.contains("apply commits")));
    assert!(!lines.iter().any(|line| line.contains("git checkout")));
    assert!(!lines.iter().any(|line| line.contains("tree files.")));
}

#[test]
fn small_20x5_keeps_exit_badge_and_never_overflows() {
    let terminal = draw(20, 5, &view(completion_drawer()));
    let lines = rows(&terminal);

    assert!(lines[0].contains("✘ 130 INT"), "{:?}", lines[0]);
    assert_eq!(lines[1], "❯ ls -la");
    for line in &lines {
        assert!(line.chars().count() <= 20, "{line:?}");
    }
}

#[test]
fn cramped_15x1_renders_only_the_editor_line() {
    let mut terminal = draw(15, 1, &view(completion_drawer()));

    assert_eq!(rows(&terminal), vec!["❯ ls -la".to_owned()]);
    terminal.backend_mut().assert_cursor_position((8, 0));
}

#[test]
fn zero_sized_area_draws_nothing_and_does_not_panic() {
    let mut terminal = Terminal::new(TestBackend::new(10, 5)).unwrap();
    let theme = Theme::default_ansi();
    let model = view(completion_drawer());
    terminal
        .draw(|frame| {
            render_deck(frame, Rect::new(0, 0, 0, 5), &model, &theme);
            render_deck(frame, Rect::new(0, 0, 10, 0), &model, &theme);
        })
        .unwrap();

    assert!(rows(&terminal).iter().all(String::is_empty));
}

#[test]
fn long_cwd_is_cut_with_an_ellipsis() {
    let model = ViewModel {
        status: StatusView {
            cwd: "/very/long/path".to_owned(),
            ..StatusView::default()
        },
        editor: editor(),
        ..ViewModel::default()
    };
    let terminal = draw(12, 2, &model);

    assert_eq!(rows(&terminal)[0], "/very/long/…");
}

#[test]
fn wide_cjk_editor_places_cursor_by_display_width() {
    let mut terminal = Terminal::new(TestBackend::new(20, 1)).unwrap();
    let theme = Theme::default_ansi();
    let editor = EditorView {
        lines: vec![editor_line("你好")],
        cursor_row: 0,
        cursor_col: 4,
        ..EditorView::default()
    };
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_editor(frame, area, &editor, &theme);
        })
        .unwrap();

    let lines = rows(&terminal);
    assert!(lines[0].starts_with("❯ 你好"), "{lines:?}");
    terminal.backend_mut().assert_cursor_position((6, 0));
}

#[test]
fn cursor_column_is_clamped_inside_the_editor() {
    let mut terminal = Terminal::new(TestBackend::new(10, 1)).unwrap();
    let theme = Theme::default_ansi();
    let editor = EditorView {
        lines: vec![editor_line("abc")],
        cursor_col: 500,
        ..EditorView::default()
    };
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_editor(frame, area, &editor, &theme);
        })
        .unwrap();

    terminal.backend_mut().assert_cursor_position((9, 0));
}

#[test]
fn multiline_editor_scrolls_to_keep_cursor_row_visible() {
    let mut terminal = Terminal::new(TestBackend::new(20, 2)).unwrap();
    let theme = Theme::default_ansi();
    let editor = EditorView {
        lines: vec![editor_line("one"), editor_line("two"), editor_line("three")],
        cursor_row: 2,
        cursor_col: 1,
        ..EditorView::default()
    };
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_editor(frame, area, &editor, &theme);
        })
        .unwrap();

    assert_eq!(
        rows(&terminal),
        vec!["· two".to_owned(), "· three".to_owned()]
    );
    terminal.backend_mut().assert_cursor_position((3, 1));
}

#[test]
fn ghost_text_follows_the_final_line() {
    let mut terminal = Terminal::new(TestBackend::new(20, 2)).unwrap();
    let theme = Theme::default_ansi();
    let editor = EditorView {
        lines: vec![editor_line("echo"), editor_line("hi")],
        cursor_row: 1,
        cursor_col: 2,
        ghost_suffix: Some(" there".to_owned()),
        continuation_prefix: "> ".to_owned(),
        ..EditorView::default()
    };
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_editor(frame, area, &editor, &theme);
        })
        .unwrap();

    assert_eq!(
        rows(&terminal),
        vec!["❯ echo".to_owned(), "> hi there".to_owned()]
    );
}

#[test]
fn grouped_menu_with_wide_characters_keeps_descriptions_aligned() {
    let menu = MenuView {
        rows: vec![
            row("数据库", Some("database"), Some("Items"), vec![0], true),
            row("data", Some("raw"), Some("Items"), vec![0, 1], false),
        ],
        selected: Some(0),
        total_count: 2,
        scroll_offset: 0,
    };
    let terminal = draw(
        40,
        8,
        &ViewModel {
            editor: editor(),
            drawer: DrawerView::Completion { menu, info: None },
            ..ViewModel::default()
        },
    );
    let lines = rows(&terminal);

    assert!(lines.iter().any(|line| line.contains("1/2")));
    assert!(lines.iter().any(|line| line.contains("Items")));
    let selected = lines.iter().find(|line| line.contains("▎ 数据库")).unwrap();
    let plain = lines.iter().find(|line| line.contains("│  data ")).unwrap();
    // Compare display columns, not char indices: CJK glyphs take two cells.
    let column = |line: &str, needle: &str| {
        let byte = line.find(needle).unwrap();
        UnicodeWidthStr::width(line.get(..byte).unwrap_or_default())
    };
    assert_eq!(
        column(selected, "database"),
        column(plain, "raw"),
        "descriptions should share a column: {lines:?}"
    );
}

/// A completion drawer whose menu has `total` candidates and the given selection.
fn menu_drawer(selected: Option<usize>, total: usize) -> DrawerView {
    let menu = MenuView {
        rows: vec![row("checkout", None, None, vec![], selected == Some(0))],
        selected,
        total_count: total,
        scroll_offset: 0,
    };
    DrawerView::Completion { menu, info: None }
}

/// The menu border title drawn on an 80x24 screen, if any.
fn menu_border_title(selected: Option<usize>, total: usize) -> Option<String> {
    let terminal = draw(80, 24, &view(menu_drawer(selected, total)));
    rows(&terminal).iter().find_map(|line| {
        let start = line.find('╭')?;
        let rest = line.get(start.saturating_add('╭'.len_utf8())..)?;
        let end = rest.find('─')?;
        let title = rest.get(..end)?;
        (!title.is_empty()).then(|| title.to_owned())
    })
}

#[test]
fn menu_title_shows_only_total_while_nothing_is_selected() {
    assert_eq!(menu_border_title(None, 8).as_deref(), Some(" 8 "));
}

#[test]
fn menu_title_shows_position_once_a_row_is_selected() {
    assert_eq!(menu_border_title(Some(0), 8).as_deref(), Some(" 1/8 "));
    assert_eq!(menu_border_title(Some(6), 8).as_deref(), Some(" 7/8 "));
}

#[test]
fn info_only_drawer_renders_title_and_examples() {
    let drawer = DrawerView::InfoOnly(InfoView {
        title: "tar".to_owned(),
        summary: "Archive files.".to_owned(),
        active_flag: None,
        expected_arg: None,
        examples: vec!["tar -xzf a.tgz".to_owned()],
        risk: Vec::new(),
        globs: Vec::new(),
        vars: Vec::new(),
    });
    let terminal = draw(50, 12, &view(drawer));
    let lines = rows(&terminal);

    assert!(lines.iter().any(|line| line.contains(" tar ")));
    assert!(lines.iter().any(|line| line.contains("Archive files.")));
    assert!(lines.iter().any(|line| line.contains("$ tar -xzf a.tgz")));
}

#[test]
fn package_rows_show_a_full_or_compact_label() {
    let model = ViewModel {
        editor: editor(),
        drawer: DrawerView::Completion {
            menu: MenuView {
                rows: vec![MenuRowView {
                    display: "ripgrep".to_owned(),
                    description: Some("Fast search".to_owned()),
                    group: None,
                    kind: CandidateKind::Package,
                    match_indices: Vec::new(),
                    selected: false,
                }],
                selected: None,
                total_count: 1,
                scroll_offset: 0,
            },
            info: None,
        },
        ..ViewModel::default()
    };
    let row = |width| {
        rows(&draw(width, 12, &model))
            .into_iter()
            .find(|line| line.contains("ripgrep"))
            .unwrap()
    };

    let wide = row(70);
    assert!(wide.contains("package"), "{wide:?}");

    let narrow = row(40);
    assert!(narrow.contains("pkg"), "{narrow:?}");
    assert!(!narrow.contains("package"), "{narrow:?}");
}

#[test]
fn menu_renders_semantic_kind_tags_with_responsive_widths() {
    let row_kind = |display: &str, desc: &str, kind: CandidateKind, selected: bool| MenuRowView {
        display: display.to_owned(),
        description: Some(desc.to_owned()),
        group: None,
        kind,
        match_indices: Vec::new(),
        selected,
    };
    let menu = MenuView {
        rows: vec![
            row_kind("gs", "→ git status", CandidateKind::Alias, true),
            row_kind("zdeck", "Inline Zsh IDE", CandidateKind::UserCommand, false),
            row_kind("git", "Version control", CandidateKind::Command, false),
            row_kind("cd", "Change directory", CandidateKind::Builtin, false),
            row_kind("mkcd", "Create and cd", CandidateKind::Function, false),
        ],
        selected: Some(0),
        total_count: 5,
        scroll_offset: 0,
    };
    let model = ViewModel {
        editor: editor(),
        drawer: DrawerView::Completion { menu, info: None },
        ..ViewModel::default()
    };

    // Wide terminal displays full labels such as "user command", "system", and "function".
    let wide = rows(&draw(70, 12, &model));
    assert!(wide.iter().any(|l| l.contains("gs") && l.contains("alias")));
    assert!(
        wide.iter()
            .any(|l| l.contains("zdeck") && l.contains("user command"))
    );
    assert!(
        wide.iter()
            .any(|l| l.contains("git") && l.contains("system"))
    );
    assert!(
        wide.iter()
            .any(|l| l.contains("cd") && l.contains("builtin"))
    );
    assert!(
        wide.iter()
            .any(|l| l.contains("mkcd") && l.contains("function"))
    );

    // Medium terminal compacts long labels so descriptions keep room.
    let medium = rows(&draw(42, 12, &model));
    assert!(
        medium
            .iter()
            .any(|l| l.contains("zdeck") && l.contains("user"))
    );
    assert!(
        medium
            .iter()
            .any(|l| l.contains("git") && l.contains("sys"))
    );
    assert!(
        medium
            .iter()
            .any(|l| l.contains("mkcd") && l.contains("fn"))
    );

    // Cramped terminal drops tags rather than overflowing.
    let cramped = rows(&draw(24, 12, &model));
    assert!(!cramped.iter().any(|l| l.contains("user command")));
    for line in &cramped {
        assert!(UnicodeWidthStr::width(line.as_str()) <= 24, "{line:?}");
    }
}

#[test]
fn every_small_viewport_renders_without_panicking() {
    let model = view(completion_drawer());
    let theme = Theme::default_ansi();
    for width in 0..=24u16 {
        for height in 0..=12u16 {
            let mut terminal =
                Terminal::new(TestBackend::new(width.max(1), height.max(1))).unwrap();
            terminal
                .draw(|frame| {
                    let area = Rect::new(0, 0, width, height);
                    render_deck(frame, area, &model, &theme);
                })
                .unwrap();
        }
    }
}

#[test]
fn plugin_badge_renders_on_the_status_line() {
    let model = ViewModel {
        status: StatusView {
            plugin_badge: Some("1 repo plugin [Alt-P]".to_owned()),
            ..status()
        },
        ..view(DrawerView::None)
    };
    let terminal = draw(80, 4, &model);
    let lines = rows(&terminal);
    assert!(lines[0].contains("1 repo plugin [Alt-P]"), "{:?}", lines[0]);
    assert!(lines[0].contains("✘ 130 INT"), "{:?}", lines[0]);
}

#[test]
fn shortcut_hint_sits_quietly_before_the_badges_when_there_is_room() {
    let theme = Theme::default_ansi();
    let model = ViewModel {
        status: StatusView {
            shortcut_hint: Some("Alt-T tasks".to_owned()),
            ..status()
        },
        ..view(DrawerView::None)
    };
    let terminal = draw_with(80, 4, &model, &theme);
    let line = &rows(&terminal)[0];
    assert!(line.starts_with("~/projects/zdeck"), "{line:?}");
    assert!(
        line.ends_with("Alt-T tasks  ✘ 130 INT 12.4s ⚙ 1"),
        "{line:?}"
    );
    let buf = terminal.backend().buffer();
    let hint_x = (0..80).find(|x| buf[(*x, 0)].symbol() == "A").unwrap();
    let (cell, dimmed) = (buf[(hint_x, 0)].style(), theme.style(Role::Dimmed));
    assert_eq!(cell.fg, dimmed.fg);
    assert_eq!(cell.add_modifier, dimmed.add_modifier);

    // Without badges the hint takes the right edge.
    let quiet = ViewModel {
        status: StatusView {
            cwd: "~/zdeck".to_owned(),
            shortcut_hint: Some("Alt-T tasks".to_owned()),
            ..StatusView::default()
        },
        ..view(DrawerView::None)
    };
    let terminal = draw(40, 2, &quiet);
    assert_eq!(
        rows(&terminal)[0],
        format!("~/zdeck{}Alt-T tasks", " ".repeat(22))
    );
}

#[test]
fn shortcut_hint_hides_before_crowding_cwd_risk_or_badges() {
    let base = StatusView {
        shortcut_hint: Some("Alt-T tasks".to_owned()),
        risk: Some(RiskSeverity::Danger),
        ..status()
    };
    let without_hint = StatusView {
        shortcut_hint: None,
        ..base.clone()
    };
    // At every width the hint either fits beside everything else or leaves the
    // row exactly as it would be without it.
    for width in 1..=90 {
        let with = draw(
            width,
            2,
            &ViewModel {
                status: base.clone(),
                ..view(DrawerView::None)
            },
        );
        let plain = draw(
            width,
            2,
            &ViewModel {
                status: without_hint.clone(),
                ..view(DrawerView::None)
            },
        );
        let (with, plain) = (rows(&with)[0].clone(), rows(&plain)[0].clone());
        if with.contains("Alt-T tasks") {
            assert!(
                with.starts_with("~/projects/zdeck"),
                "width {width}: {with:?}"
            );
            assert!(with.contains("✘ 130 INT"), "width {width}: {with:?}");
            assert!(with.contains("[DANGER]"), "width {width}: {with:?}");
            assert!(
                !plain.contains('…'),
                "width {width}: hint shown while plain row is cut"
            );
        } else {
            assert_eq!(with, plain, "width {width}");
        }
    }
    let narrow = draw(
        50,
        2,
        &ViewModel {
            status: base,
            ..view(DrawerView::None)
        },
    );
    assert!(
        !rows(&narrow)[0].contains("Alt-T"),
        "{:?}",
        rows(&narrow)[0]
    );
}

#[test]
fn blank_shortcut_hint_draws_nothing() {
    let model = ViewModel {
        status: StatusView {
            cwd: "~/zdeck".to_owned(),
            shortcut_hint: Some("  ".to_owned()),
            ..StatusView::default()
        },
        ..view(DrawerView::None)
    };
    assert_eq!(rows(&draw(40, 2, &model))[0], "~/zdeck");
}

fn risk(severity: RiskSeverity, title: &str, reason: &str) -> RiskDiagnostic {
    RiskDiagnostic {
        severity,
        title: title.to_owned(),
        reason: reason.to_owned(),
    }
}

/// Draws `view` with an explicit theme.
fn draw_with(width: u16, height: u16, view: &ViewModel, theme: &Theme) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_deck(frame, area, view, theme);
        })
        .unwrap();
    terminal
}

fn xray_info() -> InfoView {
    InfoView {
        title: "rm".to_owned(),
        summary: "Remove files or directories.".to_owned(),
        active_flag: None,
        expected_arg: None,
        examples: vec!["rm -i file".to_owned()],
        risk: vec![risk(
            RiskSeverity::Danger,
            "Recursive force delete",
            "rm -rf on / wipes the whole filesystem",
        )],
        globs: vec![GlobPreview {
            pattern: "*.log".to_owned(),
            sample: vec!["a.log".to_owned(), "b.log".to_owned()],
            total: 12,
            truncated: false,
        }],
        vars: vec![
            VarPreview {
                name: "FOO".to_owned(),
                status: VarStatus::Unset,
            },
            VarPreview {
                name: "BAR".to_owned(),
                status: VarStatus::Set,
            },
        ],
    }
}

#[test]
fn info_panel_renders_risk_first_then_previews() {
    let terminal = draw(70, 14, &view(DrawerView::InfoOnly(xray_info())));
    let lines = rows(&terminal);
    let find = |needle: &str| {
        lines
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle:?} missing in {lines:#?}"))
    };
    let danger = find("DANGER: Recursive force delete · rm -rf on / wipes");
    let summary = find("Remove files or directories.");
    let glob = find("*.log ~12 files: a.log, b.log, …");
    let vars = find("$FOO=unset $BAR=set");
    let example = find("$ rm -i file");
    assert!(danger < summary && summary < glob && glob < vars && vars < example);
}

#[test]
fn tight_info_panel_keeps_risk_and_drops_examples() {
    // 1 status + 1 editor + 2 borders leaves two inner rows.
    let terminal = draw(70, 6, &view(DrawerView::InfoOnly(xray_info())));
    let lines = rows(&terminal);
    assert!(
        lines.iter().any(|line| line.contains("DANGER:")),
        "{lines:#?}"
    );
    assert!(!lines.iter().any(|line| line.contains("$ rm -i file")));
}

#[test]
fn risk_labels_survive_no_color() {
    let mut deck = view(DrawerView::InfoOnly(InfoView {
        title: "X-Ray".to_owned(),
        risk: vec![risk(
            RiskSeverity::Caution,
            "Hard reset",
            "git reset --hard discards uncommitted changes",
        )],
        ..InfoView::default()
    }));
    deck.status.risk = Some(RiskSeverity::Caution);
    let terminal = draw_with(80, 10, &deck, &Theme::no_color());
    let lines = rows(&terminal);
    assert!(lines[0].contains("[CAUTION]"), "{:?}", lines[0]);
    assert!(lines.iter().any(|line| line.contains(" X-Ray ")));
    assert!(
        lines
            .iter()
            .any(|line| line.contains("CAUTION: Hard reset · git reset --hard")),
        "{lines:#?}"
    );
}

#[test]
fn glob_preview_marks_caps_and_empty_results() {
    let info = InfoView {
        title: "X-Ray".to_owned(),
        globs: vec![
            GlobPreview {
                pattern: "src/*.rs".to_owned(),
                sample: vec!["src/a.rs".to_owned()],
                total: 500,
                truncated: true,
            },
            GlobPreview {
                pattern: "*.nope".to_owned(),
                sample: Vec::new(),
                total: 0,
                truncated: false,
            },
            GlobPreview {
                pattern: "one*".to_owned(),
                sample: vec!["one.txt".to_owned()],
                total: 1,
                truncated: false,
            },
        ],
        ..InfoView::default()
    };
    let terminal = draw(70, 12, &view(DrawerView::InfoOnly(info)));
    let lines = rows(&terminal);
    let has = |needle: &str| lines.iter().any(|line| line.contains(needle));
    assert!(has("src/*.rs ~500+ files: src/a.rs, …"), "{lines:#?}");
    assert!(has("*.nope no matches"), "{lines:#?}");
    assert!(has("one* ~1 file: one.txt"), "{lines:#?}");
    assert!(!has("one.txt, …"));
}

#[test]
fn status_risk_pill_outranks_other_badges_when_narrow() {
    let mut deck = view(DrawerView::None);
    deck.status.risk = Some(RiskSeverity::Danger);
    let wide = rows(&draw(80, 4, &deck));
    assert!(
        wide[0].ends_with("[DANGER] ✘ 130 INT 12.4s ⚙ 1"),
        "{:?}",
        wide[0]
    );
    // Too narrow for every badge: the risk pill is kept first.
    let narrow = rows(&draw(20, 4, &deck));
    assert!(narrow[0].contains("[DANGER]"), "{:?}", narrow[0]);
    for line in &narrow {
        assert!(line.chars().count() <= 20, "{line:?}");
    }
    // Danger uses its own role.
    let terminal = draw(80, 4, &deck);
    let buffer = terminal.backend().buffer();
    let x = wide[0].chars().count() - "[DANGER] ✘ 130 INT 12.4s ⚙ 1".chars().count();
    let cell = &buffer[(u16::try_from(x).unwrap(), 0)];
    assert_eq!(cell.symbol(), "[");
    assert_eq!(
        cell.style().fg,
        Theme::default_ansi().style(Role::RiskDanger).fg
    );
}

#[test]
fn status_without_risk_has_no_pill() {
    let lines = rows(&draw(80, 4, &view(DrawerView::None)));
    assert!(!lines[0].contains("DANGER") && !lines[0].contains("CAUTION"));
}
