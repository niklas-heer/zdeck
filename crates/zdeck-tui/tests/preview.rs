//! Overlay polish: the side preview pane, title overrides, query-row status,
//! focus border, and minimal repaints when the selection moves.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "test helpers may unwrap and index; a failure is a failed test"
)]

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::style::{Color, Modifier};
use unicode_width::UnicodeWidthStr;
use zdeck_core::{
    DrawerView, Mode, OverlayKind, OverlayRowView, OverlayView, PresentOp, Role, RowMeta, Size,
    StyledSpan, ViewModel,
};
use zdeck_tui::Theme;
use zdeck_tui::overlays::render_overlay;
use zdeck_tui::presenter::Presenter;
use zdeck_tui::theme::derive::contrast_ratio;
use zdeck_tui::theme::parse_omarchy_toml;

fn row(primary: &str, selected: bool) -> OverlayRowView {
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

fn overlay(selected: usize, preview: Vec<Vec<StyledSpan>>) -> OverlayView {
    let rows = ["git status", "git log --oneline", "cargo test"]
        .iter()
        .enumerate()
        .map(|(index, text)| row(text, index == selected))
        .collect();
    OverlayView {
        kind: OverlayKind::History,
        query: "g".to_owned(),
        rows,
        selected,
        total_count: 3,
        empty_hint: None,
        loading: false,
        truncated: false,
        marked_count: 0,
        footer_hint: None,
        title: None,
        accent_steps: 0,
        preview,
    }
}

fn code_preview() -> Vec<Vec<StyledSpan>> {
    vec![
        vec![
            StyledSpan::new("git", Role::SyntaxCommand),
            StyledSpan::new(" ", Role::Default),
            StyledSpan::new("status", Role::SyntaxSubcommand),
            StyledSpan::new(" ", Role::Default),
            StyledSpan::new("--short", Role::SyntaxFlag),
        ],
        Vec::new(),
        vec![StyledSpan::new("# exit 0 · 12ms", Role::SyntaxComment)],
    ]
}

fn draw(overlay: &OverlayView, width: u16, height: u16, theme: &Theme) -> (Buffer, Position) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            render_overlay(frame, area, overlay, theme);
        })
        .unwrap();
    let cursor = terminal.get_cursor_position().unwrap();
    (terminal.backend().buffer().clone(), cursor)
}

