//! Shared row painting for the completion menu, search overlays, and recall drawer.
//!
//! Every list row has the same anatomy: a two-cell gutter holding the `▎` accent
//! bar on the selected row, a fixed lead (marks and icons), the fuzzy-highlighted
//! primary text, and right-aligned metadata pills. The selected row is painted
//! edge to edge with the `MenuItemSelected` background; no other cell ever gets a
//! background, so translucent terminals stay translucent.

use ratatui::buffer::Buffer;
use ratatui::style::Style;
use ratatui::text::Span;
use zdeck_core::{Role, RowMeta, StyledSpan};

use super::text::{ELLIPSIS, char_width, span, spans_width, text_width};
use crate::icons::Glyph;
use crate::theme::Theme;

/// Cells before row content: the accent bar and one blank.
const GUTTER: u16 = 2;
/// Blank cell kept between row content and the right border.
const RIGHT_PAD: u16 = 1;
/// Blank cells between the primary text and the pills, and between two pills.
const PILL_GAP: u16 = 2;
/// Narrowest row that still gets a gutter and a right pad.
const MIN_FRAMED_WIDTH: u16 = 8;
/// Widest cwd pill, in cells; longer paths keep their tail.
const MAX_CWD_CELLS: u16 = 20;
/// Widest free-form label pill, in cells.
const MAX_LABEL_CELLS: u16 = 24;

/// A metadata pill shown at the right edge of a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pill {
    /// Display text.
    pub text: String,
    /// Semantic role of the text.
    pub role: Role,
    /// Keep priority: lower values survive longer as the row narrows.
    pub priority: u8,
}

/// Everything one list row shows, before layout.
#[derive(Debug, Clone)]
pub struct RowSpec<'a> {
    /// Fixed spans drawn after the gutter, such as a mark or an icon.
    pub lead: Vec<StyledSpan>,
    /// Primary text; control characters are drawn as spaces.
    pub text: &'a str,
    /// Char indices into `text` matched by the query.
    pub match_indices: &'a [usize],
    /// Role of unmatched primary text.
    pub base: Role,
    /// Metadata pills in display order, left to right.
    pub pills: Vec<Pill>,
    /// Whether the row carries the selection bar.
    pub selected: bool,
}

/// Resolves `role` for a row, compositing it onto the selection bar when `selected`.
///
/// A tinted bar keeps its background under every span, so match highlights and
/// pills stay on one seamless bar. A reverse-video bar (ANSI and `NO_COLOR`)
/// keeps only the role's modifiers: a foreground color would turn into a block
/// of background once reversed.
pub fn row_style(theme: &Theme, role: Role, selected: bool) -> Style {
    let style = theme.style(role);
    if !selected {
        return style;
    }
    let bar = theme.style(Role::MenuItemSelected);
    bar.bg.map_or_else(
        || bar.add_modifier(style.add_modifier),
        |bg| bar.patch(style).bg(bg),
    )
}

/// Style of the `▎` accent cell: the accent color, on the bar's tint when it has one.
///
/// On a reverse-video bar the accent cell is left un-reversed so the thin bar
/// reads as a crisp edge in front of the highlighted block.
fn accent_style(theme: &Theme) -> Style {
    let accent = theme.style(Role::SelectionAccent);
    theme
        .style(Role::MenuItemSelected)
        .bg
        .map_or(accent, |bg| accent.bg(bg))
}

/// Builds spans for `text` cut to `max` cells, with the chars at `match_indices`
/// in [`Role::MenuMatchHighlight`] and every other char in `base`.
///
/// Indices count `char`s of the original `text`. Control characters become one
/// space each, so sanitizing never shifts an index, and a cut drops whole
/// characters before the ellipsis, so a highlight always lands on the exact
/// matched character, including multi-byte and double-width ones.
pub fn highlighted(text: &str, match_indices: &[usize], max: u16, base: Role) -> Vec<StyledSpan> {
    if max == 0 {
        return Vec::new();
    }
    let mut wanted = match_indices.to_vec();
    wanted.sort_unstable();
    wanted.dedup();

    let total = text.chars().fold(0_u16, |acc, c| {
        acc.saturating_add(char_width(clean_char(c)))
    });
    let cut = total > max;
    let budget = if cut {
        max.saturating_sub(text_width(ELLIPSIS))
    } else {
        max
    };

    let mut spans = Vec::new();
    let mut run = String::new();
    let mut run_matched = false;
    let mut used: u16 = 0;
    for (index, c) in text.chars().enumerate() {
        let c = clean_char(c);
        let width = char_width(c);
        if used.saturating_add(width) > budget {
            break;
        }
        used = used.saturating_add(width);
        let matched = wanted.binary_search(&index).is_ok();
        if matched != run_matched && !run.is_empty() {
            spans.push(span(
                std::mem::take(&mut run),
                match_role(run_matched, base),
            ));
        }
        run_matched = matched;
        run.push(c);
    }
    if !run.is_empty() {
        spans.push(span(run, match_role(run_matched, base)));
    }
    if cut {
        spans.push(span(ELLIPSIS, base));
    }
    spans
}

