//! Drawer below the editor: completion menu with optional side-by-side info,
//! info-only, search overlay, or Up-key recall list.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use zdeck_core::DrawerView;

use super::{info::info_height, render_info, render_menu, render_recall};
use crate::overlays::render_overlay;
use crate::theme::Theme;

/// Narrowest drawer that still has room for the menu and info panel side by side.
const SIDE_BY_SIDE_MIN_WIDTH: u16 = 60;
/// Widest info-only drawer on ultrawide terminals so wrapped prose stays readable.
const MAX_INFO_ONLY_WIDTH: u16 = 104;
/// Widest standalone completion menu on ultrawide terminals.
const MAX_MENU_ONLY_WIDTH: u16 = 116;
/// Widest side-by-side completion and info drawer on ultrawide terminals.
const MAX_COMPLETION_SPLIT_WIDTH: u16 = 148;
/// Widest recall drawer on ultrawide terminals.
const MAX_RECALL_WIDTH: u16 = 140;

/// Renders the drawer into `area`. Does nothing when there is no drawer or no room.
pub fn render_drawer(frame: &mut Frame<'_>, area: Rect, drawer: &DrawerView, theme: &Theme) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    match drawer {
        DrawerView::None => {}
        DrawerView::InfoOnly(info) => {
            let width = area.width.min(MAX_INFO_ONLY_WIDTH);
            let tight = Rect {
                width,
                height: info_height(info, width, theme).min(area.height),
                ..area
            };
            render_info(frame, tight, info, theme);
        }
        DrawerView::Overlay(overlay) => render_overlay(frame, area, overlay, theme),
        DrawerView::Recall(recall) => {
            let capped = Rect {
                width: area.width.min(MAX_RECALL_WIDTH),
                ..area
            };
            render_recall(frame, capped, recall, theme);
        }
        DrawerView::Completion { menu, info } => match info {
            Some(info) if area.width >= SIDE_BY_SIDE_MIN_WIDTH => {
                let capped = Rect {
                    width: area.width.min(MAX_COMPLETION_SPLIT_WIDTH),
                    ..area
                };
                let [menu_area, info_area] =
                    Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
                        .spacing(1)
                        .areas(capped);
                render_menu(frame, menu_area, menu, theme);
                render_info(frame, info_area, info, theme);
            }
            _ => {
                let capped = Rect {
                    width: area.width.min(MAX_MENU_ONLY_WIDTH),
                    ..area
                };
                render_menu(frame, capped, menu, theme);
            }
        },
    }
}
