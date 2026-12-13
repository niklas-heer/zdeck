//! Renders the tour with Ratatui.
//!
//! The screen has four parts: a header with lesson progress, a "What to do"
//! card naming the key to press, a simulated session that looks like zdeck
//! (prompt, canned output, and pickers filled with sample data), and a footer
//! with feedback and the tour keys. Backgrounds are never painted, so
//! translucent terminals keep their look.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use zdeck_core::Role;
use zdeck_core::proto::OutputTokenKind;
use zdeck_core::tour::{
    self, FAILED_FILTER, Lesson, NoticeKind, SAMPLE_CWD, SAMPLE_FAILURE, SAMPLE_HISTORY,
    SAMPLE_TASKS, Stage, Tour,
};
use zdeck_tui::Theme;
use zdeck_tui::icons::Glyph;

/// Smallest window the tour draws into.
pub const MIN_COLS: u16 = 44;
/// Smallest window height the tour draws into.
pub const MIN_ROWS: u16 = 20;
/// Rows above the instruction card: header, lesson strip, spacer.
const HEADER_ROWS: u16 = 3;
/// Rows below the session: notice and key bar.
const FOOTER_ROWS: u16 = 2;
/// Fewest rows the simulated session keeps, borders included.
const MIN_SESSION_ROWS: u16 = 10;

/// Draws the whole tour screen.
pub fn render(frame: &mut Frame<'_>, tour: &Tour, theme: &Theme) {
    let area = frame.area();
    if area.width < MIN_COLS || area.height < MIN_ROWS {
        let text = Paragraph::new(vec![
            Line::from("The zdeck tour needs a larger window."),
            Line::from(format!(
                "Make it at least {MIN_COLS}x{MIN_ROWS}, or press q to quit."
            )),
        ])
        .wrap(Wrap { trim: true });
        frame.render_widget(text, area);
        return;
    }
    let inner = Rect {
        x: area.x.saturating_add(1),
        width: area.width.saturating_sub(2),
        ..area
    };
    render_header(frame, row(inner, 0), tour, theme);
    render_lessons(frame, row(inner, 1), tour, theme);
    let text = instruction(tour);
    let spare = inner
        .height
        .saturating_sub(HEADER_ROWS + FOOTER_ROWS + MIN_SESSION_ROWS);
    let card = Rect {
        y: inner.y.saturating_add(HEADER_ROWS),
        height: card_rows(&text, inner.width).min(spare),
        ..inner
    };
    render_card(frame, card, &text, tour, theme);
    let bottom = inner.y.saturating_add(inner.height);
    let session_top = card.y.saturating_add(card.height);
    let session = Rect {
        y: session_top,
        height: bottom.saturating_sub(session_top.saturating_add(FOOTER_ROWS)),
        ..inner
    };
    render_session(frame, session, tour, theme);
    render_notice(frame, row_at(inner, bottom.saturating_sub(2)), tour, theme);
    render_keybar(frame, row_at(inner, bottom.saturating_sub(1)), tour, theme);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, tour: &Tour, theme: &Theme) {
    let mut left = vec![Span::styled(
        format!("{}zdeck tour", theme.glyph(Glyph::Prompt)),
        style(theme, Role::PromptSymbol).add_modifier(Modifier::BOLD),
    )];
    if let Some(lesson) = tour.stage().lesson() {
        left.push(Span::raw("  "));
        left.push(Span::styled(
            if area.width >= 60 {
                format!(
                    "Lesson {} of {}: {}",
                    lesson.number(),
                    Lesson::ALL.len(),
                    lesson.title()
                )
            } else {
                format!(
                    "{}/{} {}",
                    lesson.number(),
                    Lesson::ALL.len(),
                    lesson.title()
                )
            },
            style(theme, Role::InfoTitle),
        ));
    }
    let (step, total) = tour.progress();
    let right = Span::styled(
        if area.width >= 60 {
            format!("step {step}/{total}")
        } else {
            String::new()
        },
        style(theme, Role::MenuDescription),
    );
    pad_between(&mut left, &right, area.width);
    left.push(right);
    frame.render_widget(Paragraph::new(Line::from(left)), area);
}