/// Display width of `text` once control characters are drawn as spaces.
pub fn clean_width(text: &str) -> u16 {
    text.chars().fold(0_u16, |acc, c| {
        acc.saturating_add(char_width(clean_char(c)))
    })
}

/// Replaces control characters with spaces so a value stays on one row.
pub fn clean(text: &str) -> String {
    text.chars().map(clean_char).collect()
}

const fn clean_char(c: char) -> char {
    if c.is_control() { ' ' } else { c }
}

const fn match_role(matched: bool, base: Role) -> Role {
    if matched {
        Role::MenuMatchHighlight
    } else {
        base
    }
}

/// Builds the metadata pills for a history, recall, directory, or theme row.
///
/// Display order is `label`, `cwd`, `age`, `duration`, exit, so the exit status
/// sits on the right edge where failures line up. Keep priority runs the other
/// way: a failing exit and the label go last, the `cwd` first, and a passing
/// `✓` before everything.
pub fn meta_pills(meta: &RowMeta, theme: &Theme) -> Vec<Pill> {
    let mut pills = Vec::new();
    if let Some(label) = meta.label.as_deref().filter(|label| !label.is_empty()) {
        pills.push(pill(
            head_fit(label, MAX_LABEL_CELLS),
            Role::MenuDescription,
            0,
        ));
    }
    if let Some(cwd) = meta.cwd.as_deref().filter(|cwd| !cwd.is_empty()) {
        pills.push(pill(short_path(cwd), Role::MenuDescription, 3));
    }
    if let Some(age) = meta.age_secs {
        pills.push(pill(format_age(age), Role::Dimmed, 2));
    }
    if let Some(duration) = meta.duration_ms {
        pills.push(pill(format_duration(duration), Role::StatusDuration, 1));
    }
    match meta.exit_code {
        Some(0) => pills.push(pill(theme.glyph(Glyph::Check), Role::StatusExitOk, 4)),
        Some(code) => pills.push(pill(
            format!("{} {code}", theme.glyph(Glyph::Cross)),
            Role::StatusExitError,
            0,
        )),
        None => {}
    }
    pills
}

/// Pills for a row: structured metadata when present, else the legacy secondary text.
pub fn row_pills(meta: &RowMeta, secondary: Option<&str>, theme: &Theme) -> Vec<Pill> {
    if *meta != RowMeta::default() {
        return meta_pills(meta, theme);
    }
    secondary
        .filter(|text| !text.is_empty())
        .map(|text| vec![pill(clean(text), Role::MenuDescription, 0)])
        .unwrap_or_default()
}

fn pill(text: impl Into<String>, role: Role, priority: u8) -> Pill {
    Pill {
        text: text.into(),
        role,
        priority,
    }
}

/// Formats a duration compactly: `340ms`, `1.4s`, `2m05s`, `1h02m`.
pub fn format_duration(ms: u64) -> String {
    const SECOND: u64 = 1_000;
    const MINUTE: u64 = 60 * SECOND;
    const HOUR: u64 = 60 * MINUTE;
    if ms < SECOND {
        format!("{ms}ms")
    } else if ms < MINUTE {
        format!("{}.{}s", ms / SECOND, (ms % SECOND) / 100)
    } else if ms < HOUR {
        format!("{}m{:02}s", ms / MINUTE, (ms % MINUTE) / SECOND)
    } else {
        format!("{}h{:02}m", ms / HOUR, (ms % HOUR) / MINUTE)
    }
}

/// Formats an age compactly in its largest whole unit: `12s`, `4m`, `2h`, `3d`, `5w`, `2y`.
pub fn format_age(secs: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    const WEEK: u64 = 7 * DAY;
    const YEAR: u64 = 365 * DAY;
    if secs < MINUTE {
        format!("{secs}s")
    } else if secs < HOUR {
        format!("{}m", secs / MINUTE)
    } else if secs < DAY {
        format!("{}h", secs / HOUR)
    } else if secs < WEEK {
        format!("{}d", secs / DAY)
    } else if secs < YEAR {
        format!("{}w", secs / WEEK)
    } else {
        format!("{}y", secs / YEAR)
    }
}

