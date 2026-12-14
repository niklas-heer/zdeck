//! Pure tests for `OverlayState`: filtering, navigation, scroll windows, acceptance, and view output.

use zdeck_core::overlay::matcher::OverlayMatcher;
use zdeck_core::overlay::{OverlayAccept, OverlayState, file_seed, quote_for_insert, quote_word};
use zdeck_core::proto::{
    ByteSpan, DirectoryEntry, FileEntry, Generation, HistoryEntry, OverlayKind, ProjectTask,
};

fn hist(command: &str) -> HistoryEntry {
    HistoryEntry {
        command: command.to_owned(),
        cwd: None,
        exit_code: None,
        duration_ms: None,
        age_secs: None,
    }
}

fn dir(path: &str, score_millis: u64) -> DirectoryEntry {
    DirectoryEntry {
        path: path.to_owned(),
        score_millis,
    }
}

fn history_overlay(commands: &[&str]) -> OverlayState {
    let mut overlay = OverlayState::new(OverlayKind::History);
    overlay.set_history(commands.iter().map(|c| hist(c)).collect());
    overlay
}

fn directory_overlay(paths: &[&str]) -> OverlayState {
    let mut overlay = OverlayState::new(OverlayKind::Directory);
    overlay.set_directories(
        paths
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let rank = u64::try_from(i).unwrap_or(u64::MAX);
                dir(p, 1000_u64.saturating_sub(rank.saturating_mul(10)))
            })
            .collect(),
    );
    overlay
}

fn visible_commands(overlay: &OverlayState) -> Vec<String> {
    overlay
        .visible_indices()
        .iter()
        .filter_map(|&i| overlay.history_entries().get(i))
        .map(|entry| entry.command.clone())
        .collect()
}

// --- Filtering -------------------------------------------------------------

#[test]
fn empty_query_shows_all_history_in_provider_order() {
    let overlay = history_overlay(&["ls", "git push", "cargo test"]);
    assert_eq!(overlay.visible_indices(), &[0, 1, 2]);
    assert_eq!(overlay.visible_count(), 3);
}

#[test]
fn history_filter_uses_smart_case() {
    let mut overlay = history_overlay(&["Cargo Build", "git status", "cargo test --all"]);
    overlay.insert_str("cargo");
    assert_eq!(
        visible_commands(&overlay),
        vec!["Cargo Build".to_owned(), "cargo test --all".to_owned()]
    );
    // An uppercase letter makes the term case-sensitive.
    overlay.clear_query();
    overlay.insert_str("Cargo");
    assert_eq!(visible_commands(&overlay), vec!["Cargo Build".to_owned()]);
}

#[test]
fn history_filter_requires_every_term() {
    let mut overlay = history_overlay(&["cargo test -p core", "cargo build", "git test"]);
    overlay.insert_str("cargo  test");
    assert_eq!(visible_commands(&overlay), vec!["cargo test -p core"]);
}

#[test]
fn whitespace_only_query_matches_everything() {
    let mut overlay = history_overlay(&["a", "b"]);
    overlay.insert_str("   ");
    assert_eq!(overlay.visible_count(), 2);
}

#[test]
fn directory_filter_matches_path_terms() {
    let mut overlay = directory_overlay(&[
        "/home/u/Projects/zdeck",
        "/home/u/Downloads",
        "/srv/zdeck-old",
    ]);
    overlay.insert_str("zdeck");
    assert_eq!(overlay.visible_indices(), &[0, 2]);
}

#[test]
fn filter_reruns_when_entries_arrive_after_query() {
    let mut overlay = OverlayState::new(OverlayKind::History);
    overlay.insert_str("make");
    assert_eq!(overlay.visible_count(), 0);
    overlay.set_history(vec![hist("make check"), hist("ls")]);
    assert_eq!(overlay.visible_indices(), &[0]);
}

#[test]
fn query_edits_reset_selection_to_top() {
    let mut overlay = history_overlay(&["a1", "a2", "a3", "b1"]);
    overlay.select_next(10);
    overlay.select_next(10);
    assert_eq!(overlay.selected(), 2);
    overlay.insert_char('a');
    assert_eq!(overlay.selected(), 0);
    assert_eq!(overlay.scroll_offset(), 0);
}

#[test]
fn backspace_and_clear_report_whether_they_changed_the_query() {
    let mut overlay = history_overlay(&["x"]);
    assert!(!overlay.backspace());
    assert!(!overlay.clear_query());

    overlay.insert_str("ab");
    assert!(overlay.backspace());
    assert_eq!(overlay.query(), "a");
    assert!(overlay.clear_query());
    assert_eq!(overlay.query(), "");
    assert_eq!(overlay.visible_count(), 1);
}

#[test]
fn insert_str_empty_is_a_no_op() {
    let mut overlay = history_overlay(&["x"]);
    overlay.insert_str("");
    assert_eq!(overlay.query(), "");
}

#[test]
fn raw_entries_are_kept_when_filtered_out() {
    let mut overlay = history_overlay(&["alpha", "beta"]);
    overlay.insert_str("zzz");
    assert_eq!(overlay.visible_count(), 0);
    assert_eq!(overlay.history_entries().len(), 2);
    overlay.clear_query();
    assert_eq!(overlay.visible_count(), 2);
}

// --- Navigation and scroll windows ----------------------------------------

#[test]
fn select_next_and_prev_wrap_around() {
    let mut overlay = history_overlay(&["a", "b", "c"]);
    overlay.select_prev(10);
    assert_eq!(overlay.selected(), 2);
    overlay.select_next(10);
    assert_eq!(overlay.selected(), 0);
    overlay.select_next(10);
    overlay.select_next(10);
    overlay.select_next(10);
    assert_eq!(overlay.selected(), 0);
}

#[test]
fn navigation_on_empty_list_is_a_no_op() {
    let mut overlay = OverlayState::new(OverlayKind::Directory);
    overlay.select_next(3);
    overlay.select_prev(3);
    overlay.page_down(3);
    overlay.page_up(3);
    assert_eq!(overlay.selected(), 0);
    assert_eq!(overlay.scroll_offset(), 0);
}

#[test]
fn page_navigation_clamps_at_both_ends() {
    let commands: Vec<String> = (0..10).map(|i| format!("cmd{i}")).collect();
    let refs: Vec<&str> = commands.iter().map(String::as_str).collect();
    let mut overlay = history_overlay(&refs);

    overlay.page_down(4);
    assert_eq!(overlay.selected(), 4);
    overlay.page_down(4);
    overlay.page_down(4);
    assert_eq!(overlay.selected(), 9);
    overlay.page_down(4);
    assert_eq!(overlay.selected(), 9);

    overlay.page_up(4);
    assert_eq!(overlay.selected(), 5);
    overlay.page_up(4);
    overlay.page_up(4);
    assert_eq!(overlay.selected(), 0);
    overlay.page_up(4);
    assert_eq!(overlay.selected(), 0);
}

#[test]
fn scroll_window_follows_selection_downward_and_upward() {
    let commands: Vec<String> = (0..10).map(|i| format!("cmd{i}")).collect();
    let refs: Vec<&str> = commands.iter().map(String::as_str).collect();
    let mut overlay = history_overlay(&refs);
    let max = 3;

    for _ in 0..5 {
        overlay.select_next(max);
    }
    assert_eq!(overlay.selected(), 5);
    assert_eq!(overlay.scroll_offset(), 3);

    for _ in 0..4 {
        overlay.select_prev(max);
    }
    assert_eq!(overlay.selected(), 1);
    assert_eq!(overlay.scroll_offset(), 1);
}

