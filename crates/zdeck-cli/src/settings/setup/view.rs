//! Guided setup with a preview of the same editor and status bar as the shell.
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};
use zdeck_core::{DrawerView, Role, Size, setup::Page};
use zdeck_tui::Theme;

use super::super::model::{Field, Model};
use super::super::view::{sample_bar, shell_name, style};
use super::{Wizard, fields, fits};

fn clean(text: &str) -> String {
    text.chars()
        .filter(|ch| {
            !ch.is_control()
                && !zdeck_core::output::is_invisible(*ch)
                && !matches!(ch, '\u{2028}' | '\u{2029}')
        })
        .take(240)
        .collect()
}

const fn title(page: Page) -> &'static str {
    match page {
        Page::Shell => "Which shell should zdeck use?",
        Page::Appearance => "How should your prompt look?",
        Page::Status => "What belongs on the status bar?",
        Page::Editing => "How much help while you type?",
        Page::History => "Remember runs across sessions?",
        Page::Review => "Review your choices",
    }
}

pub(super) fn label(model: &Model, field: Field) -> String {
    if field == Field::Shell && model.values().shell == "auto" {
        return format!("Auto ({})", shell_name("auto"));
    }
    clean(&model.value_label(field))
}

fn help(w: &Wizard<'_>, field: Field) -> String {
    match field {
        Field::Shell if w.model.values().shell == "auto" =>
            "Auto follows $SHELL, then looks for Zsh or Bash. Your aliases and startup files stay in place.".into(),
        Field::Shell => "Always start this shell in zdeck. Your system login shell stays the same.".into(),
        Field::LocalHistory if w.model.values().local_history =>
            "Save commands, folders, exit codes and times in plain text. Secrets can be saved. A leading space skips a command.".into(),
        Field::LocalHistory =>
            "Keep run details in this session. Shell history and Atuin have their own settings. Turn on to search past runs with Ctrl-R.".into(),
        Field::InfoPanel => "Show examples and flag descriptions as you type. Press F1 at the prompt to toggle help.".into(),
        Field::Icons if w.model.values().icons => "Choose Unicode if your terminal shows boxes instead of icons.".into(),
        _ => clean(&w.model.description(field)),
    }
}

fn line(area: Rect, offset: u16, height: u16) -> Rect {
    Rect {
        y: area.y.saturating_add(offset),
        height: height.min(area.height.saturating_sub(offset)),
        ..area
    }
}

fn content(area: Rect) -> Rect {
    let width = area.width.saturating_sub(4).min(76);
    let height = area.height.min(23);
    Rect::new(
        area.x.saturating_add(area.width.saturating_sub(width) / 2),
        area.y
            .saturating_add(area.height.saturating_sub(height) / 2),
        width,
        height,
    )
}

