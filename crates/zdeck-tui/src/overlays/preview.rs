//! Contextual preview pane: syntax-styled lines beside or below the result rows.
//!
//! When the overlay is wide enough, the pane sits right of the rows behind a
//! thin `│` divider, with the list column capped on ultrawide terminals so extra
//! width goes to the preview rather than empty space. On narrow but tall
//! terminals, the pane stacks cleanly beneath the rows behind a `─` divider so
//! contextual previews stay readable without squeezing list rows. When the
//! viewport is cramped in both dimensions, the pane drops and gives the rows the
//! full area.
//!
//! Geometry depends only on the overlay's size, never on the previewed text, so
//! moving the selection repaints the pane in place without rows shifting under
//! the cursor. Every line is clipped to the pane with a breathing margin: tabs
//! expand to four-cell stops, control characters become spaces, a cut line ends
//! in a dim `…`, and a wide character that would straddle the edge is dropped
//! whole. Lines past the bottom collapse into a dim `⋯ N more` marker when the
//! pane is tall enough to spare a row.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;
use zdeck_core::{Role, StyledSpan};

use crate::theme::Theme;

/// Narrowest list column kept beside the preview.
const MIN_LIST_CELLS: u16 = 28;
/// Widest list column kept beside the preview so ultrawide terminals give extra
/// room to contextual code, diffs, and output lines.
const MAX_LIST_CELLS: u16 = 64;
/// Narrowest preview text column worth showing.
const MIN_PREVIEW_CELLS: u16 = 20;
/// Cells taken by the vertical divider and the blank after it.
const DIVIDER_CELLS: u16 = 2;
/// Share of the width given to the list, in percent, before minimums and caps apply.
const LIST_SHARE_PCT: u32 = 52;
/// Shortest body height that can stack a bottom preview below the list (at least
/// 3 list rows, 1 divider row, and 2 preview rows).
const MIN_STACKED_ROWS: u16 = 6;
/// Minimum preview rows in stacked mode.
const MIN_STACKED_PREVIEW_ROWS: u16 = 2;
/// Maximum preview rows in stacked mode so list rows keep priority.
const MAX_STACKED_PREVIEW_ROWS: u16 = 4;
/// Shortest pane that gives up its last row to the overflow marker.
const MIN_OVERFLOW_ROWS: u16 = 3;
/// Tab stop used when expanding tabs in previewed text.
const TAB_STOP: u16 = 4;
/// Vertical divider glyph between the rows and the side pane.
const VERTICAL_DIVIDER: &str = "│";
/// Horizontal divider glyph between the rows and the stacked bottom pane.
const HORIZONTAL_DIVIDER: &str = "─";
/// Marker that ends a clipped preview line.
const ELLIPSIS: &str = "…";

/// Placement of the contextual preview pane inside the overlay body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewPane {
    /// Beside the list rows behind a vertical `│` divider.
    Side { divider_x: u16, pane: Rect },
    /// Below the list rows behind a horizontal `─` divider on narrow-tall viewports.
    Bottom { divider_y: u16, pane: Rect },
}

/// Where the list rows and the optional preview pane go inside the overlay body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Split {
    /// Area for the result rows (or the empty message).
    pub list: Rect,
    /// Placement of the preview pane when it fits.
    pub pane: Option<PreviewPane>,
}

/// Splits `area` between the rows and a preview pane.
///
/// Uses a side-by-side split when wide enough, falls back to a stacked bottom
/// split on narrow-tall terminals, and returns the whole `area` for the list
/// when `has_preview` is false or neither layout fits comfortably.
pub(super) fn split(area: Rect, has_preview: bool) -> Split {
    let whole = Split {
        list: area,
        pane: None,
    };
    if !has_preview || area.height == 0 {
        return whole;
    }

    let side_needed = MIN_LIST_CELLS
        .saturating_add(DIVIDER_CELLS)
        .saturating_add(MIN_PREVIEW_CELLS);
    if area.width >= side_needed {
        let share = u32::from(area.width)
            .saturating_mul(LIST_SHARE_PCT)
            .checked_div(100)
            .unwrap_or(0);
        let max_list = area
            .width
            .saturating_sub(DIVIDER_CELLS)
            .saturating_sub(MIN_PREVIEW_CELLS)
            .min(MAX_LIST_CELLS);
        let list_width = u16::try_from(share)
            .unwrap_or(u16::MAX)
            .clamp(MIN_LIST_CELLS, max_list);
        let divider_x = area.x.saturating_add(list_width);
        let pane_x = divider_x.saturating_add(DIVIDER_CELLS);
        let pane = Rect {
            x: pane_x,
            width: area.right().saturating_sub(pane_x),
            ..area
        };
        return Split {
            list: Rect {
                width: list_width,
                ..area
            },
            pane: Some(PreviewPane::Side { divider_x, pane }),
        };
    }

    if area.width >= MIN_PREVIEW_CELLS && area.height >= MIN_STACKED_ROWS {
        let preview_rows = area
            .height
            .checked_div(3)
            .unwrap_or(MIN_STACKED_PREVIEW_ROWS)
            .clamp(MIN_STACKED_PREVIEW_ROWS, MAX_STACKED_PREVIEW_ROWS);
        let list_rows = area.height.saturating_sub(preview_rows).saturating_sub(1);
        let divider_y = area.y.saturating_add(list_rows);
        let pane = Rect {
            y: divider_y.saturating_add(1),
            height: preview_rows,
            ..area
        };
        return Split {
            list: Rect {
                height: list_rows,
                ..area
            },
            pane: Some(PreviewPane::Bottom { divider_y, pane }),
        };
    }

    whole
}

