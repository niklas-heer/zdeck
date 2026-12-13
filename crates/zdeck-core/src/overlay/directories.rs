//! Built-in `Alt-C` directory list: a bounded visit log, its frecency ranking,
//! and the merge with optional Zoxide entries.
//!
//! The log records every directory the shell reports, oldest first, with
//! consecutive repeats collapsed, so prompt redraws in one directory count as one
//! visit. Frecency is measured in visits rather than wall-clock time, which keeps
//! ranking deterministic: each visit adds a weight that shrinks as newer visits
//! push it back.

use std::cmp::Ordering;
use std::collections::HashMap;

use super::matcher::OverlayMatcher;
use crate::proto::DirectoryEntry;

/// Maximum visits kept in the log; the oldest visit is dropped first.
pub const RECENT_DIR_CAPACITY: usize = 500;

/// Score bonus for a directory whose own name matches every query term, so
/// `Alt-C zdeck` prefers `~/src/zdeck` over paths that only spell it out
/// across several components.
const BASENAME_BONUS: u32 = 1 << 16;

/// Records a visit to `cwd` and returns whether the log changed.
///
/// Empty, relative, and control-character paths are ignored, as is a repeat of
/// the newest visit. A trailing `/` is dropped so `/srv/` and `/srv` are one
/// directory. The log never grows past [`RECENT_DIR_CAPACITY`].
///
/// ```
/// use zdeck_core::overlay::directories::{RECENT_DIR_CAPACITY, note_visit};
///
/// let mut log = Vec::new();
/// assert!(note_visit(&mut log, "/srv/app/"));
/// assert!(!note_visit(&mut log, "/srv/app"));
/// assert!(!note_visit(&mut log, "relative"));
/// assert_eq!(log, ["/srv/app"]);
/// for i in 0..RECENT_DIR_CAPACITY + 5 {
///     note_visit(&mut log, &format!("/d{i}"));
/// }
/// assert_eq!(log.len(), RECENT_DIR_CAPACITY);
/// ```
pub fn note_visit(log: &mut Vec<String>, cwd: &str) -> bool {
    let Some(path) = normalize(cwd) else {
        return false;
    };
    if log.last().is_some_and(|last| last == path) {
        return false;
    }
    log.push(path.to_owned());
    let excess = log.len().saturating_sub(RECENT_DIR_CAPACITY);
    if excess > 0 {
        log.drain(..excess);
    }
    true
}

/// Ranks the logged directories by frecency, excluding `exclude` (the current
/// directory), and returns at most `limit` entries, best first.
///
/// `score_millis` carries the frecency score. Ties go to the most recently
/// visited directory, then to the path, so the order is total.
///
/// ```
/// use zdeck_core::overlay::directories::recent_directories;
///
/// let log: Vec<String> = ["/a", "/b", "/a", "/c", "/a", "/here"]
///     .iter()
///     .map(|p| (*p).to_owned())
///     .collect();
/// let paths: Vec<String> = recent_directories(&log, "/here", 10)
///     .into_iter()
///     .map(|entry| entry.path)
///     .collect();
/// assert_eq!(paths, ["/a", "/c", "/b"]);
/// ```
#[must_use]
pub fn recent_directories(log: &[String], exclude: &str, limit: usize) -> Vec<DirectoryEntry> {
    let exclude = normalize(exclude);
    // path -> (score, age of the newest visit)
    let mut seen: HashMap<&str, (u64, usize)> = HashMap::new();
    for (age, path) in log.iter().rev().enumerate() {
        if Some(path.as_str()) == exclude {
            continue;
        }
        let slot = seen.entry(path.as_str()).or_insert((0, age));
        slot.0 = slot.0.saturating_add(visit_weight(age));
    }
    let mut ranked: Vec<(&str, u64, usize)> = seen
        .into_iter()
        .map(|(path, (score, newest))| (path, score, newest))
        .collect();
    ranked.sort_unstable_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.0.cmp(b.0))
    });
    ranked
        .into_iter()
        .take(limit)
        .map(|(path, score_millis, _)| DirectoryEntry {
            path: path.to_owned(),
            score_millis,
        })
        .collect()
}

/// Merges built-in `recent` entries with `provider` (Zoxide) entries.
///
/// Recent entries come first in their given order; provider entries follow,
/// skipping the current directory `exclude` and any path already listed.
/// Returns the merged list and how many leading entries are recent.
pub(super) fn merge(
    recent: Vec<DirectoryEntry>,
    provider: Vec<DirectoryEntry>,
    exclude: &str,
) -> (Vec<DirectoryEntry>, usize) {
    let exclude = normalize(exclude).map(str::to_owned);
    let mut merged: Vec<DirectoryEntry> =
        Vec::with_capacity(recent.len().saturating_add(provider.len()));
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut push = |merged: &mut Vec<DirectoryEntry>, entry: DirectoryEntry| -> bool {
        let key = normalize(&entry.path)
            .unwrap_or(entry.path.as_str())
            .to_owned();
        if exclude.as_deref() == Some(key.as_str()) || !seen.insert(key) {
            return false;
        }
        merged.push(entry);
        true
    };
    let mut recent_len = 0_usize;
    for entry in recent {
        if push(&mut merged, entry) {
            recent_len = recent_len.saturating_add(1);
        }
    }
    for entry in provider {
        push(&mut merged, entry);
    }
    (merged, recent_len)
}