fn render_lessons(frame: &mut Frame<'_>, area: Rect, tour: &Tour, theme: &Theme) {
    let current = tour.stage().lesson();
    let practiced = tour.practiced();
    let mut spans = Vec::new();
    for lesson in Lesson::ALL {
        let done = practiced.contains(&lesson);
        let marker = if done { theme.glyph(Glyph::Check) } else { " " };
        let role = if Some(lesson) == current {
            Role::SelectionAccent
        } else if done {
            Role::StatusExitOk
        } else {
            Role::Dimmed
        };
        let mut chip = style(theme, role);
        if Some(lesson) == current {
            chip = chip.add_modifier(Modifier::BOLD);
        }
        spans.push(Span::styled(
            format!("{marker}{} {}", lesson.number(), short_title(lesson)),
            chip,
        ));
        spans.push(Span::raw(if area.width >= 60 { "   " } else { " " }));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

const fn short_title(lesson: Lesson) -> &'static str {
    match lesson {
        Lesson::Tasks => "Tasks",
        Lesson::Failure => "Failures",
        Lesson::History => "History",
        Lesson::Info => "Examples",
    }
}

/// Card height for `text` at `width`: borders, the key line, a spacer, and
/// the wrapped text (estimated by characters, with one row of slack).
fn card_rows(text: &str, width: u16) -> u16 {
    let usable = usize::from(width.saturating_sub(2)).max(1);
    let wrapped = text.chars().count().div_ceil(usable).saturating_add(1);
    u16::try_from(wrapped.saturating_add(4)).unwrap_or(u16::MAX)
}

fn render_card(frame: &mut Frame<'_>, area: Rect, text: &str, tour: &Tour, theme: &Theme) {
    // The key comes first so it stays visible when the card is cut short.
    let verb = if tour.stage() == Stage::FilterFailed {
        "Type "
    } else {
        "Press "
    };
    let mut press = vec![Span::styled(verb, style(theme, Role::Dimmed))];
    press.extend(key_chips(tour.stage().expected_keys(), theme));
    let lines = vec![
        Line::from(press),
        Line::default(),
        Line::styled(text.to_owned(), style(theme, Role::InfoBody)),
    ];
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(theme, Role::MenuBorder))
        .title(Span::styled(" What to do ", style(theme, Role::MenuHeader)));
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(block),
        area,
    );
}

/// Styles `Alt-T or F3`-like text so the keys stand out from the joiners.
fn key_chips(keys: &str, theme: &Theme) -> Vec<Span<'static>> {
    let key_style = style(theme, Role::SelectionAccent).add_modifier(Modifier::BOLD);
    let joiner = style(theme, Role::Dimmed);
    let mut spans = Vec::new();
    for (index, word) in keys.split(' ').enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
        }
        let is_joiner = matches!(word, "or" | "then" | "type");
        let word = word.trim_end_matches(',');
        if is_joiner {
            spans.push(Span::styled(word.to_owned(), joiner));
        } else {
            spans.push(Span::styled(word.to_owned(), key_style));
            if keys.contains(&format!("{word},")) {
                spans.push(Span::styled(",", joiner));
            }
        }
    }
    spans
}