#[test]
fn scroll_offset_never_exceeds_list_bounds() {
    let mut overlay = history_overlay(&["a", "b", "c", "d"]);
    overlay.page_down(100);
    assert_eq!(overlay.selected(), 3);
    assert_eq!(overlay.scroll_offset(), 0);
    let view = overlay.to_view(2);
    assert_eq!(view.rows.len(), 2);
    assert_eq!(view.rows[1].primary, "d");
    assert!(view.rows[1].selected);
}

// --- Acceptance ------------------------------------------------------------

#[test]
fn accept_history_replaces_buffer_with_selected_command() {
    let mut overlay = history_overlay(&["git status", "git push"]);
    overlay.insert_str("push");
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::ReplaceBuffer("git push".to_owned()))
    );
}

#[test]
fn accept_with_no_matches_returns_none() {
    let mut overlay = history_overlay(&["ls"]);
    overlay.insert_str("nope");
    assert_eq!(overlay.accept(), None);
}

#[test]
fn accept_directory_plain_path_is_unquoted() {
    let overlay = directory_overlay(&["/home/u/src"]);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::SubmitCommand("cd -- /home/u/src".to_owned()))
    );
}

#[test]
fn accept_directory_with_spaces_is_single_quoted() {
    let overlay = directory_overlay(&["/home/u/My Projects"]);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::SubmitCommand(
            "cd -- '/home/u/My Projects'".to_owned()
        ))
    );
}

#[test]
fn accept_directory_escapes_embedded_single_quotes() {
    let overlay = directory_overlay(&["/tmp/it's here"]);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::SubmitCommand(
            "cd -- '/tmp/it'\\''s here'".to_owned()
        ))
    );
}

#[test]
fn accept_directory_quotes_shell_metacharacters() {
    let overlay = directory_overlay(&["/tmp/$(rm -rf x);`id`\"&|"]);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::SubmitCommand(
            "cd -- '/tmp/$(rm -rf x);`id`\"&|'".to_owned()
        ))
    );
}

#[test]
fn accept_directory_keeps_home_expansion_outside_quotes() {
    let overlay = directory_overlay(&["~/My Notes", "~"]);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::SubmitCommand(
            "cd -- ~/'My Notes'".to_owned()
        ))
    );
}

#[test]
fn accept_directory_rejects_control_characters() {
    let overlay = directory_overlay(&["/tmp/line\nbreak"]);
    assert_eq!(overlay.accept(), None);
}

#[test]
fn quote_word_handles_edge_cases() {
    assert_eq!(quote_word(""), None);
    assert_eq!(
        quote_word("plain-word_1.txt"),
        Some("plain-word_1.txt".to_owned())
    );
    assert_eq!(quote_word("=cmd"), Some("'=cmd'".to_owned()));
    assert_eq!(quote_word("a\tb"), None);
}

// --- View ------------------------------------------------------------------

#[test]
fn history_view_formats_exit_code_and_duration() {
    let mut overlay = OverlayState::new(OverlayKind::History);
    overlay.set_history(vec![
        HistoryEntry {
            command: "make test".into(),
            cwd: Some("/w".into()),
            exit_code: Some(1),
            duration_ms: Some(1234),
            age_secs: None,
        },
        HistoryEntry {
            command: "ls".into(),
            cwd: None,
            exit_code: Some(0),
            duration_ms: Some(42),
            age_secs: None,
        },
        HistoryEntry {
            command: "true".into(),
            cwd: None,
            exit_code: None,
            duration_ms: None,
            age_secs: None,
        },
    ]);
    let view = overlay.to_view(10);
    assert_eq!(view.kind, OverlayKind::History);
    assert_eq!(view.total_count, 3);
    assert_eq!(view.rows[0].secondary.as_deref(), Some("exit 1, 1.2s"));
    assert_eq!(view.rows[1].secondary.as_deref(), Some("exit 0, 42ms"));
    assert_eq!(view.rows[2].secondary, None);
}

#[test]
fn history_view_flattens_multiline_commands() {
    let overlay = history_overlay(&["echo one\necho two"]);
    let view = overlay.to_view(5);
    assert_eq!(view.rows[0].primary, "echo one echo two");
}

#[test]
fn directory_view_shows_score_with_three_decimals() {
    let overlay = {
        let mut o = OverlayState::new(OverlayKind::Directory);
        o.set_directories(vec![dir("/a", 12_345), dir("/b", 7)]);
        o
    };
    let view = overlay.to_view(5);
    assert_eq!(view.rows[0].primary, "/a");
    assert_eq!(view.rows[0].secondary.as_deref(), Some("score 12.345"));
    assert_eq!(view.rows[1].secondary.as_deref(), Some("score 0.007"));
}

#[test]
fn view_window_contains_selection_and_reports_absolute_index() {
    let commands: Vec<String> = (0..8).map(|i| format!("c{i}")).collect();
    let refs: Vec<&str> = commands.iter().map(String::as_str).collect();
    let mut overlay = history_overlay(&refs);
    for _ in 0..6 {
        overlay.select_next(3);
    }
    let view = overlay.to_view(3);
    assert_eq!(view.selected, 6);
    assert_eq!(view.total_count, 8);
    let primaries: Vec<&str> = view.rows.iter().map(|r| r.primary.as_str()).collect();
    assert_eq!(primaries, vec!["c4", "c5", "c6"]);
    let selected_rows: Vec<&str> = view
        .rows
        .iter()
        .filter(|r| r.selected)
        .map(|r| r.primary.as_str())
        .collect();
    assert_eq!(selected_rows, vec!["c6"]);
}

#[test]
fn view_shows_query_and_filtered_total() {
    let mut overlay = history_overlay(&["git a", "git b", "ls"]);
    overlay.insert_str("git");
    let view = overlay.to_view(10);
    assert_eq!(view.query, "git");
    assert_eq!(view.total_count, 2);
    assert_eq!(view.rows.len(), 2);
    assert!(view.rows[0].selected);
    assert!(!view.rows[1].selected);
}

#[test]
fn view_on_empty_overlay_has_no_rows() {
    let view = OverlayState::new(OverlayKind::Directory).to_view(4);
    assert_eq!(view.rows.len(), 0);
    assert_eq!(view.total_count, 0);
    assert_eq!(view.selected, 0);
}

// --- Seeded deterministic simulation ----------------------------------------

/// Small linear congruential generator so the simulation needs no external RNG.
struct Lcg(u64);

impl Lcg {
    const fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next().checked_rem(n).unwrap_or(0)
    }
}

#[test]
fn seeded_random_operations_preserve_overlay_invariants() {
    const WORDS: &[&str] = &["git", "cargo", "make", "ls", "zz", " "];
    for seed in 1..=32u64 {
        let mut rng = Lcg(seed);
        let mut overlay = OverlayState::new(OverlayKind::History);
        let entries: Vec<HistoryEntry> = (0..20)
            .map(|i| hist(&format!("{} run{i}", WORDS[i % 3])))
            .collect();
        overlay.set_history(entries.clone());

        for _ in 0..400 {
            let max = usize::try_from(rng.below(6)).unwrap_or(0);
            match rng.below(9) {
                0 => overlay.insert_str(WORDS[usize::try_from(rng.below(6)).unwrap_or(0)]),
                1 => {
                    overlay.backspace();
                }
                2 => {
                    overlay.clear_query();
                }
                3 => overlay.select_next(max),
                4 => overlay.select_prev(max),
                5 => overlay.page_down(max),
                6 => overlay.page_up(max),
                7 => overlay.insert_char('r'),
                _ => {
                    let _ = overlay.accept();
                }
            }

            assert_eq!(overlay.history_entries(), entries.as_slice(), "seed {seed}");
            let visible = overlay.visible_count();
            if visible == 0 {
                assert_eq!(overlay.selected(), 0, "seed {seed}");
                assert_eq!(overlay.scroll_offset(), 0, "seed {seed}");
                continue;
            }
            assert!(overlay.selected() < visible, "seed {seed}");
            assert!(overlay.scroll_offset() <= overlay.selected(), "seed {seed}");
            for &raw in overlay.visible_indices() {
                assert!(raw < entries.len(), "seed {seed}");
            }

            let window = 3;
            let view = overlay.to_view(window);
            assert!(view.rows.len() <= window, "seed {seed}");
            assert_eq!(view.total_count, visible, "seed {seed}");
            let highlighted = view.rows.iter().filter(|r| r.selected).count();
            assert_eq!(highlighted, 1, "seed {seed}");
        }
    }
}

