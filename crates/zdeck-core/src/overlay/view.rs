//! Render-ready overlay rows and scroll-window arithmetic.

use super::OverlayState;
use crate::proto::{
    DirectoryEntry, HistoryEntry, OverlayKind, OverlayRowView, OverlayView, RowMeta,
};

/// Returns the first visible row to show so `selected` stays inside a window of `max_visible` rows.
///
/// The window moves as little as possible from `offset`. The result is always a valid start
/// for `len` rows: `0` when everything fits, otherwise at most `len - max_visible`.
pub(super) fn window_start(
    offset: usize,
    selected: usize,
    len: usize,
    max_visible: usize,
) -> usize {
    let max_visible = max_visible.max(1);
    if len <= max_visible {
        return 0;
    }
    let max_start = len.saturating_sub(max_visible);
    let mut start = offset.min(max_start);
    if selected < start {
        start = selected;
    } else if selected >= start.saturating_add(max_visible) {
        start = selected.saturating_add(1).saturating_sub(max_visible);
    }
    start.min(max_start)
}

impl OverlayState {
    /// Builds the render model for the current window of at most `max_visible` rows.
    ///
    /// `OverlayView::selected` is the absolute index among matching rows, the same value
    /// returned by [`OverlayState::selected`]. Each row's `selected` flag marks the
    /// highlighted row when it falls inside the window. `OverlayView::empty_hint`
    /// carries the hint set with [`OverlayState::set_empty_hint`] only while no
    /// row matches, so it never competes with real results.
    #[must_use]
    pub fn to_view(&self, max_visible: usize) -> OverlayView {
        let len = self.visible.len();
        let start = window_start(self.scroll_offset, self.selected, len, max_visible);
        let end = start.saturating_add(max_visible.max(1)).min(len);

        let rows = self
            .visible
            .get(start..end)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .filter_map(|(offset, &raw)| {
                let absolute = start.saturating_add(offset);
                self.row_view(raw, absolute == self.selected)
            })
            .collect();

        OverlayView {
            kind: self.kind,
            query: self.query.clone(),
            rows,
            selected: self.selected,
            total_count: len,
            empty_hint: if len == 0 {
                self.empty_hint.clone()
            } else {
                None
            },
            loading: false,
            truncated: false,
            marked_count: 0,
            footer_hint: None,
        }
    }

    fn row_view(&self, raw: usize, selected: bool) -> Option<OverlayRowView> {
        match self.kind {
            OverlayKind::History => self
                .history
                .get(raw)
                .map(|entry| history_row(entry, selected)),
            OverlayKind::Directory => self
                .directories
                .get(raw)
                .map(|entry| directory_row(entry, selected)),
            OverlayKind::Files | OverlayKind::Themes => None,
        }
    }
}

fn history_row(entry: &HistoryEntry, selected: bool) -> OverlayRowView {
    OverlayRowView {
        primary: single_line(&entry.command),
        secondary: history_meta(entry),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta {
            exit_code: entry.exit_code,
            duration_ms: entry.duration_ms,
            cwd: entry.cwd.clone(),
            age_secs: entry.age_secs,
            label: None,
        },
        marked: false,
        is_dir: false,
    }
}

fn directory_row(entry: &DirectoryEntry, selected: bool) -> OverlayRowView {
    let millis = entry.score_millis;
    OverlayRowView {
        primary: single_line(&entry.path),
        secondary: Some(format!("score {}.{:03}", millis / 1000, millis % 1000)),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta::default(),
        marked: false,
        is_dir: true,
    }
}

/// Joins exit code and duration, e.g. `exit 1, 1.2s`. Returns `None` when neither is recorded.
fn history_meta(entry: &HistoryEntry) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(code) = entry.exit_code {
        parts.push(format!("exit {code}"));
    }
    if let Some(ms) = entry.duration_ms {
        parts.push(format_duration(ms));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{}.{}s", ms / 1000, (ms % 1000) / 100)
    }
}

/// Replaces control characters, such as newlines in multi-line commands, with spaces.
fn single_line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}
