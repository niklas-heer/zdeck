//! Tests for enriched local history, Up-key recall ranking and invariant I14,
//! abbreviation expansion, and `Alt-.` last-argument extraction.

use std::collections::BTreeMap;

use zdeck_core::recall::{RecallState, abbr_expansion};
use zdeck_core::session::LocalHistory;
use zdeck_core::{ByteSpan, Generation, HistoryEntry};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn entry(command: &str) -> HistoryEntry {
    HistoryEntry {
        command: command.into(),
        cwd: None,
        exit_code: None,
        duration_ms: None,
        age_secs: None,
    }
}

fn rich(command: &str, cwd: &str, exit_code: i32, duration_ms: u64, age: u64) -> HistoryEntry {
    HistoryEntry {
        command: command.into(),
        cwd: Some(cwd.into()),
        exit_code: Some(exit_code),
        duration_ms: Some(duration_ms),
        age_secs: Some(age),
    }
}

/// Builds oldest-first local history.
fn local(commands: &[&str]) -> Vec<HistoryEntry> {
    commands.iter().map(|command| entry(command)).collect()
}

fn recall(seed: &str, oldest_first: &[&str]) -> RecallState {
    RecallState::new(seed, seed.len(), Generation(7), &local(oldest_first))
}

fn order(state: &RecallState) -> Vec<&str> {
    state
        .matches()
        .map(|entry| entry.command.as_str())
        .collect()
}

fn abbrs() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("gs".to_owned(), "git status".to_owned()),
        ("gco".to_owned(), "git checkout".to_owned()),
    ])
}

// ---------------------------------------------------------------------------
// LocalHistory metadata
// ---------------------------------------------------------------------------

#[test]
fn push_keeps_plain_entries_and_records_in_sync() {
    let mut history = LocalHistory::new();
    history.push("ls");
    history.push("ls");
    history.push("  ");
    history.push("pwd");
    assert_eq!(history.entries(), ["ls", "pwd"]);
    let commands: Vec<_> = history.records().iter().map(|r| &r.command).collect();
    assert_eq!(commands, ["ls", "pwd"]);
    assert!(history.records().iter().all(|r| r.cwd.is_none()));
}

#[test]
fn push_with_meta_and_update_last_meta() {
    let mut history = LocalHistory::new();
    let mut cd = entry("cd /tmp");
    cd.cwd = Some("/home/me".into());
    history.push_with_meta(cd);
    assert!(history.update_last_meta(0, Some(3)));
    assert!(
        !history.update_last_meta(1, Some(9)),
        "metadata attaches once"
    );

    let record = &history.records()[0];
    assert_eq!(
        record.cwd.as_deref(),
        Some("/home/me"),
        "cwd before the cd ran"
    );
    assert_eq!(record.exit_code, Some(0));
    assert_eq!(record.duration_ms, Some(3));
    assert_eq!(record.age_secs, None);
}

#[test]
fn blank_submit_does_not_steal_previous_metadata() {
    let mut history = LocalHistory::new();
    history.push("make");
    assert!(history.update_last_meta(2, Some(10)));
    history.push("   ");
    assert!(!history.update_last_meta(0, Some(1)));
    assert_eq!(history.records()[0].exit_code, Some(2));
}

#[test]
fn rerun_duplicate_replaces_metadata() {
    let mut history = LocalHistory::new();
    history.push_with_meta(rich("make", "/a", 1, 5, 0));
    let mut again = entry("make");
    again.cwd = Some("/b".into());
    history.push_with_meta(again);
    assert!(history.update_last_meta(0, None));
    assert_eq!(history.entries(), ["make"]);
    let record = &history.records()[0];
    assert_eq!(record.cwd.as_deref(), Some("/b"));
    assert_eq!(record.exit_code, Some(0));
    assert_eq!(record.duration_ms, None);
}

#[test]
fn seed_keeps_session_metadata_newest() {
    let mut history = LocalHistory::new();
    history.push_with_meta(rich("cargo test", "/src", 0, 900, 0));
    history.seed(vec!["ls".into(), "cargo test".into()]);
    assert_eq!(history.entries(), ["ls", "cargo test"]);
    assert_eq!(history.records().len(), 2);
    assert_eq!(history.records()[1].cwd.as_deref(), Some("/src"));
}

#[test]
fn history_respects_capacity() {
    let mut history = LocalHistory::new();
    for n in 0..1_005 {
        history.push(&format!("echo {n}"));
    }
    assert_eq!(history.entries().len(), 1_000);
    assert_eq!(history.records().len(), 1_000);
    assert_eq!(history.entries()[0], "echo 5");
    assert_eq!(history.records()[0].command, "echo 5");
}

