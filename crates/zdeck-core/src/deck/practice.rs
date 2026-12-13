//! A disposable prompt for setup. The only output is a view and coaching text.
//! No effect is ever returned to the host, even for Enter, EOF or picker actions.
use super::Deck;
use crate::proto::{
    DeckConfig, Effect, FileEntry, GitStatusInfo, HistoryEntry, InputEvent, Key, KeyCode, Mode,
    OverlayKind, ProjectTask, QueryData, QueryKind, QueryReply, Size, StatusBar, TaskPreview,
    TimerId, UpKeyMode, ViewModel,
};
use crate::tour::{SAMPLE_FAILURE, SAMPLE_FAILURE_EXIT, SAMPLE_HISTORY, SAMPLE_TASKS};

const CWD: &str = "/home/demo/shop";
const TEST: &str = "mise run test";

/// A real editor and pickers backed exclusively by the tour's sample project.
pub struct Practice {
    deck: Deck,
    message: Option<&'static str>,
}

impl Practice {
    /// Start with the settings under review and no access to real history,
    /// shell names, plugins, credentials, or project files.
    #[must_use]
    pub fn new(size: Size, bar: StatusBar, up: UpKeyMode, info: bool) -> Self {
        let config = DeckConfig {
            status_bar: bar,
            up_key_mode: up,
            show_info_panel: info,
            home: Some("/home/demo".into()),
            ..DeckConfig::default()
        };
        Self {
            deck: sample_deck(config, size),
            message: None,
        }
    }

    /// Overrides the resolved editor basename used by `Alt-O` + `Ctrl-E`.
    ///
    /// Pass `""` when no supported editor is installed on `PATH`.
    #[must_use]
    pub fn with_editor(mut self, editor: impl Into<String>) -> Self {
        self.deck.config.output_editor = editor.into();
        self.deck.refresh_view();
        self
    }

    /// The prompt uses the same responsive layout as a live session.
    pub fn resize(&mut self, size: Size) {
        if self.deck.size() != size {
            self.deck.on_resize(size, &mut Vec::new());
        }
    }

    /// Current editor, drawer, and status line.
    #[must_use]
    pub const fn view(&self) -> &ViewModel {
        self.deck.view()
    }

    /// A short next step based on the actual editor state.
    #[must_use]
    pub fn hint(&self) -> &'static str {
        if let Some(overlay) = self.deck.overlay() {
            return match overlay.kind() {
                OverlayKind::Tasks => "Choose mise run test. Enter puts it at the prompt.",
                OverlayKind::Suggestions => {
                    "Enter puts the suggestion at the prompt. Ctrl-C clears the line."
                }
                OverlayKind::Output => {
                    if self.deck.config.output_editor.is_empty() {
                        "No supported editor found on PATH. Set $EDITOR or install nvim, vim, nano, or hx."
                    } else {
                        "Ctrl-E prepares an editor command for the selected file."
                    }
                }
                OverlayKind::History => {
                    "Type @failed to find earlier failures. Enter recalls a command."
                }
                _ => "Type to filter. Use the arrow keys to select a result.",
            };
        }
        if self.deck.is_recall_open() {
            return "Up and Down browse matching commands. Esc restores your draft.";
        }
        let text = self.deck.editor_text().trim();
        if text == TEST {
            return "Press Enter to see a sample test failure.";
        }
        let sample_loc = crate::proto::OutputToken {
            kind: crate::proto::OutputTokenKind::Location,
            value: "src/cart.rs:42:7".into(),
        };
        if crate::output::action_command(&sample_loc, &self.deck.config.output_editor).as_deref()
            == Some(text)
        {
            return "Ready to edit line 42. A real prompt would wait for Enter to launch your editor.";
        }
        if self.deck.menu.is_open() {
            return "Use the arrow keys and Tab to complete. F1 toggles command help.";
        }
        self.message
            .unwrap_or("Try F3 for tasks, Ctrl-R for history or type tar - and press Tab.")
    }

    /// Only a simulated test failure has output.
    #[must_use]
    pub const fn failed(&self) -> bool {
        self.deck.last_exit == SAMPLE_FAILURE_EXIT
    }

    /// Returns true to leave practice. Esc closes an active picker first.
    /// Input stays here, including keys that save or skip the parent guide.
    #[must_use]
    pub fn key(&mut self, key: Key) -> bool {
        if key == Key::plain(KeyCode::F(5))
            || (key == Key::plain(KeyCode::Escape)
                && self.deck.overlay().is_none()
                && !self.deck.menu.is_open()
                && !self.deck.is_recall_open())
        {
            return true;
        }
        self.message = None;
        let mut effects = Vec::new();
        self.deck
            .on_input_event(&InputEvent::Key(key), &mut effects);
        if self.deck.mode() == Mode::Submitting {
            // Discard the whole attempted submission, including the editor's
            // in-memory history and undo state. Never evaluate command text.
            let failed = self.deck.submitted_text().trim() == TEST;
            let mut config = self.deck.config.clone();
            config.show_info_panel = self.deck.show_info;
            self.deck = sample_deck(config, self.deck.size());
            if failed {
                self.deck.output.begin_command();
                self.deck.output.push_bytes(SAMPLE_FAILURE.as_bytes());
                self.deck.output.finish_command();
                self.deck.last_exit = SAMPLE_FAILURE_EXIT;
                self.deck.hints.output_hint = true;
                self.message = Some("Press Ctrl-O to pick the source location from this error.");
            } else {
                self.message =
                    Some("Nothing ran. Try F3 and choose mise run test for a sample failure.");
            }
        } else {
            // Resolve the typing debounce immediately and answer only known
            // sample queries. All other effects end here.
            if effects.iter().any(|fx| {
                matches!(
                    fx,
                    Effect::SetTimer {
                        id: TimerId::COMPLETION_DEBOUNCE,
                        ..
                    }
                )
            }) {
                self.deck
                    .on_timer(TimerId::COMPLETION_DEBOUNCE, &mut effects);
            }
            for effect in effects {
                if let Effect::StartQuery(request) = effect
                    && let Some(data) = answer(request.kind)
                {
                    self.deck.on_query(
                        QueryReply {
                            generation: request.generation,
                            source: request.source,
                            outcome: Ok(data),
                        },
                        &mut Vec::new(),
                    );
                }
            }
            if self
                .deck
                .overlay()
                .is_some_and(|o| o.kind() == OverlayKind::Themes)
            {
                self.deck.close_overlay(&mut Vec::new(), true);
                self.message = Some("Change the theme in setup. F5 returns to your choices.");
            }
        }
        self.deck.refresh_view();
        false
    }
}

