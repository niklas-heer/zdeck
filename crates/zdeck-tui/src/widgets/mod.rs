//! Ratatui widgets for the status line, multiline syntax editor, completion menu, and info panel.
//!
//! Every widget clamps to the rectangle it receives and never writes outside it,
//! so the deck degrades to a single editor row in very small viewports.

mod drawer;
mod editor;
mod info;
mod menu;
mod recall;
pub(crate) mod row;
mod status;
mod text;

use ratatui::Frame;
use ratatui::layout::Rect;
use zdeck_core::{DrawerView, ViewModel};

use crate::theme::Theme;

pub use drawer::render_drawer;
pub use editor::render_editor;
pub use info::render_info;
pub use menu::render_menu;
pub use recall::render_recall;
pub use status::render_status;

/// Rows reserved for the drawer whenever one is open, before the editor may grow.
const DRAWER_MIN_ROWS: u16 = 3;

/// Renders the full inline deck (`ViewModel`) into `area` using `theme`.
///
/// Layout, top to bottom: one status row, the editor (grows with its lines),
/// then the drawer with whatever rows remain. A one-row area shows only the editor.
pub fn render_deck(frame: &mut Frame<'_>, area: Rect, view: &ViewModel, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if area.height == 1 {
        render_editor(frame, area, &view.editor, theme);
        return;
    }

    let status_area = Rect { height: 1, ..area };
    let body = Rect {
        y: area.y.saturating_add(1),
        height: area.height.saturating_sub(1),
        ..area
    };
    let editor_rows = editor_rows(view, body.height);
    let editor_area = Rect {
        height: editor_rows,
        ..body
    };
    let drawer_area = Rect {
        y: body.y.saturating_add(editor_rows),
        height: body.height.saturating_sub(editor_rows),
        ..body
    };

    render_status(frame, status_area, &view.status, theme);
    render_editor(frame, editor_area, &view.editor, theme);
    render_drawer(frame, drawer_area, &view.drawer, theme);
}

/// Picks how many rows the editor takes out of `body_height`, keeping room for the drawer.
fn editor_rows(view: &ViewModel, body_height: u16) -> u16 {
    let desired = u16::try_from(view.editor.lines.len().max(1)).unwrap_or(u16::MAX);
    let cap = if matches!(view.drawer, DrawerView::None) {
        body_height
    } else {
        body_height.saturating_sub(DRAWER_MIN_ROWS).max(1)
    };
    desired.min(cap).max(1)
}
