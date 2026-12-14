//! Responsive key-hint footers for bordered drawers and overlays.
//!
//! Hints are split on `" · "` and fitted to the available border width so narrow
//! terminals keep the essential controls (primary confirm and cancel) instead of
//! dropping the footer altogether. Key tokens are styled in [`Role::MenuHeader`]
//! (bold under `NO_COLOR`) and action verbs in [`Role::MenuDescription`] (dimmed
//! under `NO_COLOR`), keeping shortcuts legible without adding background fills.

use ratatui::text::{Line, Span};
use zdeck_core::{Role, StyledSpan};

use super::row::{clean, head_fit};
use super::text::text_width;
use crate::icons::IconMode;
use crate::theme::Theme;

/// Input separator used by core and widget footer strings.
const INPUT_SEPARATOR: &str = " · ";
/// Display separator in Unicode and Nerd Font modes.
const UNICODE_SEPARATOR: &str = " · ";
/// Display separator in plain ASCII mode.
const ASCII_SEPARATOR: &str = " | ";
/// Border cells left outside the footer: two corners plus one border cell each side.
const BORDER_RESERVE: u16 = 4;
/// Leading and trailing padding spaces inside the footer label.
const PAD_CELLS: u16 = 2;
/// Minimum inner cells needed before truncating a single-segment notice.
const MIN_NOTICE_CELLS: u16 = 8;

/// Builds a right-alignable footer line fitted inside a `width`-cell bordered box.
///
/// Returns `None` when `hint` is blank or the box is too narrow to show a useful
/// control without crowding the corners.
pub fn footer_line(hint: &str, width: u16, theme: &Theme) -> Option<Line<'static>> {
    let cleaned = clean(hint);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }

    let room = width
        .saturating_sub(BORDER_RESERVE)
        .saturating_sub(PAD_CELLS);
    if room < 3 {
        return None;
    }

    let sep = separator(theme);
    let sep_width = text_width(sep);
    let selected = fit_segments(trimmed, room, sep_width)?;
    if selected.is_empty() {
        return None;
    }

    Some(style_footer(&selected, sep, theme))
}

const fn separator(theme: &Theme) -> &'static str {
    match theme.icon_mode() {
        IconMode::Ascii => ASCII_SEPARATOR,
        IconMode::Unicode | IconMode::NerdFont => UNICODE_SEPARATOR,
    }
}

/// Chooses the highest-value footer segments that fit in `room` cells.
///
/// When the full hint fits, every segment is kept verbatim. Otherwise segments
/// are admitted by control priority (confirm, cancel, other shortcuts, context,
/// navigation) while preserving their original display order. On very narrow
/// terminals the cancel verb or multi-word primary verb compacts so both
/// primary and cancel controls survive as long as possible.
fn fit_segments(hint: &str, room: u16, sep_width: u16) -> Option<Vec<String>> {
    let raw_segments: Vec<&str> = hint
        .split(INPUT_SEPARATOR)
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if raw_segments.is_empty() {
        return None;
    }

    if joined_width(&raw_segments, sep_width) <= room {
        return Some(raw_segments.into_iter().map(str::to_owned).collect());
    }

    if raw_segments.len() == 1 {
        let only = raw_segments.first().copied()?;
        return (room >= MIN_NOTICE_CELLS).then(|| vec![head_fit(only, room)]);
    }

    let priorities: Vec<u8> = raw_segments
        .iter()
        .map(|seg| segment_priority(seg))
        .collect();
    let has_primary = priorities.contains(&0);
    let has_escape = priorities.contains(&1);

    let mut order: Vec<usize> = (0..raw_segments.len()).collect();
    order.sort_by_key(|index| (priorities.get(*index).copied().unwrap_or(u8::MAX), *index));

    let mut keep = vec![false; raw_segments.len()];
    let mut used: u16 = 0;
    for index in order {
        let Some(seg) = raw_segments.get(index) else {
            continue;
        };
        let gap = if used == 0 { 0 } else { sep_width };
        let needed = text_width(seg).saturating_add(gap);
        if used.saturating_add(needed) > room {
            continue;
        }
        used = used.saturating_add(needed);
        if let Some(flag) = keep.get_mut(index) {
            *flag = true;
        }
    }

    let kept_primary = keep
        .iter()
        .zip(&priorities)
        .any(|(&kept, &prio)| kept && prio == 0);
    let kept_escape = keep
        .iter()
        .zip(&priorities)
        .any(|(&kept, &prio)| kept && prio == 1);

    // Full segments fit for both primary and escape (or whichever exist).
    if (!has_primary || kept_primary) && (!has_escape || kept_escape) {
        let chosen = collect_kept(&raw_segments, &keep);
        if !chosen.is_empty() {
            return Some(chosen);
        }
    }

    // Rescue narrow terminals where primary + full escape overflowed: compact
    // escape to "Esc" or shorten a multi-word primary verb before dropping it.
    if let Some(rescued) = rescue_narrow(&raw_segments, &priorities, room, sep_width) {
        return Some(rescued);
    }

    let chosen = collect_kept(&raw_segments, &keep);
    if !chosen.is_empty() {
        return Some(chosen);
    }

    // Final fallback for notice-only hints without key controls.
    let first = raw_segments.first().copied()?;
    (room >= MIN_NOTICE_CELLS).then(|| vec![head_fit(first, room)])
}

