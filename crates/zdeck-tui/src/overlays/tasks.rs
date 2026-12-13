//! Project task rows: optional workspace group headers, the command in an
//! aligned column, a recognizable package label beside workspace tasks, its
//! description muted beside it, and fuzzy highlights in every searched field.
//!
//! The command always wins space. Descriptions start at one shared column so
//! the commands read as a list; a command wider than that column pushes its own
//! package label and description right. Descriptions are dropped first, then
//! package labels shrink or drop before the command is ever cut.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use zdeck_core::{OverlayRowView, Role, StyledSpan};

use crate::theme::Theme;
use crate::widgets::row::{
    clean_width, content_frame, draw_row_spans, fill_bar, highlighted, paint_accent,
};

/// Blank cells between adjacent columns (command, package label, description).
const GAP: u16 = 2;
/// Narrowest description worth showing; anything less is dropped.
const MIN_DESCRIPTION_CELLS: u16 = 8;
/// Narrowest truncated package label worth showing beside a command.
const MIN_BADGE_CELLS: u16 = 4;
/// Cap on the shared package label column so long labels do not starve descriptions.
const MAX_BADGE_CELLS: u16 = 24;
/// Header drawn above local tasks (`workspace == None`) when workspace tasks are also shown.
const LOCAL_GROUP_HEADER: &str = "Local";

/// One visual line inside the task list: either a workspace group header or a task row.
enum TaskLine<'a> {
    Header {
        text: &'a str,
        match_indices: Vec<usize>,
    },
    Row {
        row: &'a OverlayRowView,
        badge: Option<&'a str>,
        matches: RowMatches,
    },
}

/// Fuzzy match indices split across the three searched fields of a task row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct RowMatches {
    command: Vec<usize>,
    description: Vec<usize>,
    workspace: Vec<usize>,
}

/// Shared column layout of every visible task row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Columns {
    /// Cells between the gutter and the right pad.
    content: u16,
    /// Width of the aligned command column, when badges or descriptions are shown.
    command: Option<u16>,
    /// Width of the aligned package label column, when workspace rows are present.
    badge: u16,
}

impl Columns {
    /// Aligns companion columns after the widest command that carries a package
    /// label or description, capped at two thirds of the row so outliers do not
    /// starve every other row.
    fn new(rows: &[OverlayRowView], width: u16) -> Self {
        let (_, content) = content_frame(width);
        let badge_widths: Vec<u16> = rows
            .iter()
            .filter_map(|row| workspace_label(row).map(|label| badge_for_label(label, rows)))
            .map(clean_width)
            .collect();
        let max_badge = badge_widths.iter().copied().max().unwrap_or(0);
        let min_badge = badge_widths.iter().copied().min().unwrap_or(0);
        let badge = max_badge.min((content / 3).min(MAX_BADGE_CELLS));
        let min_companion = if min_badge > 0 {
            min_badge.min(MIN_BADGE_CELLS)
        } else {
            MIN_DESCRIPTION_CELLS
        };
        let command = rows
            .iter()
            .filter(|row| workspace_label(row).is_some() || description(row).is_some())
            .map(|row| clean_width(&row.primary))
            .max()
            .map(|widest| widest.min(content.saturating_sub(content / 3)))
            .filter(|column| content.saturating_sub(*column).saturating_sub(GAP) >= min_companion);
        Self {
            content,
            command,
            badge,
        }
    }
}

/// Renders the visible task rows, grouped by workspace when any workspace row
/// is present, keeping the selected row inside `area`.
pub(super) fn render_rows(buf: &mut Buffer, area: Rect, rows: &[OverlayRowView], theme: &Theme) {
    if area.width == 0 || area.height == 0 || rows.is_empty() {
        return;
    }
    let columns = Columns::new(rows, area.width);
    let lines = task_lines(rows);
    let visible = window_lines(&lines, usize::from(area.height));
    for (line, y) in visible.iter().zip(area.y..area.bottom()) {
        match line {
            TaskLine::Header {
                text,
                match_indices,
            } => paint_header(buf, area, y, text, match_indices, theme),
            TaskLine::Row {
                row,
                badge,
                matches,
            } => paint_task(buf, area, y, row, *badge, matches, columns, theme),
        }
    }
}