// ---------------------------------------------------------------------------
// Alt-. last argument
// ---------------------------------------------------------------------------

#[test]
fn nth_last_arg_walks_back_through_history() {
    let mut history = LocalHistory::new();
    history.push("tar xzf release.tar.gz");
    history.push("cd 'my project'");
    history.push("ls");
    assert_eq!(history.nth_last_arg(0), Some("ls"));
    assert_eq!(history.nth_last_arg(1), Some("'my project'"));
    assert_eq!(history.nth_last_arg(2), Some("release.tar.gz"));
    assert_eq!(history.nth_last_arg(3), None);
}

#[test]
fn nth_last_arg_skips_operators_and_keeps_joined_words() {
    let mut history = LocalHistory::new();
    history.push("make && ./run --fast &");
    assert_eq!(history.nth_last_arg(0), Some("--fast"));
    history.push("cargo build --out=\"$HOME/x\" | tee log # done");
    assert_eq!(history.nth_last_arg(0), Some("log"));
    history.push("echo --out=\"$HOME/x\"");
    assert_eq!(history.nth_last_arg(0), Some("--out=\"$HOME/x\""));
}

#[test]
fn last_arg_cycle_matches_only_untouched_buffer() {
    let mut history = LocalHistory::new();
    history.push("vim a.rs");
    history.note_last_arg(0, 4, "cat a.rs", 8);
    assert_eq!(history.last_arg_cycle("cat a.rs", 8), Some((0, 4)));
    assert_eq!(history.last_arg_cycle("cat a.rsx", 9), None);
    assert_eq!(history.last_arg_cycle("cat a.rs", 7), None);
    history.stop();
    assert_eq!(history.last_arg_cycle("cat a.rs", 8), None);
}

// ---------------------------------------------------------------------------
// RecallState ranking
// ---------------------------------------------------------------------------

#[test]
fn empty_seed_is_newest_first_and_deduplicated() {
    let state = recall("", &["ls", "pwd", "ls", "make"]);
    assert_eq!(order(&state), ["make", "ls", "pwd"]);
    assert!(state.is_loading());
    assert!(!state.is_engaged());
    assert_eq!(state.open_generation(), Generation(7));
}

#[test]
fn whitespace_seed_behaves_like_empty() {
    let state = recall("   ", &["ls", "pwd"]);
    assert_eq!(order(&state), ["pwd", "ls"]);
}

#[test]
fn substring_tier_precedes_fuzzy_tier() {
    // Oldest first: "git status" is older than the fuzzy-only "gst-tool".
    let state = recall(
        "st",
        &["git status", "cargo test", "gst-tool", "ls", "g s t x"],
    );
    let ranked = order(&state);
    // Substring tier, newest first.
    assert_eq!(&ranked[..3], ["gst-tool", "cargo test", "git status"]);
    // Fuzzy-only matches follow; `ls` matches neither tier.
    assert!(ranked.contains(&"g s t x"));
    assert!(!ranked.contains(&"ls"));
    assert_eq!(ranked.len(), 4);
}

#[test]
fn substring_tier_requires_every_term_case_insensitively() {
    let state = recall(
        "GIT push",
        &["git push origin", "git pull", "PUSHD /x && git log"],
    );
    let ranked = order(&state);
    assert_eq!(&ranked[..2], ["PUSHD /x && git log", "git push origin"]);
}

#[test]
fn fuzzy_tier_orders_by_score_then_newest() {
    let state = recall("dkr", &["dxkxr", "dark", "drk", "dykyr"]);
    // `dark` and `drk` lack an in-order `d k r`; equal-score rows tie-break newest first.
    assert_eq!(order(&state), ["dykyr", "dxkxr"]);
    let state = recall("dkr", &["d-k-r long tail", "dkr-"]);
    assert_eq!(order(&state), ["dkr-", "d-k-r long tail"]);
}

#[test]
fn fuzzy_tier_prefers_higher_score_over_recency() {
    let state = recall("crgo", &["crxgo", "cxxxxxxrxxxxxxgxxxxxxo"]);
    assert_eq!(order(&state), ["crxgo", "cxxxxxxrxxxxxxgxxxxxxo"]);
}

#[test]
fn up_up_enter_selects_second_newest() {
    let mut state = recall("", &["first", "second", "third"]);
    assert_eq!(state.selected_command(), None);
    assert_eq!(state.select_older(), Some("third"));
    assert_eq!(state.select_older(), Some("second"));
    assert_eq!(state.selected(), 1);
    assert_eq!(state.selected_command(), Some("second"));
    assert_eq!(state.select_older(), Some("first"));
    assert_eq!(state.select_older(), None, "clamped at the oldest");
    assert_eq!(state.selected_command(), Some("first"));
    assert_eq!(state.select_newer(), Some("second"));
    assert_eq!(state.select_newer(), Some("third"));
    assert_eq!(state.select_newer(), None);
}