/// What the current step asks for.
fn instruction(tour: &Tour) -> String {
    let text: &str = match tour.stage() {
        Stage::Welcome => {
            "Learn four zdeck habits in about two minutes. Each step waits for the real key on \
             sample data. Nothing runs and no files change."
        }
        Stage::OpenTasks => {
            "You are in a project and want to run its tests, but you forgot the task name. \
             Open the task picker."
        }
        Stage::StageTask => {
            "Type to filter tasks. Enter puts the selected command at your prompt without running it."
        }
        Stage::ReviewTask => {
            "The command waits at your prompt so you can review or edit it. Press Enter to \
             run it. Here the run is simulated."
        }
        Stage::OpenOutput => {
            "The tests failed. zdeck kept the output of the last command. Open the output \
             picker (Ctrl-O works too, which helps on macOS)."
        }
        Stage::PrepareEdit => {
            "The picker lists paths, source locations, commit IDs and URLs from the output. \
             The first location is focused. Prepare an editor command for it."
        }
        Stage::ReviewEdit => {
            if tour.prompt().is_empty() {
                return "No supported editor was found on PATH. Set $VISUAL or $EDITOR (or \
                        install nvim, vim, nano, or hx), then press Enter to continue."
                    .to_owned();
            }
            if tour.prompt().starts_with("git ") {
                return format!(
                    "zdeck built `{}`. Review it, then press Enter to inspect the commit. \
                     Here nothing runs.",
                    tour.prompt()
                );
            }
            return format!(
                "zdeck built `{}` for your detected editor. Review it, then press Enter to open \
                 the file. Here nothing opens.",
                tour.prompt()
            );
        }
        Stage::OpenHistory => "Later you want to find what broke today. Open history search.",
        Stage::FilterFailed => {
            return format!(
                "Type {FAILED_FILTER} to keep only commands that exited with an error. Add \
                 words to narrow it, like `{FAILED_FILTER} docker`."
            );
        }
        Stage::ReviewHistory => {
            "The failed command is back at your prompt, ready to fix and run again."
        }
        Stage::ShowInfo => "You typed `tar` but forgot its flags. Show the info panel.",
        Stage::ReadInfo => {
            "The panel explains the command, subcommand or flag under the cursor and shows \
             examples. F1 hides it again."
        }
        Stage::Finish => {
            return format!(
                "That's the tour. You practiced {} of {} lessons. Start zdeck and try these keys \
                 in a real project, or press r to start over.",
                tour.practiced().len(),
                Lesson::ALL.len()
            );
        }
    };
    text.to_owned()
}

fn render_session(frame: &mut Frame<'_>, area: Rect, tour: &Tour, theme: &Theme) {
    let title = match tour.stage() {
        Stage::Welcome | Stage::Finish => " Cheat sheet ",
        _ => " Sample session: nothing really runs ",
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(style(theme, Role::MenuBorder))
        .title(Span::styled(title, style(theme, Role::Dimmed)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if matches!(tour.stage(), Stage::Welcome | Stage::Finish) {
        let lines = cheat_sheet(tour, theme);
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }
    let mut lines = transcript(tour, theme);
    lines.push(prompt_line(tour, theme));
    let picker = picker(tour, theme);
    let picker_rows = picker.as_ref().map_or(0, |(_, rows)| {
        u16::try_from(rows.len())
            .unwrap_or(u16::MAX)
            .saturating_add(2)
    });
    // Keep the prompt visible: shrink the picker first, then scroll old output away.
    let picker_rows = picker_rows.min(inner.height.saturating_sub(1));
    let text_rows = inner.height.saturating_sub(picker_rows);
    let skip = lines.len().saturating_sub(usize::from(text_rows));
    let shown = u16::try_from(lines.len().saturating_sub(skip)).unwrap_or(text_rows);
    let text_area = Rect {
        height: shown.min(text_rows),
        ..inner
    };
    frame.render_widget(
        Paragraph::new(lines.into_iter().skip(skip).collect::<Vec<_>>()),
        text_area,
    );
    if let Some((title, rows)) = picker {
        let picker_area = Rect {
            y: text_area.y.saturating_add(text_area.height),
            height: picker_rows,
            ..inner
        };
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(style(theme, Role::MenuBorder))
            .title(Span::styled(title, style(theme, Role::MenuHeader)));
        let visible = usize::from(picker_rows.saturating_sub(2));
        let mut rows = rows;
        if tour.stage() == Stage::FilterFailed && rows.len() > visible {
            let skip = tour.selected().saturating_add(2).saturating_sub(visible);
            rows.drain(1..skip.saturating_add(1).min(rows.len()));
        }
        frame.render_widget(Paragraph::new(rows).block(block), picker_area);
    }
}

fn prompt_prefix(theme: &Theme, failed: bool) -> Vec<Span<'static>> {
    let symbol = if failed {
        Role::PromptSymbolError
    } else {
        Role::PromptSymbol
    };
    vec![
        Span::styled(SAMPLE_CWD, style(theme, Role::StatusCwd)),
        Span::raw(" "),
        Span::styled(theme.glyph(Glyph::Prompt), style(theme, symbol)),
    ]
}

fn transcript(tour: &Tour, theme: &Theme) -> Vec<Line<'static>> {
    let Some(ran) = tour.ran() else {
        return Vec::new();
    };
    let mut first = prompt_prefix(theme, false);
    first.push(Span::styled(ran, style(theme, Role::SyntaxCommand)));
    let mut lines = vec![Line::from(first)];
    for text in SAMPLE_FAILURE.lines() {
        let role = if text.contains("FAILED") || text.starts_with("error") {
            Role::StatusExitError
        } else {
            Role::Default
        };
        lines.push(Line::styled(text.to_owned(), style(theme, role)));
    }
    lines
}

fn prompt_line(tour: &Tour, theme: &Theme) -> Line<'static> {
    let failed = matches!(tour.stage(), Stage::OpenOutput | Stage::PrepareEdit);
    let mut spans = prompt_prefix(theme, failed);
    let prompt = tour.prompt();
    if let Some((command, rest)) = prompt.split_once(' ') {
        spans.push(Span::styled(
            command.to_owned(),
            style(theme, Role::SyntaxCommand),
        ));
        spans.push(Span::styled(
            format!(" {rest}"),
            style(theme, Role::Default),
        ));
    } else if !prompt.is_empty() {
        spans.push(Span::styled(
            prompt.to_owned(),
            style(theme, Role::SyntaxCommand),
        ));
    }
    if !tour.stage().overlay_open() {
        spans.push(cursor(theme));
    }
    Line::from(spans)
}