fn collect_kept(segments: &[&str], keep: &[bool]) -> Vec<String> {
    segments
        .iter()
        .zip(keep)
        .filter(|(_, kept)| **kept)
        .map(|(seg, _)| (*seg).to_owned())
        .collect()
}

/// Tries compact forms of the primary and cancel controls in original order.
fn rescue_narrow(
    segments: &[&str],
    priorities: &[u8],
    room: u16,
    sep_width: u16,
) -> Option<Vec<String>> {
    let primary_idx = priorities.iter().position(|&p| p == 0);
    let escape_idx = priorities.iter().position(|&p| p == 1);

    let primary = primary_idx.and_then(|i| segments.get(i).copied());
    let escape = escape_idx.and_then(|i| segments.get(i).copied());

    let pair_in_order = |p: &str, e: &str| -> Vec<String> {
        if primary_idx <= escape_idx {
            vec![p.to_owned(), e.to_owned()]
        } else {
            vec![e.to_owned(), p.to_owned()]
        }
    };

    if let (Some(p), Some(e)) = (primary, escape) {
        let p_short = short_primary(p);
        let p_key = key_token(p);
        let e_key = key_token(e);
        let candidates = [
            pair_in_order(p, e_key),
            pair_in_order(&p_short, e),
            pair_in_order(&p_short, e_key),
            vec![p.to_owned()],
            vec![p_short],
            pair_in_order(p_key, e_key),
            vec![p_key.to_owned()],
        ];
        for candidate in candidates {
            if owned_width(&candidate, sep_width) <= room {
                return Some(candidate);
            }
        }
        return None;
    }

    if let Some(p) = primary {
        let p_short = short_primary(p);
        let p_key = key_token(p);
        for candidate in [p.to_owned(), p_short, p_key.to_owned()] {
            if text_width(&candidate) <= room {
                return Some(vec![candidate]);
            }
        }
        return None;
    }

    if let Some(e) = escape {
        let e_key = key_token(e);
        for candidate in [e.to_owned(), e_key.to_owned()] {
            if text_width(&candidate) <= room {
                return Some(vec![candidate]);
            }
        }
    }

    None
}

/// Keeps at most the key token and first verb word (e.g. `"Enter prepare command"` -> `"Enter prepare"`).
fn short_primary(segment: &str) -> String {
    let mut parts = segment.split_whitespace();
    match (parts.next(), parts.next()) {
        (Some(key), Some(verb)) => format!("{key} {verb}"),
        (Some(key), None) => key.to_owned(),
        _ => String::new(),
    }
}