/// Draws the divider and the preview `lines` into `placement`.
pub(super) fn render_pane(
    buf: &mut Buffer,
    placement: PreviewPane,
    lines: &[Vec<StyledSpan>],
    theme: &Theme,
) {
    let divider_style = theme.style(Role::MenuBorder);
    let (pane, text_x, text_width) = match placement {
        PreviewPane::Side { divider_x, pane } => {
            for y in pane.y..pane.bottom() {
                buf.set_string(divider_x, y, VERTICAL_DIVIDER, divider_style);
            }
            let right_pad = u16::from(pane.width > 4);
            (pane, pane.x, pane.width.saturating_sub(right_pad))
        }
        PreviewPane::Bottom { divider_y, pane } => {
            for x in pane.x..pane.right() {
                buf.set_string(x, divider_y, HORIZONTAL_DIVIDER, divider_style);
            }
            let inset = u16::from(pane.width >= 6);
            (
                pane,
                pane.x.saturating_add(inset),
                pane.width.saturating_sub(inset.saturating_mul(2)),
            )
        }
    };
    if text_width == 0 || pane.height == 0 {
        return;
    }

    let total = lines.len();
    let rows = usize::from(pane.height);
    let overflow = total > rows && pane.height >= MIN_OVERFLOW_ROWS;
    let shown = if overflow {
        rows.saturating_sub(1)
    } else {
        rows
    };
    for (line, y) in lines.iter().take(shown).zip(pane.y..pane.bottom()) {
        let fitted = fit_line(line, text_width);
        draw(buf, text_x, y, &fitted, text_width, theme);
    }
    if overflow {
        let hidden = total.saturating_sub(shown);
        let marker = fit_line(
            &[StyledSpan::new(format!("⋯ {hidden} more"), Role::Dimmed)],
            text_width,
        );
        let y = pane.bottom().saturating_sub(1);
        draw(buf, text_x, y, &marker, text_width, theme);
    }
}

fn draw(buf: &mut Buffer, x: u16, y: u16, spans: &[StyledSpan], width: u16, theme: &Theme) {
    let line = Line::from(
        spans
            .iter()
            .map(|span| Span::styled(span.text.clone(), theme.style(span.role)))
            .collect::<Vec<_>>(),
    );
    buf.set_line(x, y, &line, width);
}

/// Display width of one character; control characters count as zero.
fn char_width(c: char) -> u16 {
    u16::try_from(UnicodeWidthChar::width(c).unwrap_or(0)).unwrap_or(0)
}

