//! Drawer below the editor: completion menu with optional side-by-side info,
//! info-only, search overlay, or Up-key recall list.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use zdeck_core::DrawerView;

use super::{render_info, render_menu, render_recall};
use crate::overlays::render_overlay;
use crate::theme::Theme;

/// Narrowest drawer that still has room for the menu and info panel side by side.
const SIDE_BY_SIDE_MIN_WIDTH: u16 = 60;

/// Renders the drawer into `area`. Does nothing when there is no drawer or no room.
pub fn render_drawer(frame: &mut Frame<'_>, area: Rect, drawer: &DrawerView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    match drawer {
        DrawerView::None => {}
        DrawerView::InfoOnly(info) => render_info(frame, area, info, theme),
        DrawerView::Overlay(overlay) => render_overlay(frame, area, overlay, theme),
        DrawerView::Recall(recall) => render_recall(frame, area, recall, theme),
        DrawerView::Completion { menu, info } => match info {
            Some(info) if area.width >= SIDE_BY_SIDE_MIN_WIDTH => {
                let [menu_area, info_area] =
                    Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
                        .spacing(1)
                        .areas(area);
                render_menu(frame, menu_area, menu, theme);
                render_info(frame, info_area, info, theme);
            }
            _ => render_menu(frame, area, menu, theme),
        },
    }
}
