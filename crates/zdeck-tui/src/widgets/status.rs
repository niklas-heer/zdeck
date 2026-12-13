//! One-row status line: either the classic layout (`render_standard_status`) or
//! a user-configured left / center / right bar with priority-based responsive
//! shedding (`render_status`).
//!
//! When `status.bar.left`, `center`, and `right` are all empty, [`render_status`]
//! delegates directly to [`render_standard_status`] so the default layout stays
//! byte-identical.

use std::cmp::Reverse;

use ratatui::Frame;
use ratatui::layout::Rect;
use zdeck_core::output::is_invisible;
use zdeck_core::{GitStatusInfo, RiskSeverity, Role, StatusSegment, StatusView, StyledSpan};

use super::row::clean;
use super::text::{char_width, draw_spans, fit_spans, span, spans_width, text_width};
use crate::icons::Glyph;
use crate::theme::Theme;

/// Minimum blank cells kept between the left segment and the right badges, and
/// between non-empty lanes in the configured bar.
const GAP: u16 = 1;
/// Blank cells kept on each side of the shortcut hint so it never reads as part
/// of a neighbouring segment.
const HINT_GAP: u16 = 2;
/// Minimum cells required before showing a truncated optional widget alongside
/// critical badges; narrower gaps leave the critical badges clean.
const MIN_TRUNCATED_CELLS: u16 = 4;

/// Effective priority for automatic critical badges (strictly above `u8::MAX`).
const CRITICAL_RISK: u16 = 1000;
const CRITICAL_EXIT: u16 = 900;
const CRITICAL_PLUGIN: u16 = 800;

/// Default priorities for built-in widgets within the `0..=255` optional range.
const PRIO_DIRECTORY: u16 = 200;
const PRIO_GIT: u16 = 160;
const PRIO_SSH: u16 = 150;
const PRIO_VENV: u16 = 120;
const PRIO_DURATION: u16 = 110;
const PRIO_JOBS: u16 = 100;
const PRIO_SHELL: u16 = 80;

/// Performance and safety bounds for untrusted host/widget inputs.
const MAX_SCAN_CHARS: usize = 4096;
const MAX_LANE_ITEMS: usize = 64;
const MAX_HOST_SEGMENTS: usize = 256;
const MAX_SEPARATOR_CELLS: u16 = 16;
const MAX_ICON_CELLS: u16 = 8;

/// Offset applied to configured right-lane item orders so automatic critical
/// badges (`0`, `1`, `2`) always sit at the start of the right cluster, matching
/// the classic layout.
const RIGHT_CONFIG_ORDER_OFFSET: usize = 3;

/// Renders `status` into the single row `area`.
///
/// Uses the classic layout ([`render_standard_status`]) whenever all three
/// configured lanes (`left`, `center`, `right`) are empty; otherwise renders
/// the configured responsive three-lane status bar.
pub fn render_status(frame: &mut Frame<'_>, area: Rect, status: &StatusView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if status.bar.left.is_empty() && status.bar.center.is_empty() && status.bar.right.is_empty() {
        render_standard_status(frame, area, status, theme);
        return;
    }
    render_configured_status(frame, area, status, theme);
}