/// Sanitizes and clips one preview line to `max` cells.
///
/// Tabs expand to the next [`TAB_STOP`] column, other control characters
/// become one space, and zero-width characters are kept with the character
/// before them. A line wider than `max` keeps whole characters up to one cell
/// short of the edge and ends in a dim ellipsis. Empty spans are dropped.
pub(super) fn fit_line(spans: &[StyledSpan], max: u16) -> Vec<StyledSpan> {
    let mut cells: Vec<(String, u16, Role)> = Vec::new();
    let mut column: u16 = 0;
    for span in spans {
        for c in span.text.chars() {
            if c == '\t' {
                let pad = TAB_STOP.saturating_sub(column.checked_rem(TAB_STOP).unwrap_or(0));
                for _ in 0..pad {
                    cells.push((" ".to_owned(), 1, span.role));
                }
                column = column.saturating_add(pad);
                continue;
            }
            let c = if c.is_control() { ' ' } else { c };
            let width = char_width(c);
            if width == 0 {
                if let Some(last) = cells.last_mut() {
                    last.0.push(c);
                }
                continue;
            }
            cells.push((c.to_string(), width, span.role));
            column = column.saturating_add(width);
        }
    }

    let total = cells
        .iter()
        .fold(0_u16, |acc, (_, width, _)| acc.saturating_add(*width));
    let cut = total > max;
    let budget = if cut { max.saturating_sub(1) } else { max };

    let mut out: Vec<StyledSpan> = Vec::new();
    let mut used: u16 = 0;
    for (text, width, role) in cells {
        if used.saturating_add(width) > budget {
            break;
        }
        used = used.saturating_add(width);
        match out.last_mut() {
            Some(last) if last.role == role => last.text.push_str(&text),
            _ => out.push(StyledSpan::new(text, role)),
        }
    }
    if cut && max > 0 {
        out.push(StyledSpan::new(ELLIPSIS, Role::Dimmed));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(spans: &[StyledSpan]) -> String {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    #[test]
    fn split_keeps_the_whole_area_without_a_preview_or_room() {
        let area = Rect::new(1, 2, 100, 8);
        assert_eq!(split(area, false).list, area);
        assert_eq!(split(area, false).pane, None);
        // Narrow and short drops the pane completely.
        assert_eq!(split(Rect::new(1, 2, 49, 5), true).pane, None);
        // Too narrow even for a stacked pane drops it.
        assert_eq!(split(Rect::new(1, 2, 19, 10), true).pane, None);
        assert_eq!(split(Rect::new(0, 0, 100, 0), true).pane, None);
    }

    #[test]
    fn split_stacks_preview_on_narrow_tall_viewports() {
        let area = Rect::new(1, 2, 40, 8);
        let Split { list, pane } = split(area, true);
        let Some(PreviewPane::Bottom { divider_y, pane }) = pane else {
            panic!("expected stacked bottom preview, got {pane:?}");
        };
        assert_eq!(list.width, area.width);
        assert!(list.height >= 3);
        assert_eq!(divider_y, list.bottom());
        assert_eq!(pane.y, divider_y.saturating_add(1));
        assert_eq!(pane.bottom(), area.bottom());
        assert_eq!(pane.width, area.width);
    }

    #[test]
    fn split_width_depends_only_on_area_and_caps_list_on_ultrawide() {
        for width in 50..200 {
            let area = Rect::new(1, 1, width, 6);
            let Split { list, pane } = split(area, true);
            let Some(PreviewPane::Side { divider_x, pane }) = pane else {
                panic!("expected side preview at width {width}");
            };
            assert!(list.width >= MIN_LIST_CELLS, "{width}");
            assert!(list.width <= MAX_LIST_CELLS, "{width}");
            assert!(pane.width >= MIN_PREVIEW_CELLS, "{width}");
            assert_eq!(divider_x, list.right(), "{width}");
            assert_eq!(pane.x, divider_x.saturating_add(DIVIDER_CELLS), "{width}");
            assert_eq!(pane.right(), area.right(), "{width}");
            assert_eq!(pane.height, area.height, "{width}");
        }
        // Ultrawide allocates extra width to the contextual preview.
        let wide = split(Rect::new(1, 1, 180, 10), true);
        let Some(PreviewPane::Side { pane, .. }) = wide.pane else {
            panic!("expected side preview");
        };
        assert_eq!(wide.list.width, MAX_LIST_CELLS);
        assert!(pane.width > wide.list.width);
    }

    #[test]
    fn fit_line_expands_tabs_and_clips_wide_characters() {
        let line = [
            StyledSpan::new("a\tb", Role::SyntaxCommand),
            StyledSpan::new("\x1b[31m", Role::SyntaxString),
        ];
        assert_eq!(text(&fit_line(&line, 40)), "a   b [31m");
        let wide = [StyledSpan::new("ab界界", Role::Default)];
        assert_eq!(text(&fit_line(&wide, 6)), "ab界界");
        assert_eq!(text(&fit_line(&wide, 5)), "ab界…");
        assert_eq!(text(&fit_line(&wide, 4)), "ab…");
        assert_eq!(text(&fit_line(&wide, 1)), "…");
        assert_eq!(fit_line(&wide, 0), Vec::<StyledSpan>::new());
    }

    #[test]
    fn fit_line_merges_runs_and_keeps_roles() {
        let line = [
            StyledSpan::new("ls", Role::SyntaxCommand),
            StyledSpan::new("", Role::Default),
            StyledSpan::new(" -la", Role::SyntaxFlag),
        ];
        let fitted = fit_line(&line, 3);
        assert_eq!(
            fitted,
            vec![
                StyledSpan::new("ls", Role::SyntaxCommand),
                StyledSpan::new(ELLIPSIS, Role::Dimmed),
            ]
        );
    }
}