// --- empty hint ------------------------------------------------------------

#[test]
fn empty_hint_defaults_to_none() {
    let overlay = OverlayState::new(OverlayKind::History);
    assert_eq!(overlay.empty_hint(), None);
    assert_eq!(overlay.to_view(5).empty_hint, None);
}

#[test]
fn empty_hint_is_shown_while_nothing_matches() {
    let mut overlay = OverlayState::new(OverlayKind::History);
    overlay.set_empty_hint(Some("atuin not installed".to_owned()));
    assert_eq!(overlay.empty_hint(), Some("atuin not installed"));
    let view = overlay.to_view(5);
    assert_eq!(view.rows.len(), 0);
    assert_eq!(view.empty_hint.as_deref(), Some("atuin not installed"));

    // A query that filters every row away shows the hint again.
    let mut filtered = history_overlay(&["ls", "pwd"]);
    filtered.set_empty_hint(Some("no matches".to_owned()));
    filtered.insert_str("zzz");
    assert_eq!(
        filtered.to_view(5).empty_hint.as_deref(),
        Some("no matches")
    );
}

#[test]
fn empty_hint_is_hidden_when_rows_match() {
    let mut overlay = history_overlay(&["ls", "pwd"]);
    overlay.set_empty_hint(Some("atuin not installed".to_owned()));
    let view = overlay.to_view(5);
    assert_eq!(view.rows.len(), 2);
    assert_eq!(view.empty_hint, None);
    // The hint is kept for later and returns once the list empties.
    assert_eq!(overlay.empty_hint(), Some("atuin not installed"));
    overlay.set_history(Vec::new());
    assert_eq!(
        overlay.to_view(5).empty_hint.as_deref(),
        Some("atuin not installed")
    );
}

#[test]
fn empty_hint_can_be_cleared() {
    let mut overlay = OverlayState::new(OverlayKind::Files);
    overlay.set_empty_hint(Some("file walk failed".to_owned()));
    overlay.set_empty_hint(None);
    assert_eq!(overlay.to_view(5).empty_hint, None);
    overlay.set_empty_hint(Some(String::new()));
    assert_eq!(overlay.empty_hint(), None);
}

// --- Unified fuzzy matcher -------------------------------------------------

fn score(query: &str, text: &str) -> Option<u32> {
    OverlayMatcher::new(query).score_text(text)
}

fn indices(query: &str, text: &str) -> Vec<usize> {
    OverlayMatcher::new(query).match_indices(text)
}

#[test]
fn matcher_requires_every_whitespace_separated_term() {
    assert!(score("crg tst", "cargo test").is_some());
    assert!(score("tst crg", "cargo test").is_some());
    assert!(score("crg bld", "cargo test").is_none());
    assert_eq!(score("", "anything"), Some(0));
    assert_eq!(score("   ", "anything"), Some(0));
    assert!(OverlayMatcher::new("  ").is_empty());
}

#[test]
fn matcher_is_fuzzy_by_default() {
    assert!(score("gtpsh", "git push").is_some());
    assert!(score("hsup", "git push").is_none());
}

#[test]
fn matcher_uses_smart_case() {
    assert!(score("readme", "README.md").is_some());
    assert!(score("README", "README.md").is_some());
    assert!(score("README", "readme.md").is_none());
    assert!(score("Readme", "readme.md").is_none());
}

#[test]
fn matcher_supports_exact_prefix_suffix_and_negation() {
    // 'exact requires a contiguous substring.
    assert!(score("'push", "git push").is_some());
    assert!(score("'psh", "git push").is_none());
    assert!(score("psh", "git push").is_some());
    // ^prefix and suffix$.
    assert!(score("^git", "git push").is_some());
    assert!(score("^push", "git push").is_none());
    assert!(score("push$", "git push").is_some());
    assert!(score("git$", "git push").is_none());
    // !not excludes rows containing the term.
    assert!(score("git !push", "git pull").is_some());
    assert!(score("git !push", "git push").is_none());
    assert!(score("!push", "ls").is_some());
}

#[test]
fn matcher_indices_are_sorted_unique_char_positions() {
    assert_eq!(indices("gp", "git push"), vec![0, 4]);
    assert_eq!(indices("'push", "git push"), vec![4, 5, 6, 7]);
    // Overlapping terms report each position once.
    assert_eq!(indices("git gi", "git"), vec![0, 1, 2]);
    // Negated terms contribute no highlight.
    assert_eq!(indices("git !zzz", "git"), vec![0, 1, 2]);
    assert_eq!(indices("", "git"), Vec::<usize>::new());
    assert_eq!(indices("zzz", "git"), Vec::<usize>::new());
}

#[test]
fn matcher_indices_stay_in_bounds_for_unicode_and_combining_marks() {
    let cases = [
        ("über", "größer-überall"),
        ("cafe", "cafe\u{301} au lait"),
        ("e", "e\u{301}e\u{301}e\u{301}"),
        ("n", "日本語 名前 n"),
        ("ok", "👍🏽 ok 👍🏽"),
        ("a b", "ä b"),
    ];
    for (query, text) in cases {
        let found = indices(query, text);
        let len = text.chars().count();
        assert!(!found.is_empty(), "{query:?} should match {text:?}");
        assert!(
            found.iter().all(|&i| i < len),
            "{query:?} in {text:?}: {found:?}"
        );
        assert!(
            found.windows(2).all(|w| w[0] < w[1]),
            "{found:?} not sorted"
        );
    }
    // Highlights land on the matching characters, not on byte offsets.
    let text = "größer-überall";
    let chars: Vec<char> = text.chars().collect();
    for i in indices("über", text) {
        assert!("über".contains(chars[i]), "index {i} -> {:?}", chars[i]);
    }
}

#[test]
fn matcher_normalizes_accents_for_plain_queries() {
    assert!(score("uber", "über").is_some());
    assert!(score("cafe", "café").is_some());
}

#[test]
fn view_reports_match_indices_for_visible_rows_against_primary() {
    let mut overlay = history_overlay(&["echo\nüber", "git push"]);
    overlay.insert_str("über");
    let view = overlay.to_view(5);
    assert_eq!(view.rows.len(), 1);
    let row = &view.rows[0];
    assert_eq!(row.primary, "echo über");
    assert_eq!(row.match_indices, vec![5, 6, 7, 8]);
}

#[test]
fn history_ranks_better_matches_first_then_recency() {
    let mut overlay = history_overlay(&["grep -rn status src", "git status", "git status -s"]);
    overlay.insert_str("gst");
    let ranked = visible_commands(&overlay);
    assert_eq!(ranked.len(), 3);
    // Equal-quality matches keep provider (recency) order.
    let mut overlay = history_overlay(&["make a", "make b", "make c"]);
    overlay.insert_str("make");
    assert_eq!(
        visible_commands(&overlay),
        vec!["make a", "make b", "make c"]
    );
}