fn line(buf: &Buffer, y: u16) -> String {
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

fn find(buf: &Buffer, y: u16, needle: &str) -> Option<u16> {
    let chars: Vec<char> = needle.chars().collect();
    (0..buf.area.width).find(|&x| {
        chars.iter().enumerate().all(|(offset, c)| {
            let x = x + u16::try_from(offset).unwrap();
            x < buf.area.width && buf[(x, y)].symbol() == c.to_string()
        })
    })
}

/// Column of the first `│` strictly inside the box on row `y`.
fn divider(buf: &Buffer, y: u16) -> Option<u16> {
    (1..buf.area.width.saturating_sub(1)).find(|&x| buf[(x, y)].symbol() == "│")
}

#[test]
fn wide_overlay_shows_styled_preview_beside_rows() {
    let theme = Theme::default_ansi();
    let (buf, cursor) = draw(&overlay(0, code_preview()), 80, 8, &theme);

    // Rows on the left, then the divider, then the preview, all inside the border.
    let first = line(&buf, 2);
    assert!(first.contains("git status"), "{first:?}");
    let divider = divider(&buf, 2).unwrap();
    for y in 2..7 {
        assert_eq!(buf[(divider, y)].symbol(), "│", "divider row {y}");
    }
    let command = find(&buf, 2, "git status --short").unwrap();
    assert_eq!(command, divider + 2);
    assert_eq!(buf[(command, 2)].fg, Color::Green);
    assert_eq!(buf[(command + 4, 2)].fg, Color::Cyan);
    assert_eq!(buf[(command + 11, 2)].fg, Color::Blue);
    let comment = find(&buf, 4, "# exit 0").unwrap();
    assert!(buf[(comment, 4)].modifier.contains(Modifier::ITALIC));

    // The query row still spans the box and owns the cursor.
    assert_eq!(line(&buf, 1), "│? g".to_owned() + &" ".repeat(75) + "│");
    assert_eq!(cursor, Position::new(4, 1));
    assert_eq!(buf[(79, 2)].symbol(), "│");
}

#[test]
fn empty_or_cramped_preview_keeps_the_legacy_layout() {
    let theme = Theme::default_ansi();
    for (width, height) in [(80, 8), (40, 6), (51, 5), (12, 4), (80, 3)] {
        let (legacy, legacy_cursor) = draw(&overlay(1, Vec::new()), width, height, &theme);
        if width < 52 || height < 4 {
            let (with, cursor) = draw(&overlay(1, code_preview()), width, height, &theme);
            assert_eq!(with, legacy, "{width}x{height} should drop the pane");
            assert_eq!(cursor, legacy_cursor);
        } else {
            // Nothing to preview: no divider anywhere inside the box.
            for y in 1..height - 1 {
                let inner = line(&legacy, y);
                let body: String = inner.chars().skip(1).take(usize::from(width) - 2).collect();
                assert!(!body.contains('│'), "{width}x{height} row {y}: {inner:?}");
            }
        }
    }
}

#[test]
fn preview_clips_long_lines_and_marks_overflow() {
    let theme = Theme::default_ansi();
    let mut lines: Vec<Vec<StyledSpan>> = (0..12)
        .map(|index| vec![StyledSpan::new(format!("line {index}"), Role::Default)])
        .collect();
    lines[0] = vec![StyledSpan::new(
        format!("echo {}", "界".repeat(40)),
        Role::SyntaxString,
    )];
    let (buf, _) = draw(&overlay(0, lines), 70, 7, &theme);
    for y in 0..7 {
        let right = buf[(69, y)].symbol();
        assert!(
            matches!(right, "│" | "╮" | "╯"),
            "row {y} right edge {right:?}"
        );
    }
    let top = line(&buf, 2);
    assert!(top.contains("echo 界"), "{top:?}");
    assert!(top.contains('…'), "{top:?}");
    // Four body rows: three previewed lines, then the overflow marker.
    assert!(line(&buf, 4).contains("line 2"), "{:?}", line(&buf, 4));
    assert!(line(&buf, 5).contains("⋯ 9 more"), "{:?}", line(&buf, 5));
}

#[test]
fn preview_respects_no_color() {
    let theme = Theme::no_color();
    let (buf, _) = draw(&overlay(0, code_preview()), 80, 8, &theme);
    for cell in buf.content() {
        assert_eq!(cell.fg, Color::Reset, "{cell:?}");
        assert_eq!(cell.bg, Color::Reset, "{cell:?}");
    }
    let comment = find(&buf, 4, "# exit").unwrap();
    assert!(buf[(comment, 4)].modifier.contains(Modifier::ITALIC));
}

#[test]
fn moving_the_selection_keeps_the_pane_in_place() {
    let theme = Theme::default_ansi();
    let short = vec![vec![StyledSpan::new("a", Role::Default)]];
    let long = vec![vec![StyledSpan::new("x".repeat(200), Role::Default)]];
    let (a, _) = draw(&overlay(0, short), 90, 7, &theme);
    let (b, _) = draw(&overlay(2, long), 90, 7, &theme);
    let divider_a = divider(&a, 2).unwrap();
    let divider_b = divider(&b, 2).unwrap();
    assert_eq!(divider_a, divider_b);
}

#[test]
fn title_override_replaces_the_kind_name_and_keeps_the_count() {
    let theme = Theme::default_ansi();
    let mut view = overlay(0, Vec::new());
    view.title = Some("Branches\tto switch".to_owned());
    let (buf, _) = draw(&view, 60, 6, &theme);
    let title = line(&buf, 0);
    assert!(title.contains("Branches to switch 1/3"), "{title:?}");
    assert!(!title.contains("History"), "{title:?}");

    view.title = Some("A very long custom overlay title that cannot fit".to_owned());
    let (buf, _) = draw(&view, 30, 6, &theme);
    let title = line(&buf, 0);
    assert!(title.contains('…'), "{title:?}");
    assert!(title.contains("1/3"), "{title:?}");
    assert!(title.ends_with('╮'), "{title:?}");

    view.title = Some("   ".to_owned());
    let (buf, _) = draw(&view, 60, 6, &theme);
    assert!(line(&buf, 0).contains("History 1/3"));
}

#[test]
fn badges_that_miss_the_border_move_to_the_query_row() {
    let theme = Theme::default_ansi();
    let mut view = overlay(0, Vec::new());
    view.loading = true;
    view.truncated = true;
    view.marked_count = 2;

    // Wide: every badge sits on the border and the query row stays plain.
    let (buf, _) = draw(&view, 80, 6, &theme);
    assert!(line(&buf, 0).contains("2 marked · capped · scanning…"));
    assert_eq!(line(&buf, 1).trim_end_matches('│').trim_end(), "│? g");

    // Narrow: dropped badges appear at the right of the query row, in order.
    let (buf, cursor) = draw(&view, 34, 6, &theme);
    let title = line(&buf, 0);
    let query = line(&buf, 1);
    assert!(title.contains("2 marked"), "{title:?}");
    assert!(!title.contains("scanning"), "{title:?}");
    assert!(query.ends_with("scanning…│"), "{query:?}");
    assert_eq!(cursor, Position::new(4, 1));

    // A long query wins the row back.
    view.query = "x".repeat(25);
    let (buf, cursor) = draw(&view, 34, 6, &theme);
    let query = line(&buf, 1);
    assert!(!query.contains("scanning"), "{query:?}");
    assert_eq!(cursor, Position::new(28, 1));
}

#[test]
fn focus_border_is_restrained_and_legible() {
    assert_eq!(Theme::default_ansi().focus_border().fg, Some(Color::Cyan));
    assert_eq!(
        Theme::no_color().focus_border(),
        Theme::no_color().style(Role::MenuBorder)
    );
    for name in Theme::available_presets().iter().skip(1) {
        let theme = Theme::preset(name).unwrap();
        let palette = theme.palette().unwrap();
        let style = theme.focus_border();
        assert_eq!(style.bg, None, "{name} focus paints a background");
        let fg = style.fg.unwrap();
        assert_ne!(fg, palette.accent, "{name} focus should soften the accent");
        let ratio = contrast_ratio(fg, palette.background.unwrap()).unwrap();
        assert!(ratio >= 3.0, "{name} focus contrast {ratio:.2}");
    }
    let custom = Theme::from_toml("preset = \"nord\"\nmenu_border = \"#123456\"").unwrap();
    assert_eq!(custom.focus_border().fg, Some(Color::Rgb(0x12, 0x34, 0x56)));
    let downgraded = Theme::preset("nord").unwrap().downgrade_256();
    assert!(matches!(
        downgraded.focus_border().fg,
        Some(Color::Indexed(_))
    ));
}

#[test]
fn faint_omarchy_selection_is_lifted_toward_the_accent() {
    let toml = r##"
background = "#1a1b26"
foreground = "#c0caf5"
selection = "#1b1c27"
accent = "#7aa2f7"
red = "#f7768e"
yellow = "#e0af68"
green = "#9ece6a"
cyan = "#7dcfff"
blue = "#7aa2f7"
magenta = "#bb9af7"
"##;
    let theme = parse_omarchy_toml(toml).unwrap();
    let palette = theme.palette().unwrap();
    let selection = palette.selection.unwrap();
    assert_ne!(selection, Color::Rgb(0x1b, 0x1c, 0x27));
    let ratio = contrast_ratio(selection, palette.background.unwrap()).unwrap();
    assert!(ratio >= 1.18, "selection contrast {ratio:.3}");

    // A selection that already stands out is kept exactly.
    let visible = toml.replace("#1b1c27", "#33467c");
    let theme = parse_omarchy_toml(&visible).unwrap();
    assert_eq!(
        theme.palette().unwrap().selection,
        Some(Color::Rgb(0x33, 0x46, 0x7c))
    );
}

fn deck(selected: usize, preview: bool) -> ViewModel {
    let size = Size { cols: 90, rows: 20 };
    let lines = if preview { code_preview() } else { Vec::new() };
    ViewModel {
        mode: Mode::Prompt,
        size,
        drawer: DrawerView::Overlay(overlay(selected, lines)),
        desired_height: 9,
        ..ViewModel::default()
    }
}

/// Opens a presenter on `view` and returns it with the bytes of the first full draw.
fn opened(view: &ViewModel) -> (Presenter, Vec<u8>) {
    let mut presenter = Presenter::new(Theme::default_ansi(), view.size);
    let mut out = Vec::new();
    presenter
        .apply(
            &PresentOp::Open {
                height: 9,
                anchor: None,
            },
            view,
            &mut out,
        )
        .unwrap();
    presenter.apply(&PresentOp::Draw, view, &mut out).unwrap();
    (presenter, out)
}

fn redraw(presenter: &mut Presenter, view: &ViewModel) -> Vec<u8> {
    let mut out = Vec::new();
    presenter.apply(&PresentOp::Draw, view, &mut out).unwrap();
    out
}

#[test]
fn idle_redraws_add_no_bytes_and_selection_moves_stay_local() {
    // The preview adds nothing to an idle frame: only the cursor is re-placed.
    let (mut plain, _) = opened(&deck(0, false));
    let (mut presenter, full) = opened(&deck(0, true));
    let idle = redraw(&mut presenter, &deck(0, true));
    assert_eq!(idle, redraw(&mut plain, &deck(0, false)));
    let text = String::from_utf8_lossy(&idle);
    assert!(
        !text.contains("git"),
        "idle frame repainted cells: {text:?}"
    );

    let moved = redraw(&mut presenter, &deck(1, true));
    let text = String::from_utf8_lossy(&moved);
    assert!(text.contains("git log"), "{text:?}");
    assert!(
        !text.contains("Esc cancel"),
        "footer was repainted: {text:?}"
    );
    assert!(
        !text.contains("--short"),
        "unchanged preview repainted: {text:?}"
    );
    assert!(
        moved.len() < full.len(),
        "{} >= {}",
        moved.len(),
        full.len()
    );
}
