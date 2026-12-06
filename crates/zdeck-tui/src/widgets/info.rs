//! Contextual info panel: command summary, active flag, expected argument, and examples.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding, Paragraph, Wrap};
use zdeck_core::{InfoView, Role};

use crate::theme::Theme;

/// Renders `info` into `area` inside a rounded bordered block titled with the command name.
///
/// The summary wraps to the panel width; lines that do not fit are clipped.
pub fn render_info(frame: &mut Frame<'_>, area: Rect, info: &InfoView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let title = Line::from(Span::styled(
        format!(" {} ", info.title),
        theme.style(Role::InfoTitle),
    ));
    let padding = if area.width >= 6 {
        Padding::horizontal(1)
    } else {
        Padding::ZERO
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(Role::MenuBorder))
        .padding(padding)
        .title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let paragraph = Paragraph::new(info_lines(info, theme)).wrap(Wrap { trim: false });
    frame.render_widget(paragraph, inner);
}

fn info_lines(info: &InfoView, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if !info.summary.is_empty() {
        lines.push(styled_line(&info.summary, Role::InfoBody, theme));
    }
    if let Some(flag) = &info.active_flag {
        lines.push(styled_line(&format!("Flag: {flag}"), Role::InfoBody, theme));
    }
    if let Some(arg) = &info.expected_arg {
        lines.push(styled_line(&format!("Arg: {arg}"), Role::InfoBody, theme));
    }
    if !info.examples.is_empty() {
        lines.push(Line::default());
        for example in &info.examples {
            lines.push(styled_line(
                &format!("$ {example}"),
                Role::InfoExample,
                theme,
            ));
        }
    }
    lines
}

fn styled_line(text: &str, role: Role, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(text.to_owned(), theme.style(role)))
}