/// Renders the unmodified classic status line into the single row `area`,
/// truncating the left side first.
pub fn render_standard_status(
    frame: &mut Frame<'_>,
    area: Rect,
    status: &StatusView,
    theme: &Theme,
) {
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

// ---------------------------------------------------------------------------
// Configured responsive status bar
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lane {
    Left,
    Center,
    Right,
}

impl Lane {
    /// Tie-break rank on equal priority: smaller drops first (`Center`, then
    /// `Right`, then `Left`).
    const fn keep_rank(self) -> u8 {
        match self {
            Self::Center => 0,
            Self::Right => 1,
            Self::Left => 2,
        }
    }
}

#[derive(Debug, Clone)]
struct RenderedItem {
    lane: Lane,
    order: usize,
    priority: u16,
    critical: bool,
    spans: Vec<StyledSpan>,
    width: u16,
}

fn render_configured_status(frame: &mut Frame<'_>, area: Rect, status: &StatusView, theme: &Theme) {
    let cell_cap = area.width.saturating_add(4);
    let separator = build_separator(&status.bar.separator);
    let sep_width = text_width(&separator.text);

    let (mut items, dropped_or_truncated) = {
        let collected = collect_items(status, theme, cell_cap);
        prune_to_fit(collected, area.width, sep_width)
    };

    items.sort_by_key(|item| item.order);
    let left_spans = join_lane(&items, Lane::Left, &separator);
    let center_spans = join_lane(&items, Lane::Center, &separator);
    let right_spans = join_lane(&items, Lane::Right, &separator);

    let left_w = spans_width(&left_spans);
    let center_w = spans_width(&center_spans);
    let right_w = spans_width(&right_spans);

    let buf = frame.buffer_mut();
    if left_w > 0 {
        draw_spans(buf, area.x, area.y, &left_spans, left_w, theme);
    }
    if right_w > 0 {
        let right_x = area.right().saturating_sub(right_w);
        draw_spans(buf, right_x, area.y, &right_spans, right_w, theme);
    }

    let center_end = if center_w > 0 {
        let min_x = if left_w > 0 {
            area.x.saturating_add(left_w).saturating_add(GAP)
        } else {
            area.x
        };
        let max_x = if right_w > 0 {
            area.right()
                .saturating_sub(right_w)
                .saturating_sub(GAP)
                .saturating_sub(center_w)
        } else {
            area.right().saturating_sub(center_w)
        };
        let ideal_x = area
            .x
            .saturating_add(area.width.saturating_sub(center_w) / 2);
        let center_x = ideal_x.clamp(min_x, max_x.max(min_x));
        draw_spans(buf, center_x, area.y, &center_spans, center_w, theme);
        Some(center_x.saturating_add(center_w))
    } else {
        None
    };

    if dropped_or_truncated {
        return;
    }

    if let Some(hint) = sanitize_optional_text(status.shortcut_hint.as_deref(), cell_cap) {
        let hint_width = text_width(&hint);
        let right_reserved = if right_w > 0 {
            right_w.saturating_add(HINT_GAP)
        } else {
            0
        };
        let before_end = center_end.or_else(|| (left_w > 0).then(|| area.x.saturating_add(left_w)));
        let min_x = before_end.map_or(area.x, |end| end.saturating_add(HINT_GAP));
        let needed_right = right_reserved.saturating_add(hint_width);
        if needed_right <= area.width {
            let hint_x = area.right().saturating_sub(needed_right);
            if hint_x >= min_x {
                draw_spans(
                    buf,
                    hint_x,
                    area.y,
                    &[span(hint, Role::Dimmed)],
                    hint_width,
                    theme,
                );
            }
        }
    }
}

/// Collects every non-empty configured widget and automatic critical badge.
fn collect_items(status: &StatusView, theme: &Theme, cell_cap: u16) -> Vec<RenderedItem> {
    let host_segments = status
        .bar
        .segments
        .get(..status.bar.segments.len().min(MAX_HOST_SEGMENTS))
        .unwrap_or_default();

    let mut items = Vec::new();
    let mut exit_rendered_in_lane = false;

    for (lane, keys, order_offset) in [
        (Lane::Left, status.bar.left.as_slice(), 0),
        (Lane::Center, status.bar.center.as_slice(), 0),
        (
            Lane::Right,
            status.bar.right.as_slice(),
            RIGHT_CONFIG_ORDER_OFFSET,
        ),
    ] {
        for (idx, raw_key) in keys.iter().take(MAX_LANE_ITEMS).enumerate() {
            let key = raw_key.trim();
            if key.is_empty() {
                continue;
            }
            if let Some(mut item) = resolve_widget(
                key,
                lane,
                order_offset.saturating_add(idx),
                status,
                host_segments,
                theme,
                cell_cap,
            ) {
                if key == "exit" && status.last_exit != 0 {
                    item.priority = CRITICAL_EXIT;
                    item.critical = true;
                    exit_rendered_in_lane = true;
                }
                items.push(item);
            }
        }
    }

    // Automatic critical badges: risk, nonzero exit (if not already in a lane),
    // and plugin notice, in legacy priority order.
    if let Some(severity) = status.risk {
        let role = match severity {
            RiskSeverity::Caution => Role::RiskCaution,
            RiskSeverity::Danger => Role::RiskDanger,
        };
        let spans = vec![span(format!("[{}]", severity.badge()), role)];
        let width = spans_width(&spans);
        items.push(RenderedItem {
            lane: Lane::Right,
            order: 0,
            priority: CRITICAL_RISK,
            critical: true,
            spans,
            width,
        });
    }

    if status.last_exit != 0
        && !exit_rendered_in_lane
        && let Some(spans) = build_exit_spans(status, cell_cap)
    {
        let width = spans_width(&spans);
        items.push(RenderedItem {
            lane: Lane::Right,
            order: 1,
            priority: CRITICAL_EXIT,
            critical: true,
            spans,
            width,
        });
    }

    if let Some(plugin) = sanitize_optional_text(status.plugin_badge.as_deref(), cell_cap) {
        let spans = vec![span(plugin, Role::StatusBadge)];
        let width = spans_width(&spans);
        items.push(RenderedItem {
            lane: Lane::Right,
            order: 2,
            priority: CRITICAL_PLUGIN,
            critical: true,
            spans,
            width,
        });
    }

    items
}

fn resolve_widget(
    key: &str,
    lane: Lane,
    order: usize,
    status: &StatusView,
    host_segments: &[StatusSegment],
    theme: &Theme,
    cell_cap: u16,
) -> Option<RenderedItem> {
    if let Some(segment) = host_segments.iter().find(|seg| seg.name == key) {
        return build_host_item(segment, lane, order, status.bar.icons, cell_cap);
    }

    let (spans, priority, critical) = match key {
        "directory" => {
            let cwd = sanitize_text(&status.cwd, cell_cap);
            if text_width(&cwd) == 0 {
                return None;
            }
            (vec![span(cwd, Role::StatusCwd)], PRIO_DIRECTORY, false)
        }
        "git" => {
            let git = status.git.as_ref()?;
            let spans = build_git_spans(git, status.bar.icons, theme, cell_cap)?;
            (spans, PRIO_GIT, false)
        }
        "venv" => {
            let venv = sanitize_optional_text(status.venv.as_deref(), cell_cap)?;
            (
                vec![span(format!("({venv})"), Role::StatusBadge)],
                PRIO_VENV,
                false,
            )
        }
        "ssh" => {
            if !status.is_ssh {
                return None;
            }
            (vec![span("[ssh]", Role::StatusBadge)], PRIO_SSH, false)
        }
        "shell" => {
            let shell = sanitize_text(&status.bar.shell, cell_cap);
            if text_width(&shell) == 0 {
                return None;
            }
            (vec![span(shell, Role::StatusBadge)], PRIO_SHELL, false)
        }
        "exit" => {
            let spans = build_exit_spans(status, cell_cap)?;
            (spans, CRITICAL_EXIT, true)
        }
        "jobs" => {
            if status.jobs == 0 {
                return None;
            }
            let text = if status.bar.icons {
                format!("⚙ {}", status.jobs)
            } else {
                format!("jobs:{}", status.jobs)
            };
            (vec![span(text, Role::StatusJobs)], PRIO_JOBS, false)
        }
        "duration" => {
            let duration = sanitize_optional_text(status.duration_label.as_deref(), cell_cap)?;
            (
                vec![span(duration, Role::StatusDuration)],
                PRIO_DURATION,
                false,
            )
        }
        _ => return None,
    };

    let width = spans_width(&spans);
    (width > 0).then_some(RenderedItem {
        lane,
        order,
        priority,
        critical,
        spans,
        width,
    })
}

fn build_host_item(
    segment: &StatusSegment,
    lane: Lane,
    order: usize,
    icons: bool,
    cell_cap: u16,
) -> Option<RenderedItem> {
    let text = sanitize_text(&segment.text, cell_cap);
    if text_width(&text) == 0 {
        return None;
    }
    let role = style_role(&segment.style);
    let label = if icons {
        let icon = sanitize_text(&segment.icon, MAX_ICON_CELLS);
        if text_width(&icon) > 0 {
            format!("{icon} {text}")
        } else {
            text
        }
    } else {
        text
    };
    let spans = vec![span(label, role)];
    let width = spans_width(&spans);
    (width > 0).then_some(RenderedItem {
        lane,
        order,
        priority: u16::from(segment.priority),
        critical: false,
        spans,
        width,
    })
}

fn build_git_spans(
    git: &GitStatusInfo,
    icons: bool,
    theme: &Theme,
    cell_cap: u16,
) -> Option<Vec<StyledSpan>> {
    let branch = sanitize_text(&git.branch, cell_cap);
    if text_width(&branch) == 0 {
        return None;
    }
    let dirty = git
        .staged
        .saturating_add(git.unstaged)
        .saturating_add(git.untracked);
    let branch_role = if dirty == 0 {
        Role::StatusGitClean
    } else {
        Role::StatusGitDirty
    };
    let head = if icons {
        format!("{} {branch}", theme.glyph(Glyph::GitBranch))
    } else {
        branch
    };
    let mut out = vec![span(head, branch_role)];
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
    Some(out)
}

fn build_exit_spans(status: &StatusView, cell_cap: u16) -> Option<Vec<StyledSpan>> {
    if status.last_exit == 0 {
        return None;
    }
    let mut text = format!("✘ {}", status.last_exit);
    if let Some(signal) = sanitize_optional_text(status.last_signal.as_deref(), cell_cap) {
        text.push(' ');
        text.push_str(&signal);
    }
    Some(vec![span(text, Role::StatusExitError)])
}

/// Maps a semantic style name from `StatusSegment.style` to a theme [`Role`].
fn style_role(style: &str) -> Role {
    match style.trim().to_ascii_lowercase().as_str() {
        "accent" => Role::SelectionAccent,
        "muted" | "dim" | "dimmed" => Role::Dimmed,
        "success" | "ok" => Role::StatusExitOk,
        "warning" | "warn" | "caution" => Role::RiskCaution,
        "danger" | "error" => Role::RiskDanger,
        _ => Role::Default,
    }
}

/// Builds the sanitized separator span, falling back to a single space when empty.
fn build_separator(raw: &str) -> StyledSpan {
    let text = sanitize_separator(raw);
    if text_width(&text) == 0 {
        return span(" ", Role::Default);
    }
    let role = if text.chars().all(|c| c == ' ') {
        Role::Default
    } else {
        Role::Dimmed
    };
    span(text, role)
}

/// Drops low-priority optional items first, then truncates a sole remaining
/// optional item if room allows, and finally fits critical badges in priority
/// order if even critical badges exceed `max_width`.
///
/// Returns the surviving items and whether anything was dropped or truncated.
fn prune_to_fit(
    mut items: Vec<RenderedItem>,
    max_width: u16,
    sep_width: u16,
) -> (Vec<RenderedItem>, bool) {
    if total_layout_width(&items, sep_width) <= max_width {
        return (items, false);
    }

    let mut dropped_or_truncated = false;

    while total_layout_width(&items, sep_width) > max_width {
        let opt_count = items.iter().filter(|item| !item.critical).count();
        if opt_count == 0 {
            break;
        }
        if opt_count == 1 {
            let Some(opt_idx) = items.iter().position(|item| !item.critical) else {
                break;
            };
            let crit_width = total_layout_width_filtered(&items, sep_width, |item| item.critical);
            let has_critical = items.iter().any(|item| item.critical);
            let opt_lane = items.get(opt_idx).map_or(Lane::Left, |item| item.lane);
            let overhead = if !has_critical {
                0
            } else if items
                .iter()
                .any(|item| item.critical && item.lane == opt_lane)
            {
                sep_width
            } else {
                GAP
            };
            let budget = max_width.saturating_sub(crit_width.saturating_add(overhead));
            let min_needed = if has_critical { MIN_TRUNCATED_CELLS } else { 1 };
            if crit_width <= max_width && budget >= min_needed {
                if let Some(opt) = items.get_mut(opt_idx) {
                    let truncated = fit_spans(std::mem::take(&mut opt.spans), budget);
                    opt.width = spans_width(&truncated);
                    opt.spans = truncated;
                }
                dropped_or_truncated = true;
                break;
            }
            items.remove(opt_idx);
            dropped_or_truncated = true;
            break;
        }

        let weakest_idx = items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.critical)
            .min_by_key(|(_, item)| (item.priority, item.lane.keep_rank(), Reverse(item.order)))
            .map(|(idx, _)| idx);

        if let Some(idx) = weakest_idx {
            items.remove(idx);
            dropped_or_truncated = true;
        } else {
            break;
        }
    }

    if total_layout_width(&items, sep_width) > max_width {
        items = fit_critical_only(items, max_width, sep_width);
        dropped_or_truncated = true;
    }

    (items, dropped_or_truncated)
}