/// Shortens a path to at most [`MAX_CWD_CELLS`], keeping its tail behind an ellipsis.
fn short_path(path: &str) -> String {
    let path = clean(path);
    if text_width(&path) <= MAX_CWD_CELLS {
        return path;
    }
    let tail = tail_fit(&path, MAX_CWD_CELLS.saturating_sub(text_width(ELLIPSIS)));
    format!("{ELLIPSIS}{tail}")
}

/// Keeps the start of `text` within `max` cells, ending a cut with an ellipsis.
pub fn head_fit(text: &str, max: u16) -> String {
    highlighted(text, &[], max, Role::Default)
        .into_iter()
        .map(|span| span.text)
        .collect()
}

/// Keeps the end of `text` that fits in `max` cells, dropping a wide char whole.
pub fn tail_fit(text: &str, max: u16) -> String {
    let mut kept = Vec::new();
    let mut used: u16 = 0;
    for c in text.chars().rev() {
        let width = char_width(c);
        if used.saturating_add(width) > max {
            break;
        }
        used = used.saturating_add(width);
        kept.push(c);
    }
    kept.iter().rev().collect()
}

/// Keeps the pills that fit in `room` cells, dropping the lowest priority first.
///
/// Pills are admitted in priority order and admission stops at the first pill
/// that does not fit, so the row sheds metadata in a predictable order. The
/// survivors keep their display order. Returns the pills and their total width,
/// including the gaps between them.
pub fn fit_pills(pills: &[Pill], room: u16) -> (Vec<Pill>, u16) {
    let mut order: Vec<usize> = (0..pills.len()).collect();
    order.sort_by_key(|index| pills.get(*index).map_or(u8::MAX, |pill| pill.priority));

    let mut keep = vec![false; pills.len()];
    let mut used: u16 = 0;
    for index in order {
        let Some(pill) = pills.get(index) else {
            continue;
        };
        let gap = if used == 0 { 0 } else { PILL_GAP };
        let needed = text_width(&pill.text).saturating_add(gap);
        if used.saturating_add(needed) > room {
            break;
        }
        used = used.saturating_add(needed);
        if let Some(flag) = keep.get_mut(index) {
            *flag = true;
        }
    }
    let kept = pills
        .iter()
        .zip(keep)
        .filter(|(_, keep)| *keep)
        .map(|(pill, _)| pill.clone())
        .collect();
    (kept, used)
}

/// Paints one list row at `(x, y)` across `width` cells.
///
/// The primary text is never cut while it fits the row on its own: pills are
/// shed first, lowest priority first. A primary text too long for the row is cut
/// anyway, so it yields a third of the row to whichever pills still fit, and a
/// long command keeps its exit status.
pub fn paint_row(buf: &mut Buffer, x: u16, y: u16, width: u16, row: &RowSpec<'_>, theme: &Theme) {
    if width == 0 {
        return;
    }
    if row.selected {
        fill_bar(buf, x, y, width, theme);
    }
    let (gutter, content) = content_frame(width);
    if gutter > 0 && row.selected {
        paint_accent(buf, x, y, theme);
    }
    let content_x = x.saturating_add(gutter);

    let lead_width = spans_width(&row.lead).min(content);
    let avail = content.saturating_sub(lead_width);
    let natural = clean_width(row.text);
    // A primary text that fits is never cut; one that cannot fit anyway yields a
    // third of the row so the most important pills stay visible.
    let floor = if natural <= avail {
        natural
    } else {
        avail.saturating_sub(avail / 3)
    };
    let room = avail.saturating_sub(floor).saturating_sub(PILL_GAP);
    let (pills, pills_width) = fit_pills(&row.pills, room);
    let budget = if pills.is_empty() {
        avail
    } else {
        avail.saturating_sub(pills_width).saturating_sub(PILL_GAP)
    };

    let mut spans = row.lead.clone();
    spans.extend(highlighted(row.text, row.match_indices, budget, row.base));
    draw_row_spans(buf, content_x, y, &spans, content, row.selected, theme);

    if !pills.is_empty() {
        let right = content_x
            .saturating_add(content)
            .saturating_sub(pills_width);
        let mut pill_spans = Vec::new();
        for (index, pill) in pills.iter().enumerate() {
            if index > 0 {
                pill_spans.push(span(" ".repeat(usize::from(PILL_GAP)), row.base));
            }
            pill_spans.push(span(pill.text.clone(), pill.role));
        }
        draw_row_spans(buf, right, y, &pill_spans, pills_width, row.selected, theme);
    }
}

