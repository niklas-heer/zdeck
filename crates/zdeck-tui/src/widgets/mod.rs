//! Ratatui widgets for the status line, multiline syntax editor, completion menu, and info panel.
//!
//! Every widget clamps to the rectangle it receives and never writes outside it,
//! so the deck degrades to a single editor row in very small viewports.

mod drawer;
mod editor;
pub(crate) mod footer;
mod info;
mod menu;
mod recall;
pub(crate) mod row;
mod status;
mod text;

use ratatui::Frame;
use ratatui::layout::Rect;
use zdeck_core::{DrawerView, StatusPosition, ViewModel};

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
/// Status lines frame the editor and drawer. The editor always gets one row.
pub fn render_deck(frame: &mut Frame<'_>, area: Rect, view: &ViewModel, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if area.height == 1 {
        render_editor(frame, area, &view.editor, theme);
        return;
    }

    let mut position = view.status.bar.position;
    if position == StatusPosition::Hidden && view.status.risk.is_some() {
        position = StatusPosition::Top;
    }
    let minimum = if matches!(view.drawer, DrawerView::None) {
        1
    } else {
        1u16.saturating_add(DRAWER_MIN_ROWS)
    };
    if position == StatusPosition::Both && area.height < minimum.saturating_add(position.rows()) {
        position = StatusPosition::Top;
    }
    let top = matches!(position, StatusPosition::Top | StatusPosition::Both);
    let body = Rect {
        y: area.y.saturating_add(u16::from(top)),
        height: area.height.saturating_sub(position.rows()),
        ..area
    };
    let line = Rect { height: 1, ..area };
    if position == StatusPosition::Both {
        status::render_standard_status(frame, line, &view.status, theme);
    } else if top {
        render_status(frame, line, &view.status, theme);
    }
    if matches!(position, StatusPosition::Bottom | StatusPosition::Both) {
        let line = Rect {
            y: body.bottom(),
            ..line
        };
        if position == StatusPosition::Both {
            let mut lower = view.status.clone();
            lower.risk = None;
            lower.plugin_badge = None;
            lower.shortcut_hint = None;
            lower.last_exit = 0;
            lower.last_signal = None;
            render_status(frame, line, &lower, theme);
        } else {
            render_status(frame, line, &view.status, theme);
        }
    }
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
