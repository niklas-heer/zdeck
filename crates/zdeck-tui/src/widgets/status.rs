//! One-row status line: working directory and Git on the left; risk, exit,
//! duration, and job badges on the right.

use ratatui::Frame;
use ratatui::layout::Rect;
use zdeck_core::{GitStatusInfo, RiskSeverity, Role, StatusView, StyledSpan};

use super::text::{draw_spans, fit_spans, span, spans_width};
use crate::icons::Glyph;
use crate::theme::Theme;

/// Minimum blank cells kept between the left segment and the right badges.
const GAP: u16 = 1;

/// Renders `status` into the single row `area`, truncating the left side first.
pub fn render_status(frame: &mut Frame<'_>, area: Rect, status: &StatusView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let (right, right_width) = fit_badges(right_badges(status), area.width);
    let left_max = if right_width > 0 {
        area.width.saturating_sub(right_width.saturating_add(GAP))
    } else {
        area.width
    };
    let left = fit_spans(left_segments(status, theme), left_max);

    let buf = frame.buffer_mut();
    draw_spans(buf, area.x, area.y, &left, left_max, theme);
    if right_width > 0 {
        let x = area.right().saturating_sub(right_width);
        draw_spans(buf, x, area.y, &right, right_width, theme);
    }
}

fn left_segments(status: &StatusView, theme: &Theme) -> Vec<StyledSpan> {
    let mut out = vec![span(status.cwd.clone(), Role::StatusCwd)];
    if let Some(git) = &status.git {
        push_git(git, theme.glyph(Glyph::GitBranch), &mut out);
    }
    if let Some(venv) = &status.venv {
        out.push(span(" ", Role::Default));
        out.push(span(format!("({venv})"), Role::StatusBadge));
    }
    if status.is_ssh {
        out.push(span(" ", Role::Default));
        out.push(span("[ssh]", Role::StatusBadge));
    }
    out
}

fn push_git(git: &GitStatusInfo, branch_glyph: &str, out: &mut Vec<StyledSpan>) {
    let dirty = git
        .staged
        .saturating_add(git.unstaged)
        .saturating_add(git.untracked);
    let branch_role = if dirty == 0 {
        Role::StatusGitClean
    } else {
        Role::StatusGitDirty
    };

    out.push(span(" ", Role::Default));
    out.push(span(format!("{branch_glyph} {}", git.branch), branch_role));
    if dirty > 0 {
        out.push(span(format!(" ±{dirty}"), Role::StatusGitDirty));
    }
    if git.ahead > 0 {
        out.push(span(format!(" ↑{}", git.ahead), Role::StatusGitAheadBehind));
    }
    if git.behind > 0 {
        out.push(span(
            format!(" ↓{}", git.behind),
            Role::StatusGitAheadBehind,
        ));
    }
}

/// Badges in priority order: an X-Ray risk pill, then the failing exit code,
/// then the plugin badge (pending repo plugin reviews), then duration, then jobs.
///
/// The risk pill comes first so it survives narrow terminals and stays
/// visible while `F1` hides the info panel.
fn right_badges(status: &StatusView) -> Vec<StyledSpan> {
    let mut badges = Vec::new();
    if let Some(severity) = status.risk {
        let role = match severity {
            RiskSeverity::Caution => Role::RiskCaution,
            RiskSeverity::Danger => Role::RiskDanger,
        };
        badges.push(span(format!("[{}]", severity.badge()), role));
    }
    if status.last_exit != 0 {
        let mut text = format!("✘ {}", status.last_exit);
        if let Some(signal) = &status.last_signal {
            text.push(' ');
            text.push_str(signal);
        }
        badges.push(span(text, Role::StatusExitError));
    }
    if let Some(plugin) = status
        .plugin_badge
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        badges.push(span(plugin.to_owned(), Role::StatusBadge));
    }
    if let Some(duration) = &status.duration_label {
        badges.push(span(duration.clone(), Role::StatusDuration));
    }
    if status.jobs > 0 {
        badges.push(span(format!("⚙ {}", status.jobs), Role::StatusJobs));
    }
    badges
}

/// Keeps as many badges as fit in `width`, separated by single spaces.
///
/// Returns the spans to draw and their total width. Badges that do not fit are dropped,
/// and a later, shorter badge may still be kept.
fn fit_badges(badges: Vec<StyledSpan>, width: u16) -> (Vec<StyledSpan>, u16) {
    let mut out: Vec<StyledSpan> = Vec::new();
    let mut used: u16 = 0;
    for badge in badges {
        let gap = if out.is_empty() { 0 } else { GAP };
        let needed = spans_width(std::slice::from_ref(&badge)).saturating_add(gap);
        if used.saturating_add(needed) > width {
            continue;
        }
        used = used.saturating_add(needed);
        if gap > 0 {
            out.push(span(" ", Role::Default));
        }
        out.push(badge);
    }
    (out, used)
}
