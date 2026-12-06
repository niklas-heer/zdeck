//! Pure `ViewModel` builder, formatting helpers, and viewport height calculator.

mod editor;
mod labels;
mod transcript;

pub use editor::build_editor_view;
pub use labels::{format_duration, shorten_cwd, signal_name};
pub use transcript::format_committed_lines;

use crate::proto::{DeckConfig, DrawerView, EditorView, Mode, Size, StatusView, ViewModel};

/// Terminals shorter than this lose their drawer so the editor stays usable.
const MIN_ROWS_FOR_DRAWER: u16 = 6;
/// Rows reserved for the contextual info panel when shown on its own.
const INFO_PANEL_ROWS: u16 = 3;
/// Rows reserved for the search input line above an overlay's results.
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
    let raw = 1u16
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
        status: StatusView::default(),
        editor: EditorView::default(),
        drawer: DrawerView::None,
        desired_height: compute_desired_height(size, 1, 0, config),
    }
}

/// Returns how many viewport rows a drawer occupies below the editor.
///
/// Completion and overlay lists are capped at `config.max_menu_rows`.
#[must_use]
pub fn drawer_rows(drawer: &DrawerView, config: &DeckConfig) -> u16 {
    match drawer {
        DrawerView::None => 0,
        DrawerView::Completion { menu, .. } => capped_rows(menu.rows.len(), config.max_menu_rows),
        DrawerView::InfoOnly(_) => INFO_PANEL_ROWS,
        DrawerView::Overlay(overlay) => OVERLAY_HEADER_ROWS
            .saturating_add(capped_rows(overlay.rows.len(), config.max_menu_rows)),
    }
}

/// Assembles a complete [`ViewModel`] and derives its `desired_height`.
///
/// On terminals shorter than six rows the drawer is dropped, so the prompt stays
/// usable. `desired_height` always satisfies the bound given in [`ViewModel`].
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
    let editor_lines = u16::try_from(editor.lines.len()).unwrap_or(u16::MAX);
    let desired_height =
        compute_desired_height(size, editor_lines, drawer_rows(&drawer, config), config);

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
