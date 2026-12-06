//! Renders the settings model with Ratatui.
//!
//! Wide terminals (80 columns or more) get two panes: the settings list on the
//! left and a live preview on the right. Narrow terminals stack the preview
//! under the list when there is room. The whole screen is styled with the
//! highlighted theme, and the preview renders zdeck's real widgets from
//! [`zdeck_tui::preview::sample_view`], so every change shows immediately.
//! Backgrounds are never painted, so translucent terminals keep their look.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph};
use zdeck_core::{DrawerView, Role, Size};
use zdeck_tui::Theme;
use zdeck_tui::icons::Glyph;

use super::model::{AbbrEditor, EditorFocus, Field, Model, Notice, Section};

/// Narrowest terminal that gets the side-by-side layout.
const WIDE_COLS: u16 = 80;
/// Rows of chrome above the body: header, tabs, and a spacer.
const HEADER_ROWS: u16 = 3;
/// Rows of chrome below the body: notice and key bar.
const FOOTER_ROWS: u16 = 2;
/// Pane height in the side-by-side layout, unless the list needs more.
const WIDE_PANE_ROWS: u16 = 18;
/// Smallest preview height worth drawing in the stacked layout.
const MIN_STACKED_PREVIEW: u16 = 7;

/// Everything the view needs besides the model.
#[derive(Debug, Clone, Copy)]
pub struct ViewContext<'a> {
    /// Resolved theme for the highlighted `theme` and `icons` values.
    pub theme: &'a Theme,
    /// Config file shown in the header.
    pub config_path: &'a str,
}

/// Draws the whole settings screen.
pub fn render(frame: &mut Frame<'_>, model: &Model, ctx: ViewContext<'_>) {
    let area = frame.area();
    if area.width < 20 || area.height < HEADER_ROWS.saturating_add(FOOTER_ROWS).saturating_add(3) {
        let text = Paragraph::new("Window too small for zdeck settings");
        frame.render_widget(text, area);
        return;
    }
    let theme = ctx.theme;
    render_header(frame, row(area, 0), model, ctx);
    render_tabs(frame, row(area, 1), model, theme);
    let body = Rect {
        y: area.y.saturating_add(HEADER_ROWS),
        height: area
            .height
            .saturating_sub(HEADER_ROWS.saturating_add(FOOTER_ROWS)),
        ..area
    };
    let (list, preview) = split_body(body, model);
    render_list(frame, list, model, theme);
    if let Some(preview) = preview {
        render_preview(frame, preview, model, theme);
    }
    let footer = area.y.saturating_add(area.height);
    render_notice(frame, row_at(area, footer.saturating_sub(2)), model, theme);
    render_keybar(frame, row_at(area, footer.saturating_sub(1)), model, theme);
}

/// Splits the body into the settings list and an optional preview pane.
fn split_body(body: Rect, model: &Model) -> (Rect, Option<Rect>) {
    let gutter = 1_u16;
    let inner = Rect {
        x: body.x.saturating_add(gutter),
        width: body.width.saturating_sub(gutter.saturating_mul(2)),
        ..body
    };
    if inner.width >= WIDE_COLS.saturating_sub(2) {
        let left = (inner.width.saturating_mul(2) / 5).clamp(38, 52);
        let height = list_height(model).max(WIDE_PANE_ROWS).min(inner.height);
        let inner = Rect { height, ..inner };
        let list = Rect {
            width: left,
            ..inner
        };
        let preview = Rect {
            x: inner.x.saturating_add(left).saturating_add(1),
            width: inner.width.saturating_sub(left.saturating_add(1)),
            ..inner
        };
        return (list, Some(preview));
    }
    let wanted = list_height(model).min(inner.height);
    let rest = inner.height.saturating_sub(wanted);
    if rest < MIN_STACKED_PREVIEW {
        return (inner, None);
    }
    let list = Rect {
        height: wanted,
        ..inner
    };
    let preview = Rect {
        y: inner.y.saturating_add(wanted),
        height: rest,
        ..inner
    };
    (list, Some(preview))
}

/// Rows the settings list needs, borders included.
fn list_height(model: &Model) -> u16 {
    let rows = match model.section() {
        Section::Abbreviations => model
            .values()
            .abbrs
            .len()
            .saturating_add(1)
            .saturating_add(4),
        section => section.fields().len().saturating_mul(3),
    };
    u16::try_from(rows.saturating_add(2)).unwrap_or(u16::MAX)
}

