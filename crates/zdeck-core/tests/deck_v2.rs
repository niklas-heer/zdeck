//! v0.2 acceptance tests driving [`Deck::handle`] end to end: Up-key recall,
//! the `Ctrl-T` and `F2` overlays, abbreviations, `Alt-.`, explicit-Tab Cobra
//! completion, and enriched local history.

use std::collections::BTreeMap;

use zdeck_core::{
    Deck, DeckConfig, DrawerView, Effect, Event, FileEntry, Generation, HistoryEntry, Mode,
    OverlayKind, QueryData, QueryKind, QueryReply, RecallView, Seq, ShellFrame, ShellMeta,
    ShellNames, ShellRequest, Size, SourceId, TimerId, UpKeyMode,
};

const NONCE: &str = "3f2a9c1e7b6d4058a1c2e3f4a5b6c7d8";

const UP: &[u8] = b"\x1b[A";
const DOWN: &[u8] = b"\x1b[B";
const RIGHT: &[u8] = b"\x1b[C";
const ENTER: &[u8] = b"\r";
const TAB: &[u8] = b"\t";
const CTRL_C: &[u8] = b"\x03";
const CTRL_R: &[u8] = b"\x12";
const CTRL_T: &[u8] = b"\x14";
const CTRL_U: &[u8] = b"\x15";
const UNDO: &[u8] = b"\x1f";
const ALT_DOT: &[u8] = b"\x1b.";
const ALT_S: &[u8] = b"\x1bs";
const ALT_W: &[u8] = b"\x1bw";
const F2: &[u8] = b"\x1bOQ";

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn marker(body: &str) -> Vec<u8> {
    format!("\x1b]7734;{NONCE};{body}\x07").into_bytes()
}

fn entry(command: &str) -> HistoryEntry {
    HistoryEntry {
        command: command.into(),
        cwd: None,
        exit_code: None,
        duration_ms: None,
        age_secs: None,
    }
}

fn file(path: &str) -> FileEntry {
    FileEntry {
        path: path.into(),
        is_dir: false,
    }
}

fn base_config() -> DeckConfig {
    DeckConfig {
        session_nonce: NONCE.into(),
        show_info_panel: false,
        ..DeckConfig::default()
    }
}

fn search_config() -> DeckConfig {
    DeckConfig {
        up_key_mode: UpKeyMode::Search,
        ..base_config()
    }
}

struct H {
    deck: Deck,
    seq: u64,
}

impl H {
    /// Boots a deck with `config` into the prompt at `/home/me`.
    fn boot(config: DeckConfig) -> Self {
        let mut h = Self {
            deck: Deck::new(config, Size::new(80, 24)),
            seq: 0,
        };
        h.meta("/home/me");
        h.cycle(0, "1000.000000");
        h.feed(Event::Shell(ShellFrame::Names(ShellNames::default())));
        h
    }

    /// Boots a deck and seeds the shell history, oldest first.
    fn with_history(config: DeckConfig, history: &[&str]) -> Self {
        let mut h = Self::boot(config);
        h.feed(Event::Shell(ShellFrame::History(
            history.iter().map(|line| (*line).to_owned()).collect(),
        )));
        h
    }

    fn feed(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.deck.handle(event, &mut effects);
        effects
    }

    fn stdin(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Stdin(bytes.to_vec()))
    }

    fn typed(&mut self, text: &str) -> Vec<Effect> {
        self.stdin(text.as_bytes())
    }

    /// Presses a lone `Esc`, resolved by the disambiguation timer.
    fn esc(&mut self) -> Vec<Effect> {
        let mut fx = self.stdin(b"\x1b");
        fx.extend(self.feed(Event::Timer(TimerId::ESC_DISAMBIGUATE)));
        fx
    }

    fn pty(&mut self, bytes: &[u8]) -> Vec<Effect> {
        self.feed(Event::Pty(bytes.to_vec()))
    }

    /// Sends the state report that precedes the next `end` marker.
    fn meta(&mut self, cwd: &str) -> Vec<Effect> {
        self.feed(Event::Shell(ShellFrame::State(ShellMeta {
            seq: Seq(self.seq.saturating_add(1)),
            cwd: cwd.into(),
            ..ShellMeta::default()
        })))
    }

    /// Drives `end`, the sync handshake, and the cursor report into `Prompt`.
    fn cycle(&mut self, exit: i32, secs: &str) -> Vec<Effect> {
        self.seq = self.seq.saturating_add(1);
        let mut fx = self.pty(&marker(&format!("end;{};{exit};{secs}", self.seq)));
        fx.extend(self.pty(&marker(&format!("ready;{}", self.seq))));
        fx.extend(self.feed(Event::Shell(ShellFrame::Sync {
            typeahead: Vec::new(),
        })));
        fx.extend(self.stdin(b"\x1b[5;1R"));
        assert_eq!(self.deck.mode(), Mode::Prompt);
        fx
    }

    /// Runs a submitted command from `start` to `end` and returns to the prompt.
    fn finish(&mut self, exit: i32, start: &str, end: &str, cwd: &str) {
        assert_eq!(self.deck.mode(), Mode::Submitting);
        let next = self.seq.saturating_add(1);
        self.pty(&marker(&format!("start;{next};{start}")));
        assert_eq!(self.deck.mode(), Mode::Running);
        self.meta(cwd);
        self.cycle(exit, end);
    }

    fn reply(&mut self, generation: Generation, source: SourceId, data: QueryData) -> Vec<Effect> {
        self.feed(Event::Query(QueryReply {
            generation,
            source,
            outcome: Ok(data),
        }))
    }

    fn recall_view(&self) -> RecallView {
        let drawer = &self.deck.view().drawer;
        let view = match drawer {
            DrawerView::Recall(view) => Some(view.clone()),
            _ => None,
        };
        assert!(view.is_some(), "expected the recall drawer, got {drawer:?}");
        view.unwrap_or_default()
    }

    fn overlay_kind(&self) -> Option<OverlayKind> {
        self.deck
            .overlay()
            .map(zdeck_core::overlay::OverlayState::kind)
    }
}

fn submits(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::SendShell(ShellRequest::Submit { text }) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn queries(effects: &[Effect]) -> Vec<(Generation, SourceId, QueryKind)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::StartQuery(request) => {
                Some((request.generation, request.source, request.kind.clone()))
            }
            _ => None,
        })
        .collect()
}

fn file_walks(effects: &[Effect]) -> Vec<Generation> {
    queries(effects)
        .into_iter()
        .filter(|(_, _, kind)| matches!(kind, QueryKind::FileWalk { .. }))
        .map(|(generation, _, _)| generation)
        .collect()
}

fn cobra_queries(effects: &[Effect]) -> Vec<QueryKind> {
    queries(effects)
        .into_iter()
        .filter(|(_, source, _)| *source == SourceId::Cobra)
        .map(|(_, _, kind)| kind)
        .collect()
}