/// Fits critical badges in descending priority order when even critical badges
/// alone exceed `max_width`. If the #1 critical badge alone overflows, it is
/// truncated to `max_width` so the row never overflows.
fn fit_critical_only(
    mut items: Vec<RenderedItem>,
    max_width: u16,
    sep_width: u16,
) -> Vec<RenderedItem> {
    items.sort_by_key(|item| Reverse((item.priority, item.lane.keep_rank(), Reverse(item.order))));
    let mut kept: Vec<RenderedItem> = Vec::new();
    for mut item in items {
        kept.push(item.clone());
        if total_layout_width(&kept, sep_width) <= max_width {
            continue;
        }
        kept.pop();
        if kept.is_empty() && max_width > 0 {
            let truncated = fit_spans(std::mem::take(&mut item.spans), max_width);
            item.width = spans_width(&truncated);
            item.spans = truncated;
            if item.width > 0 {
                kept.push(item);
            }
        }
    }
    kept
}

fn total_layout_width(items: &[RenderedItem], sep_width: u16) -> u16 {
    total_layout_width_filtered(items, sep_width, |_| true)
}

fn total_layout_width_filtered(
    items: &[RenderedItem],
    sep_width: u16,
    predicate: impl Fn(&RenderedItem) -> bool,
) -> u16 {
    let mut lane_widths = [0_u16; 3];
    let mut lane_counts = [0_u16; 3];
    for item in items.iter().filter(|item| predicate(item)) {
        let idx = match item.lane {
            Lane::Left => 0,
            Lane::Center => 1,
            Lane::Right => 2,
        };
        if let Some(w) = lane_widths.get_mut(idx) {
            *w = w.saturating_add(item.width);
        }
        if let Some(c) = lane_counts.get_mut(idx) {
            *c = c.saturating_add(1);
        }
    }

    let mut total = 0_u16;
    let mut non_empty_lanes = 0_u16;
    for idx in 0..3 {
        let count = lane_counts.get(idx).copied().unwrap_or(0);
        if count > 0 {
            let width = lane_widths.get(idx).copied().unwrap_or(0);
            let seps = count.saturating_sub(1).saturating_mul(sep_width);
            total = total.saturating_add(width).saturating_add(seps);
            non_empty_lanes = non_empty_lanes.saturating_add(1);
        }
    }
    let inter_lane = non_empty_lanes.saturating_sub(1).saturating_mul(GAP);
    total.saturating_add(inter_lane)
}