fn render_header(frame: &mut Frame<'_>, area: Rect, model: &Model, ctx: ViewContext<'_>) {
    let theme = ctx.theme;
    let mut left = vec![
        Span::raw(" "),
        Span::styled(
            format!("{} zdeck settings", theme.glyph(Glyph::Theme)),
            style(theme, Role::PromptSymbol).add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            ctx.config_path.to_owned(),
            style(theme, Role::MenuDescription),
        ),
    ];
    let right = if model.dirty() {
        Span::styled(
            format!("{} unsaved changes ", theme.glyph(Glyph::Marked)),
            style(theme, Role::StatusGitDirty),
        )
    } else {
        Span::styled(
            format!("{} saved ", theme.glyph(Glyph::Check)),
            style(theme, Role::StatusGitClean),
        )
    };
    pad_between(&mut left, &right, area.width);
    left.push(right);
    frame.render_widget(Paragraph::new(Line::from(left)), area);
}

fn render_tabs(frame: &mut Frame<'_>, area: Rect, model: &Model, theme: &Theme) {
    let mut spans = vec![Span::raw(" ")];
    for (index, section) in (1_u8..).zip(Section::ALL) {
        let active = section == model.section();
        let (bar, label) = if active {
            (
                Span::styled(
                    theme.glyph(Glyph::SelectionBar),
                    style(theme, Role::SelectionAccent),
                ),
                Span::styled(
                    format!("{index} {}", section.title()),
                    style(theme, Role::SelectionAccent)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                ),
            )
        } else {
            (
                Span::raw(" "),
                Span::styled(
                    format!("{index} {}", section.title()),
                    style(theme, Role::MenuDescription),
                ),
            )
        };
        spans.extend([bar, label, Span::raw("    ")]);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Draws the bordered settings list for the active tab.
fn render_list(frame: &mut Frame<'_>, area: Rect, model: &Model, theme: &Theme) {
    let block = pane(theme, model.section().title());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let lines = match model.section() {
        Section::Abbreviations => abbr_lines(model, theme, inner.width),
        section => field_lines(model, section, theme, inner.width),
    };
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Two lines per field (label and value, then a description) plus a spacer.
fn field_lines(model: &Model, section: Section, theme: &Theme, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (index, field) in section.fields().iter().copied().enumerate() {
        let selected = index == model.row();
        let bar = if selected {
            Span::styled(
                theme.glyph(Glyph::SelectionBar),
                style(theme, Role::SelectionAccent),
            )
        } else {
            Span::raw(" ")
        };
        let label_style = if selected {
            style(theme, Role::Default).add_modifier(Modifier::BOLD)
        } else {
            style(theme, Role::MenuItem)
        };
        let mut row = vec![
            bar,
            Span::raw(" "),
            Span::styled(field.label(), label_style),
        ];
        let value = value_spans(model, field, selected, theme);
        let value_width: usize = value.iter().map(Span::width).sum();
        let used: usize = row.iter().map(Span::width).sum();
        let gap =
            usize::from(width).saturating_sub(used.saturating_add(value_width).saturating_add(1));
        row.push(Span::raw(" ".repeat(gap.max(1))));
        row.extend(value);
        lines.push(Line::from(row));
        lines.push(Line::from(vec![
            Span::raw("   "),
            Span::styled(
                ellipsize(
                    &model.description(field),
                    usize::from(width).saturating_sub(4),
                ),
                style(theme, Role::MenuDescription),
            ),
        ]));
        lines.push(Line::default());
    }
    lines
}

/// The value column: `‹ value ›` with arrows when selected. Toggles get an
/// on/off dot, and the theme gets its light/dark tag.
fn value_spans(model: &Model, field: Field, selected: bool, theme: &Theme) -> Vec<Span<'static>> {
    let arrow = |text: &'static str| {
        if selected {
            Span::styled(text, style(theme, Role::SelectionAccent))
        } else {
            Span::raw(" ".repeat(text.chars().count()))
        }
    };
    let mut spans = vec![arrow("‹ ")];
    if field.is_toggle() {
        let on = match field {
            Field::Icons => model.values().icons,
            _ => model.values().show_info_panel,
        };
        let (glyph, role) = if on {
            (Glyph::Marked, Role::StatusExitOk)
        } else {
            (Glyph::Unmarked, Role::Dimmed)
        };
        spans.push(Span::styled(
            format!("{} ", theme.glyph(glyph)),
            style(theme, role),
        ));
    }
    spans.push(Span::styled(
        model.value_label(field),
        style(theme, Role::Default).add_modifier(Modifier::BOLD),
    ));
    if field == Field::Theme
        && let Some(choice) = model.current_theme()
    {
        spans.push(Span::styled(
            format!("  {}", choice.tag.label()),
            style(theme, Role::MenuTagMuted),
        ));
    }
    spans.push(arrow(" ›"));
    spans
}

/// Shortens `text` to at most `max` characters, ending with `…` when cut.
fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Abbreviation rows, the "add" row, and the inline editor when open.
fn abbr_lines(model: &Model, theme: &Theme, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let abbrs = &model.values().abbrs;
    let name_width = abbrs
        .keys()
        .map(|name| name.chars().count())
        .max()
        .unwrap_or(0);
    for (index, (name, expansion)) in abbrs.iter().enumerate() {
        let selected = index == model.row() && model.editor().is_none();
        lines.push(Line::from(vec![
            selection_bar(selected, theme),
            Span::raw(" "),
            Span::styled(
                format!("{name:<name_width$}"),
                style(theme, Role::SyntaxCommand).add_modifier(Modifier::BOLD),
            ),
            Span::styled("  →  ", style(theme, Role::MenuDescription)),
            Span::styled(expansion.clone(), style(theme, Role::SyntaxString)),
        ]));
    }
    let add_selected = model.row() >= abbrs.len() && model.editor().is_none();
    lines.push(Line::from(vec![
        selection_bar(add_selected, theme),
        Span::raw(" "),
        Span::styled("+ Add abbreviation", style(theme, Role::SelectionAccent)),
    ]));
    lines.push(Line::default());
    match model.editor() {
        Some(editor) => lines.extend(editor_lines(editor, theme, width)),
        None if abbrs.is_empty() => lines.push(Line::from(Span::styled(
            "  Type a short word, press Space, and zdeck expands it.",
            style(theme, Role::MenuDescription),
        ))),
        None => lines.push(Line::from(Span::styled(
            "  Expanded when you press Space after the word.",
            style(theme, Role::MenuDescription),
        ))),
    }
    lines
}

/// The two inputs of the abbreviation editor.
fn editor_lines(editor: &AbbrEditor, theme: &Theme, width: u16) -> Vec<Line<'static>> {
    let title = if editor.original.is_some() {
        "Edit abbreviation"
    } else {
        "New abbreviation"
    };
    let input = |label: &'static str, value: &str, focused: bool| {
        let value_style = if focused {
            style(theme, Role::Default).add_modifier(Modifier::UNDERLINED)
        } else {
            style(theme, Role::MenuItem)
        };
        let cursor = if focused { "▏" } else { " " };
        let max = usize::from(width).saturating_sub(16);
        let shown: String = value
            .chars()
            .rev()
            .take(max)
            .collect::<Vec<char>>()
            .into_iter()
            .rev()
            .collect();
        Line::from(vec![
            selection_bar(focused, theme),
            Span::styled(format!(" {label:<12}"), style(theme, Role::MenuDescription)),
            Span::styled(shown, value_style),
            Span::styled(cursor, style(theme, Role::SelectionAccent)),
        ])
    };
    vec![
        Line::from(Span::styled(
            format!("  {title}"),
            style(theme, Role::InfoTitle).add_modifier(Modifier::BOLD),
        )),
        input("Word", &editor.name, editor.focus == EditorFocus::Name),
        input(
            "Expands to",
            &editor.expansion,
            editor.focus == EditorFocus::Expansion,
        ),
    ]
}