fn recall_query_generation(effects: &[Effect]) -> Generation {
    let found: Vec<Generation> = queries(effects)
        .into_iter()
        .filter(|(_, source, kind)| {
            *source == SourceId::Atuin && matches!(kind, QueryKind::HistorySearch { .. })
        })
        .map(|(generation, _, _)| generation)
        .collect();
    assert_eq!(found.len(), 1, "recall issues exactly one enrichment query");
    found.first().copied().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Up-key recall
// ---------------------------------------------------------------------------

#[test]
fn up_opens_recall_and_steps_through_matches() {
    let mut h = H::with_history(search_config(), &["git status", "ls -la", "git push"]);
    h.typed("git");
    h.stdin(UP);
    assert!(h.deck.recall().is_some());
    assert_eq!(h.deck.editor_text(), "git push");
    let view = h.recall_view();
    assert_eq!(view.seed, "git");
    assert_eq!(view.rows[0].primary, "git push");
    assert!(view.rows[0].selected);

    h.stdin(UP);
    assert_eq!(h.deck.editor_text(), "git status");
    h.stdin(DOWN);
    assert_eq!(h.deck.editor_text(), "git push");
    h.stdin(DOWN);
    assert!(
        h.deck.recall().is_none(),
        "Down past the newest closes recall"
    );
    assert_eq!(h.deck.editor_text(), "git");
    assert_eq!(h.deck.editor_cursor(), 3);
    assert_eq!(h.deck.view().drawer, DrawerView::None);
}

#[test]
fn enter_in_recall_submits_the_visible_command() {
    let mut h = H::with_history(search_config(), &["git status", "git push"]);
    h.typed("git");
    h.stdin(UP);
    h.stdin(UP);
    assert_eq!(h.deck.editor_text(), "git status");
    let fx = h.stdin(ENTER);
    assert_eq!(submits(&fx), ["git status"]);
    assert_eq!(h.deck.mode(), Mode::Submitting);
    assert!(h.deck.recall().is_none());
}

#[test]
fn esc_and_ctrl_c_in_recall_restore_the_draft() {
    let mut h = H::with_history(search_config(), &["git status", "git push"]);
    h.typed("git");
    h.stdin(b"\x1b[D");
    h.stdin(UP);
    assert_eq!(h.deck.editor_text(), "git push");
    h.esc();
    assert!(h.deck.recall().is_none());
    assert_eq!(h.deck.editor_text(), "git");
    assert_eq!(h.deck.editor_cursor(), 2);

    h.stdin(UP);
    let fx = h.stdin(CTRL_C);
    assert!(h.deck.recall().is_none());
    assert_eq!(h.deck.editor_text(), "git");
    assert!(submits(&fx).is_empty(), "nothing is submitted");
    assert_eq!(h.deck.mode(), Mode::Prompt);
}

#[test]
fn moving_or_typing_in_recall_keeps_the_text_and_closes() {
    let mut h = H::with_history(search_config(), &["git push"]);
    h.stdin(UP);
    h.stdin(RIGHT);
    assert!(h.deck.recall().is_none());
    assert_eq!(h.deck.editor_text(), "git push");

    h.stdin(CTRL_U);
    h.stdin(UP);
    h.typed(" -f");
    assert!(h.deck.recall().is_none());
    assert_eq!(h.deck.editor_text(), "git push -f");
}

#[test]
fn ctrl_r_upgrades_recall_into_the_history_overlay() {
    let mut h = H::with_history(search_config(), &["cargo test", "cargo build"]);
    h.typed("car");
    h.stdin(UP);
    assert_eq!(h.deck.editor_text(), "cargo build");
    let fx = h.stdin(CTRL_R);
    assert!(h.deck.recall().is_none());
    assert_eq!(h.overlay_kind(), Some(OverlayKind::History));
    assert_eq!(
        h.deck.overlay().map(|o| o.query().to_owned()),
        Some("car".into())
    );
    assert_eq!(h.deck.editor_text(), "car", "the draft is restored");
    assert!(
        queries(&fx)
            .iter()
            .any(|(_, source, kind)| *source == SourceId::Atuin
                && matches!(kind, QueryKind::HistorySearch { query, .. } if query == "car"))
    );
}

#[test]
fn cycle_mode_keeps_inline_history() {
    let mut h = H::with_history(base_config(), &["ls", "pwd"]);
    h.stdin(UP);
    assert!(h.deck.recall().is_none());
    assert_eq!(h.deck.editor_text(), "pwd");
    h.stdin(UP);
    assert_eq!(h.deck.editor_text(), "ls");
    h.stdin(DOWN);
    assert_eq!(h.deck.editor_text(), "pwd");
}

#[test]
fn late_recall_reply_enriches_rows_without_touching_the_editor() {
    let mut h = H::with_history(search_config(), &["git status", "git push"]);
    h.typed("git");
    let fx = h.stdin(UP);
    let opened = recall_query_generation(&fx);
    h.stdin(UP);
    assert_eq!(h.deck.editor_text(), "git status");
    assert_eq!(h.deck.generation(), opened, "stepping keeps the generation");

    let mut enriched = entry("git status");
    enriched.exit_code = Some(1);
    enriched.cwd = Some("/repo".into());
    let older = entry("git remote -v");
    h.reply(
        opened,
        SourceId::Atuin,
        QueryData::History(vec![entry("git push"), enriched, older]),
    );
    assert_eq!(
        h.deck.editor_text(),
        "git status",
        "I14: replies never load"
    );
    let view = h.recall_view();
    assert!(!view.loading);
    assert_eq!(view.rows[0].primary, "git status");
    assert_eq!(view.rows[0].meta.exit_code, Some(1));
    assert_eq!(view.rows[0].meta.cwd.as_deref(), Some("/repo"));
    assert!(view.rows.iter().any(|row| row.primary == "git remote -v"));

    // A stale reply from another generation changes nothing.
    h.reply(
        Generation(opened.0.wrapping_sub(1)),
        SourceId::Atuin,
        QueryData::History(vec![entry("git stale")]),
    );
    assert_eq!(h.deck.editor_text(), "git status");
    assert!(
        !h.recall_view()
            .rows
            .iter()
            .any(|row| row.primary == "git stale")
    );

    // The appended older row is reachable with Up.
    h.stdin(UP);
    assert_eq!(h.deck.editor_text(), "git remote -v");

    // After recall closes, a late reply is ignored.
    h.stdin(RIGHT);
    h.reply(
        opened,
        SourceId::Atuin,
        QueryData::History(vec![entry("git late")]),
    );
    assert_eq!(h.deck.editor_text(), "git remote -v");
    assert!(h.deck.recall().is_none());
}

#[test]
fn recall_error_stops_loading() {
    let mut h = H::with_history(search_config(), &["ls"]);
    let fx = h.stdin(UP);
    let opened = recall_query_generation(&fx);
    h.feed(Event::Query(QueryReply {
        generation: opened,
        source: SourceId::Atuin,
        outcome: Err(zdeck_core::QueryError::Unavailable),
    }));
    assert!(!h.recall_view().loading);
    assert_eq!(h.deck.editor_text(), "ls");
}

// ---------------------------------------------------------------------------
// Ctrl-T file picker
// ---------------------------------------------------------------------------

#[test]
fn ctrl_t_streams_filters_marks_and_inserts_quoted_paths() {
    let mut h = H::boot(base_config());
    h.typed("rm ");
    let fx = h.stdin(CTRL_T);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Files));
    let walks = file_walks(&fx);
    assert_eq!(walks.len(), 1);
    let open = walks[0];
    assert!(queries(&fx).iter().any(|(_, _, kind)| matches!(
        kind,
        QueryKind::FileWalk { root, .. } if root == "/home/me"
    )));

    // The first batch arrives, then typing filters locally without re-walking.
    h.reply(
        open,
        SourceId::Files,
        QueryData::Files {
            entries: vec![file("-rf"), file("notes.txt")],
            done: false,
            truncated: false,
        },
    );
    let fx = h.typed("r");
    assert!(
        file_walks(&fx).is_empty(),
        "typing must not restart the walk"
    );
    assert!(!fx.iter().any(|e| matches!(e, Effect::CancelSource(_))));

    // A later batch still lands after keystrokes, matched by open generation.
    h.reply(
        open,
        SourceId::Files,
        QueryData::Files {
            entries: vec![file("my file")],
            done: true,
            truncated: false,
        },
    );
    let overlay = h.deck.overlay().expect("files overlay");
    assert_eq!(overlay.file_entries().len(), 3);
    assert!(!overlay.is_loading());

    // Clear the filter so only the two target paths match, then mark both.
    h.stdin(b"\x7f");
    h.typed("f");
    let visible = h
        .deck
        .overlay()
        .map_or(0, zdeck_core::overlay::OverlayState::visible_count);
    assert_eq!(visible, 2, "`-rf` and `my file` match `f`");
    // `Tab` marks the row and moves down, like fzf.
    h.stdin(TAB);
    h.stdin(TAB);
    assert_eq!(h.deck.overlay().map(|o| o.marked().len()), Some(2));

    let fx = h.stdin(ENTER);
    assert!(fx.contains(&Effect::CancelSource(SourceId::Files)));
    assert!(submits(&fx).is_empty(), "accepting never submits");
    assert_eq!(h.deck.mode(), Mode::Prompt);
    assert!(h.deck.overlay().is_none());
    assert_eq!(h.deck.editor_text(), "rm ./-rf 'my file' ");

    h.stdin(UNDO);
    assert_eq!(
        h.deck.editor_text(),
        "rm ",
        "the insertion is one undoable edit"
    );
}

