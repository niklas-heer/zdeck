//! `@` filter words in the `Ctrl-R` history query.
//!
//! Filter words narrow history by where a command ran and how it exited:
//!
//! | Word      | Keeps commands that                         |
//! | --------- | ------------------------------------------- |
//! | `@here`   | ran in the current directory                |
//! | `@below`  | ran in the current directory or below it    |
//! | `@ok`     | exited with status 0                        |
//! | `@failed` | exited with a non-zero status               |
//!
//! They combine with ordinary search text in any order (`@failed cargo`).
//! Within one group the last word wins, so `@ok @failed` means `@failed`.
//! Every other word, including unknown `@` words, stays search text.
//!
//! A history record without the needed directory or exit status never
//! matches a filter: zdeck cannot prove it ran here or failed. Such records
//! are counted so the overlay can say how many it hid.

use crate::proto::{HistoryEntry, HistoryExit};

/// Filter words with a short description, in the order hints list them.
pub const HISTORY_FILTERS: [(&str, &str); 4] = [
    ("@here", "this dir"),
    ("@below", "this dir and below"),
    ("@failed", "non-zero exit"),
    ("@ok", "exit 0"),
];

/// Directory constraint of a history query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HistoryPlace {
    /// Any directory, including unrecorded ones.
    #[default]
    Anywhere,
    /// Exactly the current directory (`@here`).
    Here,
    /// The current directory or any directory below it (`@below`).
    Below,
}

/// How one history record relates to the active filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// The record satisfies every filter.
    Match,
    /// The record contradicts a filter.
    Reject,
    /// The record lacks the directory or exit status a filter needs.
    Unknown,
}

/// A `Ctrl-R` query split into search text and filters.
///
/// ```
/// use zdeck_core::HistoryExit;
/// use zdeck_core::overlay::{HistoryPlace, HistoryQuery};
///
/// let query = HistoryQuery::parse("cargo @here test @failed");
/// assert_eq!(query.text, "cargo  test");
/// assert_eq!(query.place, HistoryPlace::Here);
/// assert_eq!(query.exit, HistoryExit::Failure);
///
/// // A filter word still being typed is neither text nor filter yet.
/// let typing = HistoryQuery::parse("make @fa");
/// assert_eq!(typing.text, "make");
/// assert_eq!(typing.pending.as_deref(), Some("@fa"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryQuery {
    /// Search text with filter words removed and outer whitespace trimmed.
    pub text: String,
    /// Directory constraint.
    pub place: HistoryPlace,
    /// Exit-status constraint.
    pub exit: HistoryExit,
    /// Strict lower duration bound, in milliseconds.
    pub longer: Option<u64>,
    /// Strict upper duration bound, in milliseconds.
    pub shorter: Option<u64>,
    /// Trailing `@` word that is a prefix of a filter word still being typed.
    pub pending: Option<String>,
}

impl HistoryQuery {
    /// Splits `query` into search text, filters, and a pending filter word.
    #[must_use]
    pub fn parse(query: &str) -> Self {
        Self::parse_after(query, 0)
    }

    /// The prompt draft is a literal search. Only new words typed in the
    /// picker may act as filters.
    pub(super) fn parse_after(query: &str, literal_bytes: usize) -> Self {
        let mut parsed = Self::default();
        let mut text = String::with_capacity(query.len());
        let mut kept_until = 0;
        let ends_open = query
            .chars()
            .next_back()
            .is_some_and(|ch| !ch.is_whitespace());
        let words = words(query);
        let last = words.len().saturating_sub(1);
        for (index, &(start, end)) in words.iter().enumerate() {
            if start < literal_bytes {
                continue;
            }
            let Some(word) = query.get(start..end) else {
                continue;
            };
            let consumed = if parsed.apply(word) {
                true
            } else if index == last && ends_open && is_filter_prefix(word) {
                parsed.pending = Some(word.to_owned());
                true
            } else {
                false
            };
            if consumed {
                text.push_str(query.get(kept_until..start).unwrap_or_default());
                kept_until = end;
            }
        }
        text.push_str(query.get(kept_until..).unwrap_or_default());
        text.trim().clone_into(&mut parsed.text);
        parsed
    }

    /// Whether any directory or exit-status filter is active.
    #[must_use]
    pub fn is_filtered(&self) -> bool {
        self.place != HistoryPlace::Anywhere
            || self.exit != HistoryExit::Any
            || self.longer.is_some()
            || self.shorter.is_some()
    }