#[test]
fn no_matches_never_engage() {
    let mut state = recall("zzz", &["ls"]);
    assert_eq!(state.total_count(), 0);
    assert_eq!(state.select_older(), None);
    assert!(!state.is_engaged());
}

#[test]
fn keeps_draft_and_cursor() {
    let state = RecallState::new("git", 1, Generation(3), &local(&["git status"]));
    assert_eq!(state.draft(), "git");
    assert_eq!(state.draft_cursor(), 1);
    assert_eq!(state.seed(), "git");
}

#[test]
fn local_duplicates_merge_metadata_from_older_runs() {
    let history = vec![rich("make", "/src", 2, 50, 0), entry("ls"), entry("make")];
    let state = RecallState::new("", 0, Generation(1), &history);
    let make = &state.items()[0];
    assert_eq!(make.command, "make");
    assert_eq!(make.cwd.as_deref(), Some("/src"));
    assert_eq!(make.exit_code, Some(2));
}

// ---------------------------------------------------------------------------
// Invariant I14: merge_remote never moves the selection
// ---------------------------------------------------------------------------

#[test]
fn merge_remote_keeps_selected_command_and_enriches() {
    let mut state = recall("", &["ls", "make", "pwd"]);
    state.select_older();
    state.select_older();
    assert_eq!(state.selected_command(), Some("make"));

    state.merge_remote(vec![
        rich("brand new", "/x", 0, 1, 5),
        rich("make", "/src", 2, 1_200, 60),
        entry("older one"),
    ]);

    assert!(!state.is_loading());
    assert_eq!(state.selected(), 1);
    assert_eq!(state.selected_command(), Some("make"));
    let make = state.selected_entry().cloned();
    assert_eq!(make, Some(rich("make", "/src", 2, 1_200, 60)));
    // Rows above and including the selection are unchanged; new rows follow.
    assert_eq!(
        order(&state),
        ["pwd", "make", "ls", "brand new", "older one"]
    );
}

#[test]
fn merge_remote_never_overwrites_known_metadata() {
    let mut known = rich("make", "/src", 0, 10, 0);
    known.age_secs = None;
    let history = vec![known];
    let mut state = RecallState::new("", 0, Generation(1), &history);
    state.merge_remote(vec![rich("make", "/elsewhere", 1, 99, 30)]);
    let make = &state.items()[0];
    assert_eq!(make.cwd.as_deref(), Some("/src"));
    assert_eq!(make.exit_code, Some(0));
    assert_eq!(make.duration_ms, Some(10));
    assert_eq!(make.age_secs, Some(30), "only missing fields are filled");
}

#[test]
fn merge_remote_ranks_new_substring_matches_below_selection() {
    // Selected entry is a fuzzy-only match; a remote substring match must
    // still land below it rather than above.
    let mut state = recall("gst", &["g-s-t fuzzy"]);
    assert_eq!(state.select_older(), Some("g-s-t fuzzy"));
    state.merge_remote(vec![entry("gst exact"), entry("g x s x t")]);
    assert_eq!(state.selected(), 0);
    assert_eq!(state.selected_command(), Some("g-s-t fuzzy"));
    let ranked = order(&state);
    assert_eq!(ranked[0], "g-s-t fuzzy");
    assert_eq!(
        ranked[1], "gst exact",
        "substring tier first among the tail"
    );
}

#[test]
fn merge_remote_before_engaging_reranks_everything() {
    let mut state = recall("kube", &[]);
    assert_eq!(state.total_count(), 0);
    state.merge_remote(vec![entry("kubectl get pods"), entry("echo kube")]);
    assert!(
        !state.is_engaged(),
        "a reply never selects or loads a command"
    );
    assert_eq!(state.selected_command(), None);
    assert_eq!(order(&state), ["kubectl get pods", "echo kube"]);
    assert_eq!(state.select_older(), Some("kubectl get pods"));
}

#[test]
fn merge_remote_ignores_blank_and_duplicate_entries() {
    let mut state = recall("", &["ls"]);
    state.merge_remote(vec![entry(" "), entry("new"), entry("new"), entry("ls")]);
    assert_eq!(order(&state), ["ls", "new"]);
}

#[test]
fn finish_loading_clears_flag() {
    let mut state = recall("", &["ls"]);
    state.finish_loading();
    assert!(!state.is_loading());
    assert!(!state.to_view(5).loading);
}