#[test]
fn ctrl_t_esc_cancels_the_walk_and_ignores_late_batches() {
    let mut h = H::boot(base_config());
    let fx = h.stdin(CTRL_T);
    let open = file_walks(&fx)[0];
    let fx = h.esc();
    assert!(fx.contains(&Effect::CancelSource(SourceId::Files)));
    assert!(h.deck.overlay().is_none());
    h.reply(
        open,
        SourceId::Files,
        QueryData::Files {
            entries: vec![file("late.rs")],
            done: true,
            truncated: false,
        },
    );
    assert!(h.deck.overlay().is_none());
    assert_eq!(h.deck.editor_text(), "");
}

#[test]
fn ctrl_t_walk_error_shows_a_hint() {
    let mut h = H::boot(base_config());
    let fx = h.stdin(CTRL_T);
    let open = file_walks(&fx)[0];
    h.feed(Event::Query(QueryReply {
        generation: open,
        source: SourceId::Files,
        outcome: Err(zdeck_core::QueryError::Unavailable),
    }));
    let overlay = h.deck.overlay().expect("files overlay");
    assert!(!overlay.is_loading());
    assert!(overlay.empty_hint().is_some());
}

#[test]
fn ctrl_t_closes_recall_first() {
    let mut h = H::with_history(search_config(), &["vim notes"]);
    h.stdin(UP);
    assert!(h.deck.recall().is_some());
    h.stdin(CTRL_T);
    assert!(h.deck.recall().is_none());
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Files));
    assert_eq!(h.deck.editor_text(), "vim notes");
}

#[test]
fn shrinking_below_drawer_height_closes_overlays_and_cancels_the_walk() {
    let mut h = H::boot(base_config());
    h.stdin(CTRL_T);
    let fx = h.feed(Event::Resize(Size::new(80, 3)));
    assert!(fx.contains(&Effect::CancelSource(SourceId::Files)));
    assert!(h.deck.overlay().is_none());
}

#[test]
fn shrinking_reverts_an_uncommitted_theme_preview() {
    let mut h = H::boot(themes_config());
    h.stdin(F2);
    h.stdin(DOWN);
    let fx = h.feed(Event::Resize(Size::new(80, 3)));
    assert!(fx.contains(&Effect::RevertTheme));
    assert!(h.deck.overlay().is_none());
}

// ---------------------------------------------------------------------------
// F2 theme picker
// ---------------------------------------------------------------------------

fn themes_config() -> DeckConfig {
    DeckConfig {
        available_themes: vec![
            ("nord".into(), "cool".into()),
            ("dracula".into(), "dark".into()),
            ("solarized".into(), "light".into()),
        ],
        active_theme: "dracula".into(),
        ..base_config()
    }
}

#[test]
fn f2_previews_commits_and_reverts_themes() {
    let mut h = H::boot(themes_config());
    let fx = h.stdin(F2);
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Themes));
    assert!(queries(&fx).is_empty(), "themes come from local config");
    let overlay = h.deck.overlay().expect("themes overlay");
    assert_eq!(overlay.theme_entries().len(), 3);
    assert_eq!(overlay.selected_theme(), Some("dracula"));

    let fx = h.stdin(DOWN);
    assert!(fx.contains(&Effect::PreviewTheme("solarized".into())));
    let fx = h.stdin(ENTER);
    assert!(fx.contains(&Effect::CommitTheme("solarized".into())));
    assert!(!fx.contains(&Effect::RevertTheme));
    assert!(submits(&fx).is_empty(), "nothing is submitted");
    assert_eq!(h.deck.config().active_theme, "solarized");

    h.stdin(F2);
    let fx = h.stdin(UP);
    assert!(fx.contains(&Effect::PreviewTheme("dracula".into())));
    let fx = h.esc();
    assert!(fx.contains(&Effect::RevertTheme));
    assert!(!fx.iter().any(|e| matches!(e, Effect::CommitTheme(_))));
    assert!(h.deck.overlay().is_none());
}

// ---------------------------------------------------------------------------
// Abbreviations
// ---------------------------------------------------------------------------

fn abbr_config() -> DeckConfig {
    DeckConfig {
        abbrs: BTreeMap::from([("gs".to_owned(), "git status".to_owned())]),
        ..base_config()
    }
}