/// Ranks directory rows: best match first, with a bonus when the directory's
/// own name matches the whole query. Ties keep recent entries first in their
/// frecency order, then provider entries by descending score.
pub(super) fn rank(
    matcher: &mut OverlayMatcher,
    entries: &[DirectoryEntry],
    recent_len: usize,
) -> Vec<usize> {
    let boost = !matcher.is_empty();
    let mut scored: Vec<(u32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let full = matcher.score_text(&entry.path)?;
            let named = boost && matcher.score_text(basename(&entry.path)).is_some();
            let score = if named {
                full.saturating_add(BASENAME_BONUS)
            } else {
                full
            };
            Some((score, index))
        })
        .collect();
    let score_of = |raw: usize| entries.get(raw).map(|entry| entry.score_millis);
    scored.sort_unstable_by(|(score_a, a), (score_b, b)| {
        score_b
            .cmp(score_a)
            .then_with(|| match (*a < recent_len, *b < recent_len) {
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (true, true) => Ordering::Equal,
                (false, false) => score_of(*b).cmp(&score_of(*a)),
            })
            .then_with(|| a.cmp(b))
    });
    scored.into_iter().map(|(_, index)| index).collect()
}

/// Weight in millis of a visit `age` visits before the newest one.
const fn visit_weight(age: usize) -> u64 {
    match age {
        0..20 => 4000,
        20..100 => 2000,
        100..300 => 1000,
        _ => 500,
    }
}

/// Returns `path` without a trailing `/`, or `None` when it is not a usable
/// absolute directory path.
fn normalize(path: &str) -> Option<&str> {
    if !path.starts_with('/') || path.chars().any(char::is_control) {
        return None;
    }
    let trimmed = path.trim_end_matches('/');
    Some(if trimmed.is_empty() { "/" } else { trimmed })
}

/// Final path component, or the whole path for `/`.
fn basename(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rsplit_once('/') {
        Some((_, name)) if !name.is_empty() => name,
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, score_millis: u64) -> DirectoryEntry {
        DirectoryEntry {
            path: path.into(),
            score_millis,
        }
    }

    fn log(paths: &[&str]) -> Vec<String> {
        let mut log = Vec::new();
        for path in paths {
            note_visit(&mut log, path);
        }
        log
    }

    #[test]
    fn frequency_beats_a_single_older_visit_and_recency_breaks_ties() {
        let log = log(&["/old", "/often", "/x", "/often", "/y", "/often", "/new"]);
        let paths: Vec<String> = recent_directories(&log, "", 10)
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(paths, ["/often", "/new", "/y", "/x", "/old"]);
    }

    #[test]
    fn visits_age_out_and_limit_bounds_the_result() {
        let mut log = log(&["/stale"]);
        for i in 0..RECENT_DIR_CAPACITY {
            note_visit(&mut log, &format!("/d{}", i % 7));
        }
        assert_eq!(log.len(), RECENT_DIR_CAPACITY);
        assert!(!log.iter().any(|p| p == "/stale"));
        assert_eq!(recent_directories(&log, "/d0", 3).len(), 3);
        assert!(
            recent_directories(&log, "/d0", 100)
                .iter()
                .all(|e| e.path != "/d0")
        );
    }

    #[test]
    fn merge_keeps_recent_first_and_drops_cwd_and_duplicates() {
        let (merged, recent_len) = merge(
            vec![entry("/a", 4000), entry("/b", 2000)],
            vec![
                entry("/b/", 9),
                entry("/here", 8),
                entry("/z", 7),
                entry("/z", 1),
            ],
            "/here/",
        );
        let paths: Vec<&str> = merged.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["/a", "/b", "/z"]);
        assert_eq!(recent_len, 2);
    }

    #[test]
    fn basename_matches_outrank_scattered_path_matches() {
        let entries = [
            entry("/zz/data/eck", 1),
            entry("/home/me/src/zdeck", 1),
            entry("/srv/z-deck-old/logs", 1),
        ];
        let mut matcher = OverlayMatcher::for_paths("zdeck");
        let ranked = rank(&mut matcher, &entries, 0);
        assert_eq!(ranked.first(), Some(&1));
    }

    #[test]
    fn empty_query_orders_recent_then_provider_by_score() {
        let entries = [
            entry("/r1", 10),
            entry("/r2", 20),
            entry("/p1", 1),
            entry("/p2", 5),
        ];
        let mut matcher = OverlayMatcher::for_paths("");
        assert_eq!(rank(&mut matcher, &entries, 2), [0, 1, 3, 2]);
    }

    #[test]
    fn negated_terms_still_apply_to_the_full_path() {
        let entries = [entry("/tmp/zdeck", 1), entry("/src/zdeck", 1)];
        let mut matcher = OverlayMatcher::for_paths("zdeck !tmp");
        assert_eq!(rank(&mut matcher, &entries, 0), [1]);
    }

    #[test]
    fn invalid_paths_never_enter_the_log() {
        let log = log(&["", "rel/dir", "/ok\nbad", "/", "//"]);
        assert_eq!(log, ["/"]);
    }
}