#[test]
fn directory_ties_break_by_frecency() {
    let mut overlay = OverlayState::new(OverlayKind::Directory);
    overlay.set_directories(vec![
        dir("/a/proj", 10),
        dir("/b/proj", 900),
        dir("/c/proj", 50),
    ]);
    assert_eq!(overlay.visible_indices(), &[1, 2, 0]);
    overlay.insert_str("proj");
    assert_eq!(overlay.visible_indices(), &[1, 2, 0]);
}

#[test]
fn late_replies_keep_a_moved_selection_by_identity() {
    let mut overlay = history_overlay(&["a1", "a2", "a3"]);
    overlay.select_next(10);
    assert_eq!(overlay.selected_key(), Some("a2"));
    overlay.set_history(vec![hist("new"), hist("a3"), hist("a2"), hist("a1")]);
    assert_eq!(overlay.selected_key(), Some("a2"));
    assert_eq!(overlay.selected(), 2);
}

#[test]
fn late_replies_keep_an_untouched_selection_on_top() {
    let mut overlay = history_overlay(&["a1", "a2"]);
    overlay.set_history(vec![hist("new"), hist("a1")]);
    assert_eq!(overlay.selected(), 0);
    assert_eq!(overlay.selected_key(), Some("new"));
}

// --- Files overlay -----------------------------------------------------------

fn file(path: &str) -> FileEntry {
    FileEntry {
        path: path.to_owned(),
        is_dir: path.ends_with('/'),
    }
}

fn files(paths: &[&str]) -> Vec<FileEntry> {
    paths.iter().map(|p| file(p)).collect()
}

fn visible_paths(overlay: &OverlayState) -> Vec<String> {
    overlay
        .visible_indices()
        .iter()
        .filter_map(|&i| overlay.file_entries().get(i))
        .map(|entry| entry.path.clone())
        .collect()
}

#[test]
fn files_overlay_starts_loading_and_appends_streamed_batches() {
    let mut overlay = OverlayState::files(Generation(7), None);
    assert_eq!(overlay.kind(), OverlayKind::Files);
    assert_eq!(overlay.open_generation(), Generation(7));
    assert!(overlay.is_loading());
    assert!(overlay.to_view(5).loading);

    overlay.append_files(files(&["src/lib.rs", "Cargo.toml"]), false, false);
    assert!(overlay.is_loading());
    overlay.append_files(files(&["a.rs"]), true, true);
    assert!(!overlay.is_loading());
    assert!(overlay.is_truncated());
    assert_eq!(overlay.file_entries().len(), 3);

    let view = overlay.to_view(5);
    assert!(!view.loading);
    assert!(view.truncated);
    // Empty query: shorter paths first, then lexicographic.
    assert_eq!(
        visible_paths(&overlay),
        vec!["a.rs", "Cargo.toml", "src/lib.rs"]
    );
}

#[test]
fn files_truncation_latches_across_batches() {
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(files(&["a"]), false, true);
    overlay.append_files(files(&["b"]), true, false);
    assert!(overlay.is_truncated());
}

#[test]
fn files_ties_break_shorter_then_lexicographic() {
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(files(&["zz/x.rs", "b/x.rs", "a/x.rs", "x.rs"]), true, false);
    overlay.insert_str("x.rs");
    let ranked = visible_paths(&overlay);
    assert_eq!(ranked.first().map(String::as_str), Some("x.rs"));
    let pos = |p: &str| ranked.iter().position(|r| r == p).unwrap();
    assert!(pos("a/x.rs") < pos("b/x.rs"));
    assert!(pos("b/x.rs") < pos("zz/x.rs"));
}

#[test]
fn files_streaming_preserves_moved_selection_by_path() {
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(files(&["bbb", "ccc", "ddd"]), false, false);
    overlay.select_next(10);
    assert_eq!(overlay.selected_key(), Some("ccc"));
    overlay.append_files(files(&["a", "aa", "aaa"]), true, false);
    assert_eq!(overlay.selected_key(), Some("ccc"));
}

#[test]
fn files_tab_marks_and_advances_without_wrapping() {
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(files(&["a", "b", "c"]), true, false);
    assert!(overlay.toggle_mark(10));
    assert_eq!(overlay.selected_key(), Some("b"));
    assert!(overlay.toggle_mark(10));
    assert!(overlay.toggle_mark(10));
    assert_eq!(overlay.selected_key(), Some("c"));
    assert_eq!(overlay.marked().len(), 3);
    // Toggling again unmarks.
    assert!(overlay.toggle_mark(10));
    assert!(!overlay.marked().contains("c"));

    let view = overlay.to_view(10);
    assert_eq!(view.marked_count, 2);
    let marked: Vec<&str> = view
        .rows
        .iter()
        .filter(|r| r.marked)
        .map(|r| r.primary.as_str())
        .collect();
    assert_eq!(marked, vec!["a", "b"]);
    assert_eq!(
        view.footer_hint.as_deref(),
        Some("2 marked · Enter insert · Tab mark · Esc cancel")
    );
}

#[test]
fn files_marks_survive_refiltering() {
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(files(&["main.rs", "lib.rs", "notes.md"]), true, false);
    overlay.insert_str("main");
    assert!(overlay.toggle_mark(10));
    overlay.clear_query();
    overlay.insert_str("md");
    assert!(overlay.toggle_mark(10));
    overlay.clear_query();
    assert_eq!(overlay.marked().len(), 2);
    let view = overlay.to_view(10);
    assert_eq!(view.rows.iter().filter(|r| r.marked).count(), 2);
    // Marked rows filtered out of view still get inserted.
    overlay.insert_str("lib");
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::InsertAtCursor("main.rs notes.md".to_owned()))
    );
}

#[test]
fn files_toggle_mark_is_ignored_elsewhere() {
    let mut overlay = history_overlay(&["ls"]);
    assert!(!overlay.toggle_mark(5));
    let mut empty = OverlayState::files(Generation(1), None);
    assert!(!empty.toggle_mark(5));
}

#[test]
fn files_accept_quotes_paths_safely() {
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(files(&["-rf"]), true, false);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::InsertAtCursor("./-rf".to_owned()))
    );

    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(files(&["it's $(here)"]), true, false);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::InsertAtCursor(
            "'it'\\''s $(here)'".to_owned()
        ))
    );

    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(files(&["bad\nname"]), true, false);
    assert_eq!(overlay.accept(), None);
}

#[test]
fn files_view_flags_directories_and_has_footer() {
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(
        vec![
            FileEntry {
                path: "src".into(),
                is_dir: true,
            },
            file("a.rs"),
        ],
        true,
        false,
    );
    let view = overlay.to_view(5);
    let dirs: Vec<bool> = view.rows.iter().map(|r| r.is_dir).collect();
    assert_eq!(dirs, vec![true, false]);
    assert_eq!(view.marked_count, 0);
    assert_eq!(
        view.footer_hint.as_deref(),
        Some("Enter insert · Tab mark · Esc cancel")
    );
}

#[test]
fn files_seed_sets_query_prefix_and_replacement_span() {
    let seed = file_seed("vim src/de", 10).unwrap();
    let mut overlay = OverlayState::files(Generation(2), Some(&seed));
    assert_eq!(overlay.query(), "de");
    assert_eq!(overlay.replace_span(), ByteSpan::new(4, 10));
    overlay.append_files(files(&["deck.rs", "other.rs"]), true, false);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::ReplaceSpan {
            span: ByteSpan::new(4, 10).unwrap(),
            text: "src/deck.rs".to_owned(),
        })
    );
}