#[test]
fn abbr_expands_on_space_in_command_position() {
    let mut h = H::boot(abbr_config());
    h.typed("gs ");
    assert_eq!(h.deck.editor_text(), "git status ");

    h.stdin(CTRL_U);
    h.typed("ls && gs ");
    assert_eq!(h.deck.editor_text(), "ls && git status ");
}

#[test]
fn abbr_never_expands_in_arguments_or_quotes() {
    let mut h = H::boot(abbr_config());
    h.typed("echo gs ");
    assert_eq!(h.deck.editor_text(), "echo gs ");

    h.stdin(CTRL_U);
    h.typed("'gs ");
    assert_eq!(h.deck.editor_text(), "'gs ");
}

#[test]
fn abbr_never_expands_on_enter() {
    let mut h = H::boot(abbr_config());
    h.typed("gs");
    let fx = h.stdin(ENTER);
    assert_eq!(submits(&fx), ["gs"], "I1: Enter submits the visible text");
}

// ---------------------------------------------------------------------------
// Alt-.
// ---------------------------------------------------------------------------

#[test]
fn alt_dot_inserts_and_cycles_last_arguments() {
    let mut h = H::with_history(base_config(), &["cp a.txt /tmp/b", "vim notes.md"]);
    h.typed("cat ");
    h.stdin(ALT_DOT);
    assert_eq!(h.deck.editor_text(), "cat notes.md");
    h.stdin(ALT_DOT);
    assert_eq!(h.deck.editor_text(), "cat /tmp/b");
    h.stdin(ALT_DOT);
    assert_eq!(h.deck.editor_text(), "cat /tmp/b", "no older command");
    h.stdin(UNDO);
    assert_eq!(h.deck.editor_text(), "cat notes.md");
}

#[test]
fn alt_s_toggles_sudo_and_keeps_the_cursor_on_its_character() {
    let mut h = H::with_history(base_config(), &["pacman -Syu"]);
    h.typed("  apt install vim");
    h.stdin(b"\x1b[D\x1b[D\x1b[D");
    let before = h.deck.editor_cursor();
    h.stdin(ALT_S);
    assert_eq!(h.deck.editor_text(), "  sudo apt install vim");
    assert_eq!(h.deck.editor_cursor(), before + "sudo ".len());
    h.stdin(ALT_S);
    assert_eq!(h.deck.editor_text(), "  apt install vim");
    assert_eq!(h.deck.editor_cursor(), before);
    h.stdin(ALT_S);
    h.stdin(UNDO);
    assert_eq!(h.deck.editor_text(), "  apt install vim", "one undo step");
}

#[test]
fn alt_s_on_an_empty_line_recalls_the_last_command_with_sudo() {
    let mut h = H::with_history(base_config(), &["ls", "pacman -Syu"]);
    h.stdin(ALT_S);
    assert_eq!(h.deck.editor_text(), "sudo pacman -Syu");
    assert_eq!(submits(&h.stdin(ENTER)), ["sudo pacman -Syu"]);

    let mut empty = H::boot(base_config());
    empty.stdin(ALT_S);
    assert_eq!(
        empty.deck.editor_text(),
        "",
        "no history, nothing to recall"
    );
}

fn clipboard_writes(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::WriteTerminal(bytes) => String::from_utf8(bytes.clone()).ok(),
            _ => None,
        })
        .filter(|text| text.starts_with("\x1b]52;c;"))
        .collect()
}

#[test]
fn alt_w_copies_the_line_or_the_previous_command() {
    let mut h = H::with_history(base_config(), &["make test"]);
    assert_eq!(
        clipboard_writes(&h.stdin(ALT_W)),
        ["\x1b]52;c;bWFrZSB0ZXN0\x07"],
        "empty line copies `make test`"
    );
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("Copied to the terminal clipboard")
    );
    h.typed("ls");
    assert_eq!(
        h.deck.view().status.shortcut_hint,
        None,
        "the next key clears it"
    );
    assert_eq!(clipboard_writes(&h.stdin(ALT_W)), ["\x1b]52;c;bHM=\x07"]);
    assert_eq!(h.deck.editor_text(), "ls", "copying leaves the line alone");

    let mut empty = H::boot(base_config());
    assert_eq!(clipboard_writes(&empty.stdin(ALT_W)), Vec::<String>::new());
    assert_eq!(
        empty.deck.view().status.shortcut_hint.as_deref(),
        Some("Nothing to copy")
    );
}

#[test]
fn alt_arrows_step_through_directories_on_an_empty_line() {
    const ALT_LEFT: &[u8] = b"\x1b[1;3D";
    const ALT_RIGHT: &[u8] = b"\x1b[1;3C";
    const ALT_UP: &[u8] = b"\x1b[1;3A";
    let mut h = H::boot(base_config());
    assert_eq!(submits(&h.stdin(ALT_LEFT)), Vec::<String>::new());
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("No earlier directory")
    );
    for (command, cwd_after) in [("cd /tmp", "/tmp"), ("cd /srv/www", "/srv/www")] {
        h.typed(command);
        h.stdin(ENTER);
        h.finish(0, "2000.000000", "2000.100000", cwd_after);
    }

    assert_eq!(submits(&h.stdin(ALT_LEFT)), ["cd -- /tmp"]);
    h.finish(0, "2001.000000", "2001.100000", "/tmp");
    assert_eq!(submits(&h.stdin(ALT_RIGHT)), ["cd -- /srv/www"]);
    h.finish(0, "2002.000000", "2002.100000", "/srv/www");
    assert_eq!(submits(&h.stdin(ALT_UP)), ["cd -- /srv"]);
    h.finish(0, "2003.000000", "2003.100000", "/srv");

    h.typed("ls -la");
    assert_eq!(submits(&h.stdin(ALT_LEFT)), Vec::<String>::new());
    assert_eq!(h.deck.editor_cursor(), "ls -".len(), "a word left instead");
}

#[test]
fn alt_s_understands_tabs_and_indented_history() {
    let mut h = H::with_history(base_config(), &["  sudo ls"]);
    h.stdin(ALT_S);
    assert_eq!(h.deck.editor_text(), "  sudo ls", "no second sudo");

    let mut h = H::with_history(base_config(), &["  ls"]);
    h.stdin(ALT_S);
    assert_eq!(
        h.deck.editor_text(),
        "  sudo ls",
        "the blank keeps it private"
    );

    let mut h = H::boot(base_config());
    h.stdin(b"\x1b[200~sudo\tls\x1b[201~");
    h.stdin(ALT_S);
    assert_eq!(h.deck.editor_text(), "ls");
    h.stdin(b"\x15sudoedit /etc/hosts");
    h.stdin(ALT_S);
    assert_eq!(h.deck.editor_text(), "sudo sudoedit /etc/hosts");
}

#[test]
fn a_key_that_changes_nothing_still_clears_a_notice() {
    let mut h = H::boot(base_config());
    h.stdin(ALT_W);
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("Nothing to copy")
    );
    // Ctrl-Z with no jobs does nothing, yet the screen must lose the notice.
    let effects = h.stdin(b"\x1a");
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Present(zdeck_core::PresentOp::Draw))),
        "{effects:?}"
    );
    assert_ne!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("Nothing to copy")
    );
}