    /// Active filter words in canonical order, for example `["@here", "@failed"]`.
    #[must_use]
    pub fn active_words(&self) -> Vec<String> {
        let place = match self.place {
            HistoryPlace::Anywhere => None,
            HistoryPlace::Here => Some("@here"),
            HistoryPlace::Below => Some("@below"),
        };
        let exit = match self.exit {
            HistoryExit::Any => None,
            HistoryExit::Success => Some("@ok"),
            HistoryExit::Failure => Some("@failed"),
        };
        place
            .into_iter()
            .chain(exit)
            .map(str::to_owned)
            .chain(self.longer.map(|ms| format!("@>{ms}ms")))
            .chain(self.shorter.map(|ms| format!("@<{ms}ms")))
            .collect()
    }

    /// Names the metadata the active filters need, for "N without …" hints.
    #[must_use]
    pub fn needed_metadata(&self) -> &'static str {
        if self.longer.is_some() || self.shorter.is_some() {
            return if self.place == HistoryPlace::Anywhere && self.exit == HistoryExit::Any {
                "duration"
            } else {
                "run metadata"
            };
        }
        match (
            self.place != HistoryPlace::Anywhere,
            self.exit != HistoryExit::Any,
        ) {
            (true, true) => "directory or exit status",
            (true, false) => "directory",
            (false, _) => "exit status",
        }
    }

    /// Decides whether `entry` passes the filters, given the shell's `cwd`.
    ///
    /// An empty `cwd` (not yet reported by the shell) makes every directory
    /// filter [`Admission::Unknown`].
    #[must_use]
    pub fn admit(&self, entry: &HistoryEntry, cwd: &str) -> Admission {
        let place = match self.place {
            HistoryPlace::Anywhere => Some(true),
            place => entry
                .cwd
                .as_deref()
                .filter(|_| !cwd.is_empty())
                .map(|dir| in_place(place, dir, cwd)),
        };
        let exit = match self.exit {
            HistoryExit::Any => Some(true),
            HistoryExit::Success => entry.exit_code.map(|code| code == 0),
            HistoryExit::Failure => entry.exit_code.map(|code| code != 0),
        };
        let duration = if self.longer.is_none() && self.shorter.is_none() {
            Some(true)
        } else {
            entry.duration_ms.map(|ms| {
                self.longer.is_none_or(|lower| ms > lower)
                    && self.shorter.is_none_or(|upper| ms < upper)
            })
        };
        match (place, exit, duration) {
            (Some(false), _, _) | (_, Some(false), _) | (_, _, Some(false)) => Admission::Reject,
            (Some(true), Some(true), Some(true)) => Admission::Match,
            _ => Admission::Unknown,
        }
    }

    /// Applies `word` when it is a filter word. Returns whether it was one.
    fn apply(&mut self, word: &str) -> bool {
        let lower = word.to_ascii_lowercase();
        match lower.as_str() {
            "@here" => self.place = HistoryPlace::Here,
            "@below" => self.place = HistoryPlace::Below,
            "@ok" => self.exit = HistoryExit::Success,
            "@failed" => self.exit = HistoryExit::Failure,
            other => {
                let (bound, raw) = if let Some(raw) = other.strip_prefix("@>") {
                    (&mut self.longer, raw)
                } else if let Some(raw) = other.strip_prefix("@<") {
                    (&mut self.shorter, raw)
                } else {
                    return false;
                };
                let Some(ms) = parse_duration(raw) else {
                    return false;
                };
                *bound = Some(ms);
            }
        }
        true
    }
}

fn parse_duration(raw: &str) -> Option<u64> {
    let (digits, unit) = raw.split_at(raw.bytes().take_while(u8::is_ascii_digit).count());
    let multiplier = match unit {
        "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        _ => return None,
    };
    digits.parse::<u64>().ok()?.checked_mul(multiplier)
}

/// Filter words that start with `prefix`, for completion hints.
#[must_use]
pub fn filters_starting_with(prefix: &str) -> Vec<(&'static str, &'static str)> {
    let lower = prefix.to_ascii_lowercase();
    HISTORY_FILTERS
        .iter()
        .copied()
        .filter(|(word, _)| word.starts_with(lower.as_str()))
        .collect()
}

/// Whether `word` is `@` or a strict prefix of a filter word.
fn is_filter_prefix(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    lower.starts_with('@')
        && HISTORY_FILTERS
            .iter()
            .any(|(filter, _)| filter.len() > lower.len() && filter.starts_with(lower.as_str()))
}

/// Byte spans of the whitespace-separated words of `text`.
fn words(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    for (index, ch) in text.char_indices() {
        match (ch.is_whitespace(), start) {
            (true, Some(begin)) => {
                spans.push((begin, index));
                start = None;
            }
            (false, None) => start = Some(index),
            _ => {}
        }
    }
    if let Some(begin) = start {
        spans.push((begin, text.len()));
    }
    spans
}