fn sample_deck(config: DeckConfig, size: Size) -> Deck {
    let mut deck = Deck::new(config, size);
    deck.session.set_mode(Mode::Prompt);
    deck.last_meta.cwd = CWD.into();
    deck.git = Some(GitStatusInfo {
        branch: "main".into(),
        unstaged: 2,
        ..GitStatusInfo::default()
    });
    deck.status_segments
        .clone_from(&deck.config.status_bar.segments);
    deck.note_directory("/home/demo/docs");
    deck.note_directory("/home/demo/shop/src");
    for item in SAMPLE_HISTORY.iter().rev() {
        deck.history.push_with_meta(HistoryEntry {
            command: item.command.into(),
            cwd: Some(CWD.into()),
            exit_code: Some(item.exit),
            duration_ms: None,
            age_secs: None,
        });
    }
    deck.refresh_view();
    deck
}

fn tasks() -> impl Iterator<Item = ProjectTask> {
    SAMPLE_TASKS.iter().map(|sample| {
        let (source, script) = match sample.command {
            TEST => ("mise.toml", "cargo test"),
            "mise run lint" => ("mise.toml", "cargo clippy"),
            "just build" => ("justfile", "cargo build --release"),
            _ => ("package.json", "vite"),
        };
        ProjectTask {
            workspace: None,
            command: sample.command.into(),
            description: Some(sample.description.into()),
            preview: Some(TaskPreview {
                source: source.into(),
                script: script.into(),
                hidden_risk: None,
            }),
        }
    })
}