#[test]
fn file_seed_recognizes_path_prefixes_only() {
    let seed = file_seed("cat ./", 6).unwrap();
    assert_eq!((seed.root.as_str(), seed.query.as_str()), ("./", ""));
    let seed = file_seed("ls ~/Doc", 8).unwrap();
    assert_eq!((seed.root.as_str(), seed.query.as_str()), ("~/", "Doc"));
    let seed = file_seed("ls ~", 4).unwrap();
    assert_eq!((seed.root.as_str(), seed.query.as_str()), ("~/", ""));
    let seed = file_seed("vim .gi", 7).unwrap();
    assert_eq!((seed.root.as_str(), seed.query.as_str()), ("", ".gi"));
    let seed = file_seed("/usr/lo", 7).unwrap();
    assert_eq!((seed.root.as_str(), seed.span.start), ("/usr/", 0));
    let seed = file_seed("cat dé/ü", 10).unwrap();
    assert_eq!((seed.root.as_str(), seed.query.as_str()), ("dé/", "ü"));

    // Not path-like, empty, mid-word, quoted, or off a char boundary.
    assert_eq!(file_seed("git commit", 10), None);
    assert_eq!(file_seed("ls ", 3), None);
    assert_eq!(file_seed("vim src/de", 8), None);
    assert_eq!(file_seed("cat 'a b/c", 10), None);
    assert_eq!(file_seed("cat a\\ b/c", 10), None);
    assert_eq!(file_seed("cat $HOME/x", 11), None);
    assert_eq!(file_seed("cat dé/", 6), None);
    assert_eq!(file_seed("x", 9), None);
}

#[test]
fn quote_for_insert_guards_flags_and_keeps_tilde_expansion() {
    assert_eq!(quote_for_insert("-rf").as_deref(), Some("./-rf"));
    assert_eq!(
        quote_for_insert("--help me").as_deref(),
        Some("'./--help me'")
    );
    assert_eq!(quote_for_insert("src/-x").as_deref(), Some("src/-x"));
    assert_eq!(quote_for_insert("~").as_deref(), Some("~"));
    assert_eq!(quote_for_insert("~/").as_deref(), Some("~/"));
    assert_eq!(
        quote_for_insert("~/My Docs").as_deref(),
        Some("~/'My Docs'")
    );
    assert_eq!(quote_for_insert("~user").as_deref(), Some("'~user'"));
    assert_eq!(quote_for_insert("*.rs").as_deref(), Some("'*.rs'"));
    assert_eq!(quote_for_insert(""), None);
    assert_eq!(quote_for_insert("a\tb"), None);
}

// --- Themes overlay ----------------------------------------------------------

fn theme_list() -> Vec<(String, String)> {
    [
        ("nord", "cool blue"),
        ("dracula", "dark"),
        ("solarized", ""),
    ]
    .iter()
    .map(|(n, s)| ((*n).to_owned(), (*s).to_owned()))
    .collect()
}

#[test]
fn themes_overlay_preselects_the_active_theme_in_registry_order() {
    let overlay = OverlayState::themes(&theme_list(), "dracula");
    assert_eq!(overlay.kind(), OverlayKind::Themes);
    assert!(!overlay.is_loading());
    assert_eq!(overlay.visible_indices(), &[0, 1, 2]);
    assert_eq!(overlay.selected_theme(), Some("dracula"));
    let view = overlay.to_view(5);
    assert!(view.rows[1].selected);
    assert_eq!(view.rows[0].meta.label.as_deref(), Some("cool blue"));
    assert_eq!(view.rows[2].meta.label, None);
    assert_eq!(
        view.footer_hint.as_deref(),
        Some("Enter apply · Up/Down preview · Esc revert")
    );
}

#[test]
fn themes_overlay_with_unknown_active_selects_first() {
    let overlay = OverlayState::themes(&theme_list(), "missing");
    assert_eq!(overlay.selected_theme(), Some("nord"));
}

#[test]
fn themes_overlay_navigation_and_accept() {
    let mut overlay = OverlayState::themes(&theme_list(), "dracula");
    overlay.select_next(5);
    assert_eq!(overlay.selected_theme(), Some("solarized"));
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::CommitTheme("solarized".to_owned()))
    );
    overlay.insert_str("zzz");
    assert_eq!(overlay.selected_theme(), None);
    assert_eq!(overlay.accept(), None);
}

#[test]
fn selected_theme_is_none_for_other_overlays() {
    let overlay = history_overlay(&["ls"]);
    assert_eq!(overlay.selected_theme(), None);
    assert_eq!(overlay.selected_key(), Some("ls"));
}

// --- Footer hints and metadata -------------------------------------------

#[test]
fn history_and_directory_views_carry_structured_meta_and_footer() {
    let mut overlay = OverlayState::new(OverlayKind::History);
    overlay.set_history(vec![HistoryEntry {
        command: "make".into(),
        cwd: Some("/w".into()),
        exit_code: Some(2),
        duration_ms: Some(5),
        age_secs: Some(60),
    }]);
    let view = overlay.to_view(5);
    let meta = &view.rows[0].meta;
    assert_eq!(
        (
            meta.exit_code,
            meta.duration_ms,
            meta.cwd.as_deref(),
            meta.age_secs
        ),
        (Some(2), Some(5), Some("/w"), Some(60))
    );
    assert_eq!(
        view.footer_hint.as_deref(),
        Some("Enter edit · Filter @here @below @failed @ok @>2s @<5m · Esc cancel")
    );

    let mut overlay = OverlayState::new(OverlayKind::Directory);
    overlay.set_directories(vec![dir("/a", 1500)]);
    let view = overlay.to_view(5);
    assert_eq!(view.rows[0].meta.label.as_deref(), Some("score 1.500"));
    assert_eq!(
        view.footer_hint.as_deref(),
        Some("Enter cd · Up/Down navigate · Esc cancel")
    );
}

// --- Seeded simulation over the Files overlay --------------------------------

#[test]
fn seeded_file_streaming_preserves_invariants() {
    const NAMES: &[&str] = &["src/", "lib", "mod.rs", "é", "-x", "a b", "日本"];
    const QUERY: &[&str] = &["s", "r", " ", "!m", "^s", "$", "é", "'"];
    for seed in 1..=24u64 {
        let mut rng = Lcg(seed);
        let mut overlay = OverlayState::files(Generation(seed), None);
        let mut streamed = 0usize;
        for step in 0..300 {
            let pick = |rng: &mut Lcg, n: usize| {
                usize::try_from(rng.below(u64::try_from(n).unwrap())).unwrap()
            };
            match rng.below(8) {
                0 => {
                    let batch: Vec<FileEntry> = (0..pick(&mut rng, 4))
                        .map(|i| {
                            let a = NAMES[pick(&mut rng, NAMES.len())];
                            let b = NAMES[pick(&mut rng, NAMES.len())];
                            file(&format!("{a}{b}{step}{i}"))
                        })
                        .collect();
                    streamed += batch.len();
                    overlay.append_files(batch, false, false);
                }
                1 => overlay.insert_str(QUERY[pick(&mut rng, QUERY.len())]),
                2 => {
                    overlay.backspace();
                }
                3 => {
                    overlay.toggle_mark(4);
                }
                4 => overlay.select_next(4),
                5 => overlay.select_prev(4),
                6 => overlay.page_down(4),
                _ => {
                    let _ = overlay.accept();
                }
            }

            assert_eq!(overlay.file_entries().len(), streamed, "seed {seed}");
            let visible = overlay.visible_count();
            if visible == 0 {
                assert_eq!(overlay.selected(), 0, "seed {seed}");
            } else {
                assert!(overlay.selected() < visible, "seed {seed}");
                assert!(overlay.scroll_offset() <= overlay.selected(), "seed {seed}");
            }
            let view = overlay.to_view(4);
            assert!(view.rows.len() <= 4, "seed {seed}");
            assert_eq!(view.marked_count, overlay.marked().len(), "seed {seed}");
            for row in &view.rows {
                let len = row.primary.chars().count();
                assert!(row.match_indices.iter().all(|&i| i < len), "seed {seed}");
                assert!(
                    row.match_indices.windows(2).all(|w| w[0] < w[1]),
                    "seed {seed}"
                );
            }
            if let Some(OverlayAccept::InsertAtCursor(text)) = overlay.accept() {
                assert!(!text.starts_with('-'), "seed {seed}: {text}");
                assert!(!text.contains(" -"), "seed {seed}: {text}");
            }
        }
    }
}