/// Narrowest drawer that shows the info panel beside the menu (matches zdeck-tui).
const SIDE_BY_SIDE_MIN_WIDTH: u16 = 60;
/// Rows the stacked info panel needs to be worth drawing.
const STACKED_INFO_ROWS: u16 = 5;

/// Draws the live preview pane: zdeck's real widgets plus palette swatches.
///
/// When the pane is too narrow for the info panel beside the menu, the panel is
/// drawn below it instead, so toggling it always shows.
fn render_preview(frame: &mut Frame<'_>, area: Rect, model: &Model, theme: &Theme) {
    let block = pane(theme, &format!("Live preview · {}", model.values().theme));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 10 || inner.height < 3 {
        return;
    }
    let swatch_rows = if inner.height > 8 { 2 } else { 0 };
    let room = Rect {
        x: inner.x.saturating_add(1),
        width: inner.width.saturating_sub(2),
        height: inner.height.saturating_sub(swatch_rows),
        ..inner
    };
    let values = model.values();
    let mut view = zdeck_tui::preview::sample_view(Size::new(room.width, room.height));
    let mut stacked_info = None;
    if let DrawerView::Completion { menu, info } = &mut view.drawer {
        menu.rows.truncate(usize::from(values.max_menu_rows));
        if !values.show_info_panel {
            *info = None;
        } else if room.width < SIDE_BY_SIDE_MIN_WIDTH {
            stacked_info = info.take();
        }
    }
    let deck_area = Rect {
        height: view.desired_height.min(room.height),
        ..room
    };
    zdeck_tui::widgets::render_deck(frame, deck_area, &view, theme);
    let below = room.height.saturating_sub(deck_area.height);
    if let Some(info) = stacked_info
        && below >= STACKED_INFO_ROWS
    {
        let info_area = Rect {
            y: deck_area.y.saturating_add(deck_area.height),
            height: below.min(STACKED_INFO_ROWS.saturating_add(2)),
            ..room
        };
        zdeck_tui::widgets::render_info(frame, info_area, &info, theme);
    }
    if swatch_rows > 0 {
        let swatches = Rect {
            y: inner.y.saturating_add(inner.height.saturating_sub(1)),
            height: 1,
            ..room
        };
        frame.render_widget(Paragraph::new(swatch_line(theme)), swatches);
    }
}

