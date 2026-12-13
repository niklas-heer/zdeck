//! One-row status line: working directory and Git on the left; risk, exit,
//! duration, and job badges on the right; and, when the row has room to spare,
//! a quiet shortcut hint just before the badges.

use ratatui::Frame;
use ratatui::layout::Rect;
use zdeck_core::{GitStatusInfo, RiskSeverity, Role, StatusView, StyledSpan};

use super::row::clean;
use super::text::{draw_spans, fit_spans, span, spans_width, text_width};
use crate::icons::Glyph;
use crate::theme::Theme;

/// Minimum blank cells kept between the left segment and the right badges.
const GAP: u16 = 1;
/// Blank cells kept on each side of the shortcut hint so it never reads as part
/// of a neighbouring segment.
const HINT_GAP: u16 = 2;

/// Renders `status` into the single row `area`, truncating the left side first.
pub fn render_status(frame: &mut Frame<'_>, area: Rect, status: &StatusView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let badges = right_badges(status);
    let all_badges_width = badges_width(&badges);
    let (right, right_width) = fit_badges(badges, area.width);
    let left_max = if right_width > 0 {
        area.width.saturating_sub(right_width.saturating_add(GAP))
    } else {
        area.width
    };
    let left_spans = left_segments(status, theme);
    let left_width = spans_width(&left_spans);
    let left = fit_spans(left_spans, left_max);

    let buf = frame.buffer_mut();
    draw_spans(buf, area.x, area.y, &left, left_max, theme);
    if right_width > 0 {
        let x = area.right().saturating_sub(right_width);
        draw_spans(buf, x, area.y, &right, right_width, theme);
    }

    // The hint only takes space nothing else wants: every badge and the whole
    // left segment must already fit with room to spare.
    if right_width < all_badges_width {
        return;
    }
    if let Some(hint) = shortcut_hint(status) {
        let hint_width = text_width(&hint);
        let right_reserved = if right_width > 0 {
            right_width.saturating_add(HINT_GAP)
        } else {
            0
        };
        let needed = left_width
            .saturating_add(HINT_GAP)
            .saturating_add(hint_width)
            .saturating_add(right_reserved);
        if needed <= area.width {
            let x = area
                .right()
                .saturating_sub(right_reserved)
                .saturating_sub(hint_width);
            draw_spans(
                buf,
                x,
                area.y,
                &[span(hint, Role::Dimmed)],
                hint_width,
                theme,
            );
        }
    }
}

/// The non-blank shortcut hint with control characters drawn as spaces.
fn shortcut_hint(status: &StatusView) -> Option<String> {
    status
        .shortcut_hint
        .as_deref()
        .filter(|hint| !hint.trim().is_empty())
        .map(clean)
}

/// Width of every badge laid out with single-space gaps.
fn badges_width(badges: &[StyledSpan]) -> u16 {
    let gaps = u16::try_from(badges.len().saturating_sub(1)).unwrap_or(u16::MAX);
    spans_width(badges).saturating_add(gaps.saturating_mul(GAP))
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