fn cursor(theme: &Theme) -> Span<'static> {
    Span::styled(
        " ",
        style(theme, Role::Default).add_modifier(Modifier::REVERSED),
    )
}

/// The open picker or info panel: its title and rows.
fn picker(tour: &Tour, theme: &Theme) -> Option<(String, Vec<Line<'static>>)> {
    match tour.stage() {
        Stage::StageTask => Some((" Project tasks ".to_owned(), task_rows(tour, theme))),
        Stage::PrepareEdit => Some((" Last output ".to_owned(), token_rows(tour, theme))),
        Stage::FilterFailed => Some((" History ".to_owned(), history_rows(tour, theme))),
        Stage::ReadInfo if tour.info_visible() => {
            let (name, summary, examples) = tour::info_sample();
            let mut rows = vec![Line::styled(
                summary.to_owned(),
                style(theme, Role::InfoBody),
            )];
            rows.push(Line::styled("Examples", style(theme, Role::Dimmed)));
            rows.extend(examples.into_iter().map(|example| {
                Line::styled(format!("  {example}"), style(theme, Role::InfoExample))
            }));
            Some((format!(" {name} "), rows))
        }
        _ => None,
    }
}

/// A picker row: selection bar, then `cells`.
fn row_line(selected: bool, cells: Vec<Span<'static>>, theme: &Theme) -> Line<'static> {
    let bar = if selected {
        Span::styled(
            theme.glyph(Glyph::SelectionBar),
            style(theme, Role::SelectionAccent),
        )
    } else {
        Span::raw(" ")
    };
    let mut spans = vec![bar, Span::raw(" ")];
    spans.extend(cells.into_iter().map(|span| {
        if selected {
            Span::styled(
                span.content,
                span.style.patch(style(theme, Role::MenuItemSelected)),
            )
        } else {
            span
        }
    }));
    Line::from(spans)
}

fn task_rows(tour: &Tour, theme: &Theme) -> Vec<Line<'static>> {
    let mut rows = vec![search_line("task", tour.query(), false, theme)];
    let matches = tour.task_matches();
    if matches.is_empty() {
        rows.push(Line::styled(
            "  No matches. Ctrl-U clears the filter.",
            style(theme, Role::Dimmed),
        ));
    }
    for (index, raw) in matches.into_iter().enumerate() {
        let Some(task) = SAMPLE_TASKS.get(raw) else {
            continue;
        };
        rows.push(row_line(
            index == tour.selected(),
            vec![
                Span::styled(
                    format!("{:<16}", task.command),
                    style(theme, Role::MenuItem),
                ),
                Span::styled(
                    format!("{:<6}", task.source),
                    style(theme, Role::MenuTagMuted),
                ),
                Span::styled(task.description, style(theme, Role::MenuDescription)),
            ],
            theme,
        ));
    }
    rows
}

