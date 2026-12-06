//! Pure `ViewModel` builder and viewport height calculator.

use crate::proto::{DeckConfig, DrawerView, EditorView, Mode, Size, StatusView, ViewModel};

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
