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
use zdeck_core::overlay::OverlayState;
use zdeck_core::{OverlayKind, OverlayRowView, OverlayView, ProjectTask, Role, RowMeta};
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
        title: None,
        accent_steps: 0,
        preview: Vec::new(),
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

fn workspace_task(
    workspace: Option<&str>,
    command: &str,
    description: Option<&str>,
    selected: bool,
) -> OverlayRowView {
    OverlayRowView {
        primary: command.to_owned(),
        secondary: description.map(str::to_owned),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta {
            label: workspace.map(str::to_owned),
            ..RowMeta::default()
        },
        marked: false,
        is_dir: false,
    }
}

fn grouped_sample() -> Vec<OverlayRowView> {
    vec![
        workspace_task(None, "just test", Some("Run workspace tests"), true),
        workspace_task(None, "mise run check", Some("Format and lint"), false),
        workspace_task(
            Some("web · packages/web"),
            "npm run dev",
            Some("Start dev server"),
            false,
        ),
        workspace_task(
            Some("web · packages/web"),
            "npm run build",
            Some("Build web bundle"),
            false,
        ),
        workspace_task(
            Some("api · packages/api"),
            "pnpm run test",
            Some("Run API tests"),
            false,
        ),
    ]
}

#[test]
fn workspace_tasks_group_with_headers_and_package_badges() {
    let theme = Theme::default_ansi();
    // 5 rows + 3 group headers = 8 list lines -> height 11 (2 borders + 1 search + 8 list).
    let buf = draw(&tasks("", grouped_sample()), 64, 11, &theme);

    assert_eq!(inner(&buf, 2), " Local");
    assert_eq!(inner(&buf, 3), "▎ just test       Run workspace tests");
    assert_eq!(inner(&buf, 4), "  mise run check  Format and lint");
    assert_eq!(inner(&buf, 5), " web · packages/web");
    assert_eq!(inner(&buf, 6), "  npm run dev     web  Start dev server");
    assert_eq!(inner(&buf, 7), "  npm run build   web  Build web bundle");
    assert_eq!(inner(&buf, 8), " api · packages/api");
    assert_eq!(inner(&buf, 9), "  pnpm run test   api  Run API tests");

    // Headers use MenuHeader, workspace badges use MenuTagUser, descriptions use MenuDescription.
    assert!(has_role(
        &buf,
        col_of(&buf, 5, "web"),
        5,
        &theme,
        Role::MenuHeader
    ));
    assert!(has_role(
        &buf,
        col_of(&buf, 6, "web"),
        6,
        &theme,
        Role::MenuTagUser
    ));
    assert!(has_role(
        &buf,
        col_of(&buf, 6, "Start"),
        6,
        &theme,
        Role::MenuDescription
    ));
    assert_eq!(
        col_of(&buf, 6, "Start"),
        col_of(&buf, 9, "Run API"),
        "workspace descriptions share one aligned column"
    );

    // Path-only workspaces keep their path as the badge; colliding short names keep full labels.
    let colliding = vec![
        workspace_task(Some("packages/docs"), "bun run dev", None, true),
        workspace_task(Some("web · apps/web"), "npm run dev", None, false),
        workspace_task(Some("web · packages/web"), "npm run dev", None, false),
    ];
    let buf = draw(&tasks("", colliding), 60, 10, &theme);
    assert_eq!(inner(&buf, 2), " packages/docs");
    assert_eq!(inner(&buf, 3), "▎ bun run dev  packages/docs");
    assert_eq!(inner(&buf, 4), " web · apps/web");
    assert_eq!(inner(&buf, 5), "  npm run dev  web · apps/web");
    assert_eq!(inner(&buf, 6), " web · packages/web");
    assert_eq!(inner(&buf, 7), "  npm run dev  web · packages/web");
}

#[test]
fn workspace_search_highlights_in_header_badge_command_and_description() {
    let theme = Theme::default_ansi();
    let mut state = OverlayState::tasks(true);
    state.set_tasks(
        vec![
            ProjectTask {
                workspace: None,
                command: "just test".into(),
                preview: None,
                description: Some("Run root tests".into()),
            },
            ProjectTask {
                workspace: Some("web · packages/web".into()),
                command: "(builtin cd -- ./packages/web && npm run build)".into(),
                preview: None,
                description: Some("Bundle web assets".into()),
            },
            ProjectTask {
                workspace: Some("api · packages/api".into()),
                command: "(builtin cd -- ./packages/api && pnpm run build)".into(),
                preview: None,
                description: Some("Bundle api".into()),
            },
        ],
        false,
    );

    // Search matching workspace path highlights the path on the group header.
    state.insert_str("packages/web");
    let view = state.to_view(5);
    let buf = draw(&view, 64, 7, &theme);
    assert_eq!(inner(&buf, 2), " web · packages/web");
    assert_eq!(inner(&buf, 3), "▎ npm run build  web  Bundle web assets");
    let path_x = col_of(&buf, 2, "packages/web");
    for x in path_x..path_x + 12 {
        assert!(
            has_role(&buf, x, 2, &theme, Role::MenuMatchHighlight),
            "header path cell {x}"
        );
    }

    // Search matching workspace name, command, and description highlights all three.
    state.clear_query();
    state.insert_str("web build assets");
    let view = state.to_view(5);
    let tinted = Theme::preset("tokyo-night").expect("preset");
    let bar = tinted.style(Role::MenuItemSelected).bg.expect("tinted bar");
    let accent = tinted.style(Role::MenuMatchHighlight).fg;
    let buf = draw(&view, 64, 7, &tinted);

    // Header stays un-barred and highlights "web".
    let hdr_web = col_of(&buf, 2, "web");
    assert_eq!(buf[(hdr_web, 2)].style().fg, accent);
    assert!(matches!(
        buf[(hdr_web, 2)].style().bg,
        None | Some(Color::Reset)
    ));

    // Selected task row paints one continuous bar and highlights command, badge, and description.
    for x in 1..63 {
        assert_eq!(buf[(x, 3)].style().bg, Some(bar), "selected cell {x}");
    }
    assert_eq!(buf[(col_of(&buf, 3, "build"), 3)].style().fg, accent);
    assert_eq!(buf[(col_of(&buf, 3, "web"), 3)].style().fg, accent);
    assert_eq!(buf[(col_of(&buf, 3, "assets"), 3)].style().fg, accent);
}