fn token_rows(tour: &Tour, theme: &Theme) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    for (index, token) in tour.tokens().iter().enumerate() {
        rows.push(row_line(
            index == tour.selected(),
            vec![
                Span::styled(
                    format!("{:<9}", kind_label(token.kind)),
                    style(theme, Role::MenuTagMuted),
                ),
                Span::styled(token.value.clone(), style(theme, Role::MenuItem)),
            ],
            theme,
        ));
    }
    let selected_token = tour.tokens().get(tour.selected());
    let preview = selected_token.map(|token| tour.token_command(token));
    let line = match preview {
        Some(Some(command)) => Line::from(vec![
            Span::styled("  Ctrl-E prepares: ", style(theme, Role::Dimmed)),
            Span::styled(command, style(theme, Role::InfoExample)),
        ]),
        _ if !tour.has_editor()
            && selected_token.is_some_and(|token| {
                matches!(
                    token.kind,
                    OutputTokenKind::Location | OutputTokenKind::Path
                )
            }) =>
        {
            Line::styled(
                "  Ctrl-E needs an editor (set $EDITOR or install nvim, vim, nano, or hx)",
                style(theme, Role::RiskCaution),
            )
        }
        _ => Line::styled(
            "  Ctrl-E has no command for this kind of token",
            style(theme, Role::Dimmed),
        ),
    };
    rows.push(line);
    rows
}

const fn kind_label(kind: OutputTokenKind) -> &'static str {
    match kind {
        OutputTokenKind::Path => "path",
        OutputTokenKind::Location => "location",
        OutputTokenKind::Url => "url",
        OutputTokenKind::HexId => "commit",
        OutputTokenKind::Ip => "ip",
        OutputTokenKind::Uuid => "uuid",
    }
}

fn history_rows(tour: &Tour, theme: &Theme) -> Vec<Line<'static>> {
    let mut rows = vec![search_line(
        "history",
        tour.query(),
        tour.failed_filter_active(),
        theme,
    )];
    let matches = tour.history_matches();
    if matches.is_empty() {
        rows.push(Line::styled(
            "  No matches. Backspace widens the search.",
            style(theme, Role::Dimmed),
        ));
    }
    for (row, index) in matches.into_iter().enumerate() {
        let Some(entry) = SAMPLE_HISTORY.get(index) else {
            continue;
        };
        let (glyph, role) = if entry.failed() {
            (Glyph::Cross, Role::StatusExitError)
        } else {
            (Glyph::Check, Role::StatusExitOk)
        };
        rows.push(row_line(
            row == tour.selected(),
            vec![
                Span::styled(theme.glyph(glyph), style(theme, role)),
                Span::raw(" "),
                Span::styled(
                    format!("{:<27}", entry.command),
                    style(theme, Role::MenuItem),
                ),
                Span::styled(
                    format!("{:>4} ", exit_label(entry.exit)),
                    style(theme, role),
                ),
                Span::styled(entry.age, style(theme, Role::MenuDescription)),
            ],
            theme,
        ));
    }
    rows
}

fn exit_label(exit: i32) -> String {
    if exit == 0 {
        String::new()
    } else {
        exit.to_string()
    }
}

fn search_line(label: &str, query: &str, filtered: bool, theme: &Theme) -> Line<'static> {
    let mut spans = vec![
        Span::styled(format!("  {label} "), style(theme, Role::Dimmed)),
        Span::styled(
            format!("{} ", theme.glyph(Glyph::Search)),
            style(theme, Role::OverlayPrompt),
        ),
        Span::styled(query.to_owned(), style(theme, Role::Default)),
        cursor(theme),
    ];
    if filtered {
        spans.push(Span::styled(
            format!("   only failed commands ({FAILED_FILTER})"),
            style(theme, Role::RiskCaution),
        ));
    }
    Line::from(spans)
}