// --- History `@` filters ---------------------------------------------------

fn ran(command: &str, cwd: Option<&str>, exit_code: Option<i32>) -> HistoryEntry {
    HistoryEntry {
        cwd: cwd.map(str::to_owned),
        exit_code,
        ..hist(command)
    }
}

fn filtered_overlay() -> OverlayState {
    let mut overlay = OverlayState::new(OverlayKind::History);
    overlay.set_history_cwd("/repo");
    overlay.set_history(vec![
        ran("cargo test", Some("/repo"), Some(101)),
        ran("cargo build", Some("/repo/crates/a"), Some(0)),
        ran("cargo fmt", Some("/other"), Some(1)),
        ran("cargo doc", None, None),
        ran("make", Some("/repo"), Some(2)),
    ]);
    overlay
}

#[test]
fn history_filters_compose_with_text_in_any_order() {
    let mut overlay = filtered_overlay();
    overlay.insert_str("@failed");
    assert_eq!(
        visible_commands(&overlay),
        ["cargo test", "cargo fmt", "make"]
    );
    overlay.insert_str(" cargo");
    assert_eq!(visible_commands(&overlay), ["cargo test", "cargo fmt"]);
    overlay.insert_str(" @here");
    assert_eq!(visible_commands(&overlay), ["cargo test"]);

    let mut reordered = filtered_overlay();
    reordered.insert_str("@here cargo @failed");
    assert_eq!(visible_commands(&reordered), ["cargo test"]);
}

#[test]
fn below_and_ok_filters_select_subdirectories_and_successes() {
    let mut overlay = filtered_overlay();
    overlay.insert_str("@below");
    assert_eq!(
        visible_commands(&overlay),
        ["cargo test", "cargo build", "make"]
    );
    overlay.insert_str(" @ok");
    assert_eq!(visible_commands(&overlay), ["cargo build"]);
}

#[test]
fn records_without_metadata_are_hidden_and_counted() {
    let mut overlay = filtered_overlay();
    overlay.insert_str("@failed");
    assert_eq!(overlay.history_unknown(), 1);
    let view = overlay.to_view(5);
    assert_eq!(
        view.footer_hint.as_deref(),
        Some("@failed · 1 hidden, no exit status · Enter edit · Esc cancel")
    );

    overlay.insert_str(" doc");
    let view = overlay.to_view(5);
    assert_eq!(view.total_count, 0);
    assert_eq!(
        view.empty_hint.as_deref(),
        Some("No @failed matches · 1 hidden, no exit status")
    );
}

#[test]
fn unknown_cwd_never_matches_directory_filters() {
    let mut overlay = OverlayState::new(OverlayKind::History);
    overlay.set_history(vec![ran("ls", Some("/repo"), Some(0))]);
    overlay.insert_str("@here");
    assert_eq!(overlay.visible_count(), 0);
    assert_eq!(
        overlay.to_view(5).empty_hint.as_deref(),
        Some("No @here matches: current directory not known yet")
    );
    overlay.set_history_cwd("/repo");
    assert_eq!(overlay.visible_count(), 1);
}

#[test]
fn pending_filter_word_hints_completions_without_filtering_by_text() {
    let mut overlay = filtered_overlay();
    overlay.insert_str("make @f");
    assert_eq!(visible_commands(&overlay), ["make"]);
    assert_eq!(
        overlay.to_view(5).footer_hint.as_deref(),
        Some("Filter @failed non-zero exit · Esc cancel")
    );
    overlay.backspace();
    assert_eq!(
        overlay.to_view(5).footer_hint.as_deref(),
        Some("Filter @here · @below · @failed · @ok · Esc cancel")
    );
}

#[test]
fn unknown_at_words_and_plain_queries_search_as_before() {
    let mut overlay = history_overlay(&["git commit -m '@team ping'", "git push"]);
    overlay.insert_str("@team");
    assert_eq!(visible_commands(&overlay), ["git commit -m '@team ping'"]);
    assert_eq!(overlay.history_unknown(), 0);
    let view = overlay.to_view(5);
    assert_eq!(view.rows[0].match_indices.len(), 5);
}

#[test]
fn filtered_view_highlights_only_search_text() {
    let mut overlay = filtered_overlay();
    overlay.insert_str("@failed make");
    let view = overlay.to_view(5);
    assert_eq!(view.query, "@failed make");
    assert_eq!(view.rows[0].match_indices, [0, 1, 2, 3]);
}

#[test]
fn filter_changes_keep_the_selection_contract() {
    let mut overlay = filtered_overlay();
    overlay.select_next(5);
    overlay.insert_str("@ok");
    assert_eq!(overlay.selected(), 0);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::ReplaceBuffer("cargo build".into()))
    );
    overlay.clear_query();
    assert_eq!(overlay.visible_count(), 5);
    assert_eq!(overlay.history_unknown(), 0);
}

// --- Project tasks overlay (`Alt-T` / `F3`) --------------------------------

fn project_task(workspace: Option<&str>, command: &str, description: Option<&str>) -> ProjectTask {
    ProjectTask {
        workspace: workspace.map(str::to_owned),
        command: command.to_owned(),
        preview: None,
        description: description.map(str::to_owned),
    }
}

fn task_overlay(entries: Vec<ProjectTask>) -> OverlayState {
    let mut overlay = OverlayState::tasks(true);
    overlay.set_tasks(entries, false);
    overlay
}

#[test]
fn tasks_strip_generated_workspace_subshell_for_display_and_accept_full_command() {
    let entries = vec![
        project_task(
            Some("web · packages/web"),
            "(builtin cd -- ./packages/web && npm run build)",
            Some("Build web app"),
        ),
        project_task(
            Some("my app · packages/my app"),
            "(builtin cd -- './packages/my app' && pnpm run 'test:ui')",
            None,
        ),
        project_task(
            Some("it's app · packages/it's app"),
            "(builtin cd -- './packages/it'\\''s app' && npm run dev)",
            None,
        ),
        // Local tasks never strip even when their command looks like a cd subshell.
        project_task(
            None,
            "(builtin cd -- ./scripts && sh run.sh)",
            Some("Local script"),
        ),
        // Compound or non-subshell workspace commands are never stripped.
        project_task(
            Some("web · packages/web"),
            "(builtin cd -- ./packages/web && npm run a) && (npm run b)",
            None,
        ),
        project_task(
            Some("web · packages/web"),
            "(builtin cd -- ./packages/web && npm run a) || true",
            None,
        ),
        project_task(
            Some("web · packages/web"),
            "pnpm --filter web run lint",
            None,
        ),
    ];

    let mut overlay = task_overlay(entries);
    let view = overlay.to_view(10);
    let displayed: Vec<(&str, Option<&str>)> = view
        .rows
        .iter()
        .map(|row| (row.primary.as_str(), row.meta.label.as_deref()))
        .collect();
    assert_eq!(
        displayed,
        vec![
            ("npm run build", Some("web · packages/web")),
            ("pnpm run 'test:ui'", Some("my app · packages/my app")),
            ("npm run dev", Some("it's app · packages/it's app")),
            ("(builtin cd -- ./scripts && sh run.sh)", None),
            (
                "(builtin cd -- ./packages/web && npm run a) && (npm run b)",
                Some("web · packages/web"),
            ),
            (
                "(builtin cd -- ./packages/web && npm run a) || true",
                Some("web · packages/web"),
            ),
            ("pnpm --filter web run lint", Some("web · packages/web")),
        ]
    );

    // Accepting every stripped workspace row still inserts the full original command.
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::ReplaceBuffer(
            "(builtin cd -- ./packages/web && npm run build)".to_owned()
        ))
    );
    overlay.select_next(10);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::ReplaceBuffer(
            "(builtin cd -- './packages/my app' && pnpm run 'test:ui')".to_owned()
        ))
    );
    overlay.select_next(10);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::ReplaceBuffer(
            "(builtin cd -- './packages/it'\\''s app' && npm run dev)".to_owned()
        ))
    );
}

