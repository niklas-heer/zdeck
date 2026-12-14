//! Render-ready overlay rows and scroll-window arithmetic.

use super::{HISTORY_FILTERS, OverlayState, TrustRow, filters_starting_with};
use crate::proto::{
    DirectoryEntry, FileEntry, HistoryEntry, OutputToken, OverlayKind, OverlayRowView, OverlayView,
    RowMeta,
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
    ///
    /// Match highlight positions are computed only for the rows inside the window,
    /// as `char` indices into the searchable text of each row.
    #[must_use]
    pub fn to_view(&self, max_visible: usize) -> OverlayView {
        let len = self.visible.len();
        let start = window_start(self.scroll_offset, self.selected, len, max_visible);
        let end = start.saturating_add(max_visible.max(1)).min(len);
        let mut matcher = self.matcher();

        let rows = self
            .visible
            .get(start..end)
            .unwrap_or(&[])
            .iter()
            .enumerate()
            .filter_map(|(offset, &raw)| {
                let absolute = start.saturating_add(offset);
                let mut row = self.row_view(raw, absolute == self.selected)?;
                let text = if matches!(self.kind, OverlayKind::Tasks | OverlayKind::Suggestions) {
                    &self.tasks.get(raw)?.searchable
                } else {
                    &row.primary
                };
                row.match_indices = matcher.match_indices(text);
                Some(row)
            })
            .collect();

        OverlayView {
            title: None,
            accent_steps: 0,
            preview: Vec::new(),
            kind: self.kind,
            query: self.query.clone(),
            rows,
            selected: self.selected,
            total_count: len,
            empty_hint: if len == 0 {
                self.empty_hint
                    .clone()
                    .or_else(|| {
                        (self.kind == OverlayKind::Suggestions)
                            .then(|| "No match · Backspace to change the filter".to_owned())
                    })
                    .or_else(|| self.history_empty_hint())
                    .or_else(|| self.directory_empty_hint())
            } else {
                None
            },
            loading: self.loading,
            truncated: self.truncated,
            marked_count: self.marked.len(),
            footer_hint: Some(self.footer_hint()),
        }
    }

    fn footer_hint(&self) -> String {
        match self.kind {
            OverlayKind::History => self.history_footer(),
            OverlayKind::Tasks | OverlayKind::Suggestions => {
                String::from("Enter edit · Up/Down navigate · Esc cancel")
            }
            OverlayKind::Directory => String::from("Enter cd · Up/Down navigate · Esc cancel"),
            OverlayKind::Files | OverlayKind::Output if self.marked.is_empty() => {
                String::from("Enter insert · Tab mark · Esc cancel")
            }
            OverlayKind::Files | OverlayKind::Output => format!(
                "{} marked · Enter insert · Tab mark · Esc cancel",
                self.marked.len()
            ),
            OverlayKind::Actions => String::from("Enter choose · Up/Down navigate · Esc cancel"),
            OverlayKind::Themes => String::from("Enter apply · Up/Down preview · Esc revert"),
            OverlayKind::Trust => String::from("Enter decide · Up/Down select · Esc dismiss"),
        }
    }

    /// Footer for `Ctrl-R`: filter completions while an `@` word is typed,
    /// the active filters and what they hid, or the available filter words.
    fn history_footer(&self) -> String {
        let query = &self.history_query;
        if let Some(pending) = &query.pending {
            let matches = filters_starting_with(pending);
            let listed: Vec<String> = if matches.len() > 2 {
                matches.iter().map(|(word, _)| (*word).to_owned()).collect()
            } else {
                matches
                    .iter()
                    .map(|(word, about)| format!("{word} {about}"))
                    .collect()
            };
            return format!("Filter {} · Esc cancel", listed.join(" · "));
        }
        if query.is_filtered() {
            let mut parts = vec![query.active_words().join(" ")];
            if self.history_unknown > 0 {
                parts.push(format!(
                    "{} hidden, no {}",
                    self.history_unknown,
                    query.needed_metadata()
                ));
            }
            parts.push(String::from("Enter edit · Esc cancel"));
            return parts.join(" · ");
        }
        let words: Vec<&str> = HISTORY_FILTERS.iter().map(|(word, _)| *word).collect();
        format!(
            "Enter edit · Filter {} @>2s @<5m · Esc cancel",
            words.join(" ")
        )
    }

    /// Explains an empty filtered `Ctrl-R` list. Returns `None` when no filter
    /// is active or no history arrived, so provider hints such as
    /// `atuin not installed` still show.
    fn history_empty_hint(&self) -> Option<String> {
        let query = &self.history_query;
        if self.kind != OverlayKind::History || !query.is_filtered() || self.history.is_empty() {
            return None;
        }
        let words = query.active_words().join(" ");
        if self.history_cwd.is_empty() && query.place != super::HistoryPlace::Anywhere {
            return Some(format!(
                "No {words} matches: current directory not known yet"
            ));
        }
        Some(if self.history_unknown > 0 {
            format!(
                "No {words} matches · {} hidden, no {}",
                self.history_unknown,
                query.needed_metadata()
            )
        } else {
            format!("No {words} matches")
        })
    }

    /// Optional tools can enrich results. An empty list still has a useful next step.
    fn directory_empty_hint(&self) -> Option<String> {
        (self.kind == OverlayKind::Directory).then(|| {
            if self.directories.is_empty() && self.query.trim().is_empty() {
                "No directories visited yet · cd somewhere to add one".to_owned()
            } else {
                "No matching directories".to_owned()
            }
        })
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
                .map(|entry| directory_row(entry, self.is_recent_directory(raw), selected)),
            OverlayKind::Files => self
                .files
                .get(raw)
                .map(|entry| file_row(entry, selected, self.marked.contains(entry.path.as_str()))),
            OverlayKind::Actions => super::ACTIONS.get(raw).map(|(name, ..)| {
                let key = self.action_keys(raw);
                if self.query.is_empty()
                    && let Some((_, why)) = self.recommendation(raw)
                {
                    theme_row(name, &format!("{key} · {why}"), selected)
                } else {
                    theme_row(name, key, selected)
                }
            }),
            OverlayKind::Themes => self
                .themes
                .get(raw)
                .map(|(name, subtitle)| theme_row(name, subtitle, selected)),
            OverlayKind::Output => self.output.get(raw).map(|token| {
                output_row(token, selected, self.marked.contains(token.value.as_str()))
            }),
            OverlayKind::Tasks | OverlayKind::Suggestions => {
                self.tasks.get(raw).map(|row| OverlayRowView {
                    primary: row.display_command.clone(),
                    secondary: row.description.clone(),
                    selected,
                    match_indices: Vec::new(),
                    meta: RowMeta {
                        label: row.workspace.clone(),
                        ..RowMeta::default()
                    },
                    marked: false,
                    is_dir: false,
                })
            }
            OverlayKind::Trust => self.trust.get(raw).map(|row| trust_row(row, selected)),
        }
    }
}