fn cheat_sheet(tour: &Tour, theme: &Theme) -> Vec<Line<'static>> {
    let practiced = tour.practiced();
    let finished = tour.stage() == Stage::Finish;
    let mut lines = Vec::new();
    for lesson in Lesson::ALL {
        let mark = if finished && practiced.contains(&lesson) {
            Span::styled(
                format!("{} ", theme.glyph(Glyph::Check)),
                style(theme, Role::StatusExitOk),
            )
        } else {
            Span::raw("  ")
        };
        lines.push(Line::from(vec![
            mark,
            Span::styled(
                format!("{:<31}", lesson.keys()),
                style(theme, Role::SelectionAccent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(lesson.title(), style(theme, Role::InfoBody)),
        ]));
    }
    lines.push(Line::default());
    if !finished {
        lines.push(Line::styled(
            "Right or PgDn skips a step, Left or PgUp goes back, F5 restarts, q quits.",
            style(theme, Role::Dimmed),
        ));
    }
    lines
}

fn render_notice(frame: &mut Frame<'_>, area: Rect, tour: &Tour, theme: &Theme) {
    let Some(notice) = tour.notice() else {
        return;
    };
    let (glyph, role) = match notice.kind {
        NoticeKind::Success => (Glyph::Check, Role::StatusExitOk),
        NoticeKind::Hint => (Glyph::Info, Role::RiskCaution),
    };
    let line = Line::from(vec![
        Span::styled(format!("{} ", theme.glyph(glyph)), style(theme, role)),
        Span::styled(notice.text.clone(), style(theme, Role::InfoBody)),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn render_keybar(frame: &mut Frame<'_>, area: Rect, tour: &Tour, theme: &Theme) {
    let pairs: &[(&str, &str)] = if tour.stage().takes_text() {
        &[
            ("PgDn", "skip"),
            ("PgUp", "back"),
            ("F5", "restart"),
            ("Ctrl-C", "quit"),
        ]
    } else {
        &[
            ("→", "skip"),
            ("←", "back"),
            ("F5", "restart"),
            ("q", "quit"),
        ]
    };
    let mut spans = Vec::new();
    for (key, label) in pairs {
        spans.push(Span::styled(
            (*key).to_owned(),
            style(theme, Role::SelectionAccent),
        ));
        spans.push(Span::styled(
            format!(" {label}   "),
            style(theme, Role::Dimmed),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// A theme style without its background.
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
    left.push(Span::raw(
        " ".repeat(usize::from(width).saturating_sub(used)),
    ));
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
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use zdeck_core::proto::{Key, KeyCode};

    use super::*;

    fn screen(tour: &Tour, cols: u16, rows: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(cols, rows)).expect("terminal");
        let theme = Theme::default_ansi();
        terminal
            .draw(|frame| render(frame, tour, &theme))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..rows {
            for x in 0..cols {
                text.push_str(buffer[(x, y)].symbol());
            }
            text.push('\n');
        }
        text
    }

    #[test]
    fn every_stage_renders_its_key_at_common_sizes() {
        let mut tour = Tour::new("vim");
        for stage in Stage::ALL {
            assert_eq!(tour.stage(), stage);
            for (cols, rows) in [(80, 24), (MIN_COLS, MIN_ROWS), (160, 50)] {
                let text = screen(&tour, cols, rows);
                if stage == Stage::StageTask {
                    assert!(text.contains("npm run dev"), "{text}");
                }
                let first_key = stage.expected_keys().split(' ').next().unwrap_or_default();
                assert!(
                    text.contains(first_key.trim_end_matches(',')),
                    "{stage:?} at {cols}x{rows} lacks {first_key}:\n{text}"
                );
            }
            tour.handle_key(Key::plain(KeyCode::PageDown));
        }
    }

    #[test]
    fn pickers_show_sample_data_and_keep_the_prompt_visible() {
        let mut tour = Tour::new("vim");
        while tour.stage() != Stage::PrepareEdit {
            tour.handle_key(Key::plain(KeyCode::PageDown));
        }
        let text = screen(&tour, 80, 24);
        assert!(text.contains("src/cart.rs:42:7"), "{text}");
        assert!(text.contains("vim +42 -- src/cart.rs"), "{text}");
        assert!(text.contains(SAMPLE_CWD), "{text}");

        tour.handle_key(Key::plain(KeyCode::PageDown));
        tour.handle_key(Key::plain(KeyCode::PageDown));
        tour.handle_key(Key::plain(KeyCode::PageDown));
        assert_eq!(tour.stage(), Stage::FilterFailed);
        for ch in FAILED_FILTER.chars() {
            tour.handle_key(Key::char(ch));
        }
        let text = screen(&tour, 80, 24);
        assert!(text.contains("docker compose up -d db"), "{text}");
        assert!(!text.contains("git status"), "{text}");
    }

    #[test]
    fn tiny_windows_explain_instead_of_drawing() {
        let text = screen(&Tour::new("vim"), 30, 10);
        assert!(text.contains("larger"), "{text}");
    }
}