fn join_lane(items: &[RenderedItem], lane: Lane, separator: &StyledSpan) -> Vec<StyledSpan> {
    let mut out = Vec::new();
    let mut first = true;
    for item in items.iter().filter(|item| item.lane == lane) {
        if !first {
            out.push(separator.clone());
        }
        first = false;
        out.extend(item.spans.iter().cloned());
    }
    out
}

// ---------------------------------------------------------------------------
// Input sanitization (ANSI escapes, control chars, bidi/invisible text)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscState {
    Ground,
    Escape,
    EscapeIntermediate,
    Csi,
    Osc,
    Str,
    StringEscape,
}

fn sanitize_optional_text(raw: Option<&str>, max_cells: u16) -> Option<String> {
    let text = sanitize_text(raw?, max_cells);
    (text_width(&text) > 0).then_some(text)
}

/// Strips terminal escape sequences, control characters, and invisible/bidi
/// codepoints, collapsing whitespace runs into single spaces and trimming ends.
fn sanitize_text(raw: &str, max_cells: u16) -> String {
    let mut out = String::new();
    let mut used_cells: u16 = 0;
    let mut pending_space = false;

    for_each_visible_char(raw, |ch| {
        if matches!(ch, '\n' | '\r' | '\t' | ' ') || ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            return true;
        }
        if ch.is_control() || is_blocked_invisible(ch) {
            return true;
        }
        let width = char_width(ch);
        // Drop orphan combining/zero-width marks that have no visible base char.
        if width == 0 && (out.is_empty() || pending_space) {
            return true;
        }
        let space_cost = u16::from(pending_space);
        if used_cells.saturating_add(space_cost).saturating_add(width) > max_cells {
            return false;
        }
        if pending_space {
            out.push(' ');
            used_cells = used_cells.saturating_add(1);
            pending_space = false;
        }
        out.push(ch);
        used_cells = used_cells.saturating_add(width);
        true
    });

    out
}