// ---------------------------------------------------------------------------
// Cobra completion
// ---------------------------------------------------------------------------

#[test]
fn explicit_tab_on_an_argument_asks_cobra() {
    let mut h = H::boot(base_config());
    h.typed("kubectl get ");
    let fx = h.stdin(TAB);
    let cobra = cobra_queries(&fx);
    assert_eq!(cobra.len(), 1);
    assert!(matches!(
        &cobra[0],
        QueryKind::Complete { explicit: true, context, .. }
            if context.command.as_deref() == Some("kubectl")
    ));
}

#[test]
fn passive_completion_never_asks_cobra() {
    let mut h = H::boot(base_config());
    let typed = h.typed("kubectl get p");
    assert!(cobra_queries(&typed).is_empty(), "typing never asks Cobra");
    let fx = h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    assert!(
        queries(&fx)
            .iter()
            .any(|(_, source, _)| *source == SourceId::Carapace),
        "the debounce did start passive completion"
    );
    assert!(
        cobra_queries(&fx).is_empty(),
        "the debounce never asks Cobra"
    );
}

#[test]
fn shell_functions_aliases_and_command_words_never_ask_cobra() {
    let mut h = H::boot(base_config());
    h.feed(Event::Shell(ShellFrame::Names(ShellNames {
        aliases: vec!["k".into()],
        functions: vec!["kfn".into()],
        builtins: vec!["cd".into()],
        ..ShellNames::default()
    })));
    for line in ["kfn get ", "k get ", "cd ", "kube"] {
        h.stdin(CTRL_U);
        h.typed(line);
        let fx = h.stdin(TAB);
        assert!(cobra_queries(&fx).is_empty(), "no Cobra probe for {line:?}");
    }
}

// ---------------------------------------------------------------------------
// Enriched local history
// ---------------------------------------------------------------------------

#[test]
fn history_records_cwd_before_submit_and_exit_metadata_at_end() {
    let mut h = H::boot(search_config());
    h.typed("cd /tmp");
    h.stdin(ENTER);
    h.finish(3, "2000.000000", "2000.250000", "/tmp");
    assert_eq!(h.deck.last_meta().cwd, "/tmp");
    assert_eq!(h.deck.history(), ["cd /tmp"]);

    h.stdin(UP);
    let view = h.recall_view();
    let row = &view.rows[0];
    assert_eq!(row.primary, "cd /tmp");
    assert_eq!(row.meta.cwd.as_deref(), Some("/home/me"), "cwd before cd");
    assert_eq!(row.meta.exit_code, Some(3));
    assert_eq!(row.meta.duration_ms, Some(250));
}

// ---------------------------------------------------------------------------
// Morrow completer plugins
// ---------------------------------------------------------------------------

#[test]
fn plugins_source_only_queried_when_enabled_and_preempted_on_keystroke() {
    // Disabled by default: never emits SourceId::Plugin.
    let mut disabled = H::boot(base_config());
    disabled.typed("git s");
    let fx = disabled.stdin(TAB);
    assert!(
        !queries(&fx)
            .iter()
            .any(|(_, source, _)| *source == SourceId::Plugin),
        "disabled config must not query Plugin"
    );

    // Enabled: emits SourceId::Plugin, ranks plugin candidates ahead of Carapace,
    // and cancels the stale generation on the next keystroke.
    let mut cfg = base_config();
    cfg.plugins_enabled = true;
    let mut h = H::boot(cfg);
    h.typed("git s");
    let fx = h.stdin(TAB);
    let plugin_gen = queries(&fx)
        .iter()
        .find_map(|(generation, source, _)| (*source == SourceId::Plugin).then_some(*generation))
        .expect("enabled config emits SourceId::Plugin query");

    h.feed(Event::Query(QueryReply {
        generation: plugin_gen,
        source: SourceId::Carapace,
        outcome: Ok(QueryData::Candidates(vec![zdeck_core::Candidate {
            value: "status".into(),
            display: "status".into(),
            description: Some("carapace desc".into()),
            tag: None,
            kind: zdeck_core::CandidateKind::Subcommand,
            source: SourceId::Carapace,
            weight: None,
            suffix: zdeck_core::Suffix::Space,
        }])),
    }));
    h.feed(Event::Query(QueryReply {
        generation: plugin_gen,
        source: SourceId::Plugin,
        outcome: Ok(QueryData::Candidates(vec![zdeck_core::Candidate {
            value: "switch".into(),
            display: "switch".into(),
            description: Some("plugin branch switch".into()),
            tag: None,
            kind: zdeck_core::CandidateKind::Subcommand,
            source: SourceId::Plugin,
            weight: Some(100),
            suffix: zdeck_core::Suffix::Space,
        }])),
    }));

    match &h.deck.view().drawer {
        DrawerView::Completion { menu, .. } => {
            assert_eq!(menu.rows[0].display, "switch");
            assert_eq!(
                menu.rows[0].description.as_deref(),
                Some("plugin branch switch")
            );
        }
        other => panic!("expected completion menu, got {other:?}"),
    }

    // Typing another key cancels the old generation immediately.
    let next_fx = h.typed("w");
    assert!(
        next_fx
            .iter()
            .any(|eff| matches!(eff, Effect::CancelQueries { before: g } if *g > plugin_gen)),
        "typing a new keystroke must preempt older plugin generations"
    );
}

#[test]
fn task_picker_matches_descriptions_and_only_inserts_the_command() {
    let mut h = H::boot(base_config());
    h.typed("draft");
    let open = queries(&h.stdin(b"\x1bt"));
    let [(generation, SourceId::Plugin, QueryKind::ProjectTasks { cwd })] = open.as_slice() else {
        panic!("expected a single project query, got {open:?}")
    };
    assert_eq!(cwd, "/home/me");
    assert_eq!(queries(&h.typed("just café")), []);
    assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
    assert!(h.deck.overlay().unwrap().is_loading());
    let tasks = QueryData::ProjectTasks {
        entries: vec![
            zdeck_core::ProjectTask {
                workspace: None,
                preview: None,
                command: "just serve".into(),
                description: Some("Start café server".into()),
            },
            zdeck_core::ProjectTask {
                workspace: None,
                preview: None,
                command: "npm run café".into(),
                description: None,
            },
        ],
        truncated: true,
    };
    h.reply(*generation, SourceId::Plugin, tasks);
    let view = h.deck.overlay().unwrap().to_view(5);
    assert!(view.truncated);
    assert_eq!(view.total_count, 1);
    assert_eq!(view.rows[0].primary, "just serve");
    assert_eq!(view.rows[0].secondary.as_deref(), Some("Start café server"));
    assert!(view.rows[0].match_indices.contains(&20));
    assert_eq!(h.deck.editor_text(), "draft");
    assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "just serve");
    h.stdin(UNDO);
    assert_eq!(h.deck.editor_text(), "draft");
}