/// Splits a `width`-cell row into its gutter and content widths.
///
/// Rows narrower than [`MIN_FRAMED_WIDTH`] drop the gutter and the right pad so
/// every cell goes to content.
pub const fn content_frame(width: u16) -> (u16, u16) {
    if width >= MIN_FRAMED_WIDTH {
        (
            GUTTER,
            width.saturating_sub(GUTTER).saturating_sub(RIGHT_PAD),
        )
    } else {
        (0, width)
    }
}

/// Paints the full-width selection bar under a row.
pub fn fill_bar(buf: &mut Buffer, x: u16, y: u16, width: u16, theme: &Theme) {
    let bar = theme.style(Role::MenuItemSelected);
    for col in x..x.saturating_add(width) {
        set_cell(buf, col, y, " ", bar);
    }
}

/// Draws the accent bar in the gutter cell at `(x, y)`.
pub fn paint_accent(buf: &mut Buffer, x: u16, y: u16, theme: &Theme) {
    set_cell(
        buf,
        x,
        y,
        theme.glyph(Glyph::SelectionBar),
        accent_style(theme),
    );
}

/// Replaces the cell at `(x, y)`; unlike `set_style`, no earlier modifier survives.
fn set_cell(buf: &mut Buffer, x: u16, y: u16, symbol: &str, style: Style) {
    if let Some(cell) = buf.cell_mut((x, y)) {
        cell.reset();
        cell.set_symbol(symbol).set_style(style);
    }
}

/// Draws `spans` from `(x, y)`, clipped to `max` cells, compositing each role
/// onto the selection bar when `selected`.
pub fn draw_row_spans(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    spans: &[StyledSpan],
    max: u16,
    selected: bool,
    theme: &Theme,
) {
    let right = x.saturating_add(max);
    let mut cursor = x;
    for styled in spans {
        if cursor >= right {
            break;
        }
        let rendered = Span::styled(
            styled.text.as_str(),
            row_style(theme, styled.role, selected),
        );
        let (next, _) = buf.set_span(cursor, y, &rendered, right.saturating_sub(cursor));
        cursor = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_ages_are_compact() {
        assert_eq!(format_duration(340), "340ms");
        assert_eq!(format_duration(1_400), "1.4s");
        assert_eq!(format_duration(125_000), "2m05s");
        assert_eq!(format_duration(3_720_000), "1h02m");
        assert_eq!(format_age(12), "12s");
        assert_eq!(format_age(240), "4m");
        assert_eq!(format_age(7_200), "2h");
        assert_eq!(format_age(3 * 86_400), "3d");
        assert_eq!(format_age(15 * 86_400), "2w");
        assert_eq!(format_age(800 * 86_400), "2y");
    }

    #[test]
    fn highlights_follow_chars_through_sanitizing_and_cuts() {
        let spans = highlighted("a\tb日c", &[2, 3], 6, Role::MenuItem);
        let texts: Vec<_> = spans.iter().map(|s| (s.text.as_str(), s.role)).collect();
        assert_eq!(
            texts,
            vec![
                ("a ", Role::MenuItem),
                ("b日", Role::MenuMatchHighlight),
                ("c", Role::MenuItem),
            ]
        );
        // Cut to 4 cells: "a b" + ellipsis; the wide char is dropped whole.
        let spans = highlighted("a\tb日c", &[2, 3], 4, Role::MenuItem);
        let texts: Vec<_> = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, vec!["a ", "b", "…"]);
    }

    #[test]
    fn pills_shed_lowest_priority_first_and_keep_display_order() {
        let pills = vec![
            pill("~/src", Role::MenuDescription, 3),
            pill("4m", Role::Dimmed, 2),
            pill("1.4s", Role::StatusDuration, 1),
            pill("✗ 2", Role::StatusExitError, 0),
        ];
        let texts = |room| {
            fit_pills(&pills, room)
                .0
                .into_iter()
                .map(|p| p.text)
                .collect::<Vec<_>>()
        };
        assert_eq!(texts(40), vec!["~/src", "4m", "1.4s", "✗ 2"]);
        assert_eq!(texts(13), vec!["4m", "1.4s", "✗ 2"]);
        assert_eq!(texts(9), vec!["1.4s", "✗ 2"]);
        assert_eq!(texts(3), vec!["✗ 2"]);
        assert_eq!(texts(2), Vec::<String>::new());
    }
}