fn key_token(segment: &str) -> &str {
    segment.split_whitespace().next().unwrap_or(segment)
}

fn joined_width(segments: &[&str], sep_width: u16) -> u16 {
    let text = segments
        .iter()
        .fold(0_u16, |acc, seg| acc.saturating_add(text_width(seg)));
    let gaps = u16::try_from(segments.len().saturating_sub(1)).unwrap_or(u16::MAX);
    text.saturating_add(gaps.saturating_mul(sep_width))
}

fn owned_width(segments: &[String], sep_width: u16) -> u16 {
    let text = segments
        .iter()
        .fold(0_u16, |acc, seg| acc.saturating_add(text_width(seg)));
    let gaps = u16::try_from(segments.len().saturating_sub(1)).unwrap_or(u16::MAX);
    text.saturating_add(gaps.saturating_mul(sep_width))
}

/// Keep priority: lower values survive longer as the terminal narrows.
fn segment_priority(segment: &str) -> u8 {
    let first = key_token(segment);
    if matches!(first, "Enter" | "⏎" | "⇥") {
        return 0;
    }
    if first == "Esc" {
        return 1;
    }
    if matches!(first, "Up/Down" | "↑↓" | "Left/Right") {
        return 4;
    }
    if is_key_token(first) {
        return 2;
    }
    3
}

/// Returns `true` when `token` names a keyboard control (`Enter`, `Esc`, `Tab`,
/// `Ctrl-R`, `Alt-P`, `F1`, `⏎`, `⇥`, `↑↓`, etc.).
fn is_key_token(token: &str) -> bool {
    if matches!(
        token,
        "Enter"
            | "Esc"
            | "Tab"
            | "Space"
            | "Up/Down"
            | "Left/Right"
            | "Up"
            | "Down"
            | "Left"
            | "Right"
            | "PgUp"
            | "PgDn"
            | "Home"
            | "End"
            | "Backspace"
            | "⏎"
            | "⇥"
            | "↑↓"
    ) {
        return true;
    }
    if let Some(rest) = token.strip_prefix('F')
        && !rest.is_empty()
        && rest.len() <= 2
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    ["Ctrl-", "Alt-", "Shift-", "Cmd-", "Meta-"]
        .iter()
        .any(|prefix| {
            token
                .strip_prefix(prefix)
                .is_some_and(|rest| !rest.is_empty())
        })
}

/// Splits a key-hint segment into `(key, remainder)` when it begins with a key token.
fn split_key_hint(segment: &str) -> Option<(&str, &str)> {
    let token = segment.split_whitespace().next()?;
    if !is_key_token(token) {
        return None;
    }
    let rest = segment.strip_prefix(token).unwrap_or("");
    Some((token, rest))
}