#[test]
fn grouped_tasks_preserve_selected_row_when_headers_exceed_height() {
    let theme = Theme::default_ansi();
    let base = grouped_sample();

    // 5 rows + 3 headers = 8 lines rendered into a 5-line list (box height 8).
    for selected in 0..base.len() {
        let mut rows = base.clone();
        for (index, row) in rows.iter_mut().enumerate() {
            row.selected = index == selected;
        }
        let expected_cmd = rows[selected].primary.clone();
        let mut view = tasks("", rows);
        view.selected = selected;
        let buf = draw(&view, 64, 8, &theme);

        let list_lines: Vec<String> = (2..7).map(|y| inner(&buf, y)).collect();
        assert!(
            list_lines
                .iter()
                .any(|line| line.starts_with('▎') && line.contains(&expected_cmd)),
            "selected row {selected} ({expected_cmd:?}) missing from {list_lines:?}"
        );
        // Never leave a dangling group header on the last list line.
        let last = list_lines.last().unwrap();
        assert!(
            !matches!(
                last.as_str(),
                " Local" | " web · packages/web" | " api · packages/api"
            ),
            "dangling header on last line for selected {selected}: {list_lines:?}"
        );
    }

    // Even in a 1-line list (box height 4), the selected row stays visible.
    for selected in 0..base.len() {
        let mut rows = base.clone();
        for (index, row) in rows.iter_mut().enumerate() {
            row.selected = index == selected;
        }
        let expected_cmd = rows[selected].primary.clone();
        let mut view = tasks("", rows);
        view.selected = selected;
        let buf = draw(&view, 64, 4, &theme);
        let row_line = inner(&buf, 2);
        assert!(
            row_line.starts_with('▎') && row_line.contains(&expected_cmd),
            "height-4 selected row {selected} ({expected_cmd:?}) got {row_line:?}"
        );
    }
}

#[test]
fn workspace_narrow_widths_shed_description_then_badge_before_cutting_command() {
    let theme = Theme::default_ansi();
    let rows = vec![
        workspace_task(
            Some("web · packages/web"),
            "npm run dev",
            Some("Start dev server"),
            true,
        ),
        workspace_task(
            Some("api · packages/api"),
            "pnpm run test",
            Some("Run API tests"),
            false,
        ),
    ];

    // Medium-narrow (26 cells -> 21 content): description drops, command and badge stay intact.
    let buf = draw(&tasks("", rows.clone()), 26, 8, &theme);
    assert_eq!(inner(&buf, 2), " web · packages/web");
    assert_eq!(inner(&buf, 3), "▎ npm run dev    web");
    assert_eq!(inner(&buf, 4), " api · packages/api");
    assert_eq!(inner(&buf, 5), "  pnpm run test  api");

    // Narrow (20 cells -> 15 content): badge drops too, full command stays intact.
    let buf = draw(&tasks("", rows.clone()), 20, 8, &theme);
    assert_eq!(inner(&buf, 3), "▎ npm run dev");
    assert_eq!(inner(&buf, 5), "  pnpm run test");

    // Very narrow (12 cells -> 7 content): command finally truncates with an ellipsis.
    let buf = draw(&tasks("", rows.clone()), 12, 8, &theme);
    assert_eq!(inner(&buf, 3), "▎ npm ru…");
    assert_eq!(inner(&buf, 5), "  pnpm r…");

    // Tiny widths and heights never panic.
    for width in 0..10 {
        for height in 0..7 {
            let _ = draw(&tasks("", rows.clone()), width, height, &theme);
        }
    }
}

#[test]
fn workspace_no_color_distinguishes_headers_badges_and_commands() {
    let theme = Theme::no_color();
    let buf = draw(&tasks("", grouped_sample()), 64, 11, &theme);

    let header_x = col_of(&buf, 5, "web");
    assert!(
        buf[(header_x, 5)]
            .style()
            .add_modifier
            .contains(Modifier::BOLD),
        "group header is bold in NO_COLOR"
    );
    let badge_x = col_of(&buf, 6, "web");
    assert!(
        buf[(badge_x, 6)]
            .style()
            .add_modifier
            .contains(Modifier::DIM),
        "workspace badge is dimmed in NO_COLOR"
    );
    assert!(
        !buf[(CONTENT_X, 6)]
            .style()
            .add_modifier
            .contains(Modifier::DIM),
        "command stays at full intensity in NO_COLOR"
    );
}