#[test]
fn task_picker_handles_disabled_missing_and_failed_lookups() {
    let mut disabled = H::boot(DeckConfig {
        task_picker_enabled: false,
        ..base_config()
    });
    assert_eq!(queries(&disabled.stdin(b"\x1bOR")), []);
    assert!(
        disabled
            .deck
            .overlay()
            .unwrap()
            .empty_hint()
            .unwrap()
            .contains("Enable")
    );
    let mut h = H::boot(base_config());
    for outcome in [
        Ok(QueryData::ProjectTasks {
            entries: Vec::new(),
            truncated: false,
        }),
        Err(zdeck_core::QueryError::Timeout),
    ] {
        let generation = queries(&h.stdin(b"\x1bOR"))[0].0;
        h.feed(Event::Query(QueryReply {
            generation,
            source: SourceId::Plugin,
            outcome,
        }));
        let overlay = h.deck.overlay().unwrap();
        assert!(!overlay.is_loading());
        assert!(overlay.empty_hint().is_some());
        h.esc();
    }
}

#[test]
fn task_hint_tracks_the_shell_directory_and_retires_after_first_open() {
    let mut h = H::boot(base_config());
    let status = |cwd: &str| {
        Event::Plugins(zdeck_core::PluginStatus {
            task_manifest_cwd: Some(cwd.into()),
            active: true,
            ..Default::default()
        })
    };
    h.feed(status("/elsewhere"));
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("F4 actions")
    );
    h.feed(status("/home/me"));
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("Alt-T tasks")
    );
    h.stdin(b"\x1bt");
    h.meta("/elsewhere");
    assert!(h.deck.overlay().is_none());
    h.feed(status("/elsewhere"));
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("F4 actions")
    );
}

fn deploy_task() -> zdeck_core::ProjectTask {
    zdeck_core::ProjectTask {
        workspace: None,
        command: "mise run deploy".into(),
        description: Some("Publish the site".into()),
        preview: Some(zdeck_core::TaskPreview {
            source: "mise.toml".into(),
            hidden_risk: None,
            script: "echo preparing\nrm -rf /".into(),
        }),
    }
}

#[test]
fn incomplete_task_points_to_its_source_before_and_after_selection() {
    let mut h = H::boot(DeckConfig {
        show_info_panel: true,
        ..base_config()
    });
    let generation = queries(&h.stdin(b"\x1bt"))[0].0;
    let mut task = deploy_task();
    task.preview
        .as_mut()
        .unwrap()
        .script
        .push_str("\n[preview incomplete: imports skipped]");
    h.reply(
        generation,
        SourceId::Plugin,
        QueryData::ProjectTasks {
            entries: vec![task],
            truncated: false,
        },
    );
    let DrawerView::Overlay(view) = &h.deck.view().drawer else {
        panic!("expected tasks")
    };
    let footer = view.footer_hint.as_deref().unwrap();
    assert!(footer.contains("Partial · mise.toml · imports skipped"));
    assert_eq!(
        h.deck.view().status.risk,
        Some(zdeck_core::RiskSeverity::Danger)
    );
    assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
    let DrawerView::InfoOnly(info) = &h.deck.view().drawer else {
        panic!("expected preview")
    };
    assert!(info.title.starts_with("Partial · mise.toml"));
    assert!(info.summary.contains("imports skipped"));
}

#[test]
fn task_xray_scans_past_the_description_and_only_stages_the_runner() {
    let mut h = H::boot(DeckConfig {
        show_info_panel: true,
        ..base_config()
    });
    let generation = queries(&h.stdin(b"\x1bt"))[0].0;
    h.reply(
        generation,
        SourceId::Plugin,
        QueryData::ProjectTasks {
            entries: vec![deploy_task()],
            truncated: false,
        },
    );
    assert_eq!(
        h.deck.view().status.risk,
        Some(zdeck_core::RiskSeverity::Danger)
    );
    let DrawerView::Overlay(view) = &h.deck.view().drawer else {
        panic!("no task picker")
    };
    assert!(
        view.footer_hint
            .as_deref()
            .unwrap()
            .contains("echo preparing")
    );
    assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "mise run deploy");
    let DrawerView::InfoOnly(info) = &h.deck.view().drawer else {
        panic!("no task info")
    };
    assert!(info.title.contains("mise.toml"));
    assert!(info.summary.contains("rm -rf /"));
    assert_eq!(info.risk[0].severity, zdeck_core::RiskSeverity::Danger);
    h.typed("ment");
    assert_eq!(h.deck.view().status.risk, None);
    assert_eq!(submits(&h.stdin(ENTER)), ["mise run deployment"]);
}

#[test]
fn redacted_tasks_show_the_static_warning_in_the_picker_and_at_the_prompt() {
    let mut h = H::boot(DeckConfig {
        show_info_panel: true,
        ..base_config()
    });
    let generation = queries(&h.stdin(b"\x1bt"))[0].0;
    let mut task = deploy_task();
    let preview = task.preview.as_mut().unwrap();
    preview.script = "[sensitive script hidden]".into();
    preview.hidden_risk = Some(zdeck_core::RiskSeverity::Danger);
    h.reply(
        generation,
        SourceId::Plugin,
        QueryData::ProjectTasks {
            entries: vec![task],
            truncated: false,
        },
    );
    assert_eq!(
        h.deck.view().status.risk,
        Some(zdeck_core::RiskSeverity::Danger)
    );
    assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
    assert_eq!(
        h.deck.view().status.risk,
        Some(zdeck_core::RiskSeverity::Danger)
    );
    let DrawerView::InfoOnly(info) = &h.deck.view().drawer else {
        panic!("no task info")
    };
    assert_eq!(info.risk[0].title, "Hidden task step");
}

#[test]
fn typed_task_xray_matches_command_directory_and_generation_without_blocking_enter() {
    let mut h = H::boot(DeckConfig {
        plugins_enabled: true,
        ..base_config()
    });
    h.typed("mise run deploy");
    let generation = h.deck.generation();
    let fx = h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE));
    assert!(queries(&fx).iter().any(|(_, _, kind)| matches!(kind,
        QueryKind::TaskPreview { command, .. } if command == "mise run deploy")));
    let reply = |cwd: &str| QueryData::TaskPreview {
        cwd: cwd.into(),
        task: Some(deploy_task()),
    };
    h.reply(generation, SourceId::Plugin, reply("/wrong"));
    assert_eq!(h.deck.view().status.risk, None);
    h.reply(generation, SourceId::Plugin, reply("/home/me"));
    assert_eq!(
        h.deck.view().status.risk,
        Some(zdeck_core::RiskSeverity::Danger)
    );
    h.meta("/elsewhere");
    assert_eq!(h.deck.view().status.risk, None);
    h.stdin(CTRL_U);
    h.typed("mise run deploy");
    h.reply(generation, SourceId::Plugin, reply("/elsewhere"));
    assert_eq!(h.deck.view().status.risk, None);
    assert_eq!(submits(&h.stdin(ENTER)), ["mise run deploy"]);
}