/// Styles `segments` into a padded border line with distinct key and label roles.
fn style_footer(segments: &[String], sep: &str, theme: &Theme) -> Line<'static> {
    let mut styled: Vec<StyledSpan> =
        Vec::with_capacity(segments.len().saturating_mul(3).saturating_add(2));
    styled.push(StyledSpan::new(" ", Role::MenuBorder));
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 {
            styled.push(StyledSpan::new(sep, Role::MenuBorder));
        }
        if let Some((key, rest)) = split_key_hint(segment) {
            styled.push(StyledSpan::new(key, Role::MenuHeader));
            if !rest.is_empty() {
                styled.push(StyledSpan::new(rest, Role::MenuDescription));
            }
        } else {
            styled.push(StyledSpan::new(segment.as_str(), Role::MenuDescription));
        }
    }
    styled.push(StyledSpan::new(" ", Role::MenuBorder));

    Line::from(
        styled
            .into_iter()
            .map(|span| Span::styled(span.text, theme.style(span.role)))
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(hint: &str, width: u16, theme: &Theme) -> Option<String> {
        footer_line(hint, width, theme).map(|line| {
            line.spans
                .into_iter()
                .map(|span| span.content.into_owned())
                .collect()
        })
    }

    #[test]
    fn actions_footer_degrades_gracefully_across_widths() {
        let theme = Theme::default_ansi();
        let hint = "Enter choose · Up/Down navigate · Esc cancel";
        assert_eq!(
            plain(hint, 60, &theme).as_deref(),
            Some(" Enter choose · Up/Down navigate · Esc cancel ")
        );
        assert_eq!(
            plain(hint, 40, &theme).as_deref(),
            Some(" Enter choose · Esc cancel ")
        );
        assert_eq!(
            plain(hint, 24, &theme).as_deref(),
            Some(" Enter choose · Esc ")
        );
        assert_eq!(plain(hint, 18, &theme).as_deref(), Some(" Enter choose "));
        assert_eq!(plain(hint, 17, &theme).as_deref(), Some(" Enter · Esc "));
        assert_eq!(plain(hint, 10, &theme), None);
    }

    #[test]
    fn multi_action_footer_keeps_controls_in_display_order() {
        let theme = Theme::default_ansi();
        let hint = "Enter insert · Ctrl-E nvim · Tab mark · Esc cancel · Alt-R retry";
        assert_eq!(
            plain(hint, 72, &theme).as_deref(),
            Some(" Enter insert · Ctrl-E nvim · Tab mark · Esc cancel · Alt-R retry ")
        );
        assert_eq!(
            plain(hint, 60, &theme).as_deref(),
            Some(" Enter insert · Ctrl-E nvim · Tab mark · Esc cancel ")
        );
        assert_eq!(
            plain(hint, 48, &theme).as_deref(),
            Some(" Enter insert · Ctrl-E nvim · Esc cancel ")
        );
        assert_eq!(
            plain(hint, 36, &theme).as_deref(),
            Some(" Enter insert · Esc cancel ")
        );
        assert_eq!(
            plain(hint, 24, &theme).as_deref(),
            Some(" Enter insert · Esc ")
        );
    }

    #[test]
    fn long_primary_verb_compacts_instead_of_vanishing() {
        let theme = Theme::default_ansi();
        let hint = "Enter prepare command · Alt-R retry · Esc cancel";
        assert_eq!(
            plain(hint, 26, &theme).as_deref(),
            Some(" Enter prepare · Esc ")
        );
    }

    #[test]
    fn single_segment_notice_truncates_with_ellipsis_on_narrow_width() {
        let theme = Theme::default_ansi();
        assert_eq!(
            plain("Saving this run locally", 20, &theme).as_deref(),
            Some(" Saving this r… ")
        );
        assert_eq!(plain("Saving this run locally", 12, &theme), None);
    }

    #[test]
    fn ascii_icon_mode_uses_ascii_separators() {
        let theme = Theme::default_ansi().with_icon_mode(IconMode::Ascii);
        assert_eq!(
            plain("Enter choose · Esc cancel", 40, &theme).as_deref(),
            Some(" Enter choose | Esc cancel ")
        );
    }

    #[test]
    fn footer_always_fits_inside_border_budget() {
        let theme = Theme::no_color();
        let hints = [
            "Enter choose · Up/Down navigate · Esc cancel",
            "Enter edit · Filter @here @dir @failed @ok · Esc cancel",
            "2 marked · Enter insert · Tab mark · Esc cancel",
            "Enter insert · Ctrl-E nvim · Tab mark · Esc cancel · Alt-R retry",
            "Read only · Esc close",
            "Saving this run locally",
        ];
        for hint in hints {
            for width in 0..=80 {
                if let Some(rendered) = plain(hint, width, &theme) {
                    assert!(
                        text_width(&rendered).saturating_add(BORDER_RESERVE) <= width,
                        "overflow at width {width}: {rendered:?}"
                    );
                }
            }
        }
    }
}