/// One `██` block per palette hue, then the light/dark tag.
fn swatch_line(theme: &Theme) -> Line<'static> {
    let colors = theme.palette().map_or(
        [
            Color::Cyan,
            Color::Red,
            Color::Green,
            Color::Yellow,
            Color::Blue,
            Color::Magenta,
        ],
        |palette| {
            [
                palette.accent,
                palette.red,
                palette.green,
                palette.yellow,
                palette.blue,
                palette.magenta,
            ]
        },
    );
    let mut spans: Vec<Span<'static>> = Vec::new();
    if theme.is_no_color() {
        spans.push(Span::styled(
            "NO_COLOR is set",
            style(theme, Role::MenuDescription),
        ));
        return Line::from(spans);
    }
    for color in colors {
        spans.push(Span::styled("██", Style::new().fg(color)));
        spans.push(Span::raw(" "));
    }
    let tag = if theme.is_light() { " light" } else { " dark" };
    spans.push(Span::styled(tag, style(theme, Role::MenuTagMuted)));
    if theme.is_ansi256() {
        spans.push(Span::styled(
            " · 256 colors",
            style(theme, Role::MenuDescription),
        ));
    }
    Line::from(spans)
}

fn render_notice(frame: &mut Frame<'_>, area: Rect, model: &Model, theme: &Theme) {
    let line = match model.notice() {
        Some(Notice::Saved(path)) => Line::from(Span::styled(
            format!(" {} Saved to {path}", theme.glyph(Glyph::Check)),
            style(theme, Role::StatusExitOk),
        )),
        Some(Notice::Warning(text)) => Line::from(Span::styled(
            format!(" {} {text}", theme.glyph(Glyph::Cross)),
            style(theme, Role::StatusExitError),
        )),
        Some(Notice::Info(text)) => Line::from(Span::styled(
            format!(" {} {text}", theme.glyph(Glyph::Info)),
            style(theme, Role::MenuDescription),
        )),
        None => Line::default(),
    };
    frame.render_widget(Paragraph::new(line), area);
}

fn render_keybar(frame: &mut Frame<'_>, area: Rect, model: &Model, theme: &Theme) {
    let keys: &[(&str, &str)] = if model.editor().is_some() {
        &[
            ("Tab", "Switch field"),
            ("Enter", "Confirm"),
            ("Esc", "Cancel"),
        ]
    } else if model.section() == Section::Abbreviations {
        &[
            ("↑↓", "Navigate"),
            ("a", "Add"),
            ("Enter", "Edit"),
            ("d", "Delete"),
            ("Tab", "Section"),
            ("s", "Save"),
            ("Esc", "Quit"),
        ]
    } else {
        &[
            ("↑↓", "Navigate"),
            ("←→", "Change"),
            ("Tab", "Section"),
            ("s", "Save"),
            ("Esc", "Quit"),
        ]
    };
    let mut spans = vec![Span::raw(" ")];
    for (index, (key, action)) in keys.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" · ", style(theme, Role::Dimmed)));
        }
        spans.push(Span::styled(
            *key,
            style(theme, Role::SelectionAccent).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(
            format!(" {action}"),
            style(theme, Role::MenuDescription),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// A rounded pane with a title, in the theme's border color.
fn pane(theme: &Theme, title: &str) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(theme, Role::MenuBorder))
        .title(Span::styled(
            format!(" {title} "),
            style(theme, Role::InfoTitle).add_modifier(Modifier::BOLD),
        ))
}

/// The `▎` accent beside a highlighted row, or a blank cell.
fn selection_bar(selected: bool, theme: &Theme) -> Span<'static> {
    if selected {
        Span::styled(
            theme.glyph(Glyph::SelectionBar),
            style(theme, Role::SelectionAccent),
        )
    } else {
        Span::raw(" ")
    }
}