fn answer(kind: QueryKind) -> Option<QueryData> {
    match kind {
        QueryKind::ProjectTasks { .. } => Some(QueryData::ProjectTasks {
            entries: tasks().collect(),
            truncated: false,
        }),
        QueryKind::TaskPreview { cwd, command } => Some(QueryData::TaskPreview {
            cwd,
            task: tasks().find(|task| task.command == command),
        }),
        QueryKind::FileWalk { .. } => Some(QueryData::Files {
            entries: ["src/cart.rs", "src/lib.rs", "Cargo.toml", "mise.toml"]
                .into_iter()
                .map(|path| FileEntry {
                    path: path.into(),
                    is_dir: false,
                })
                .collect(),
            done: true,
            truncated: false,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DrawerView, StatusPosition};

    fn prompt(up: UpKeyMode) -> Practice {
        let bar = StatusBar {
            position: StatusPosition::Bottom,
            ..StatusBar::default()
        };
        Practice::new(Size::new(72, 14), bar, up, true)
    }

    #[test]
    fn recall_and_completions_use_the_live_editor_and_discard_submissions() {
        for up in [UpKeyMode::Cycle, UpKeyMode::Search] {
            let mut practice = prompt(up);
            assert_eq!(practice.view().status.bar.position, StatusPosition::Bottom);
            for key in "echo private_sample"
                .chars()
                .map(Key::char)
                .chain([Key::plain(KeyCode::Enter), Key::plain(KeyCode::Up)])
            {
                assert!(!practice.key(key));
            }
            assert_eq!(practice.deck.editor_text(), TEST);
            assert_eq!(
                matches!(practice.view().drawer, DrawerView::Recall(_)),
                up == UpKeyMode::Search
            );
            assert!(!practice.key(Key::ctrl('c')));
            for key in "tar -"
                .chars()
                .map(Key::char)
                .chain([Key::plain(KeyCode::Tab)])
            {
                assert!(!practice.key(key));
            }
            assert!(matches!(
                &practice.view().drawer,
                DrawerView::Completion { info: Some(_), .. }
            ));
            assert!(!practice.key(Key::plain(KeyCode::F(1))));
            assert!(matches!(
                &practice.view().drawer,
                DrawerView::Completion { info: None, .. }
            ));
        }
    }

    #[test]
    fn sample_project_stays_interactive_after_resizes_and_unusual_input() {
        let keys = [
            Key::ctrl('c'),
            Key::ctrl('d'),
            Key::plain(KeyCode::Enter),
            Key::plain(KeyCode::Tab),
            Key::plain(KeyCode::F(3)),
            Key::plain(KeyCode::F(4)),
            Key::plain(KeyCode::F(2)),
            Key::ctrl('r'),
            Key::ctrl('t'),
            Key::ctrl('o'),
            Key::alt('c'),
            Key::plain(KeyCode::Escape),
            Key::plain(KeyCode::Up),
            Key::plain(KeyCode::Down),
            Key::char('s'),
            Key::char('試'),
            Key::char(' '),
        ];
        for seed in 0..16u32 {
            let mut state = seed;
            let mut practice = prompt(UpKeyMode::Search);
            for _ in 0..128 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let key = keys[usize::try_from(state).unwrap() % keys.len()];
                if practice.key(key) {
                    practice = prompt(UpKeyMode::Search);
                }
                let size = if state & 1 == 0 {
                    Size::new(42, 8)
                } else {
                    Size::new(74, 14)
                };
                practice.resize(size);
                assert_eq!(practice.view().mode, Mode::Prompt, "seed {seed}");
                assert!(practice.view().desired_height <= size.rows);
                assert!(practice.deck.completed_history.is_none());
            }
        }
    }

    #[test]
    fn practice_uses_configured_editor_and_hints_when_absent() {
        let mut nvim = prompt(UpKeyMode::Search).with_editor("nvim");
        for key in [
            Key::plain(KeyCode::F(3)),
            Key::plain(KeyCode::Enter),
            Key::plain(KeyCode::Enter),
            Key::ctrl('o'),
            Key::ctrl('e'),
        ] {
            assert!(!nvim.key(key));
        }
        assert_eq!(nvim.deck.editor_text(), "nvim +42 -- src/cart.rs");
        assert!(
            nvim.hint().contains("Ready to edit line 42"),
            "{}",
            nvim.hint()
        );

        let mut none = prompt(UpKeyMode::Search).with_editor("");
        for key in [
            Key::plain(KeyCode::F(3)),
            Key::plain(KeyCode::Enter),
            Key::plain(KeyCode::Enter),
            Key::ctrl('o'),
        ] {
            assert!(!none.key(key));
        }
        assert!(
            none.hint().contains("No supported editor"),
            "{}",
            none.hint()
        );
        let DrawerView::Overlay(view) = &none.view().drawer else {
            panic!("expected output overlay");
        };
        assert!(
            view.footer_hint
                .as_deref()
                .is_some_and(|h| h.contains("no editor")),
            "{:?}",
            view.footer_hint
        );
        assert!(!none.key(Key::ctrl('e')));
        assert_eq!(none.deck.editor_text(), "");
    }
}