#[test]
fn tasks_search_by_workspace_label_command_and_description() {
    let mut overlay = task_overlay(vec![
        project_task(None, "just test", Some("Run workspace tests")),
        project_task(
            Some("web · packages/web"),
            "(builtin cd -- ./packages/web && npm run build)",
            Some("Bundle frontend assets"),
        ),
        project_task(
            Some("packages/api"),
            "(builtin cd -- ./packages/api && pnpm run test)",
            Some("Run API suite"),
        ),
    ]);

    // Search by workspace path matches only the api workspace task and accepts the full command.
    overlay.insert_str("packages/api");
    let view = overlay.to_view(5);
    assert_eq!(view.total_count, 1);
    assert_eq!(view.rows[0].primary, "pnpm run test");
    assert_eq!(view.rows[0].meta.label.as_deref(), Some("packages/api"));
    // "pnpm run test Run API suite packages/api": "packages/api" starts at char 28.
    assert_eq!(view.rows[0].match_indices, (28..40).collect::<Vec<usize>>());
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::ReplaceBuffer(
            "(builtin cd -- ./packages/api && pnpm run test)".to_owned()
        ))
    );

    // Multi-term search across workspace name, command, and description.
    overlay.clear_query();
    overlay.insert_str("web build assets");
    let view = overlay.to_view(5);
    assert_eq!(view.total_count, 1);
    assert_eq!(view.rows[0].primary, "npm run build");
    assert_eq!(
        view.rows[0].meta.label.as_deref(),
        Some("web · packages/web")
    );
    // "npm run build Bundle frontend assets web · packages/web"
    //  "build" = 8..13, "assets" = 30..36, "web" = 37..40.
    assert!(view.rows[0].match_indices.contains(&8));
    assert!(view.rows[0].match_indices.contains(&30));
    assert!(view.rows[0].match_indices.contains(&37));
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::ReplaceBuffer(
            "(builtin cd -- ./packages/web && npm run build)".to_owned()
        ))
    );

    // Stripped "(builtin cd -- ...)" syntax does not pollute search results.
    overlay.clear_query();
    overlay.insert_str("cd");
    assert_eq!(overlay.visible_count(), 0);
}

#[test]
fn tasks_preserve_provider_grouping_and_selection_identity_across_updates() {
    let initial = vec![
        project_task(None, "npm run build", Some("Build root")),
        project_task(
            Some("web · packages/web"),
            "(builtin cd -- ./packages/web && npm run dev)",
            None,
        ),
        project_task(
            Some("web · packages/web"),
            "(builtin cd -- ./packages/web && npm run build)",
            Some("Build web"),
        ),
        project_task(
            Some("api · packages/api"),
            "(builtin cd -- ./packages/api && npm run build)",
            Some("Build api"),
        ),
    ];
    let mut overlay = task_overlay(initial.clone());
    assert_eq!(overlay.visible_indices(), &[0, 1, 2, 3]);

    // Move selection to web's `npm run build`.
    overlay.select_next(10);
    overlay.select_next(10);
    assert_eq!(
        overlay.selected_key(),
        Some("(builtin cd -- ./packages/web && npm run build)")
    );

    // A refreshed task list keeps selection on web's build, not root's or api's.
    let mut updated = vec![project_task(None, "just check", None)];
    updated.extend(initial);
    overlay.set_tasks(updated, false);
    assert_eq!(overlay.selected(), 3);
    assert_eq!(
        overlay.accept(),
        Some(OverlayAccept::ReplaceBuffer(
            "(builtin cd -- ./packages/web && npm run build)".to_owned()
        ))
    );
}

// --- Behavioral parity tests for incremental file picker ---------------------

fn reference_rank_files(entries: &[FileEntry], query: &str) -> Vec<usize> {
    let mut matcher = OverlayMatcher::for_paths(query);
    let mut scored: Vec<(u32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(raw, entry)| matcher.score_text(&entry.path).map(|score| (score, raw)))
        .collect();
    scored.sort_unstable_by(|(score_a, a), (score_b, b)| {
        let path_a = entries.get(*a).map(|e| e.path.as_str());
        let path_b = entries.get(*b).map(|e| e.path.as_str());
        score_b
            .cmp(score_a)
            .then_with(|| path_a.map(str::len).cmp(&path_b.map(str::len)))
            .then_with(|| path_a.cmp(&path_b))
            .then_with(|| a.cmp(b))
    });
    scored.into_iter().map(|(_, raw)| raw).collect()
}

fn assert_files_parity(overlay: &OverlayState, step: &str) {
    let expected = reference_rank_files(overlay.file_entries(), overlay.query());
    assert_eq!(
        overlay.visible_indices(),
        expected.as_slice(),
        "visible order diverged at {step} for query {:?}",
        overlay.query()
    );
    let view = overlay.to_view(8);
    assert_eq!(view.total_count, expected.len(), "total_count at {step}");
    let mut matcher = OverlayMatcher::for_paths(overlay.query());
    for row in &view.rows {
        assert_eq!(
            row.match_indices,
            matcher.match_indices(&row.primary),
            "match_indices diverged for {:?} at {step}",
            row.primary
        );
    }
}

fn parity_repo_paths(count: usize) -> Vec<FileEntry> {
    const ROOTS: &[&str] = &[
        "crates/zdeck-core/src",
        "crates/zdeck-cli/src",
        "web/src/components",
        "docs/guide",
        "vendor/acme/lib",
    ];
    const MODULES: &[&str] = &["deck", "overlay", "recall", "syntax", "view", "ModUpper"];
    const FILES: &[&str] = &[
        "mod.rs",
        "lib.rs",
        "view.rs",
        "README.md",
        "café.rs",
        "über_mod.rs",
    ];
    (0..count)
        .map(|idx| {
            let root = idx
                .checked_rem(ROOTS.len())
                .and_then(|i| ROOTS.get(i))
                .copied()
                .unwrap_or("src");
            let module = (idx / 3)
                .checked_rem(MODULES.len())
                .and_then(|i| MODULES.get(i))
                .copied()
                .unwrap_or("mod");
            let name = (idx / 5)
                .checked_rem(FILES.len())
                .and_then(|i| FILES.get(i))
                .copied()
                .unwrap_or("lib.rs");
            let is_dir = idx.is_multiple_of(19);
            let path = if is_dir {
                format!("{root}/{module}_{idx}/")
            } else {
                format!("{root}/{module}_{}/{idx}_{name}", idx / 32)
            };
            FileEntry { path, is_dir }
        })
        .collect()
}

