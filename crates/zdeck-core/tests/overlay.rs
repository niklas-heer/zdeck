//! Pure tests for `OverlayState`: filtering, navigation, scroll windows, acceptance, and view output.

use zdeck_core::overlay::{OverlayAccept, OverlayState, quote_word};
use zdeck_core::proto::{DirectoryEntry, HistoryEntry, OverlayKind};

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
fn history_filter_is_case_insensitive_substring() {
    let mut overlay = history_overlay(&["Cargo Build", "git status", "cargo test --all"]);
    overlay.insert_str("CARGO");
    assert_eq!(
        visible_commands(&overlay),
        vec!["Cargo Build".to_owned(), "cargo test --all".to_owned()]
    );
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
    let mut overlay = OverlayState::new(OverlayKind::Directory);
    overlay.set_empty_hint(Some("zoxide not installed".to_owned()));
    overlay.set_empty_hint(None);
    assert_eq!(overlay.to_view(5).empty_hint, None);
    overlay.set_empty_hint(Some(String::new()));
    assert_eq!(overlay.empty_hint(), None);
}