/// Interleaves workspace group headers whenever consecutive rows belong to a
/// different workspace, omitting headers entirely when every row is local.
fn task_lines(rows: &[OverlayRowView]) -> Vec<TaskLine<'_>> {
    let grouped = rows.iter().any(|row| workspace_label(row).is_some());
    let mut prepared: Vec<(&OverlayRowView, Option<&str>, Option<&str>, RowMatches)> = rows
        .iter()
        .map(|row| {
            let ws = workspace_label(row);
            let badge = ws.map(|label| badge_for_label(label, rows));
            let matches = split_matches(
                &row.match_indices,
                row.primary.chars().count(),
                description(row).map(|text| text.chars().count()),
                ws.is_some(),
            );
            (row, ws, badge, matches)
        })
        .collect();

    if !grouped {
        return prepared
            .into_iter()
            .map(|(row, _, badge, matches)| TaskLine::Row {
                row,
                badge,
                matches,
            })
            .collect();
    }

    let mut lines = Vec::with_capacity(prepared.len().saturating_mul(2));
    let mut index = 0usize;
    while let Some((_, group, _, _)) = prepared.get(index) {
        let group = *group;
        let group_start = index;
        let mut group_end = index.saturating_add(1);
        while prepared
            .get(group_end)
            .is_some_and(|(_, next_group, _, _)| *next_group == group)
        {
            group_end = group_end.saturating_add(1);
        }

        let header_matches = if group.is_some() {
            let mut merged = Vec::new();
            for (_, _, _, matches) in prepared.get(group_start..group_end).unwrap_or(&[]) {
                merged.extend_from_slice(&matches.workspace);
            }
            merged.sort_unstable();
            merged.dedup();
            merged
        } else {
            Vec::new()
        };
        lines.push(TaskLine::Header {
            text: group.unwrap_or(LOCAL_GROUP_HEADER),
            match_indices: header_matches,
        });

        for entry in prepared.get_mut(group_start..group_end).unwrap_or(&mut []) {
            lines.push(TaskLine::Row {
                row: entry.0,
                badge: entry.2,
                matches: std::mem::take(&mut entry.3),
            });
        }
        index = group_end;
    }
    lines
}

/// Keeps at most `max_lines` visual lines while guaranteeing the selected row
/// stays visible and avoiding a dangling header at the bottom.
fn window_lines<'a>(lines: &'a [TaskLine<'a>], max_lines: usize) -> &'a [TaskLine<'a>] {
    if max_lines == 0 || lines.is_empty() {
        return &[];
    }
    let selected_line = lines
        .iter()
        .position(|line| matches!(line, TaskLine::Row { row, .. } if row.selected));
    let start = match selected_line {
        Some(selected) if selected >= max_lines => {
            selected.saturating_add(1).saturating_sub(max_lines)
        }
        _ => 0,
    };
    let mut end = start.saturating_add(max_lines).min(lines.len());
    if end > start.saturating_add(1)
        && matches!(
            lines.get(end.saturating_sub(1)),
            Some(TaskLine::Header { .. })
        )
    {
        end = end.saturating_sub(1);
    }
    lines.get(start..end).unwrap_or(&[])
}

fn paint_header(
    buf: &mut Buffer,
    area: Rect,
    y: u16,
    text: &str,
    match_indices: &[usize],
    theme: &Theme,
) {
    if area.width == 0 {
        return;
    }
    let indent = u16::from(area.width > 2);
    let x = area.x.saturating_add(indent);
    let width = area.right().saturating_sub(x);
    let spans = highlighted(text, match_indices, width, Role::MenuHeader);
    draw_row_spans(buf, x, y, &spans, width, false, theme);
}

#[allow(clippy::too_many_arguments)]
fn paint_task(
    buf: &mut Buffer,
    area: Rect,
    y: u16,
    row: &OverlayRowView,
    badge: Option<&str>,
    matches: &RowMatches,
    columns: Columns,
    theme: &Theme,
) {
    if area.width == 0 {
        return;
    }
    let (gutter, _) = content_frame(area.width);
    if row.selected {
        fill_bar(buf, area.x, y, area.width, theme);
        if gutter > 0 {
            paint_accent(buf, area.x, y, theme);
        }
    }
    let (base, badge_role, description_role) = if row.selected {
        (
            Role::MenuItemSelected,
            Role::MenuItemSelected,
            Role::MenuItemSelected,
        )
    } else {
        (Role::MenuItem, Role::MenuTagUser, Role::MenuDescription)
    };

    let natural = clean_width(&row.primary);
    let mut spans = highlighted(&row.primary, &matches.command, columns.content, base);
    if let Some(column) = columns.command
        && natural <= columns.content
    {
        let start = natural.max(column).saturating_add(GAP);
        let room = columns.content.saturating_sub(start);
        match (badge, description(row)) {
            (Some(badge_text), desc) => {
                let min_badge = clean_width(badge_text).min(MIN_BADGE_CELLS);
                if min_badge > 0 && room >= min_badge {
                    let keep_room_for_desc = desc.is_some()
                        && room
                            >= columns
                                .badge
                                .max(min_badge)
                                .saturating_add(GAP)
                                .saturating_add(MIN_DESCRIPTION_CELLS);
                    let badge_budget = if keep_room_for_desc {
                        columns.badge.max(min_badge).min(room)
                    } else {
                        room
                    };
                    let padding = start.saturating_sub(natural);
                    spans.push(StyledSpan::new(
                        " ".repeat(usize::from(padding)),
                        description_role,
                    ));
                    let badge_spans =
                        highlighted(badge_text, &matches.workspace, badge_budget, badge_role);
                    let badge_drawn = badge_spans.iter().fold(0_u16, |acc, span| {
                        acc.saturating_add(clean_width(&span.text))
                    });
                    spans.extend(badge_spans);

                    if let Some(text) = desc {
                        let desc_start = start
                            .saturating_add(badge_drawn.max(columns.badge))
                            .saturating_add(GAP);
                        let desc_room = columns.content.saturating_sub(desc_start);
                        if desc_room >= MIN_DESCRIPTION_CELLS {
                            let desc_pad =
                                desc_start.saturating_sub(start.saturating_add(badge_drawn));
                            spans.push(StyledSpan::new(
                                " ".repeat(usize::from(desc_pad)),
                                description_role,
                            ));
                            spans.extend(highlighted(
                                text,
                                &matches.description,
                                desc_room,
                                description_role,
                            ));
                        }
                    }
                }
            }
            (None, Some(text)) if room >= MIN_DESCRIPTION_CELLS => {
                let padding = start.saturating_sub(natural);
                spans.push(StyledSpan::new(
                    " ".repeat(usize::from(padding)),
                    description_role,
                ));
                spans.extend(highlighted(
                    text,
                    &matches.description,
                    room,
                    description_role,
                ));
            }
            (None, _) => {}
        }
    }
    let x = area.x.saturating_add(gutter);
    draw_row_spans(buf, x, y, &spans, columns.content, row.selected, theme);
}

/// The row's workspace label, unless it is missing or blank.
fn workspace_label(row: &OverlayRowView) -> Option<&str> {
    row.meta
        .label
        .as_deref()
        .filter(|text| !text.trim().is_empty())
}

/// Short package label shown beside each workspace row.
///
/// Labels shaped like `"web · packages/web"` shorten to `"web"` when no other
/// visible workspace shares that short prefix; otherwise the full label is kept.
fn badge_for_label<'a>(label: &'a str, rows: &[OverlayRowView]) -> &'a str {
    let short = short_workspace_label(label);
    if short == label {
        return label;
    }
    let collides = rows
        .iter()
        .filter_map(workspace_label)
        .any(|other| other != label && short_workspace_label(other) == short);
    if collides { label } else { short }
}