#[test]
fn files_interactive_typing_matches_reference_ordering_and_view() {
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(parity_repo_paths(1_200), true, false);
    assert_files_parity(&overlay, "initial empty");

    for ch in "src mod rs".chars() {
        overlay.insert_char(ch);
        assert_files_parity(&overlay, &format!("type {ch:?}"));
    }
    while overlay.backspace() {
        assert_files_parity(&overlay, "backspace");
    }
    assert_eq!(overlay.query(), "");

    for ch in "src mod View".chars() {
        overlay.insert_char(ch);
        assert_files_parity(&overlay, &format!("smart-case {ch:?}"));
    }
    overlay.clear_query();
    assert_files_parity(&overlay, "clear_query");

    // Multi-word paste extending a prefix frame.
    overlay.insert_str("src");
    assert_files_parity(&overlay, "prefix src");
    overlay.insert_str(" mod rs");
    assert_files_parity(&overlay, "paste extension");
}

#[test]
fn files_operators_and_non_monotonic_edits_match_reference() {
    let mut entries = parity_repo_paths(300);
    entries.extend(files(&[
        "mod.rs",
        "src/mod.rs",
        "src/Mod.rs",
        "src/mod.rs$extra",
        "src/a b/mod.rs",
        "src/!bang/mod.rs",
        "src/^caret/mod.rs",
        "src/'quote/mod.rs",
    ]));
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(entries, true, false);

    let sequences: &[&[&str]] = &[
        &["^src", "/", "mod", ".rs$"],
        &["'mod", ".rs", " ", "!cli"],
        &["src ", "!mod", ".rs"],
        &["mod", "$", "e", "x"],
        &["^Mod", ".rs"],
        &["src ", "!", " ", "^", " ", "'", " ", "$"],
        &["\\!bang", " ", "\\^caret", " ", "\\'quote", " ", "a\\ b"],
    ];
    for seq in sequences {
        overlay.clear_query();
        assert_files_parity(&overlay, "reset");
        for part in *seq {
            for ch in part.chars() {
                overlay.insert_char(ch);
                assert_files_parity(&overlay, &format!("op type {ch:?}"));
            }
        }
        while overlay.backspace() {
            assert_files_parity(&overlay, "op backspace");
        }
    }
}

#[test]
fn files_unicode_normalization_case_and_highlights_match_reference() {
    let entries = files(&[
        "café/mod.rs",
        "cafe\u{301}/mod.rs",
        "cafe/mod.rs",
        "über/src/lib.rs",
        "ÜBER/src/lib.rs",
        "uber/src/lib.rs",
        "src/日本語/view.rs",
        "src/🎉/test.rs",
        "src/naïve/file.rs",
        "src/naive/file.rs",
        "src/bad\u{0085}ctrl.rs",
        "src/bad\nline.rs",
    ]);
    let mut overlay = OverlayState::files(Generation(1), None);
    overlay.append_files(entries, true, false);
    assert_files_parity(&overlay, "unicode empty");

    // C1 control character (U+0085) and ASCII newline must both flatten to spaces.
    let view = overlay.to_view(20);
    assert!(view.rows.iter().any(|r| r.primary == "src/bad ctrl.rs"));
    assert!(view.rows.iter().any(|r| r.primary == "src/bad line.rs"));

    for query in [
        "cafe mod",
        "café mod",
        "uber",
        "UBER",
        "Über",
        "日本",
        "🎉",
        "src !café",
        "src !cafe",
        "naive",
        "naïve",
    ] {
        overlay.clear_query();
        for ch in query.chars() {
            overlay.insert_char(ch);
            assert_files_parity(&overlay, &format!("unicode {query:?}"));
        }
        while overlay.backspace() {
            assert_files_parity(&overlay, &format!("unicode bs {query:?}"));
        }
    }
}

#[test]
fn files_async_streaming_selection_marks_duplicates_and_clone_parity() {
    let seed = file_seed("vim src/mo", 10).unwrap();
    let mut overlay = OverlayState::files(Generation(9), Some(&seed));
    assert_eq!(overlay.query(), "mo");
    assert_files_parity(&overlay, "pre-seed empty");

    let all = parity_repo_paths(400);
    let (batch1, rest) = all.split_at(120);
    let (batch2, batch3) = rest.split_at(140);

    overlay.append_files(batch1.to_vec(), false, false);
    assert_files_parity(&overlay, "batch1");
    overlay.select_next(8);
    overlay.select_next(8);
    let marked_path = overlay.selected_key().unwrap().to_owned();
    assert!(overlay.toggle_mark(8));
    assert!(overlay.marked().contains(marked_path.as_str()));
    let tracked = overlay.selected_key().unwrap().to_owned();

    // Empty batch preserves exact state and anchor behavior.
    overlay.append_files(Vec::new(), false, false);
    assert_files_parity(&overlay, "empty batch");

    // Duplicate paths and better matches streamed while query and selection are active.
    let mut with_dups = batch2.to_vec();
    with_dups.push(file("mo.rs"));
    with_dups.push(file("mo.rs"));
    overlay.append_files(with_dups, false, true);
    assert_files_parity(&overlay, "batch2+dups");
    assert_eq!(overlay.selected_key(), Some(tracked.as_str()));
    assert!(overlay.is_truncated());

    // Clone mid-session; both copies must stay equal and match the reference oracle.
    let mut cloned = overlay.clone();
    assert_eq!(overlay, cloned);
    for target in [&mut overlay, &mut cloned] {
        target.insert_char('d');
        target.append_files(batch3.to_vec(), true, false);
        target.insert_str(" rs");
        target.backspace();
        assert_files_parity(target, "post-clone stream");
    }
    assert_eq!(overlay, cloned);

    // Reaching the same query via direct entry vs refine+backspace must compare equal.
    let mut direct = OverlayState::files(Generation(9), Some(&seed));
    direct.insert_str("d r");
    direct.append_files(overlay.file_entries().to_vec(), true, true);
    assert_eq!(direct.visible_indices(), overlay.visible_indices());
    assert_eq!(direct.query(), overlay.query());
}

#[test]
fn files_seeded_differential_parity_with_reference_matcher() {
    const NAMES: &[&str] = &[
        "src/", "lib", "mod.rs", "Mod.rs", "é", "café", "-x", "a b", "日本", "view.rs",
    ];
    const QUERY_PARTS: &[&str] = &["s", "r", "M", " ", "!m", "^s", "$", "é", "'mo", "mod", "rs"];

    for seed in 1..=16_u64 {
        let mut rng = Lcg(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut overlay = OverlayState::files(Generation(seed), None);
        for step in 0..150_usize {
            let pick = |rng: &mut Lcg, n: usize| {
                usize::try_from(rng.below(u64::try_from(n).unwrap())).unwrap()
            };
            match rng.below(9) {
                0 => {
                    let count = pick(&mut rng, 5);
                    let batch: Vec<FileEntry> = (0..count)
                        .map(|i| {
                            let a = NAMES[pick(&mut rng, NAMES.len())];
                            let b = NAMES[pick(&mut rng, NAMES.len())];
                            file(&format!("{a}{b}{step}_{i}"))
                        })
                        .collect();
                    overlay.append_files(batch, false, false);
                }
                1 => overlay.insert_str(QUERY_PARTS[pick(&mut rng, QUERY_PARTS.len())]),
                2 => {
                    let ch = QUERY_PARTS[pick(&mut rng, QUERY_PARTS.len())]
                        .chars()
                        .next()
                        .unwrap();
                    overlay.insert_char(ch);
                }
                3 => {
                    overlay.backspace();
                }
                4 => {
                    overlay.clear_query();
                }
                5 => overlay.select_next(5),
                6 => overlay.select_prev(5),
                7 => {
                    overlay.toggle_mark(5);
                }
                _ => {
                    overlay = overlay.clone();
                }
            }
            assert_files_parity(&overlay, &format!("seed={seed} step={step}"));
        }
    }
}
