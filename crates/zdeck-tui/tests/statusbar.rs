//! Integration tests for responsive status line rendering (`render_status`).

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers may unwrap or panic on failed assertions"
)]

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use unicode_width::UnicodeWidthStr;
use zdeck_core::output::is_invisible;
use zdeck_core::{GitStatusInfo, RiskSeverity, Role, StatusBar, StatusSegment, StatusView};
use zdeck_tui::Theme;
use zdeck_tui::icons::IconMode;
use zdeck_tui::widgets::render_status;

fn draw_bar(width: u16, status: &StatusView, theme: &Theme) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(width.max(1), 1)).unwrap();
    terminal
        .draw(|frame| {
            let area = Rect::new(0, 0, width, 1);
            render_status(frame, area, status, theme);
        })
        .unwrap();
    terminal
}

/// Extracts row `y` as display text, skipping continuation cells of double-width glyphs.
fn row_text(terminal: &Terminal<TestBackend>, y: u16) -> String {
    let buffer = terminal.backend().buffer();
    let area = buffer.area;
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
}

fn seg(name: &str, text: &str, style: &str, priority: u8, icon: &str) -> StatusSegment {
    StatusSegment {
        name: name.to_owned(),
        text: text.to_owned(),
        style: style.to_owned(),
        priority,
        icon: icon.to_owned(),
    }
}

fn sample_git() -> GitStatusInfo {
    GitStatusInfo {
        branch: "main".to_owned(),
        detached: false,
        staged: 1,
        unstaged: 2,
        untracked: 0,
        ahead: 2,
        behind: 1,
    }
}

fn find_col(line: &str, needle: &str) -> u16 {
    let byte = line
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not found in {line:?}"));
    let prefix = line.get(..byte).unwrap_or_default();
    u16::try_from(UnicodeWidthStr::width(prefix)).unwrap()
}

#[test]
fn empty_lanes_preserve_legacy_rendering_byte_identically() {
    let theme = Theme::default_ansi();
    let base = StatusView {
        cwd: "~/projects/zdeck".to_owned(),
        git: Some(sample_git()),
        last_exit: 130,
        last_signal: Some("INT".to_owned()),
        duration_label: Some("12.4s".to_owned()),
        jobs: 2,
        venv: Some("venv".to_owned()),
        is_ssh: true,
        risk: Some(RiskSeverity::Danger),
        plugin_badge: Some("1 plugin".to_owned()),
        shortcut_hint: Some("Alt-T tasks".to_owned()),
        bar: StatusBar::default(),
    };
    let with_unused_bar_meta = StatusView {
        bar: StatusBar {
            separator: " | ".to_owned(),
            icons: true,
            shell: "zsh".to_owned(),
            segments: vec![seg("clock", "18:53", "accent", 255, "🕒")],
            ..StatusBar::default()
        },
        ..base.clone()
    };

    for width in [0, 10, 20, 40, 80, 120] {
        let legacy = draw_bar(width, &base, &theme);
        let configured_empty = draw_bar(width, &with_unused_bar_meta, &theme);
        assert_eq!(
            legacy.backend().buffer(),
            configured_empty.backend().buffer(),
            "width {width} diverged"
        );
    }

    let wide = row_text(&draw_bar(120, &base, &theme), 0);
    assert!(
        wide.starts_with("~/projects/zdeck ⎇ main ±3 ↑2 ↓1 (venv) [ssh]"),
        "{wide:?}"
    );
    assert!(
        wide.ends_with("Alt-T tasks  [DANGER] ✘ 130 INT 1 plugin 12.4s ⚙ 2"),
        "{wide:?}"
    );
    assert!(!wide.contains("18:53"), "{wide:?}");
}