/// Whether directory `dir` satisfies `place` relative to `cwd`.
///
/// Trailing slashes are ignored, so `/` and `/work/` compare as directories.
fn in_place(place: HistoryPlace, dir: &str, cwd: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    let cwd = cwd.trim_end_matches('/');
    match place {
        HistoryPlace::Anywhere => true,
        HistoryPlace::Here => dir == cwd,
        HistoryPlace::Below => {
            dir == cwd
                || dir
                    .strip_prefix(cwd)
                    .is_some_and(|rest| rest.starts_with('/'))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(cwd: Option<&str>, exit_code: Option<i32>) -> HistoryEntry {
        HistoryEntry {
            command: "x".into(),
            cwd: cwd.map(str::to_owned),
            exit_code,
            duration_ms: None,
            age_secs: None,
        }
    }

    #[test]
    fn duration_bounds_are_strict_and_do_not_consume_unrelated_text() {
        let q = HistoryQuery::parse("test @>1s @>1M @<1h");
        assert_eq!(q.text, "test");
        assert_eq!(q.longer, Some(60_000));
        assert_eq!(q.shorter, Some(3_600_000));
        let mut run = entry(None, None);
        assert_eq!(q.admit(&run, ""), Admission::Unknown);
        run.duration_ms = Some(60_000);
        assert_eq!(q.admit(&run, ""), Admission::Reject);
        run.duration_ms = Some(60_001);
        assert_eq!(q.admit(&run, ""), Admission::Match);
        for bad in ["@>18446744073709551615h", "@>ms", "@>foo", "@<10", "@<1day"] {
            assert_eq!(HistoryQuery::parse(bad).text, bad);
        }
    }

    #[test]
    fn plain_queries_pass_through_unchanged() {
        for query in [
            "",
            "git push",
            "'exact ^pre !not",
            "mail @someone",
            "a@here",
        ] {
            let parsed = HistoryQuery::parse(query);
            assert_eq!(parsed.text, query.trim());
            assert!(!parsed.is_filtered());
            assert_eq!(parsed.pending, None);
        }
    }

    #[test]
    fn filters_are_case_insensitive_and_last_one_wins() {
        let parsed = HistoryQuery::parse("@OK @Failed @below @here");
        assert_eq!(parsed.text, "");
        assert_eq!(parsed.place, HistoryPlace::Here);
        assert_eq!(parsed.exit, HistoryExit::Failure);
        assert_eq!(parsed.active_words(), ["@here", "@failed"]);
    }

    #[test]
    fn pending_only_applies_to_an_open_trailing_word() {
        assert_eq!(HistoryQuery::parse("@").pending.as_deref(), Some("@"));
        let closed = HistoryQuery::parse("@he ");
        assert_eq!(closed.pending, None);
        assert_eq!(closed.text, "@he");
        let middle = HistoryQuery::parse("@he make");
        assert_eq!(middle.text, "@he make");
        assert_eq!(HistoryQuery::parse("@herex").text, "@herex");
    }

    #[test]
    fn admission_requires_known_metadata() {
        let query = HistoryQuery::parse("@here @failed");
        assert_eq!(
            query.admit(&entry(Some("/w/"), Some(2)), "/w"),
            Admission::Match
        );
        assert_eq!(
            query.admit(&entry(Some("/w"), Some(0)), "/w"),
            Admission::Reject
        );
        assert_eq!(
            query.admit(&entry(Some("/x"), None), "/w"),
            Admission::Reject
        );
        assert_eq!(query.admit(&entry(None, Some(1)), "/w"), Admission::Unknown);
        assert_eq!(
            query.admit(&entry(Some("/w"), None), "/w"),
            Admission::Unknown
        );
        assert_eq!(
            query.admit(&entry(Some("/w"), Some(1)), ""),
            Admission::Unknown
        );
        let open = HistoryQuery::parse("x");
        assert_eq!(open.admit(&entry(None, None), ""), Admission::Match);
    }

    #[test]
    fn below_matches_subdirectories_but_not_siblings() {
        let query = HistoryQuery::parse("@below");
        let at = |dir: &str, cwd: &str| query.admit(&entry(Some(dir), None), cwd);
        assert_eq!(at("/w", "/w"), Admission::Match);
        assert_eq!(at("/w/src/a", "/w"), Admission::Match);
        assert_eq!(at("/work", "/w"), Admission::Reject);
        assert_eq!(at("/anything", "/"), Admission::Match);
    }

    #[test]
    fn prefix_hints_list_matching_filters() {
        let words: Vec<_> = filters_starting_with("@").iter().map(|(w, _)| *w).collect();
        assert_eq!(words, ["@here", "@below", "@failed", "@ok"]);
        assert_eq!(
            filters_starting_with("@F").first().map(|(w, _)| *w),
            Some("@failed")
        );
    }
}