fn choice(w: &Wizard<'_>, field: Field, accent: Style) -> Line<'static> {
    let focused = w.focused() == Some(field);
    let name = format!("{} {:<15}", if focused { "›" } else { " " }, field.label());
    let value = label(&w.model, field);
    if focused {
        Line::from(vec![
            Span::styled(name, accent),
            Span::styled(
                format!(" ‹ {value} › "),
                accent.add_modifier(Modifier::REVERSED),
            ),
        ])
    } else {
        Line::from(format!("{name}   {value}"))
    }
}

/// Use spare rows for one practical example without crowding the preview.
fn tip(frame: &mut Frame<'_>, area: Rect, page: Page, theme: &Theme) {
    if area.height < 22 {
        return;
    }
    let (heading, text) = match page {
        Page::Shell => (
            "What comes next",
            "Preview colors and status bars, choose how typing and history work, then review everything before saving.",
        ),
        Page::Status => (
            "Try a layout",
            "Choose Minimal for a quiet prompt or Full for the shell, project and clock. Use zdeck settings to arrange individual items.",
        ),
        Page::History => (
            "Find a failed command",
            "Press Ctrl-R and type @here @failed to find failures in this folder. Saving history lets you search them after a restart.",
        ),
        _ => return,
    };
    frame.render_widget(
        Span::styled(
            heading,
            style(theme, Role::InfoTitle).add_modifier(Modifier::BOLD),
        ),
        line(area, 10, 1),
    );
    frame.render_widget(
        Paragraph::new(text)
            .style(style(theme, Role::MenuDescription))
            .wrap(Wrap { trim: true }),
        line(area, 11, 4),
    );
}

fn preview(frame: &mut Frame<'_>, area: Rect, w: &Wizard<'_>, theme: &Theme) {
    let border = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Prompt preview ")
        .border_style(style(theme, Role::MenuDescription));
    let inside = border.inner(area);
    frame.render_widget(border, area);
    let mut deck = zdeck_tui::preview::sample_view(Size::new(inside.width, inside.height));
    if matches!(w.guide.page(), Page::Appearance | Page::Editing) && inside.height >= 6 {
        if let DrawerView::Completion { info, .. } = &mut deck.drawer
            && !w.model.values().show_info_panel
        {
            *info = None;
        }
    } else {
        deck.drawer = DrawerView::None;
    }
    deck.status.bar = sample_bar(w.model.values(), theme);
    let rows = if matches!(deck.drawer, DrawerView::None) {
        deck.status.bar.position.rows().saturating_add(1)
    } else {
        inside.height
    };
    let inset = inside.height.saturating_sub(rows) / 2;
    zdeck_tui::widgets::render_deck(frame, line(inside, inset, rows), &deck, theme);
}

fn heading(frame: &mut Frame<'_>, area: Rect, w: &Wizard<'_>, theme: &Theme) {
    let page = w.guide.page();
    let accent = style(theme, Role::SelectionAccent).add_modifier(Modifier::BOLD);
    let muted = style(theme, Role::MenuDescription);
    let progress = format!("  {}/6  ", page.number());
    let steps: String = (1..=6)
        .map(|i| if i <= page.number() { '━' } else { '·' })
        .collect();
    let heading = Line::from(vec![
        Span::styled(
            if w.automatic {
                "Welcome to zdeck"
            } else {
                "zdeck setup"
            },
            style(theme, Role::PromptSymbol).add_modifier(Modifier::BOLD),
        ),
        Span::styled(progress, muted),
        Span::styled(steps, accent),
        Span::styled(
            "  P try prompt",
            style(theme, Role::InfoTitle).add_modifier(Modifier::BOLD),
        ),
    ]);
    frame.render_widget(heading, line(area, 0, 1));
}

fn practice_examples(frame: &mut Frame<'_>, area: Rect, theme: &Theme) {
    let shortcuts = [
        ("F3", "Find a task in the sample project"),
        ("tar -  Tab", "Browse flags and command help"),
        ("Ctrl-R", "Filter history with @failed"),
        ("Up", "Try your recall setting"),
        ("Ctrl-T", "Insert a sample file path"),
    ];
    let rows: Vec<_> = shortcuts
        .iter()
        .map(|(key, action)| {
            Line::from(vec![
                Span::styled(format!("  {key:<13}"), style(theme, Role::InfoTitle)),
                Span::styled(*action, style(theme, Role::MenuDescription)),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), area);
}

fn failure_lines(frame: &mut Frame<'_>, area: Rect, theme: &Theme) {
    let rows: Vec<_> = zdeck_core::tour::SAMPLE_FAILURE
        .lines()
        .take(5)
        .map(|text| {
            let role = if text.contains("FAILED") || text.starts_with("error") {
                Role::StatusExitError
            } else if text.contains("-->") {
                Role::InfoTitle
            } else {
                Role::MenuDescription
            };
            Line::styled(text, style(theme, role))
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), area);
}

fn summary(w: &Wizard<'_>, accent: Style, muted: Style, width: u16) -> Vec<Line<'static>> {
    Page::QUESTIONS
        .into_iter()
        .flat_map(fields)
        .enumerate()
        .map(|(index, &field)| {
            let value = label(&w.model, field);
            let mut row = Line::from(vec![
                Span::styled(format!(" {}  ", index.saturating_add(1)), accent),
                Span::raw(format!("{:<15} ", field.label())),
            ]);
            if let Some(old) = w.original.get(index).filter(|old| **old != value) {
                row.push_span(Span::styled(value, accent));
                let note = Span::styled(format!("  (was {old})"), muted);
                if row.width().saturating_add(note.width()) <= usize::from(width) {
                    row.push_span(note);
                }
            } else {
                row.push_span(value);
            }
            row
        })
        .collect()
}

pub(super) fn practice(
    frame: &mut Frame<'_>,
    prompt: &mut zdeck_core::deck::Practice,
    theme: &Theme,
) {
    let area = content(frame.area());
    let accent = style(theme, Role::SelectionAccent).add_modifier(Modifier::BOLD);
    let muted = style(theme, Role::MenuDescription);
    frame.render_widget(
        Line::from(vec![
            Span::styled("Practice", accent),
            Span::styled("   Sample project · Nothing runs", muted),
        ]),
        line(area, 0, 1),
    );
    frame.render_widget(
        Paragraph::new(prompt.hint()).wrap(Wrap { trim: true }),
        line(area, 2, 2),
    );
    if prompt.failed() {
        frame.render_widget(
            Span::styled(
                "Test failed at src/cart.rs:42:7",
                style(theme, Role::StatusExitError),
            ),
            line(area, 4, 1),
        );
    }
    let bottom = area.height.saturating_sub(2);
    let border = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Try your prompt ")
        .border_style(muted);
    let body = line(area, 5, bottom.saturating_sub(5));
    let inside = border.inner(body);
    frame.render_widget(border, body);
    prompt.resize(Size::new(inside.width, inside.height));
    let view = prompt.view();
    let spare = inside.height.saturating_sub(view.desired_height);
    let offset = if spare >= 6 && prompt.failed() {
        failure_lines(frame, line(inside, 0, 5), theme);
        6
    } else {
        if spare >= 7 && inside.width >= 52 && matches!(view.drawer, DrawerView::None) {
            practice_examples(
                frame,
                line(inside, view.desired_height.saturating_add(2), 5),
                theme,
            );
        }
        0
    };
    zdeck_tui::widgets::render_deck(
        frame,
        line(inside, offset, view.desired_height),
        view,
        theme,
    );
    frame.render_widget(
        Span::styled("F5 back to setup   Ctrl-C clear", accent),
        line(area, bottom, 1),
    );
    frame.render_widget(
        Span::styled("Esc closes a picker or returns to setup", muted),
        line(area, bottom.saturating_add(1), 1),
    );
}

pub(super) fn render(frame: &mut Frame<'_>, w: &Wizard<'_>, theme: &Theme) {
    let outer = frame.area();
    if !fits(Size::new(outer.width, outer.height)) {
        frame.render_widget(
            Paragraph::new(if w.practice.is_some() {
                "Resize to 48x17.\nEsc returns to setup."
            } else {
                "Resize to 48x17 for setup.\nEsc to skip."
            })
            .wrap(Wrap { trim: true }),
            outer,
        );
        return;
    }
    let area = content(outer);
    let page = w.guide.page();
    let review = page == Page::Review;
    let accent = style(theme, Role::SelectionAccent).add_modifier(Modifier::BOLD);
    let muted = style(theme, Role::MenuDescription);
    heading(frame, area, w, theme);
    let top = if area.height >= 20 { 2 } else { 1 };
    frame.render_widget(
        Span::styled(
            title(page),
            style(theme, Role::Default).add_modifier(Modifier::BOLD),
        ),
        line(area, top, 1),
    );
    let start = top.saturating_add(2);
    let bottom = area.height.saturating_sub(2);
    if review {
        frame.render_widget(
            Paragraph::new(summary(w, accent, muted, area.width)),
            line(area, start, 8),
        );
        let target = w.error.as_ref().map_or_else(
            || format!("Save to {}", clean(&w.shown_path)),
            |error| format!("Could not save. {}", clean(error)),
        );
        let color = if w.error.is_some() {
            style(theme, Role::StatusExitError)
        } else {
            muted
        };
        frame.render_widget(
            Paragraph::new(target)
                .style(color)
                .wrap(Wrap { trim: true }),
            line(
                area,
                start.saturating_add(8),
                bottom.saturating_sub(start.saturating_add(8)),
            ),
        );
        if area.height >= 21 && w.error.is_none() {
            frame.render_widget(
                Paragraph::new(
                    "Press P to try your choices with sample tasks and history. Nothing runs.",
                )
                .style(muted)
                .wrap(Wrap { trim: true }),
                line(area, bottom.saturating_sub(3), 2),
            );
        }
    } else if let Some(field) = w.focused() {
        let choices: Vec<_> = fields(page).iter().map(|&f| choice(w, f, accent)).collect();
        frame.render_widget(Paragraph::new(choices), line(area, start, 2));
        frame.render_widget(
            Paragraph::new(help(w, field))
                .style(muted)
                .wrap(Wrap { trim: true }),
            line(area, start.saturating_add(2), 4),
        );
        tip(frame, area, page, theme);
        let height = if matches!(page, Page::Appearance | Page::Editing) && area.height >= 22 {
            10
        } else {
            5
        };
        preview(
            frame,
            line(area, bottom.saturating_sub(height), height),
            w,
            theme,
        );
    }
    controls(frame, area, w, accent, muted);
}

fn controls(frame: &mut Frame<'_>, area: Rect, w: &Wizard<'_>, accent: Style, muted: Style) {
    let bottom = area.height.saturating_sub(2);
    let page = w.guide.page();
    let review = page == Page::Review;
    let first = if review {
        if w.automatic {
            "S save and start shell"
        } else {
            "S save settings"
        }
    } else if w.guide.revising() {
        "← → change   Enter return to review"
    } else if page.pair() {
        "← → change   ↑ ↓ select   Enter next"
    } else {
        "← → change   Enter next"
    };
    frame.render_widget(Span::styled(first, accent), line(area, bottom, 1));
    let escape = if w.automatic {
        "Esc skip to shell"
    } else {
        "Esc cancel"
    };
    let second = if review {
        format!("1-8 edit  Backspace back  {escape}")
    } else if w.guide.revising() {
        format!("P try prompt   {escape}")
    } else if page == Page::Shell {
        format!("{escape}   Run zdeck setup anytime")
    } else {
        format!("Backspace back   {escape}")
    };
    frame.render_widget(
        Span::styled(second, muted),
        line(area, bottom.saturating_add(1), 1),
    );
}