#[test]
fn builtins_render_all_supported_widgets_and_respect_icons_flag() {
    let theme = Theme::default_ansi();
    let mut status = StatusView {
        cwd: "~/zdeck".to_owned(),
        git: Some(sample_git()),
        last_exit: 127,
        last_signal: None,
        duration_label: Some("3.5s".to_owned()),
        jobs: 2,
        venv: Some(".venv".to_owned()),
        is_ssh: true,
        bar: StatusBar {
            left: vec!["shell".to_owned(), "directory".to_owned(), "git".to_owned()],
            center: vec!["venv".to_owned(), "ssh".to_owned()],
            right: vec!["exit".to_owned(), "duration".to_owned(), "jobs".to_owned()],
            separator: " · ".to_owned(),
            icons: true,
            shell: "bash".to_owned(),
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    let with_icons = row_text(&draw_bar(120, &status, &theme), 0);
    assert!(
        with_icons.starts_with("bash · ~/zdeck · ⎇ main ±3 ↑2 ↓1"),
        "{with_icons:?}"
    );
    assert!(with_icons.contains("(.venv) · [ssh]"), "{with_icons:?}");
    assert!(with_icons.ends_with("✘ 127 · 3.5s · ⚙ 2"), "{with_icons:?}");
    // Explicit `exit` lane must not produce a duplicate automatic exit badge.
    assert_eq!(with_icons.matches("✘ 127").count(), 1, "{with_icons:?}");

    // Turning icons off drops decorative glyphs without losing data.
    status.bar.icons = false;
    status.bar.shell = "zsh".to_owned();
    let without_icons = row_text(&draw_bar(120, &status, &theme), 0);
    assert!(
        without_icons.starts_with("zsh · ~/zdeck · main ±3 ↑2 ↓1"),
        "{without_icons:?}"
    );
    assert!(
        without_icons.ends_with("✘ 127 · 3.5s · jobs:2"),
        "{without_icons:?}"
    );
    assert!(!without_icons.contains('⎇'), "{without_icons:?}");
    assert!(!without_icons.contains('⚙'), "{without_icons:?}");

    // ASCII icon mode applies to git branch glyph when `icons = true`.
    status.bar.icons = true;
    let ascii_theme = Theme::default_ansi().with_icon_mode(IconMode::Ascii);
    let ascii_line = row_text(&draw_bar(120, &status, &ascii_theme), 0);
    assert!(
        ascii_line.starts_with("zsh · ~/zdeck · @ main ±3 ↑2 ↓1"),
        "{ascii_line:?}"
    );
}

#[test]
fn host_segments_render_by_name_with_optional_icons_and_missing_take_no_space() {
    let theme = Theme::default_ansi();
    let mut status = StatusView {
        bar: StatusBar {
            left: vec![
                "project".to_owned(),
                "languages".to_owned(),
                "missing_left".to_owned(),
                "kubernetes".to_owned(),
            ],
            center: vec!["starship".to_owned(), "custom_widget".to_owned()],
            right: vec![
                "cpu".to_owned(),
                "memory".to_owned(),
                "empty_seg".to_owned(),
                "clock".to_owned(),
            ],
            separator: " │ ".to_owned(),
            icons: true,
            segments: vec![
                seg("project", "zdeck", "accent", 120, "◆"),
                seg("languages", "rs 1.97", "normal", 100, ""),
                seg("kubernetes", "prod-eu", "warning", 140, "☸"),
                seg("starship", "via rust", "success", 90, ""),
                seg("custom_widget", "deploy", "danger", 130, "!"),
                seg("cpu", "18%", "muted", 40, ""),
                seg("memory", "4.2G", "muted", 35, ""),
                seg("empty_seg", "   ", "normal", 200, "X"),
                seg("clock", "18:53", "muted", 30, "◷"),
            ],
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    let line = row_text(&draw_bar(140, &status, &theme), 0);
    assert!(
        line.starts_with("◆ zdeck │ rs 1.97 │ ☸ prod-eu"),
        "{line:?}"
    );
    assert!(line.contains("via rust │ ! deploy"), "{line:?}");
    assert!(line.ends_with("18% │ 4.2G │ ◷ 18:53"), "{line:?}");
    // Missing or empty segments must not leave dangling separators or icons.
    assert!(!line.contains("│  │"), "{line:?}");
    assert!(!line.contains("│ │"), "{line:?}");
    assert!(!line.contains('X'), "{line:?}");

    status.bar.icons = false;
    let no_icons = row_text(&draw_bar(140, &status, &theme), 0);
    assert!(
        no_icons.starts_with("zdeck │ rs 1.97 │ prod-eu"),
        "{no_icons:?}"
    );
    assert!(no_icons.contains("via rust │ deploy"), "{no_icons:?}");
    assert!(no_icons.ends_with("18% │ 4.2G │ 18:53"), "{no_icons:?}");
}

#[test]
fn segment_styles_map_to_theme_roles_and_honor_no_color() {
    let status = StatusView {
        risk: Some(RiskSeverity::Danger),
        bar: StatusBar {
            left: vec![
                "s_accent".to_owned(),
                "s_muted".to_owned(),
                "s_normal".to_owned(),
            ],
            center: vec![
                "s_success".to_owned(),
                "s_warning".to_owned(),
                "s_danger".to_owned(),
            ],
            right: vec!["s_unknown".to_owned()],
            separator: " · ".to_owned(),
            segments: vec![
                seg("s_accent", "ACC", "accent", 100, ""),
                seg("s_muted", "MUT", "muted", 100, ""),
                seg("s_normal", "NOR", "normal", 100, ""),
                seg("s_success", "SUC", "success", 100, ""),
                seg("s_warning", "WRN", "warning", 100, ""),
                seg("s_danger", "DNG", "danger", 100, ""),
                seg("s_unknown", "UNK", "nonexistent", 100, ""),
            ],
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    let ansi = Theme::default_ansi();
    let term = draw_bar(100, &status, &ansi);
    let line = row_text(&term, 0);
    let buf = term.backend().buffer();

    let expected = [
        ("ACC", Role::SelectionAccent),
        ("MUT", Role::Dimmed),
        ("NOR", Role::Default),
        ("SUC", Role::StatusExitOk),
        ("WRN", Role::RiskCaution),
        ("DNG", Role::RiskDanger),
        ("UNK", Role::Default),
    ];
    for (needle, role) in expected {
        let x = find_col(&line, needle);
        let cell = &buf[(x, 0)];
        let want = ansi.style(role);
        assert_eq!(
            cell.fg,
            want.fg.unwrap_or(Color::Reset),
            "fg mismatch for {needle}"
        );
        assert_eq!(
            cell.modifier, want.add_modifier,
            "modifier mismatch for {needle}"
        );
    }

    // Truecolor presets apply palette colors without painting a background.
    let preset_name = Theme::available_presets()
        .iter()
        .copied()
        .find(|&name| name != "default")
        .unwrap();
    let truecolor = Theme::preset(preset_name).unwrap();
    let tc_term = draw_bar(100, &status, &truecolor);
    let tc_line = row_text(&tc_term, 0);
    let tc_buf = tc_term.backend().buffer();
    for (needle, role) in expected {
        let x = find_col(&tc_line, needle);
        let cell = &tc_buf[(x, 0)];
        let want = truecolor.style(role);
        assert_eq!(
            cell.fg,
            want.fg.unwrap_or(Color::Reset),
            "truecolor fg mismatch for {needle}"
        );
        assert_eq!(cell.bg, Color::Reset, "unexpected bg for {needle}");
    }

    // NO_COLOR must never emit any foreground or background color on any cell,
    // while keeping modifiers for emphasis and warnings.
    let no_color = Theme::no_color();
    let nc_term = draw_bar(100, &status, &no_color);
    let nc_line = row_text(&nc_term, 0);
    let nc_buf = nc_term.backend().buffer();
    for x in 0..100 {
        let cell = &nc_buf[(x, 0)];
        assert_eq!(cell.fg, Color::Reset, "unexpected fg at col {x}");
        assert_eq!(cell.bg, Color::Reset, "unexpected bg at col {x}");
    }
    assert!(
        nc_buf[(find_col(&nc_line, "ACC"), 0)]
            .modifier
            .contains(Modifier::BOLD)
    );
    assert!(
        nc_buf[(find_col(&nc_line, "MUT"), 0)]
            .modifier
            .contains(Modifier::DIM)
    );
    assert!(
        nc_buf[(find_col(&nc_line, "DNG"), 0)]
            .modifier
            .contains(Modifier::BOLD | Modifier::UNDERLINED)
    );
}

#[test]
fn empty_separator_falls_back_to_single_space() {
    let theme = Theme::default_ansi();
    let status = StatusView {
        cwd: "~/app".to_owned(),
        bar: StatusBar {
            left: vec!["shell".to_owned(), "directory".to_owned()],
            separator: String::new(),
            shell: "zsh".to_owned(),
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    let line = row_text(&draw_bar(40, &status, &theme), 0);
    assert_eq!(line, "zsh ~/app");
}

#[test]
fn priority_drops_lowest_widgets_first_as_terminal_narrows() {
    let theme = Theme::default_ansi();
    let status = StatusView {
        bar: StatusBar {
            left: vec!["p_high".to_owned(), "p_low".to_owned()],
            center: vec!["p_mid".to_owned()],
            right: vec!["p_medhigh".to_owned(), "p_lowest".to_owned()],
            separator: " · ".to_owned(),
            segments: vec![
                seg("p_high", "HIGH-SEG", "accent", 220, ""),
                seg("p_medhigh", "MEDH-SEG", "normal", 160, ""),
                seg("p_mid", "MID-SEG", "normal", 100, ""),
                seg("p_low", "LOW-SEG", "muted", 40, ""),
                seg("p_lowest", "DROP-ME", "muted", 10, ""),
            ],
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    // Wide: all five fit.
    let wide = row_text(&draw_bar(80, &status, &theme), 0);
    for needle in ["HIGH-SEG", "LOW-SEG", "MID-SEG", "MEDH-SEG", "DROP-ME"] {
        assert!(wide.contains(needle), "missing {needle} in {wide:?}");
    }

    // Track the narrowest width at which each widget is still visible.
    let min_width = |needle: &str| {
        (1..=80_u16)
            .find(|&w| row_text(&draw_bar(w, &status, &theme), 0).contains(needle))
            .unwrap()
    };
    let w_high = min_width("HIGH-SEG");
    let w_medhigh = min_width("MEDH-SEG");
    let w_mid = min_width("MID-SEG");
    let w_low = min_width("LOW-SEG");
    let w_lowest = min_width("DROP-ME");

    assert!(
        w_high < w_medhigh && w_medhigh < w_mid && w_mid < w_low && w_low < w_lowest,
        "expected strict survival order: high={w_high}, medhigh={w_medhigh}, mid={w_mid}, low={w_low}, lowest={w_lowest}"
    );
}

#[test]
fn critical_badges_always_outrank_max_priority_optional_widgets() {
    let theme = Theme::default_ansi();
    let status = StatusView {
        cwd: "~/very/long/working/directory/path".to_owned(),
        last_exit: 130,
        last_signal: Some("INT".to_owned()),
        risk: Some(RiskSeverity::Danger),
        plugin_badge: Some("2 plugins".to_owned()),
        bar: StatusBar {
            left: vec!["directory".to_owned(), "loud_left".to_owned()],
            center: vec!["loud_center".to_owned()],
            right: vec!["loud_right".to_owned()],
            separator: " · ".to_owned(),
            segments: vec![
                seg("loud_left", "OPT-LEFT-255", "accent", 255, ""),
                seg("loud_center", "OPT-CENTER-255", "accent", 255, ""),
                seg("loud_right", "OPT-RIGHT-255", "accent", 255, ""),
            ],
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    // At 36 cols: [DANGER] (8) + " · " (3) + ✘ 130 INT (9) + " · " (3) + 2 plugins (9) = 32 cells.
    // Every critical badge must survive even though optional widgets have priority 255.
    let w36 = row_text(&draw_bar(36, &status, &theme), 0);
    assert!(w36.contains("[DANGER]"), "{w36:?}");
    assert!(w36.contains("✘ 130 INT"), "{w36:?}");
    assert!(w36.contains("2 plugins"), "{w36:?}");

    // At 22 cols: [DANGER] and ✘ 130 INT both survive; optional widgets are dropped.
    let w22 = row_text(&draw_bar(22, &status, &theme), 0);
    assert!(w22.contains("[DANGER]"), "{w22:?}");
    assert!(w22.contains("✘ 130 INT"), "{w22:?}");
    assert!(!w22.contains("OPT-LEFT-255"), "{w22:?}");
    assert!(!w22.contains("OPT-CENTER-255"), "{w22:?}");
    assert!(!w22.contains("OPT-RIGHT-255"), "{w22:?}");

    // At 10 cols: [DANGER] still survives on top.
    let w10 = row_text(&draw_bar(10, &status, &theme), 0);
    assert!(w10.contains("[DANGER]"), "{w10:?}");

    // At 4 cols: never panics or overflows, clips cleanly with ellipsis.
    let w4 = row_text(&draw_bar(4, &status, &theme), 0);
    assert!(UnicodeWidthStr::width(w4.as_str()) <= 4, "{w4:?}");
    assert!(w4.ends_with('…'), "{w4:?}");
}

#[test]
fn shortcut_hint_only_appears_when_everything_else_fits_with_room() {
    let theme = Theme::default_ansi();
    let base = StatusView {
        cwd: "~/zdeck".to_owned(),
        risk: Some(RiskSeverity::Caution),
        shortcut_hint: Some("Alt-T tasks".to_owned()),
        bar: StatusBar {
            left: vec!["directory".to_owned()],
            center: vec!["project".to_owned()],
            right: vec!["clock".to_owned()],
            separator: " · ".to_owned(),
            segments: vec![
                seg("project", "zdeck", "accent", 120, ""),
                seg("clock", "18:53", "muted", 40, ""),
            ],
            ..StatusBar::default()
        },
        ..StatusView::default()
    };
    let without_hint = StatusView {
        shortcut_hint: None,
        ..base.clone()
    };

    for width in 1..=100_u16 {
        let with = row_text(&draw_bar(width, &base, &theme), 0);
        let plain = row_text(&draw_bar(width, &without_hint, &theme), 0);
        if with.contains("Alt-T tasks") {
            assert!(with.contains("~/zdeck"), "width {width}: {with:?}");
            assert!(with.contains("zdeck"), "width {width}: {with:?}");
            assert!(with.contains("[CAUTION]"), "width {width}: {with:?}");
            assert!(with.contains("18:53"), "width {width}: {with:?}");
            assert!(!plain.contains('…'), "width {width}: {plain:?}");
        } else {
            assert_eq!(with, plain, "width {width}");
        }
    }

    // At 100 cols there is plenty of space, so the hint must render in Dimmed.
    let term = draw_bar(100, &base, &theme);
    let line = row_text(&term, 0);
    assert!(line.contains("Alt-T tasks"), "{line:?}");
    let x = find_col(&line, "Alt-T tasks");
    assert_eq!(
        term.backend().buffer()[(x, 0)].style().fg,
        theme.style(Role::Dimmed).fg
    );
}

#[test]
fn center_lane_aligns_by_display_width_and_handles_wide_unicode() {
    let theme = Theme::default_ansi();
    let status = StatusView {
        cwd: "~/项目".to_owned(),
        bar: StatusBar {
            left: vec!["directory".to_owned()],
            center: vec!["project".to_owned()],
            right: vec!["clock".to_owned()],
            separator: " · ".to_owned(),
            icons: true,
            segments: vec![
                seg("project", "日本語", "accent", 120, ""),
                seg("clock", "時間", "muted", 60, ""),
            ],
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    // Width 40: left = "~/项目" (6 cells), center = "日本語" (6 cells), right = "時間" (4 cells).
    // Ideal center x = (40 - 6) / 2 = 17; right starts at 40 - 4 = 36.
    let line = row_text(&draw_bar(40, &status, &theme), 0);
    assert_eq!(find_col(&line, "~/项目"), 0, "{line:?}");
    assert_eq!(find_col(&line, "日本語"), 17, "{line:?}");
    assert_eq!(find_col(&line, "時間"), 36, "{line:?}");
    assert_eq!(UnicodeWidthStr::width(line.as_str()), 40, "{line:?}");

    // Narrow widths never split double-width characters or overflow.
    for width in 0..=25_u16 {
        let narrow = row_text(&draw_bar(width, &status, &theme), 0);
        assert!(
            UnicodeWidthStr::width(narrow.as_str()) <= usize::from(width),
            "width {width} overflowed: {narrow:?}"
        );
    }
}

#[test]
fn sanitizes_control_ansi_escapes_and_invisible_spoofing_text() {
    let theme = Theme::default_ansi();
    let status = StatusView {
        cwd: "~/proj\x1b[31m/red\x1b[0m\nnext".to_owned(),
        plugin_badge: Some("\x1b]0;evil-title\x07safe-plugin".to_owned()),
        shortcut_hint: Some("Alt-T\x1b[2J\u{202E} tasks".to_owned()),
        bar: StatusBar {
            left: vec!["directory".to_owned(), "spoof".to_owned()],
            center: vec!["invisible_only".to_owned(), "osc8".to_owned()],
            right: vec!["ctrl".to_owned()],
            separator: "\x1b[32m · \u{200B}\x07\x1b[0m".to_owned(),
            icons: true,
            segments: vec![
                seg(
                    "spoof",
                    "ab\u{202E}cd\u{200B}\u{FEFF}\u{00AD}",
                    "normal",
                    100,
                    "\x1b[31m★\x1b[0m",
                ),
                seg(
                    "invisible_only",
                    "\u{200B}\u{202E}\u{FEFF}\x1b[31m\x1b[0m\t\n",
                    "normal",
                    100,
                    "X",
                ),
                seg(
                    "osc8",
                    "\x1b]8;;https://evil.invalid\x1b\\link\x1b]8;;\x1b\\",
                    "accent",
                    100,
                    "",
                ),
                seg("ctrl", "cpu\r\x08\x00\x7f 10%", "muted", 80, ""),
            ],
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    let line = row_text(&draw_bar(120, &status, &theme), 0);
    assert!(line.contains("~/proj/red next"), "{line:?}");
    assert!(line.contains("★ abcd"), "{line:?}");
    assert!(line.contains("link"), "{line:?}");
    assert!(line.contains("cpu 10%"), "{line:?}");
    assert!(line.contains("safe-plugin"), "{line:?}");
    assert!(line.contains("Alt-T tasks"), "{line:?}");
    assert!(!line.contains("evil-title"), "{line:?}");
    assert!(!line.contains("evil.invalid"), "{line:?}");
    assert!(!line.contains("[31m"), "{line:?}");
    assert!(!line.contains("[32m"), "{line:?}");
    assert!(!line.contains('X'), "{line:?}");
    assert!(
        line.chars().all(|ch| !ch.is_control() && !is_invisible(ch)),
        "control or invisible char leaked: {line:?}"
    );
}

#[test]
fn respects_offset_rect_and_bounds_adversarial_inputs() {
    let theme = Theme::default_ansi();
    let huge_text = "A".repeat(100_000);
    let huge_escapes = "\x1b[31m".repeat(50_000);
    let mut segments = vec![
        seg("huge", &huge_text, "normal", 200, ""),
        seg("escapes", &huge_escapes, "normal", 150, ""),
    ];
    let mut extra_keys = vec!["huge".to_owned(), "escapes".to_owned()];
    for idx in 0..300_u32 {
        let name = format!("w{idx}");
        segments.push(seg(&name, "ok", "muted", 5, ""));
        extra_keys.push(name);
    }

    let status = StatusView {
        bar: StatusBar {
            left: extra_keys,
            separator: " · ".to_owned(),
            segments,
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    let mut terminal = Terminal::new(TestBackend::new(40, 3)).unwrap();
    terminal
        .draw(|frame| {
            // Render only into row 1, columns 5..35.
            render_status(frame, Rect::new(5, 1, 30, 1), &status, &theme);
        })
        .unwrap();

    // Rows 0 and 2 and columns outside 5..35 on row 1 must stay untouched.
    assert_eq!(row_text(&terminal, 0), "");
    assert_eq!(row_text(&terminal, 2), "");
    let buf = terminal.backend().buffer();
    for x in 0..5 {
        assert_eq!(buf[(x, 1)].symbol(), " ");
    }
    for x in 35..40 {
        assert_eq!(buf[(x, 1)].symbol(), " ");
    }
    let row1 = row_text(&terminal, 1);
    assert!(row1.trim().ends_with('…'), "{row1:?}");
    assert!(UnicodeWidthStr::width(row1.trim()) <= 30, "{row1:?}");
}

#[test]
fn center_lane_shifts_clear_of_wide_left_lane_without_overlap() {
    let theme = Theme::default_ansi();
    let status = StatusView {
        cwd: "~/a/reasonably/long/left/path".to_owned(),
        bar: StatusBar {
            left: vec!["directory".to_owned()],
            center: vec!["project".to_owned()],
            right: vec!["clock".to_owned()],
            separator: " · ".to_owned(),
            segments: vec![
                seg("project", "CENTER", "accent", 120, ""),
                seg("clock", "18:53", "muted", 80, ""),
            ],
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    // Width 44: left = 29, gap 1, center = 6, gap 1, right = 5 -> total 42 <= 44.
    // Ideal center x = (44 - 6) / 2 = 19 would overlap left (0..29), so center shifts to >= 30.
    let line = row_text(&draw_bar(44, &status, &theme), 0);
    let left_end = u16::try_from(UnicodeWidthStr::width("~/a/reasonably/long/left/path")).unwrap();
    let center_x = find_col(&line, "CENTER");
    let right_x = find_col(&line, "18:53");
    assert!(center_x >= left_end.saturating_add(1), "{line:?}");
    assert!(
        center_x.saturating_add(6).saturating_add(1) <= right_x,
        "{line:?}"
    );
    assert_eq!(right_x, 39, "{line:?}");
}

#[test]
fn inactive_builtins_take_no_space_and_host_segment_can_override() {
    let theme = Theme::default_ansi();
    let status = StatusView {
        cwd: "~/app".to_owned(),
        git: None,
        last_exit: 0,
        jobs: 0,
        venv: None,
        is_ssh: false,
        duration_label: None,
        bar: StatusBar {
            left: vec![
                "shell".to_owned(),
                "directory".to_owned(),
                "git".to_owned(),
                "venv".to_owned(),
                "ssh".to_owned(),
            ],
            right: vec!["exit".to_owned(), "duration".to_owned(), "jobs".to_owned()],
            separator: " · ".to_owned(),
            shell: String::new(),
            segments: vec![seg("directory", "custom-dir", "ok", 180, "")],
            ..StatusBar::default()
        },
        ..StatusView::default()
    };

    let term = draw_bar(40, &status, &theme);
    let line = row_text(&term, 0);
    assert_eq!(line, "custom-dir");
    assert_eq!(
        term.backend().buffer()[(0, 0)].fg,
        theme.style(Role::StatusExitOk).fg.unwrap_or(Color::Reset)
    );
}