/// Sanitizes a configured separator while preserving intentional spaces.
fn sanitize_separator(raw: &str) -> String {
    let mut out = String::new();
    let mut used_cells: u16 = 0;

    for_each_visible_char(raw, |ch| {
        if ch.is_control() || is_blocked_invisible(ch) {
            return true;
        }
        let width = char_width(ch);
        if width == 0 && (out.is_empty() || out.ends_with(' ')) {
            return true;
        }
        if used_cells.saturating_add(width) > MAX_SEPARATOR_CELLS {
            return false;
        }
        out.push(ch);
        used_cells = used_cells.saturating_add(width);
        true
    });

    out
}

/// Extra invisible/spoofing codepoints blocked alongside [`is_invisible`].
const fn is_blocked_invisible(ch: char) -> bool {
    is_invisible(ch) || matches!(ch, '\u{FFFC}' | '\u{E0000}'..='\u{E007F}')
}

/// Iterates over non-escape characters of `raw` (bounded by [`MAX_SCAN_CHARS`]),
/// stripping CSI, OSC, DCS/SOS/PM/APC, and 2-byte/nF ESC sequences.
fn for_each_visible_char(raw: &str, mut sink: impl FnMut(char) -> bool) {
    let mut state = EscState::Ground;
    for ch in raw.chars().take(MAX_SCAN_CHARS) {
        match state {
            EscState::Ground => match ch {
                '\u{1b}' => state = EscState::Escape,
                '\u{9b}' => state = EscState::Csi,
                '\u{9d}' => state = EscState::Osc,
                '\u{90}' | '\u{98}' | '\u{9e}' | '\u{9f}' => state = EscState::Str,
                _ => {
                    if !sink(ch) {
                        break;
                    }
                }
            },
            EscState::Escape => match ch {
                '[' => state = EscState::Csi,
                ']' => state = EscState::Osc,
                'P' | 'X' | '^' | '_' => state = EscState::Str,
                '\u{20}'..='\u{2f}' => state = EscState::EscapeIntermediate,
                '\u{1b}' => state = EscState::Escape,
                _ => state = EscState::Ground,
            },
            EscState::EscapeIntermediate => match ch {
                '\u{20}'..='\u{2f}' => {}
                '\u{1b}' => state = EscState::Escape,
                _ => state = EscState::Ground,
            },
            EscState::Csi => match ch {
                '\u{20}'..='\u{3f}' => {}
                '\u{1b}' => state = EscState::Escape,
                _ => state = EscState::Ground,
            },
            EscState::Osc => match ch {
                '\u{07}' | '\u{9c}' => state = EscState::Ground,
                '\u{1b}' => state = EscState::StringEscape,
                _ => {}
            },
            EscState::Str => match ch {
                '\u{9c}' => state = EscState::Ground,
                '\u{1b}' => state = EscState::StringEscape,
                _ => {}
            },
            EscState::StringEscape => match ch {
                '[' => state = EscState::Csi,
                ']' => state = EscState::Osc,
                'P' | 'X' | '^' | '_' => state = EscState::Str,
                '\u{1b}' => state = EscState::Escape,
                // `\` completes ST; any other byte exits the string state.
                _ => state = EscState::Ground,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use zdeck_core::{GitStatusInfo, RiskSeverity, StatusBar, StatusSegment, StatusView};

    use super::{render_standard_status, render_status};
    use crate::theme::Theme;

    fn sample_status() -> StatusView {
        StatusView {
            bar: StatusBar {
                left: vec!["shell".to_owned(), "directory".to_owned()],
                center: vec!["project".to_owned()],
                right: vec!["clock".to_owned()],
                separator: " · ".to_owned(),
                icons: true,
                shell: "zsh".to_owned(),
                segments: vec![
                    StatusSegment {
                        name: "project".to_owned(),
                        text: "zdeck".to_owned(),
                        style: "accent".to_owned(),
                        priority: 120,
                        icon: String::new(),
                    },
                    StatusSegment {
                        name: "clock".to_owned(),
                        text: "18:53".to_owned(),
                        style: "muted".to_owned(),
                        priority: 40,
                        icon: String::new(),
                    },
                ],
                ..StatusBar::default()
            },
            cwd: "~/projects/zdeck".to_owned(),
            git: Some(GitStatusInfo {
                branch: "main".to_owned(),
                detached: false,
                staged: 1,
                unstaged: 0,
                untracked: 0,
                ahead: 1,
                behind: 0,
            }),
            last_exit: 1,
            last_signal: None,
            duration_label: Some("2.1s".to_owned()),
            jobs: 1,
            venv: Some("py".to_owned()),
            is_ssh: true,
            risk: Some(RiskSeverity::Caution),
            plugin_badge: Some("1 plugin".to_owned()),
            shortcut_hint: Some("Alt-T tasks".to_owned()),
        }
    }

    #[test]
    fn render_standard_status_ignores_configured_bar_lanes() {
        let configured = sample_status();
        let legacy = StatusView {
            bar: StatusBar::default(),
            ..configured.clone()
        };
        let theme = Theme::default_ansi();

        let mut term_std = Terminal::new(TestBackend::new(100, 1)).unwrap();
        term_std
            .draw(|frame| render_standard_status(frame, frame.area(), &configured, &theme))
            .unwrap();

        let mut term_legacy = Terminal::new(TestBackend::new(100, 1)).unwrap();
        term_legacy
            .draw(|frame| render_status(frame, frame.area(), &legacy, &theme))
            .unwrap();

        assert_eq!(term_std.backend().buffer(), term_legacy.backend().buffer());
    }
}