// ---------------------------------------------------------------------------
// RecallState view
// ---------------------------------------------------------------------------

#[test]
fn view_pins_selected_at_row_zero() {
    let history = vec![
        entry("one"),
        entry("two"),
        rich("three", "/t", 1, 20, 7),
        entry("four"),
    ];
    let mut state = RecallState::new("", 0, Generation(1), &history);
    state.select_older();
    state.select_older();
    let view = state.to_view(2);
    assert_eq!(view.selected, 1);
    assert_eq!(view.total_count, 4);
    assert!(view.loading);
    let primaries: Vec<_> = view.rows.iter().map(|row| row.primary.as_str()).collect();
    assert_eq!(primaries, ["three", "two"]);
    assert!(view.rows[0].selected);
    assert!(!view.rows[1].selected);
    assert_eq!(view.rows[0].meta.exit_code, Some(1));
    assert_eq!(view.rows[0].meta.duration_ms, Some(20));
    assert_eq!(view.rows[0].meta.cwd.as_deref(), Some("/t"));
    assert_eq!(view.rows[0].meta.age_secs, Some(7));
    assert_eq!(view.rows[0].meta.label, None);
}

#[test]
fn view_before_engaging_marks_nothing_selected() {
    let state = recall("", &["a", "b"]);
    let view = state.to_view(5);
    assert_eq!(view.rows.len(), 2);
    assert!(view.rows.iter().all(|row| !row.selected));
}

#[test]
fn view_respects_max_visible() {
    let state = recall("", &["a", "b", "c"]);
    assert_eq!(state.to_view(0).rows, []);
    assert_eq!(state.to_view(1).rows.len(), 1);
}

#[test]
fn view_match_indices_are_valid_char_indices() {
    let mut state = recall("GIT st", &["ÄÖ git status", "g-i-t s-t", "ls"]);
    state.select_older();
    let view = state.to_view(5);
    assert_eq!(view.seed, "GIT st");
    for row in &view.rows {
        let chars = row.primary.chars().count();
        assert!(!row.match_indices.is_empty(), "{}", row.primary);
        assert!(row.match_indices.iter().all(|index| *index < chars));
        assert!(row.match_indices.windows(2).all(|pair| pair[0] < pair[1]));
    }
    // Substring row highlights exactly the matched terms.
    let substring = view
        .rows
        .iter()
        .find(|row| row.primary == "ÄÖ git status")
        .map(|row| row.match_indices.clone());
    assert_eq!(substring, Some(vec![3, 4, 5, 7, 8]));
}

#[test]
fn view_without_seed_has_no_match_indices() {
    let state = recall("", &["git status"]);
    assert_eq!(state.to_view(3).rows[0].match_indices, Vec::<usize>::new());
}

// ---------------------------------------------------------------------------
// Abbreviations
// ---------------------------------------------------------------------------

#[test]
fn abbr_expands_first_word() {
    let abbrs = abbrs();
    assert_eq!(
        abbr_expansion("gs", 2, &abbrs),
        Some((ByteSpan { start: 0, end: 2 }, "git status"))
    );
    assert_eq!(
        abbr_expansion("  gco", 5, &abbrs),
        Some((ByteSpan { start: 2, end: 5 }, "git checkout"))
    );
}

#[test]
fn abbr_expands_after_operators() {
    let abbrs = abbrs();
    for (text, start) in [
        ("ls && gs", 6),
        ("ls | gs", 5),
        ("ls || gs", 6),
        ("ls; gs", 4),
    ] {
        assert_eq!(
            abbr_expansion(text, text.len(), &abbrs),
            Some((
                ByteSpan {
                    start,
                    end: text.len()
                },
                "git status"
            )),
            "{text}"
        );
    }
}

#[test]
fn abbr_ignores_arguments_quotes_and_partial_words() {
    let abbrs = abbrs();
    for (text, cursor) in [
        ("echo gs", 7),
        ("git gs", 6),
        ("'gs", 3),
        ("\"gs", 3),
        ("'gs'", 4),
        ("\\gs", 3),
        ("gsx", 3),
        ("gs", 1),
        ("gsx", 2),
        ("", 0),
        ("ls ", 3),
    ] {
        assert_eq!(
            abbr_expansion(text, cursor, &abbrs),
            None,
            "{text:?} @ {cursor}"
        );
    }
}

#[test]
fn abbr_needs_configured_abbreviations() {
    assert_eq!(abbr_expansion("gs", 2, &BTreeMap::new()), None);
}

#[test]
fn abbr_survives_invalid_cursor() {
    assert_eq!(abbr_expansion("gs", 99, &abbrs()), None);
    assert_eq!(abbr_expansion("é", 1, &abbrs()), None);
}
