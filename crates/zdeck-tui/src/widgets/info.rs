//! Contextual info panel: X-Ray risk warnings, command summary, glob and
//! variable previews, active flag, expected argument, and examples.
//!
//! Risk warnings come first and carry explicit `DANGER:` / `CAUTION:` text,
//! so they keep their meaning under `NO_COLOR`. Examples come last and are
//! the first lines clipped when the panel is short.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding, Paragraph, Wrap};
use zdeck_core::{
    GlobPreview, InfoView, RiskDiagnostic, RiskSeverity, Role, VarPreview, VarStatus,
};

use super::row::{clean, head_fit};
use crate::theme::Theme;

/// Estimates how many rows `line` occupies when word-wrapped into `width` cells.
fn wrapped_rows(line: &Line<'_>, width: usize) -> u16 {
    if width == 0 {
        return 1;
    }
    let total = line.width();
    if total <= width {
        return 1;
    }
    let mut rows: u16 = 1;
    let mut col: usize = 0;
    for span in &line.spans {
        for piece in span.content.split_inclusive(char::is_whitespace) {
            let piece_w = unicode_width::UnicodeWidthStr::width(piece);
            if col > 0 && col.saturating_add(piece_w) > width {
                rows = rows.saturating_add(1);
                col = 0;
            }
            if piece_w > width {
                let extra = piece_w.saturating_sub(1).checked_div(width).unwrap_or(0);
                rows = rows.saturating_add(u16::try_from(extra).unwrap_or(u16::MAX));
                col = piece_w.checked_rem(width).unwrap_or(0);
            } else {
                col = col.saturating_add(piece_w);
            }
        }
    }
    rows
}

/// Returns the tight bordered height needed to display `info` at `width`.
pub fn info_height(info: &InfoView, width: u16, theme: &Theme) -> u16 {
    let horizontal_chrome: u16 = if width >= 6 { 4 } else { 2 };
    let inner_width = usize::from(width.saturating_sub(horizontal_chrome));
    if inner_width == 0 {
        return 3;
    }
    let content_rows = info_lines(info, theme).iter().fold(0_u16, |acc, line| {
        acc.saturating_add(wrapped_rows(line, inner_width))
    });
    content_rows.max(1).saturating_add(2)
}

/// Renders `info` into `area` inside a rounded bordered block titled with the command name.
///
/// The summary wraps to the panel width; lines that do not fit are clipped.
pub fn render_info(frame: &mut Frame<'_>, area: Rect, info: &InfoView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let padding = if area.width >= 6 {
        Padding::horizontal(1)
    } else {
        Padding::ZERO
    };
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme.style(Role::MenuBorder))
        .padding(padding);
    let cleaned_title = clean(&info.title);
    let trimmed_title = cleaned_title.trim();
    if !trimmed_title.is_empty() && area.width >= 6 {
        let title_room = area.width.saturating_sub(4);
        let fitted = head_fit(trimmed_title, title_room);
        block = block.title(Line::from(Span::styled(
            format!(" {fitted} "),
            theme.style(Role::InfoTitle),
        )));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let paragraph = Paragraph::new(info_lines(info, theme)).wrap(Wrap { trim: false });
    frame.render_widget(paragraph, inner);
}

fn info_lines(info: &InfoView, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = info
        .risk
        .iter()
        .map(|risk| risk_line(risk, theme))
        .collect();
    if !info.summary.is_empty() {
        lines.push(styled_line(&info.summary, Role::InfoBody, theme));
    }
    lines.extend(info.globs.iter().map(|glob| glob_line(glob, theme)));
    if !info.vars.is_empty() {
        lines.push(vars_line(&info.vars, theme));
    }
    if let Some(flag) = &info.active_flag {
        lines.push(styled_line(&format!("Flag: {flag}"), Role::InfoBody, theme));
    }
    if let Some(arg) = &info.expected_arg {
        lines.push(styled_line(&format!("Arg: {arg}"), Role::InfoBody, theme));
    }
    if !info.examples.is_empty() {
        lines.push(styled_line("F4 edit examples", Role::Dimmed, theme));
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

/// Style role for a risk severity.
const fn risk_role(severity: RiskSeverity) -> Role {
    match severity {
        RiskSeverity::Caution => Role::RiskCaution,
        RiskSeverity::Danger => Role::RiskDanger,
    }
}

/// `DANGER: <title> · <reason>` with the label in the severity's role.
fn risk_line(risk: &RiskDiagnostic, theme: &Theme) -> Line<'static> {
    let role = risk_role(risk.severity);
    Line::from(vec![
        Span::styled(format!("{}:", risk.severity.badge()), theme.style(role)),
        Span::styled(format!(" {}", risk.title), theme.style(role)),
        Span::styled(format!(" · {}", risk.reason), theme.style(Role::InfoBody)),
    ])
}

/// `<pattern> ~N files: a, b, c` (approximate, `+` when a cap was hit).
fn glob_line(glob: &GlobPreview, theme: &Theme) -> Line<'static> {
    let summary = if glob.total == 0 && !glob.truncated {
        "no matches".to_owned()
    } else {
        let plus = if glob.truncated { "+" } else { "" };
        let noun = if glob.total == 1 { "file" } else { "files" };
        let mut text = format!("~{}{plus} {noun}", glob.total);
        if !glob.sample.is_empty() {
            text.push_str(": ");
            text.push_str(&glob.sample.join(", "));
            if glob.total > glob.sample.len() || glob.truncated {
                text.push_str(", …");
            }
        }
        text
    };
    Line::from(vec![
        Span::styled(glob.pattern.clone(), theme.style(Role::InfoExample)),
        Span::styled(format!(" {summary}"), theme.style(Role::InfoBody)),
    ])
}

/// Variable pills such as `$FOO=unset $BAR=set`; unset and empty stand out.
fn vars_line(vars: &[VarPreview], theme: &Theme) -> Line<'static> {
    let mut spans = Vec::with_capacity(vars.len().saturating_mul(2));
    for (index, var) in vars.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
        }
        let role = match var.status {
            VarStatus::Set => Role::InfoBody,
            VarStatus::Empty | VarStatus::Unset => Role::RiskCaution,
        };
        spans.push(Span::styled(
            format!("${}={}", var.name, var.status.label()),
            theme.style(role),
        ));
    }
    Line::from(spans)
}