fn short_workspace_label(label: &str) -> &str {
    label
        .split_once(" · ")
        .map(|(name, _)| name)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(label)
}

/// The row's description, unless it is missing or blank.
fn description(row: &OverlayRowView) -> Option<&str> {
    row.secondary
        .as_deref()
        .filter(|text| !text.trim().is_empty())
}

/// Splits indices into the searched `command[ description][ workspace]` text
/// into command, description, and workspace indices.
///
/// Present fields are joined with single spaces, so separator indices are
/// dropped and each following field restarts at index `0`.
fn split_matches(
    indices: &[usize],
    command_chars: usize,
    description_chars: Option<usize>,
    has_workspace: bool,
) -> RowMatches {
    let command = indices
        .iter()
        .copied()
        .filter(|index| *index < command_chars)
        .collect();

    let mut next_start = command_chars.saturating_add(1);
    let description = description_chars.map_or_else(Vec::new, |desc_len| {
        let desc_end = next_start.saturating_add(desc_len);
        let matched = indices
            .iter()
            .copied()
            .filter(|index| *index >= next_start && *index < desc_end)
            .map(|index| index.saturating_sub(next_start))
            .collect();
        next_start = desc_end.saturating_add(1);
        matched
    });

    let workspace = if has_workspace {
        indices
            .iter()
            .copied()
            .filter_map(|index| index.checked_sub(next_start))
            .collect()
    } else {
        Vec::new()
    };

    RowMatches {
        command,
        description,
        workspace,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_split_around_the_separator() {
        // "just test Run tests": command "just test" has 9 chars, separator at 9.
        let split = split_matches(&[0, 5, 9, 10, 14], 9, Some(9), false);
        assert_eq!(split.command, vec![0, 5]);
        assert_eq!(split.description, vec![0, 4]);
        assert_eq!(split.workspace, Vec::<usize>::new());
    }

    #[test]
    fn matches_count_chars_not_bytes() {
        // "ünï x": command has 3 chars even though it is 5 bytes.
        let split = split_matches(&[2, 4], 3, Some(1), false);
        assert_eq!(split.command, vec![2]);
        assert_eq!(split.description, vec![0]);
    }

    #[test]
    fn matches_split_across_command_description_and_workspace() {
        // "npm run build Build app web · packages/web"
        //  0..13         14..23    24..42
        let split = split_matches(&[8, 13, 20, 23, 24, 30], 13, Some(9), true);
        assert_eq!(split.command, vec![8]);
        assert_eq!(split.description, vec![6]);
        assert_eq!(split.workspace, vec![0, 6]);

        // Without description: "npm run build web · packages/web" (workspace starts at 14).
        let split = split_matches(&[0, 13, 14, 16], 13, None, true);
        assert_eq!(split.command, vec![0]);
        assert_eq!(split.description, Vec::<usize>::new());
        assert_eq!(split.workspace, vec![0, 2]);
    }
}