/// The theme's style for `role` with any background removed, so the terminal's
/// own (possibly translucent) background always shows through.
fn style(theme: &Theme, role: Role) -> Style {
    Style {
        bg: None,
        ..theme.style(role)
    }
}

/// Pads `left` so `right` ends at the last column of a `width`-wide row.
fn pad_between(left: &mut Vec<Span<'static>>, right: &Span<'static>, width: u16) {
    let used: usize = left
        .iter()
        .map(Span::width)
        .sum::<usize>()
        .saturating_add(right.width());
    let gap = usize::from(width).saturating_sub(used);
    left.push(Span::raw(" ".repeat(gap)));
}

/// The one-row strip at `offset` rows below the top of `area`.
const fn row(area: Rect, offset: u16) -> Rect {
    row_at(area, area.y.saturating_add(offset))
}

/// The one-row strip at absolute row `y`, as wide as `area`.
const fn row_at(area: Rect, y: u16) -> Rect {
    Rect {
        x: area.x,
        y,
        width: area.width,
        height: 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FileConfig;
    use crate::settings::model::ThemeChoice;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use zdeck_core::{Key, KeyCode};

    fn screen(model: &Model, cols: u16, rows: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).expect("terminal");
        let theme = Theme::preset("tokyo-night").expect("preset");
        terminal
            .draw(|frame| {
                render(
                    frame,
                    model,
                    ViewContext {
                        theme: &theme,
                        config_path: "~/.config/zdeck/config.toml",
                    },
                );
            })
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        let mut text = String::new();
        for y in 0..rows {
            for x in 0..cols {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    fn model() -> Model {
        let config = FileConfig::from_toml("[abbr]\ngs = \"git status -sb\"\n").expect("config");
        Model::new(&config, ThemeChoice::catalog(false))
    }

    #[test]
    fn wide_layout_shows_settings_and_the_live_preview_side_by_side() {
        let text = screen(&model(), 110, 30);
        for needle in [
            "zdeck settings",
            "Appearance",
            "Behavior",
            "Abbreviations",
            "Theme",
            "Icons",
            "Live preview · auto",
            "git commit",
            "--signoff",
            "Navigate",
            "Esc Quit",
        ] {
            assert!(text.contains(needle), "missing {needle}:\n{text}");
        }
        let theme_row = text
            .lines()
            .find(|line| line.contains("Theme"))
            .expect("row");
        assert!(
            theme_row.contains("Live preview") || text.contains("‹ auto"),
            "{text}"
        );
    }

    #[test]
    fn narrow_layout_stacks_or_drops_the_preview() {
        let text = screen(&model(), 60, 40);
        assert!(text.contains("Theme"), "{text}");
        assert!(text.contains("Live preview"), "{text}");
        let small = screen(&model(), 60, 14);
        assert!(small.contains("Theme"), "{small}");
    }

    #[test]
    fn abbreviation_tab_lists_entries_and_the_editor() {
        let mut model = model();
        model.handle_key(Key::char('3'));
        let text = screen(&model, 100, 24);
        assert!(text.contains("gs"), "{text}");
        assert!(text.contains("git status -sb"), "{text}");
        assert!(text.contains("+ Add abbreviation"), "{text}");
        model.handle_key(Key::char('a'));
        model.handle_key(Key::plain(KeyCode::Char('g')));
        let text = screen(&model, 100, 24);
        assert!(text.contains("New abbreviation"), "{text}");
        assert!(text.contains("Switch field"), "{text}");
    }

    #[test]
    fn behavior_tab_shows_the_shell_selector() {
        let mut model = model();
        model.handle_key(Key::char('2'));
        let text = screen(&model, 110, 30);
        assert!(text.contains("Shell"), "{text}");
        assert!(text.contains("zsh"), "{text}");
        assert!(text.contains("Shell wrapped by zdeck"), "{text}");
    }

    #[test]
    fn tiny_windows_get_a_message_instead_of_a_panic() {
        let text = screen(&model(), 18, 4);
        assert!(text.contains("Window"), "{text}");
    }
}
