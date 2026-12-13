//! Side preview pane: syntax-styled lines beside the result rows.
//!
//! The pane sits right of the rows behind a thin `│` divider. Its width depends
//! only on the overlay's size, never on the previewed text, so moving the
//! selection repaints the pane in place without the rows shifting under the
//! cursor. Too narrow an overlay drops the pane and gives the rows the full
//! width, exactly the layout used when there is nothing to preview.
//!
//! Every line is clipped to the pane: tabs expand to four-cell stops, control
//! characters become spaces, a cut line ends in a dim `…`, and a wide character
//! that would straddle the edge is dropped whole. Lines past the bottom collapse
//! into a dim `⋯ N more` marker when the pane is tall enough to spare a row.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;
use zdeck_core::{Role, StyledSpan};

use crate::theme::Theme;

/// Narrowest list column kept beside the preview.
const MIN_LIST_CELLS: u16 = 28;
/// Narrowest preview text column worth showing.
const MIN_PREVIEW_CELLS: u16 = 20;
/// Cells taken by the divider and the blank after it.
const DIVIDER_CELLS: u16 = 2;
/// Share of the width given to the list, in percent, before the minimums apply.
const LIST_SHARE_PCT: u32 = 52;
/// Shortest pane that gives up its last row to the overflow marker.
const MIN_OVERFLOW_ROWS: u16 = 3;
/// Tab stop used when expanding tabs in previewed text.
const TAB_STOP: u16 = 4;
/// Divider glyph between the rows and the pane.
const DIVIDER: &str = "│";
/// Marker that ends a clipped preview line.
const ELLIPSIS: &str = "…";

/// Where the list rows and the optional preview pane go inside the overlay body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Split {
    /// Area for the result rows (or the empty message).
    pub list: Rect,
    /// Column of the divider and the text area right of it, when the pane fits.
    pub pane: Option<(u16, Rect)>,
}

/// Splits `area` between the rows and a preview pane.
///
/// Returns the whole `area` for the list when `has_preview` is false or the
/// pane would leave either column below its minimum width.
pub(super) fn split(area: Rect, has_preview: bool) -> Split {
    let whole = Split {
        list: area,
        pane: None,
    };
    let needed = MIN_LIST_CELLS
        .saturating_add(DIVIDER_CELLS)
        .saturating_add(MIN_PREVIEW_CELLS);
    if !has_preview || area.height == 0 || area.width < needed {
        return whole;
    }
    let share = u32::from(area.width)
        .saturating_mul(LIST_SHARE_PCT)
        .checked_div(100)
        .unwrap_or(0);
    let max_list = area
        .width
        .saturating_sub(DIVIDER_CELLS)
        .saturating_sub(MIN_PREVIEW_CELLS);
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
    Split {
        list: Rect {
            width: list_width,
            ..area
        },
        pane: Some((divider_x, pane)),
    }
}

/// Draws the divider at `divider_x` and the preview `lines` into `pane`.
pub(super) fn render_pane(
    buf: &mut Buffer,
    divider_x: u16,
    pane: Rect,
    lines: &[Vec<StyledSpan>],
    theme: &Theme,
) {
    let divider_style = theme.style(Role::MenuBorder);
    for y in pane.y..pane.bottom() {
        buf.set_string(divider_x, y, DIVIDER, divider_style);
    }
    if pane.width == 0 || pane.height == 0 {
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
        let fitted = fit_line(line, pane.width);
        draw(buf, pane.x, y, &fitted, pane.width, theme);
    }
    if overflow {
        let hidden = total.saturating_sub(shown);
        let marker = fit_line(
            &[StyledSpan::new(format!("⋯ {hidden} more"), Role::Dimmed)],
            pane.width,
        );
        let y = pane.bottom().saturating_sub(1);
        draw(buf, pane.x, y, &marker, pane.width, theme);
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
        let narrow = Rect::new(1, 2, 49, 8);
        assert_eq!(split(narrow, true).pane, None);
        assert_eq!(split(Rect::new(0, 0, 100, 0), true).pane, None);
    }

    #[test]
    fn split_width_depends_only_on_area() {
        for width in 50..200 {
            let area = Rect::new(1, 1, width, 6);
            let Split { list, pane } = split(area, true);
            let (divider, pane) = pane.expect("wide enough");
            assert!(list.width >= MIN_LIST_CELLS, "{width}");
            assert!(pane.width >= MIN_PREVIEW_CELLS, "{width}");
            assert_eq!(divider, list.right(), "{width}");
            assert_eq!(pane.x, divider.saturating_add(DIVIDER_CELLS), "{width}");
            assert_eq!(pane.right(), area.right(), "{width}");
            assert_eq!(pane.height, area.height, "{width}");
        }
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