#[test]
fn task_preview_routing_tracks_plugin_reload_and_recalled_members() {
    for (command, prefix, expected) in [
        ("deploy run staging", "deploy run", true),
        ("deploy runner staging", "deploy run", false),
        (
            "(builtin cd -- ./apps/web && task lint)",
            "(builtin cd --",
            true,
        ),
        ("deno task lint", "deno task", true),
        ("cargo test", "cargo make", false),
    ] {
        let mut h = H::boot(DeckConfig {
            plugins_enabled: true,
            ..base_config()
        });
        h.deck.set_task_providers(true, vec![prefix.into()]);
        h.typed(command);
        let requests = |fx: &[Effect]| {
            queries(fx).iter().any(|(_,_,kind)|matches!(kind,QueryKind::TaskPreview{command:line,..} if line==command))
        };
        assert_eq!(
            requests(&h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE))),
            expected,
            "{command}"
        );
        h.deck.set_task_providers(true, Vec::new());
        assert!(!requests(
            &h.feed(Event::Timer(TimerId::COMPLETION_DEBOUNCE))
        ));
    }
}

#[test]
fn widget_updates_are_prompt_scoped_and_do_not_disturb_completion_or_drafts() {
    use zdeck_core::{StatusPosition, StatusSegment};
    let mut config = base_config();
    config.status_bar.position = StatusPosition::Bottom;
    let mut h = H::boot(config);
    let seq = h.deck.last_meta().seq;
    h.typed("echo working");
    let generation = h.deck.generation();
    let mut effects = Vec::new();
    let values = vec![StatusSegment {
        name: "clock".into(),
        text: "12:01".into(),
        ..StatusSegment::default()
    }];
    h.deck
        .update_status(seq, "/home/me", values.clone(), &mut effects);
    assert_eq!(effects.len(), 1);
    assert_eq!(h.deck.view().status.bar.segments, values);
    effects.clear();
    h.deck.update_status(seq, "/home/me", values, &mut effects);
    h.deck.update_status(seq, "/another", vec![], &mut effects);
    h.deck
        .update_status(zdeck_core::Seq(u64::MAX), "/home/me", vec![], &mut effects);
    assert_eq!(effects, Vec::<Effect>::new());
    assert_eq!(h.deck.generation(), generation);
    assert_eq!(h.deck.view().status.bar.segments.len(), 1);
    h.meta("/new");
    h.reply(
        Generation(0),
        SourceId::Git,
        QueryData::GitStatus(Some(zdeck_core::GitStatusInfo {
            branch: "old-project".into(),
            ..Default::default()
        })),
    );
    assert!(h.deck.view().status.git.is_none());
    assert_eq!(
        h.deck.view().status.bar.segments,
        Vec::<StatusSegment>::new()
    );
    h.stdin(ENTER);
    h.deck.update_status(
        h.deck.last_meta().seq,
        "/new",
        vec![StatusSegment::default()],
        &mut effects,
    );
    assert_eq!(effects, Vec::<Effect>::new());
}

#[test]
fn f2_cycles_status_placement_and_esc_reverts_without_changing_the_prompt() {
    use zdeck_core::StatusPosition::{Both, Bottom, Hidden, Top};
    let mut h = H::boot(DeckConfig {
        available_themes: vec![("dark".into(), "demo".into())],
        active_theme: "dark".into(),
        ..base_config()
    });
    h.typed("echo working");
    for expected in [Bottom, Both, Hidden, Top] {
        h.stdin(b"\x1bOQ");
        h.stdin(b"\t");
        assert_eq!(h.deck.view().status.bar.position, expected);
        h.esc();
        assert_eq!(
            h.deck.view().status.bar.position,
            h.deck.config().status_bar.position
        );
        assert_ne!(h.deck.config().status_bar.position, expected);
        h.stdin(b"\x1bOQ\t");
        assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
        assert_eq!(h.deck.view().status.bar.position, expected);
        assert_eq!(h.deck.view().desired_height, 1 + expected.rows());
    }
    assert_eq!(submits(&h.stdin(ENTER)), vec!["echo working"]);
}

#[test]
fn palette_opens_the_selected_tool_without_submitting_or_disturbing_a_draft() {
    for (query, target) in [
        ("tasks", OverlayKind::Tasks),
        ("files", OverlayKind::Files),
        ("history", OverlayKind::History),
        ("directory", OverlayKind::Directory),
        ("status bar", OverlayKind::Themes),
        ("failed", OverlayKind::History),
    ] {
        let mut h = H::boot(base_config());
        h.typed("echo my draft");
        h.stdin(b"\x1bOS");
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Actions));
        h.typed(query);
        let fx = h.stdin(ENTER);
        assert_eq!(submits(&fx), Vec::<String>::new());
        assert_eq!(h.deck.editor_text(), "echo my draft");
        assert_eq!(h.overlay_kind(), Some(target), "{query}");
        if query == "failed" {
            assert_eq!(h.deck.overlay().unwrap().query(), "@failed ");
        }
        h.stdin(CTRL_C);
        assert_eq!(h.deck.editor_text(), "echo my draft");
    }
}
#[test]
fn actions_ignore_empty_matches_and_recognize_alternate_keys() {
    for key in [b"\x1b[14~".as_slice(), b"\x1bk"] {
        let mut h = H::boot(base_config());
        h.stdin(key);
        h.typed("zzz-nothing");
        assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
        assert_eq!(h.overlay_kind(), Some(OverlayKind::Actions));
        h.stdin(CTRL_C);
        assert!(h.deck.view().status.shortcut_hint.is_none());
    }
}

#[test]
fn a_successful_retry_keeps_the_failure_and_restored_runs_do_not_feed_suggestions() {
    let mut h = H::with_history(base_config(), &["old seed"]);
    assert!(h.deck.take_completed_history().is_none());
    let mut runs = Vec::new();
    for status in [1, 0] {
        h.typed("make test");
        h.stdin(ENTER);
        assert!(h.deck.take_completed_history().is_none());
        h.finish(status, "2000.000000", "2000.300000", "/home/me");
        let entry = h.deck.take_completed_history().unwrap();
        assert_eq!(entry.exit_code, Some(status));
        assert_eq!(entry.duration_ms, Some(300));
        assert!(h.deck.take_completed_history().is_none());
        runs.push(entry);
    }
    let mut fresh = H::boot(base_config());
    fresh.deck.restore_history(runs);
    assert_eq!(fresh.deck.history(), Vec::<String>::new());
    assert!(fresh.deck.take_completed_history().is_none());
    for screen in [&mut h, &mut fresh] {
        for (filter, exit) in [("@here @failed", 1), ("@ok", 0)] {
            screen.stdin(CTRL_R);
            screen.typed(filter);
            let rows = screen.deck.overlay().unwrap().to_view(8).rows;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].primary, "make test");
            assert_eq!(rows[0].meta.exit_code, Some(exit));
            screen.stdin(CTRL_C);
        }
    }
}