fn trust_row(row: &TrustRow, selected: bool) -> OverlayRowView {
    OverlayRowView {
        primary: single_line(&row.primary),
        secondary: Some(single_line(&row.details)),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta::default(),
        marked: false,
        is_dir: false,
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

fn directory_row(entry: &DirectoryEntry, recent: bool, selected: bool) -> OverlayRowView {
    let millis = entry.score_millis;
    let score = if recent {
        String::from("recent")
    } else {
        format!("score {}.{:03}", millis / 1000, millis % 1000)
    };
    OverlayRowView {
        primary: single_line(&entry.path),
        secondary: Some(score.clone()),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta {
            label: Some(score),
            ..RowMeta::default()
        },
        marked: false,
        is_dir: true,
    }
}

fn file_row(entry: &FileEntry, selected: bool, marked: bool) -> OverlayRowView {
    OverlayRowView {
        primary: single_line(&entry.path),
        secondary: None,
        selected,
        match_indices: Vec::new(),
        meta: RowMeta::default(),
        marked,
        is_dir: entry.is_dir,
    }
}

fn output_row(token: &OutputToken, selected: bool, marked: bool) -> OverlayRowView {
    let label = token.kind.label().to_owned();
    OverlayRowView {
        primary: single_line(&token.value),
        secondary: Some(label.clone()),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta {
            label: Some(label),
            ..RowMeta::default()
        },
        marked,
        is_dir: false,
    }
}

fn theme_row(name: &str, subtitle: &str, selected: bool) -> OverlayRowView {
    let subtitle = (!subtitle.is_empty()).then(|| single_line(subtitle));
    OverlayRowView {
        primary: single_line(name),
        secondary: subtitle.clone(),
        selected,
        match_indices: Vec::new(),
        meta: RowMeta {
            label: subtitle,
            ..RowMeta::default()
        },
        marked: false,
        is_dir: false,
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
pub(super) fn single_line(text: &str) -> String {
    if text.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
        return text.to_owned();
    }
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}
