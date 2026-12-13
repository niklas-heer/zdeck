//! Pure `ViewModel` builder, formatting helpers, and viewport height calculator.

mod editor;
mod labels;
pub(crate) use labels::shorten_cwd_with_alias;
mod transcript;
mod wrap;

pub use editor::build_editor_view;
pub use labels::{format_duration, shorten_cwd, signal_name};
pub use transcript::format_committed_lines;
pub use wrap::{PROMPT_PREFIX_CELLS, wrap_editor_view};

use crate::proto::{
    DeckConfig, DrawerView, EditorView, InfoView, Mode, Size, StatusView, ViewModel,
};

/// Terminals shorter than this lose their drawer so the editor stays usable.
pub const MIN_ROWS_FOR_DRAWER: u16 = 6;
/// Top and bottom border rows drawn by bordered drawer widgets (`menu`, `info`, `overlay`).
const DRAWER_BORDER_ROWS: u16 = 2;
/// Inner content rows reserved for the contextual info panel when shown on its own.
const INFO_PANEL_ROWS: u16 = 3;
/// Extra inner rows an info panel may take for X-Ray warnings and previews.
const MAX_XRAY_EXTRA_ROWS: u16 = 2;
/// Inner row reserved for the search input line above an overlay's results.
const OVERLAY_HEADER_ROWS: u16 = 1;

/// Computes a safe inline viewport height that never exceeds `size.rows.saturating_sub(1).max(1)`.
#[must_use]
pub fn compute_desired_height(
    size: Size,
    editor_lines: u16,
    drawer_rows: u16,
    config: &DeckConfig,
) -> u16 {
    let max_total = size.rows.saturating_sub(1).max(1);
    let clamped_editor = editor_lines.clamp(1, config.max_editor_lines.max(1));
    let raw = config
        .status_bar
        .position
        .rows()
        .saturating_add(clamped_editor)
        .saturating_add(drawer_rows);
    raw.min(max_total)
}

/// Builds a baseline [`ViewModel`] snapshot.
#[must_use]
pub fn empty_view(mode: Mode, size: Size, config: &DeckConfig) -> ViewModel {
    ViewModel {
        mode,
        size,
        status: StatusView {
            bar: config.status_bar.clone(),
            ..StatusView::default()
        },
        editor: EditorView::default(),
        drawer: DrawerView::None,
        desired_height: compute_desired_height(size, 1, 0, config),
    }
}

/// Returns how many viewport rows a drawer occupies below the editor,
/// including top/bottom widget borders and completion group headers.
///
/// Completion and overlay lists are capped at `config.max_menu_rows` candidate
/// rows before adding border/header overhead.
#[must_use]
pub fn drawer_rows(drawer: &DrawerView, config: &DeckConfig) -> u16 {
    match drawer {
        DrawerView::None => 0,
        DrawerView::Completion { menu, .. } => {
            if menu.rows.is_empty() {
                return 0;
            }
            let candidates = capped_rows(menu.rows.len(), config.max_menu_rows);
            let headers = count_group_headers(&menu.rows, usize::from(candidates));
            DRAWER_BORDER_ROWS
                .saturating_add(candidates)
                .saturating_add(headers)
        }
        DrawerView::InfoOnly(info) => DRAWER_BORDER_ROWS.saturating_add(info_rows(info)),
        DrawerView::Overlay(overlay) => {
            let entries = capped_rows(
                overlay.rows.len().max(overlay.preview.len().min(8)),
                config.max_menu_rows,
            )
            .max(1);
            DRAWER_BORDER_ROWS
                .saturating_add(OVERLAY_HEADER_ROWS)
                .saturating_add(entries)
        }
        DrawerView::Recall(recall) => {
            let entries = capped_rows(recall.rows.len(), config.max_menu_rows).max(1);
            DRAWER_BORDER_ROWS.saturating_add(entries)
        }
    }
}

/// Inner rows for an info panel shown on its own.
///
/// Panels without X-Ray content keep the fixed [`INFO_PANEL_ROWS`]. Risk
/// warnings and previews may grow it by up to [`MAX_XRAY_EXTRA_ROWS`].
fn info_rows(info: &InfoView) -> u16 {
    let xray = info
        .risk
        .len()
        .saturating_add(info.globs.len())
        .saturating_add(usize::from(!info.vars.is_empty()));
    if xray == 0 {
        return INFO_PANEL_ROWS;
    }
    let examples = if info.examples.is_empty() {
        0
    } else {
        info.examples.len().saturating_add(1)
    };
    let base = usize::from(!info.summary.is_empty())
        .saturating_add(usize::from(info.active_flag.is_some()))
        .saturating_add(usize::from(info.expected_arg.is_some()))
        .saturating_add(examples);
    let max = INFO_PANEL_ROWS.saturating_add(MAX_XRAY_EXTRA_ROWS);
    u16::try_from(base.saturating_add(xray))
        .unwrap_or(max)
        .clamp(INFO_PANEL_ROWS, max)
}

fn count_group_headers(rows: &[crate::proto::MenuRowView], limit: usize) -> u16 {
    let mut count = 0_u16;
    let mut last_group: Option<&str> = None;
    for row in rows.iter().take(limit) {
        if let Some(group) = row.group.as_deref()
            && !group.is_empty()
            && last_group != Some(group)
        {
            count = count.saturating_add(1);
            last_group = Some(group);
        }
    }
    count
}

/// Assembles a complete [`ViewModel`] and derives its `desired_height`.
///
/// On terminals shorter than six rows the drawer is dropped, so the prompt stays
/// usable. Editor lines wider than `size.cols` minus the prompt prefix are
/// soft-wrapped with [`wrap_editor_view`], so `cursor_row`, `cursor_col`, and
/// `desired_height` count visual rows and long lines never clip.
/// `desired_height` always satisfies the bound given in [`ViewModel`].
#[must_use]
pub fn build_view_model(
    mode: Mode,
    size: Size,
    status: StatusView,
    editor: EditorView,
    drawer: DrawerView,
    config: &DeckConfig,
) -> ViewModel {
    let drawer = if size.rows < MIN_ROWS_FOR_DRAWER {
        DrawerView::None
    } else {
        drawer
    };
    let editor = wrap_editor_view(editor, size.cols, config.max_editor_lines);
    let editor_lines = u16::try_from(editor.lines.len()).unwrap_or(u16::MAX);
    let mut desired_height = if status.bar.position == crate::StatusPosition::Hidden
        && config.status_bar.position != status.bar.position
    {
        let content = editor_lines.saturating_add(drawer_rows(&drawer, config));
        content.clamp(1, size.rows.saturating_sub(1).max(1))
    } else {
        compute_desired_height(size, editor_lines, drawer_rows(&drawer, config), config)
    };
    // Keep an advisory visible even when the ordinary bar is hidden.
    if status.bar.position == crate::StatusPosition::Hidden && status.risk.is_some() {
        desired_height = desired_height
            .saturating_add(1)
            .min(size.rows.saturating_sub(1).max(1));
    }

    ViewModel {
        mode,
        size,
        status,
        editor,
        drawer,
        desired_height,
    }
}

fn capped_rows(len: usize, max: u16) -> u16 {
    u16::try_from(len).unwrap_or(u16::MAX).min(max)
}