#[test]
fn recover_a_typo_without_losing_a_draft_or_submitting() {
    let mut h = H::boot(base_config());
    h.typed("gti status");
    h.stdin(ENTER);
    h.finish(127, "2000.000000", "2000.300000", "/home/me");
    assert_eq!(
        h.deck.view().status.shortcut_hint.as_deref(),
        Some("F4 help")
    );
    h.typed("my draft");
    h.stdin(b"\x1bOS");
    assert_eq!(
        h.deck.overlay().unwrap().selected_key(),
        Some("Suggest next commands")
    );
    let effects = h.stdin(ENTER);
    assert_eq!(queries(&effects), Vec::new());
    assert_eq!(submits(&effects), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "my draft");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Suggestions));
    assert_eq!(h.deck.overlay().unwrap().selected_key(), Some("git status"));
    h.typed("typo");
    assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
    assert_eq!(h.deck.editor_text(), "git status");
    h.stdin(UNDO);
    assert_eq!(h.deck.editor_text(), "my draft");
}

#[test]
fn suggestions_explain_git_state_and_only_use_successful_local_pairs() {
    let mut h = H::boot(base_config());
    for command in ["pwd", "ls", "pwd", "ls", "pwd"] {
        h.typed(command);
        h.stdin(ENTER);
        h.finish(0, "2000.000000", "2000.300000", "/home/me");
    }
    h.reply(
        Generation(500),
        SourceId::Git,
        QueryData::GitStatus(Some(zdeck_core::GitStatusInfo {
            staged: 1,
            unstaged: 2,
            ..Default::default()
        })),
    );
    h.stdin(b"\x1bOSnext\r");
    let rows = h.deck.overlay().unwrap().to_view(8).rows;
    assert_eq!(rows[0].primary, "ls");
    assert!(rows[0].secondary.as_ref().unwrap().contains("Often next"));
    assert_eq!(rows[1].primary, "git diff --staged");
    assert_eq!(rows[2].primary, "git diff");
    h.meta("/elsewhere");
    assert!(h.deck.overlay().is_none());
    h.stdin(b"\x1bOSnext\r");
    assert_eq!(h.deck.overlay().unwrap().selected_key(), Some("ls -a"));
}

#[test]
fn suggestions_ignore_restored_history_failed_steps_and_arbitrary_arguments() {
    let mut h = H::with_history(base_config(), &["git status"]);
    let mut previous = entry("git log");
    previous.exit_code = Some(0);
    previous.cwd = Some("/home/me".into());
    h.deck.restore_history(vec![previous]);
    for (command, code) in [
        ("cargo check", 1),
        ("git diff; echo token", 0),
        (" git status", 0),
        ("echo private", 0),
    ] {
        h.typed(command);
        h.stdin(ENTER);
        h.finish(code, "2000.000000", "2000.300000", "/home/me");
    }
    h.stdin(b"\x1bOSnext\r");
    let rows = h.deck.overlay().unwrap().to_view(8).rows;
    assert_eq!(
        rows.iter().map(|r| r.primary.as_str()).collect::<Vec<_>>(),
        ["ls -a", "pwd"]
    );
    h.typed("nothingmatches");
    assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
    assert_eq!(h.overlay_kind(), Some(OverlayKind::Suggestions));
}

#[test]
fn status_shortens_logical_and_physical_home_without_changing_shell_paths() {
    let mut h = H::boot(DeckConfig {
        home: Some("/var/home/me".into()),
        physical_home: Some("/private/var/home/me".into()),
        ..base_config()
    });
    for (path, label) in [
        ("/var/home/me", "~"),
        ("/private/var/home/me/project", "~/project"),
        ("/private/var/home/mean", "/private/var/home/mean"),
    ] {
        h.meta(path);
        h.stdin(b"x");
        assert_eq!(h.deck.view().status.cwd, label);
        assert_eq!(h.deck.last_meta().cwd, path);
        h.stdin(CTRL_C);
    }
}

#[test]
fn action_priorities_stay_put_until_the_picker_reopens() {
    let mut h = H::boot(base_config());
    h.feed(Event::Plugins(zdeck_core::PluginStatus {
        task_manifest_cwd: Some("/home/me".into()),
        active: true,
        ..Default::default()
    }));
    h.stdin(b"\x1bOS");
    let first = |h: &H| h.deck.overlay().unwrap().selected_key().unwrap().to_owned();
    assert_eq!(first(&h), "Project overview");
    h.reply(
        Generation(500),
        SourceId::Git,
        QueryData::GitStatus(Some(zdeck_core::GitStatusInfo {
            staged: 1,
            ..Default::default()
        })),
    );
    assert_eq!(first(&h), "Project overview");
    h.typed("files");
    assert_eq!(first(&h), "Search files");
    h.stdin(CTRL_U);
    assert_eq!(first(&h), "Project overview");
    h.stdin(CTRL_C);
    h.stdin(b"\x1bOS");
    assert_eq!(first(&h), "Git changes and branches");
    assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
}

#[test]
fn the_next_command_depends_on_a_successful_local_build() {
    let mut h = H::boot(base_config());
    h.typed("cargo check");
    h.stdin(ENTER);
    h.finish(0, "2000.000000", "2000.300000", "/home/me");
    h.stdin(b"\x1bOSnext\r");
    assert_eq!(h.deck.overlay().unwrap().selected_key(), Some("cargo test"));
    h.stdin(CTRL_C);
    h.meta("/different");
    h.stdin(b"\x1bOSnext\r");
    assert_eq!(h.deck.overlay().unwrap().selected_key(), Some("ls -a"));
}

#[test]
fn tab_on_an_empty_line_offers_commands_that_ran_here() {
    for key in [TAB, b"\x1b[Z".as_slice()] {
        let mut h = H::boot(base_config());
        for (command, cwd_after) in [
            ("make test", "/home/me"),
            ("cd /tmp", "/tmp"),
            ("pwd", "/home/me"),
        ] {
            h.typed(command);
            h.stdin(ENTER);
            h.finish(0, "2000.000000", "2000.300000", cwd_after);
        }
        h.stdin(key);
        assert_eq!(h.overlay_kind(), Some(OverlayKind::History));
        let overlay = h.deck.overlay().unwrap();
        assert_eq!(overlay.query(), "@here ");
        let rows: Vec<_> = overlay
            .to_view(8)
            .rows
            .into_iter()
            .map(|row| row.primary)
            .collect();
        assert_eq!(rows, ["cd /tmp", "make test"], "pwd ran in /tmp");
        h.typed("make");
        assert_eq!(submits(&h.stdin(ENTER)), Vec::<String>::new());
        assert_eq!(h.deck.editor_text(), "make test");
        assert_eq!(h.overlay_kind(), None);
    }
}
