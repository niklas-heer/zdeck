//! Pure state machine behind `zdeck tour`, the voluntary keyboard tutorial.
//!
//! The tour walks through four lessons on simulated sample data: staging a
//! project task, inspecting a failure, finding failed commands in history, and
//! reading contextual examples. Every step waits for the real zdeck keystroke,
//! so the keys are practiced, not just read. Nothing here runs a command or
//! touches the shell, disk, or network: "running" a staged command only swaps
//! in canned output.
//!
//! [`Tour::handle_key`] is deterministic. The host decodes input, renders the
//! accessors, and stops when it returns [`TourOutcome::Exit`].

use std::fmt::Write as _;

use crate::info::builtin;
use crate::output::{action_command, canonical_editor_name, scan_output};
use crate::overlay::HistoryQuery;
use crate::proto::{HistoryExit, Key, KeyCode, Modifiers, OutputToken, OutputTokenKind};

/// Longest history filter the tour keeps, in characters.
const MAX_QUERY_CHARS: usize = 64;
/// Filter token that keeps only commands with a non-zero exit status.
pub const FAILED_FILTER: &str = "@failed";
/// Draft shown in the info lesson.
pub const INFO_DRAFT: &str = "tar ";
/// Simulated working directory shown before the prompt glyph.
pub const SAMPLE_CWD: &str = "~/shop";

/// One of the four lessons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lesson {
    /// Find a project task and stage it at the prompt.
    Tasks,
    /// Open the last output and prepare an editor command for a failure.
    Failure,
    /// Search history for commands that failed.
    History,
    /// Show contextual examples for the command being typed.
    Info,
}

impl Lesson {
    /// All lessons in tour order.
    pub const ALL: [Self; 4] = [Self::Tasks, Self::Failure, Self::History, Self::Info];

    /// Short heading.
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Tasks => "Run a project task",
            Self::Failure => "Jump to a failure",
            Self::History => "Find what failed",
            Self::Info => "Read examples while typing",
        }
    }

    /// Keys the lesson teaches, for headers and the plain-text guide.
    #[must_use]
    pub const fn keys(self) -> &'static str {
        match self {
            Self::Tasks => "Alt-T or F3, then Enter",
            Self::Failure => "Alt-O or Ctrl-O, then Ctrl-E",
            Self::History => "Ctrl-R, then type @failed",
            Self::Info => "F1",
        }
    }

    /// One-paragraph explanation for the plain-text guide.
    #[must_use]
    pub const fn summary(self) -> &'static str {
        match self {
            Self::Tasks => {
                "Press Alt-T or F3 in a project to search its mise, just, Make and package \
                 tasks. Enter puts the selected command at your prompt without running it. \
                 Review it, then press Enter again to run it. Esc keeps your draft."
            }
            Self::Failure => {
                "After a command fails, press Alt-O (Ctrl-O on macOS) to pick from its output. \
                 The first source location is focused. Ctrl-E prepares an editor command such \
                 as `vim +42 -- src/cart.rs`, or `git show` for a commit ID. Nothing runs until \
                 you press Enter."
            }
            Self::History => {
                "Press Ctrl-R for fuzzy history search. Type @failed to keep only commands \
                 that exited with an error, and add words to narrow it further. Enter puts \
                 the command back at the prompt."
            }
            Self::Info => {
                "Press F1 to show or hide the info panel. It explains the command, subcommand \
                 or flag under the cursor and shows short examples."
            }
        }
    }

    /// One-based position in the tour.
    #[must_use]
    pub const fn number(self) -> usize {
        match self {
            Self::Tasks => 1,
            Self::Failure => 2,
            Self::History => 3,
            Self::Info => 4,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Tasks => 0,
            Self::Failure => 1,
            Self::History => 2,
            Self::Info => 3,
        }
    }
}

/// One focused step of the tour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Intro screen.
    Welcome,
    /// Waiting for Alt-T or F3.
    OpenTasks,
    /// Task picker open; waiting for Enter.
    StageTask,
    /// Task staged at the prompt; Enter simulates running it.
    ReviewTask,
    /// The task failed; waiting for Alt-O or Ctrl-O.
    OpenOutput,
    /// Output picker open; waiting for Ctrl-E.
    PrepareEdit,
    /// Editor command staged at the prompt.
    ReviewEdit,
    /// Waiting for Ctrl-R.
    OpenHistory,
    /// History search open; waiting for `@failed` and Enter.
    FilterFailed,
    /// History entry staged at the prompt.
    ReviewHistory,
    /// Draft typed with the info panel hidden; waiting for F1.
    ShowInfo,
    /// Info panel visible.
    ReadInfo,
    /// Summary screen.
    Finish,
}

impl Stage {
    /// All stages in tour order.
    pub const ALL: [Self; 13] = [
        Self::Welcome,
        Self::OpenTasks,
        Self::StageTask,
        Self::ReviewTask,
        Self::OpenOutput,
        Self::PrepareEdit,
        Self::ReviewEdit,
        Self::OpenHistory,
        Self::FilterFailed,
        Self::ReviewHistory,
        Self::ShowInfo,
        Self::ReadInfo,
        Self::Finish,
    ];

    /// Lesson this stage belongs to, or `None` for the intro and summary.
    #[must_use]
    pub const fn lesson(self) -> Option<Lesson> {
        match self {
            Self::Welcome | Self::Finish => None,
            Self::OpenTasks | Self::StageTask | Self::ReviewTask => Some(Lesson::Tasks),
            Self::OpenOutput | Self::PrepareEdit | Self::ReviewEdit => Some(Lesson::Failure),
            Self::OpenHistory | Self::FilterFailed | Self::ReviewHistory => Some(Lesson::History),
            Self::ShowInfo | Self::ReadInfo => Some(Lesson::Info),
        }
    }

    /// The key or keys this step waits for.
    #[must_use]
    pub const fn expected_keys(self) -> &'static str {
        match self {
            Self::Welcome
            | Self::ReviewTask
            | Self::ReviewEdit
            | Self::ReviewHistory
            | Self::ReadInfo
            | Self::Finish => "Enter",
            Self::OpenTasks => "Alt-T or F3",
            Self::StageTask => "Up/Down, then Enter",
            Self::OpenOutput => "Alt-O or Ctrl-O",
            Self::PrepareEdit => "Ctrl-E",
            Self::OpenHistory => "Ctrl-R",
            Self::FilterFailed => "@failed, then Enter",
            Self::ShowInfo => "F1",
        }
    }

    /// Whether a simulated picker owns the keyboard in this stage.
    #[must_use]
    pub const fn overlay_open(self) -> bool {
        matches!(
            self,
            Self::StageTask | Self::PrepareEdit | Self::FilterFailed
        )
    }

    /// Whether plain letters are typed into a field instead of acting as tour keys.
    #[must_use]
    pub const fn takes_text(self) -> bool {
        matches!(self, Self::StageTask | Self::FilterFailed)
    }

    fn position(self) -> usize {
        Self::ALL
            .iter()
            .position(|stage| *stage == self)
            .unwrap_or_default()
    }
}

/// A sample project task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleTask {
    /// Command the picker stages.
    pub command: &'static str,
    /// Where the task was found.
    pub source: &'static str,
    /// Task description.
    pub description: &'static str,
}

/// Sample tasks shown in the simulated task picker.
pub const SAMPLE_TASKS: &[SampleTask] = &[
    SampleTask {
        command: "mise run test",
        source: "mise",
        description: "Run the unit tests",
    },
    SampleTask {
        command: "mise run lint",
        source: "mise",
        description: "Check formatting and lints",
    },
    SampleTask {
        command: "just build",
        source: "just",
        description: "Build a release binary",
    },
    SampleTask {
        command: "npm run dev",
        source: "npm",
        description: "Start the web dev server",
    },
];

/// Canned output shown after a staged task "runs".
pub const SAMPLE_FAILURE: &str = "\
running 12 tests
test cart::adds_items ... ok
test cart::applies_discount ... FAILED
error[E0308]: mismatched types
  --> src/cart.rs:42:7
   = note: introduced in 3f2a9c1
   = help: see https://doc.rust-lang.org/error_codes/E0308.html
test result: FAILED. 11 passed; 1 failed
";

/// Exit status of the canned failure.
pub const SAMPLE_FAILURE_EXIT: i32 = 101;

/// A sample history entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleHistory {
    /// Command line.
    pub command: &'static str,
    /// Exit status.
    pub exit: i32,
    /// Relative age label.
    pub age: &'static str,
}

impl SampleHistory {
    /// Whether the command failed.
    #[must_use]
    pub const fn failed(&self) -> bool {
        self.exit != 0
    }
}

/// Sample history shown in the simulated search, newest first.
pub const SAMPLE_HISTORY: &[SampleHistory] = &[
    SampleHistory {
        command: "mise run test",
        exit: SAMPLE_FAILURE_EXIT,
        age: "1m",
    },
    SampleHistory {
        command: "git status",
        exit: 0,
        age: "4m",
    },
    SampleHistory {
        command: "docker compose up -d db",
        exit: 1,
        age: "18m",
    },
    SampleHistory {
        command: "cargo build --release",
        exit: 0,
        age: "1h",
    },
    SampleHistory {
        command: "ssh deploy@staging uptime",
        exit: 255,
        age: "2h",
    },
    SampleHistory {
        command: "git pull --rebase",
        exit: 0,
        age: "3h",
    },
];

/// Whether a notice praises progress or nudges toward the right key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoticeKind {
    /// The step was completed.
    Success,
    /// A different key was pressed; the text says which one to try.
    Hint,
}

/// Feedback for the last key press.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Notice {
    /// Tone.
    pub kind: NoticeKind,
    /// Message.
    pub text: String,
}

/// What the host should do after a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TourOutcome {
    /// Redraw and keep reading keys.
    Continue,
    /// Leave the tour.
    Exit {
        /// `true` when the summary was reached, `false` when quit early.
        finished: bool,
    },
}

/// The tour's whole state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tour {
    stage: Stage,
    editor: String,
    tokens: Vec<OutputToken>,
    chosen_task: usize,
    chosen_token: usize,
    chosen_history: usize,
    selected: usize,
    query: String,
    prompt: String,
    info_visible: bool,
    practiced: [bool; 4],
    notice: Option<Notice>,
}

impl Tour {
    /// Starts the tour on the welcome screen.
    ///
    /// `editor` is the resolved canonical editor name used to build the editor
    /// command in the failure lesson. Passing an empty or unsupported value
    /// disables file-open preparation and shows a hint instead of inventing a
    /// missing editor.
    #[must_use]
    pub fn new(editor: &str) -> Self {
        let editor = canonical_editor_name(editor).unwrap_or_default();
        let tokens = sample_tokens();
        let chosen_token = tokens
            .iter()
            .position(|token| token.kind == OutputTokenKind::Location)
            .unwrap_or_default();
        Self {
            stage: Stage::Welcome,
            editor: editor.to_owned(),
            tokens,
            chosen_task: 0,
            chosen_token,
            chosen_history: 0,
            selected: 0,
            query: String::new(),
            prompt: String::new(),
            info_visible: false,
            practiced: [false; 4],
            notice: None,
        }
    }

    /// Current step.
    #[must_use]
    pub const fn stage(&self) -> Stage {
        self.stage
    }

    /// One-based step number and step count, for a progress indicator.
    #[must_use]
    pub fn progress(&self) -> (usize, usize) {
        (self.stage.position().saturating_add(1), Stage::ALL.len())
    }

    /// Simulated prompt buffer.
    #[must_use]
    pub fn prompt(&self) -> &str {
        &self.prompt
    }

    /// Command whose canned output is on screen, if any.
    #[must_use]
    pub fn ran(&self) -> Option<&'static str> {
        matches!(self.stage, Stage::OpenOutput | Stage::PrepareEdit).then(|| self.task().command)
    }

    /// Highlighted row in the open picker.
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// History search text.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Whether the simulated info panel is visible.
    #[must_use]
    pub const fn info_visible(&self) -> bool {
        self.info_visible
    }

    /// Feedback for the last key, if any.
    #[must_use]
    pub const fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// Tokens offered by the simulated output picker.
    #[must_use]
    pub fn tokens(&self) -> &[OutputToken] {
        &self.tokens
    }

    /// Whether a supported editor was resolved for `Ctrl-E` file actions.
    #[must_use]
    pub const fn has_editor(&self) -> bool {
        !self.editor.is_empty()
    }

    /// Editor command `Ctrl-E` prepares for `token`, if it supports one.
    #[must_use]
    pub fn token_command(&self, token: &OutputToken) -> Option<String> {
        action_command(token, &self.editor)
    }

    /// Matching task indices, using the live picker's fuzzy matcher.
    #[must_use]
    pub fn task_matches(&self) -> Vec<usize> {
        let mut matcher = crate::overlay::matcher::OverlayMatcher::new(&self.query);
        let mut scored: Vec<_> = SAMPLE_TASKS
            .iter()
            .enumerate()
            .filter_map(|(index, task)| {
                let text = format!("{} {}", task.command, task.description);
                matcher
                    .score_text(&text)
                    .map(|score| (std::cmp::Reverse(score), index))
            })
            .collect();
        scored.sort_unstable();
        scored.into_iter().map(|(_, index)| index).collect()
    }

    /// History rows matching the current query, as indexes into [`SAMPLE_HISTORY`].
    #[must_use]
    pub fn history_matches(&self) -> Vec<usize> {
        filter_history(&self.query)
    }

    /// Whether the query contains the `@failed` filter.
    #[must_use]
    pub fn failed_filter_active(&self) -> bool {
        has_failed_filter(&self.query)
    }

    /// Lessons completed by pressing their keys rather than skipping.
    #[must_use]
    pub fn practiced(&self) -> Vec<Lesson> {
        Lesson::ALL
            .into_iter()
            .filter(|lesson| self.practiced.get(lesson.index()).copied().unwrap_or(false))
            .collect()
    }

    /// Text pasted while a field has focus is typed into it.
    pub fn handle_paste(&mut self, text: &str) {
        if self.stage.takes_text() {
            for ch in text.chars().filter(|ch| !ch.is_control()) {
                self.push_query(ch);
            }
            self.after_query_change();
        }
    }

    /// Applies one key press.
    pub fn handle_key(&mut self, key: Key) -> TourOutcome {
        let text_field = self.stage.takes_text();
        let mods = key.modifiers;
        let plain = mods == Modifiers::NONE || mods == Modifiers::SHIFT;
        match key.code {
            KeyCode::Char('c') if mods == Modifiers::CTRL => {
                return TourOutcome::Exit { finished: false };
            }
            KeyCode::Char('q' | 'Q') if plain && !text_field => {
                return TourOutcome::Exit {
                    finished: self.stage == Stage::Finish,
                };
            }
            KeyCode::F(5) => {
                self.restart();
                return TourOutcome::Continue;
            }
            KeyCode::PageDown => {
                self.skip();
                return TourOutcome::Continue;
            }
            KeyCode::PageUp => {
                self.back();
                return TourOutcome::Continue;
            }
            KeyCode::Right if mods == Modifiers::NONE && !text_field => {
                self.skip();
                return TourOutcome::Continue;
            }
            KeyCode::Left if mods == Modifiers::NONE && !text_field => {
                self.back();
                return TourOutcome::Continue;
            }
            _ => {}
        }
        self.notice = None;
        self.step(key)
    }

    /// Per-stage handling once the global keys are ruled out.
    fn step(&mut self, key: Key) -> TourOutcome {
        match self.stage {
            Stage::Welcome => self.on_welcome(key),
            Stage::OpenTasks => self.on_open(key, is_tasks_key),
            Stage::StageTask | Stage::FilterFailed => self.on_filter(key),
            Stage::ReviewTask => self.on_review_task(key),
            Stage::OpenOutput => self.on_open(key, is_output_key),
            Stage::PrepareEdit => self.on_prepare_edit(key),
            Stage::ReviewEdit => self.on_review(
                key,
                "In a real session Enter opens the file at the failing line.",
            ),
            Stage::OpenHistory => self.on_open(key, is_history_key),
            Stage::ReviewHistory => self.on_review(
                key,
                "In a real session Enter runs it again. Edit it first if you like.",
            ),
            Stage::ShowInfo => self.on_show_info(key),
            Stage::ReadInfo => self.on_read_info(key),
            Stage::Finish => self.on_finish(key),
        }
    }

    fn on_welcome(&mut self, key: Key) -> TourOutcome {
        match key.code {
            KeyCode::Enter => self.advance(),
            KeyCode::Escape => return TourOutcome::Exit { finished: false },
            _ => self.hint("Press Enter to start, or q to leave.".to_owned()),
        }
        TourOutcome::Continue
    }

    fn on_open(&mut self, key: Key, wanted: fn(Key) -> bool) -> TourOutcome {
        if wanted(key) {
            self.advance();
        } else {
            self.wrong_key(key);
        }
        TourOutcome::Continue
    }

    fn accept_task(&mut self) {
        let Some(&task) = self.task_matches().get(self.selected) else {
            self.hint("No matching task. Press Ctrl-U to clear the filter.".into());
            return;
        };
        self.chosen_task = task;
        self.mark(Lesson::Tasks);
        let command = self.task().command;
        self.advance();
        self.success(format!(
            "Staged `{command}` at the prompt. Nothing has run yet."
        ));
    }

    fn on_review_task(&mut self, key: Key) -> TourOutcome {
        if key.code == KeyCode::Enter {
            self.advance();
            self.success(format!(
                "Simulated run: `{}` failed with exit {SAMPLE_FAILURE_EXIT}.",
                self.task().command
            ));
        } else {
            self.hint("Press Enter to simulate running the staged command.".to_owned());
        }
        TourOutcome::Continue
    }

    fn on_prepare_edit(&mut self, key: Key) -> TourOutcome {
        match (key.code, key.modifiers) {
            (KeyCode::Char('e'), Modifiers::CTRL) => {
                let Some(token) = self.tokens.get(self.selected) else {
                    return TourOutcome::Continue;
                };
                if self.token_command(token).is_some() {
                    self.chosen_token = self.selected;
                    self.mark(Lesson::Failure);
                    self.advance();
                    self.success("Ctrl-E prepared the command. Nothing has run yet.".to_owned());
                } else if !self.has_editor()
                    && matches!(
                        token.kind,
                        OutputTokenKind::Location | OutputTokenKind::Path
                    )
                {
                    self.hint(
                        "No supported editor found on PATH. Set $EDITOR or install nvim, vim, nano, or hx (or pick the commit ID, or press → to skip)."
                            .to_owned(),
                    );
                } else {
                    self.hint(
                        "Ctrl-E works on paths, source locations and commit IDs. Pick one of those."
                            .to_owned(),
                    );
                }
            }
            (KeyCode::Enter, _) => self.hint(
                "Enter would insert the token as text. Press Ctrl-E to prepare a command instead."
                    .to_owned(),
            ),
            (KeyCode::Tab, _) => self.hint(
                "Tab marks several tokens to insert together. Here, press Ctrl-E.".to_owned(),
            ),
            (KeyCode::Escape, _) => self.close_overlay("Alt-O or Ctrl-O"),
            _ if self.move_selection(key, self.tokens.len()) => {}
            _ => self.wrong_key(key),
        }
        TourOutcome::Continue
    }

    fn on_review(&mut self, key: Key, done: &str) -> TourOutcome {
        if key.code == KeyCode::Enter {
            let done = done.to_owned();
            self.advance();
            self.success(done);
        } else {
            self.hint("Press Enter to continue.".to_owned());
        }
        TourOutcome::Continue
    }

    fn on_filter(&mut self, key: Key) -> TourOutcome {
        let mods = key.modifiers;
        match key.code {
            KeyCode::Enter if self.stage == Stage::StageTask => self.accept_task(),
            KeyCode::Enter => self.accept_history(),
            KeyCode::Escape if self.stage == Stage::StageTask => self.close_overlay("Alt-T or F3"),
            KeyCode::Escape => self.close_overlay("Ctrl-R"),
            KeyCode::Backspace => {
                self.query.pop();
                self.after_query_change();
            }
            KeyCode::Char('u') if mods == Modifiers::CTRL => {
                self.query.clear();
                self.after_query_change();
            }
            KeyCode::Char(ch)
                if (mods == Modifiers::NONE || mods == Modifiers::SHIFT) && !ch.is_control() =>
            {
                self.push_query(ch);
                self.after_query_change();
            }
            _ => {
                let count = if self.stage == Stage::StageTask {
                    self.task_matches().len()
                } else {
                    self.history_matches().len()
                };
                if !self.move_selection(key, count) {
                    self.wrong_key(key);
                }
            }
        }
        TourOutcome::Continue
    }

    fn accept_history(&mut self) {
        if !self.failed_filter_active() {
            self.hint(format!(
                "Type {FAILED_FILTER} first to keep only commands that failed."
            ));
            return;
        }
        let matches = self.history_matches();
        let Some(&index) = matches.get(self.selected) else {
            self.hint("No failed command matches. Backspace to widen the search.".to_owned());
            return;
        };
        self.chosen_history = index;
        self.mark(Lesson::History);
        self.advance();
        self.success("Staged the failed command at the prompt.".to_owned());
    }

    fn on_show_info(&mut self, key: Key) -> TourOutcome {
        if key.code == KeyCode::F(1) {
            self.mark(Lesson::Info);
            self.advance();
            self.success("F1 opened the info panel for `tar`.".to_owned());
        } else {
            self.wrong_key(key);
        }
        TourOutcome::Continue
    }

    fn on_read_info(&mut self, key: Key) -> TourOutcome {
        match key.code {
            KeyCode::F(1) => {
                self.info_visible = !self.info_visible;
                let state = if self.info_visible { "shown" } else { "hidden" };
                self.success(format!("Info panel {state}. F1 toggles it any time."));
            }
            KeyCode::Enter => self.advance(),
            _ => self.hint("Press F1 to toggle the panel, or Enter to finish.".to_owned()),
        }
        TourOutcome::Continue
    }

    fn on_finish(&mut self, key: Key) -> TourOutcome {
        match key.code {
            KeyCode::Enter | KeyCode::Escape => TourOutcome::Exit { finished: true },
            KeyCode::Char('r') if key.modifiers == Modifiers::NONE => {
                self.restart();
                TourOutcome::Continue
            }
            _ => {
                self.hint("Press Enter to leave, or r to start over.".to_owned());
                TourOutcome::Continue
            }
        }
    }

    /// Moves to the next stage without requiring its key.
    fn skip(&mut self) {
        self.notice = None;
        if self.stage == Stage::Finish {
            self.hint("This is the last step. Press Enter to leave.".to_owned());
        } else {
            self.advance();
        }
    }

    /// Returns to the previous stage.
    fn back(&mut self) {
        self.notice = None;
        let position = self.stage.position();
        if let Some(previous) = position.checked_sub(1).and_then(|i| Stage::ALL.get(i)) {
            self.enter(*previous);
        } else {
            self.hint("This is the first step.".to_owned());
        }
    }

    fn restart(&mut self) {
        let editor = std::mem::take(&mut self.editor);
        *self = Self::new(&editor);
    }

    fn advance(&mut self) {
        let next = self
            .stage
            .position()
            .checked_add(1)
            .and_then(|i| Stage::ALL.get(i))
            .copied()
            .unwrap_or(Stage::Finish);
        self.enter(next);
    }

    /// Sets up `stage` from the choices made so far.
    fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.query.clear();
        self.selected = 0;
        self.info_visible = false;
        self.prompt = match stage {
            Stage::ReviewTask => self.task().command.to_owned(),
            Stage::ReviewEdit => self.edit_command(),
            Stage::ReviewHistory => self.history().command.to_owned(),
            Stage::ShowInfo | Stage::ReadInfo => INFO_DRAFT.to_owned(),
            _ => String::new(),
        };
        match stage {
            Stage::StageTask => self.selected = self.chosen_task,
            Stage::PrepareEdit => self.selected = self.chosen_token,
            Stage::ReadInfo => self.info_visible = true,
            _ => {}
        }
    }

    fn close_overlay(&mut self, reopen: &str) {
        let text =
            format!("Esc closed the picker and kept your draft. Press {reopen} to reopen it.");
        self.back();
        self.hint(text);
    }

    fn move_selection(&mut self, key: Key, len: usize) -> bool {
        let last = len.saturating_sub(1);
        let up = matches!(
            (key.code, key.modifiers),
            (KeyCode::Up, Modifiers::NONE) | (KeyCode::Char('p'), Modifiers::CTRL)
        );
        let down = matches!(
            (key.code, key.modifiers),
            (KeyCode::Down, Modifiers::NONE) | (KeyCode::Char('n'), Modifiers::CTRL)
        );
        if up {
            self.selected = self.selected.saturating_sub(1);
        } else if down {
            self.selected = self.selected.saturating_add(1).min(last);
        }
        up || down
    }

    fn push_query(&mut self, ch: char) {
        if self.query.chars().count() < MAX_QUERY_CHARS {
            self.query.push(ch);
        }
    }

    fn after_query_change(&mut self) {
        if self.stage == Stage::StageTask {
            self.selected = 0;
            return;
        }
        let count = self.history_matches().len();
        self.selected = self.selected.min(count.saturating_sub(1));
        if self.failed_filter_active() {
            self.success(format!(
                "{FAILED_FILTER} keeps only commands that failed. Press Enter to stage one."
            ));
        }
    }

    fn wrong_key(&mut self, key: Key) {
        let expected = self.stage.expected_keys();
        let text = match key_meaning(key) {
            Some((name, meaning)) => {
                format!("{name} {meaning} in zdeck. Here, press {expected}.")
            }
            None => format!("Press {expected} to continue."),
        };
        self.hint(text);
    }

    fn mark(&mut self, lesson: Lesson) {
        if let Some(slot) = self.practiced.get_mut(lesson.index()) {
            *slot = true;
        }
    }

    fn hint(&mut self, text: String) {
        self.notice = Some(Notice {
            kind: NoticeKind::Hint,
            text,
        });
    }

    fn success(&mut self, text: String) {
        self.notice = Some(Notice {
            kind: NoticeKind::Success,
            text,
        });
    }

    fn task(&self) -> SampleTask {
        SAMPLE_TASKS
            .get(self.chosen_task)
            .or_else(|| SAMPLE_TASKS.first())
            .copied()
            .unwrap_or(SampleTask {
                command: "mise run test",
                source: "mise",
                description: "",
            })
    }

    fn history(&self) -> SampleHistory {
        SAMPLE_HISTORY
            .get(self.chosen_history)
            .or_else(|| SAMPLE_HISTORY.first())
            .copied()
            .unwrap_or(SampleHistory {
                command: "mise run test",
                exit: 1,
                age: "",
            })
    }

    fn edit_command(&self) -> String {
        self.tokens
            .get(self.chosen_token)
            .and_then(|token| self.token_command(token))
            .unwrap_or_default()
    }
}

/// Summary and examples the info lesson shows for [`INFO_DRAFT`], from the
/// built-in knowledge base.
#[must_use]
pub fn info_sample() -> (&'static str, &'static str, Vec<&'static str>) {
    let name = INFO_DRAFT.trim();
    builtin::lookup(name).map_or((name, "", Vec::new()), |spec| {
        (
            spec.name,
            spec.summary,
            spec.examples
                .iter()
                .take(crate::info::MAX_EXAMPLES)
                .copied()
                .collect(),
        )
    })
}

/// Plain-text guide for hosts without an interactive terminal.
#[must_use]
pub fn plain_guide() -> String {
    let mut out = String::from(
        "zdeck tour - learn the keys that save the most time\n\n\
         Run `zdeck tour` in an interactive terminal to practice each key on sample data.\n\
         The tour never runs commands or changes files.\n\
         At the real prompt, press F4 or Alt-K to search actions by name.\n",
    );
    for lesson in Lesson::ALL {
        // Writing into a `String` cannot fail.
        let _ = write!(
            out,
            "\n{}. {} ({})\n   {}\n",
            lesson.number(),
            lesson.title(),
            lesson.keys(),
            lesson.summary()
        );
    }
    out.push_str(
        "\nTour keys: Right or PgDn skips a step, Left or PgUp goes back, F5 restarts, \
         q or Ctrl-C quits.\n",
    );
    out
}

/// Tokens the real output scanner finds in [`SAMPLE_FAILURE`].
fn sample_tokens() -> Vec<OutputToken> {
    scan_output(SAMPLE_FAILURE.as_bytes()).tokens
}

fn has_failed_filter(query: &str) -> bool {
    HistoryQuery::parse(query).exit == HistoryExit::Failure
}

/// Filters [`SAMPLE_HISTORY`] with the real `Ctrl-R` query parser: `@failed`
/// keeps failed commands, and the remaining words must all appear
/// (case-insensitively). An unfinished `@` word filters nothing yet.
fn filter_history(query: &str) -> Vec<usize> {
    let parsed = HistoryQuery::parse(query);
    let words: Vec<String> = parsed
        .text
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    SAMPLE_HISTORY
        .iter()
        .enumerate()
        .filter(|(_, entry)| match parsed.exit {
            HistoryExit::Failure => entry.failed(),
            HistoryExit::Success => !entry.failed(),
            HistoryExit::Any => true,
        })
        .filter(|(_, entry)| {
            let command = entry.command.to_lowercase();
            words.iter().all(|word| command.contains(word.as_str()))
        })
        .map(|(index, _)| index)
        .collect()
}

fn is_tasks_key(key: Key) -> bool {
    key == Key::alt('t') || key == Key::plain(KeyCode::F(3))
}

fn is_output_key(key: Key) -> bool {
    key == Key::alt('o') || key == Key::ctrl('o')
}

fn is_history_key(key: Key) -> bool {
    key == Key::ctrl('r')
}

/// Name and zdeck meaning of keys a learner is likely to try by mistake.
#[must_use]
pub const fn key_meaning(key: Key) -> Option<(&'static str, &'static str)> {
    let found = match (key.code, key.modifiers) {
        (KeyCode::Char('t'), Modifiers::ALT) | (KeyCode::F(3), Modifiers::NONE) => {
            ("That key", "opens the task picker")
        }
        (KeyCode::Char('t'), Modifiers::CTRL) => ("Ctrl-T", "opens the file picker"),
        (KeyCode::Char('o'), Modifiers::ALT | Modifiers::CTRL) => {
            ("That key", "opens the output picker")
        }
        (KeyCode::Char('r'), Modifiers::CTRL) => ("Ctrl-R", "opens history search"),
        (KeyCode::Char('e'), Modifiers::CTRL) => {
            ("Ctrl-E", "prepares a command from a picked token")
        }
        (KeyCode::Char('c'), Modifiers::ALT) => ("Alt-C", "opens the directory picker"),
        (KeyCode::F(1), Modifiers::NONE) => ("F1", "shows or hides the info panel"),
        (KeyCode::F(2), Modifiers::NONE) => ("F2", "opens the theme picker"),
        (KeyCode::Tab, Modifiers::NONE) => ("Tab", "completes the word under the cursor"),
        (KeyCode::Enter, _) => ("Enter", "runs the command at the prompt"),
        _ => return None,
    };
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTER: Key = Key::plain(KeyCode::Enter);

    fn press(tour: &mut Tour, keys: &[Key]) -> TourOutcome {
        let mut outcome = TourOutcome::Continue;
        for key in keys {
            outcome = tour.handle_key(*key);
        }
        outcome
    }

    fn type_text(tour: &mut Tour, text: &str) {
        for ch in text.chars() {
            tour.handle_key(Key::char(ch));
        }
    }

    #[test]
    fn full_walkthrough_uses_the_real_keys() {
        let mut tour = Tour::new("nvim");
        press(&mut tour, &[ENTER, Key::alt('t')]);
        assert_eq!(tour.stage(), Stage::StageTask);
        press(&mut tour, &[Key::plain(KeyCode::Down), ENTER]);
        assert_eq!(tour.stage(), Stage::ReviewTask);
        assert_eq!(tour.prompt(), "mise run lint");
        press(&mut tour, &[ENTER]);
        assert_eq!(tour.stage(), Stage::OpenOutput);
        assert_eq!(tour.ran(), Some("mise run lint"));
        press(&mut tour, &[Key::ctrl('o')]);
        assert_eq!(tour.stage(), Stage::PrepareEdit);
        let focused = &tour.tokens()[tour.selected()];
        assert_eq!(focused.kind, OutputTokenKind::Location);
        press(&mut tour, &[Key::ctrl('e')]);
        assert_eq!(tour.stage(), Stage::ReviewEdit);
        assert_eq!(tour.prompt(), "nvim +42 -- src/cart.rs");
        press(&mut tour, &[ENTER, Key::ctrl('r')]);
        assert_eq!(tour.stage(), Stage::FilterFailed);
        type_text(&mut tour, "@failed docker");
        assert_eq!(tour.history_matches(), vec![2]);
        press(&mut tour, &[ENTER]);
        assert_eq!(tour.prompt(), "docker compose up -d db");
        press(&mut tour, &[ENTER]);
        assert_eq!(tour.stage(), Stage::ShowInfo);
        assert!(!tour.info_visible());
        press(&mut tour, &[Key::plain(KeyCode::F(1))]);
        assert!(tour.info_visible());
        press(&mut tour, &[ENTER]);
        assert_eq!(tour.stage(), Stage::Finish);
        assert_eq!(tour.practiced(), Lesson::ALL.to_vec());
        assert_eq!(
            press(&mut tour, &[ENTER]),
            TourOutcome::Exit { finished: true }
        );
    }

    #[test]
    fn alternate_keys_open_the_same_pickers() {
        let mut tour = Tour::new("vim");
        press(&mut tour, &[ENTER, Key::plain(KeyCode::F(3)), ENTER, ENTER]);
        assert_eq!(tour.stage(), Stage::OpenOutput);
        press(&mut tour, &[Key::alt('o'), Key::ctrl('e')]);
        assert_eq!(tour.prompt(), "vim +42 -- src/cart.rs");
    }

    #[test]
    fn missing_editor_explains_instead_of_inventing_vim() {
        let mut tour = Tour::new("");
        assert!(!tour.has_editor());
        press(
            &mut tour,
            &[ENTER, Key::alt('t'), ENTER, ENTER, Key::ctrl('o')],
        );
        assert_eq!(tour.stage(), Stage::PrepareEdit);
        press(&mut tour, &[Key::ctrl('e')]);
        assert_eq!(tour.stage(), Stage::PrepareEdit);
        let notice = tour.notice().expect("missing editor hint");
        assert_eq!(notice.kind, NoticeKind::Hint);
        assert!(
            notice.text.contains("No supported editor"),
            "{}",
            notice.text
        );
        let commit_index = tour
            .tokens()
            .iter()
            .position(|token| token.kind == OutputTokenKind::HexId)
            .expect("sample commit");
        while tour.selected() != commit_index {
            let step = if tour.selected() < commit_index {
                KeyCode::Down
            } else {
                KeyCode::Up
            };
            press(&mut tour, &[Key::plain(step)]);
        }
        press(&mut tour, &[Key::ctrl('e')]);
        assert_eq!(tour.stage(), Stage::ReviewEdit);
        assert!(tour.prompt().starts_with("git show "), "{}", tour.prompt());
    }

    #[test]
    fn wrong_keys_explain_and_stay_put() {
        let mut tour = Tour::new("vim");
        press(&mut tour, &[ENTER, Key::ctrl('t')]);
        assert_eq!(tour.stage(), Stage::OpenTasks);
        let notice = tour.notice().expect("hint");
        assert_eq!(notice.kind, NoticeKind::Hint);
        assert!(notice.text.contains("file picker"), "{}", notice.text);
        assert!(notice.text.contains("Alt-T or F3"), "{}", notice.text);
    }

    #[test]
    fn esc_closes_a_picker_and_explains_how_to_reopen() {
        let mut tour = Tour::new("vim");
        press(
            &mut tour,
            &[ENTER, Key::alt('t'), Key::plain(KeyCode::Escape)],
        );
        assert_eq!(tour.stage(), Stage::OpenTasks);
        assert!(tour.notice().expect("hint").text.contains("Alt-T"));
    }

    #[test]
    fn ctrl_e_refuses_tokens_without_a_command() {
        let mut tour = Tour::new("vim");
        for _ in 0..5 {
            tour.handle_key(Key::plain(KeyCode::PageDown));
        }
        assert_eq!(tour.stage(), Stage::PrepareEdit);
        let url = tour
            .tokens()
            .iter()
            .position(|token| token.kind == OutputTokenKind::Url)
            .expect("sample has a URL");
        while tour.selected() < url {
            tour.handle_key(Key::plain(KeyCode::Down));
        }
        tour.handle_key(Key::ctrl('e'));
        assert_eq!(tour.stage(), Stage::PrepareEdit);
        assert_eq!(tour.notice().expect("hint").kind, NoticeKind::Hint);
    }

    #[test]
    fn history_enter_requires_the_failed_filter() {
        let mut tour = Tour::new("vim");
        while tour.stage() != Stage::FilterFailed {
            tour.handle_key(Key::plain(KeyCode::PageDown));
        }
        press(&mut tour, &[ENTER]);
        assert_eq!(tour.stage(), Stage::FilterFailed);
        type_text(&mut tour, "@fail");
        assert_eq!(tour.history_matches().len(), SAMPLE_HISTORY.len());
        type_text(&mut tour, "ed");
        assert!(tour.failed_filter_active());
        assert!(
            tour.history_matches()
                .iter()
                .all(|&i| SAMPLE_HISTORY[i].failed())
        );
        // Letters, Left and q are text here, not tour keys.
        type_text(&mut tour, " q");
        assert_eq!(tour.query(), "@failed q");
        tour.handle_key(Key::plain(KeyCode::Backspace));
        tour.handle_key(Key::plain(KeyCode::Backspace));
        press(&mut tour, &[ENTER]);
        assert_eq!(tour.stage(), Stage::ReviewHistory);
        assert_eq!(tour.prompt(), "mise run test");
    }

    #[test]
    fn task_search_filters_descriptions_and_never_accepts_an_empty_result() {
        let mut tour = Tour::new("vim");
        tour.handle_key(Key::plain(KeyCode::Enter));
        tour.handle_key(Key::alt('t'));
        assert_eq!(tour.handle_key(Key::char('q')), TourOutcome::Continue);
        tour.handle_key(Key::plain(KeyCode::Enter));
        assert_eq!(tour.stage(), Stage::StageTask);
        tour.handle_key(Key::plain(KeyCode::Backspace));
        for ch in "release".chars() {
            tour.handle_key(Key::char(ch));
        }
        tour.handle_key(Key::plain(KeyCode::Enter));
        assert_eq!(tour.prompt(), "just build");
    }

    #[test]
    fn skip_back_restart_and_quit() {
        let mut tour = Tour::new("vim");
        tour.handle_key(Key::plain(KeyCode::Left));
        assert_eq!(tour.stage(), Stage::Welcome);
        tour.handle_key(Key::plain(KeyCode::Right));
        tour.handle_key(Key::plain(KeyCode::Right));
        assert_eq!(tour.stage(), Stage::StageTask);
        tour.handle_key(Key::plain(KeyCode::PageUp));
        assert_eq!(tour.stage(), Stage::OpenTasks);
        tour.handle_key(Key::plain(KeyCode::F(5)));
        assert_eq!(tour, Tour::new("vim"));
        for _ in 0..40 {
            tour.handle_key(Key::plain(KeyCode::PageDown));
        }
        assert_eq!(tour.stage(), Stage::Finish);
        assert!(tour.practiced().is_empty(), "skipping is not practice");
        assert_eq!(
            tour.handle_key(Key::char('q')),
            TourOutcome::Exit { finished: true }
        );
        let mut early = Tour::new("vim");
        assert_eq!(
            early.handle_key(Key::ctrl('c')),
            TourOutcome::Exit { finished: false }
        );
    }

    #[test]
    fn every_stage_survives_every_key_deterministically() {
        // A small seeded walk: no key sequence panics, leaves the stage list,
        // or puts a selection outside its picker.
        let keys = [
            ENTER,
            Key::plain(KeyCode::Escape),
            Key::plain(KeyCode::Up),
            Key::plain(KeyCode::Down),
            Key::plain(KeyCode::Left),
            Key::plain(KeyCode::Right),
            Key::plain(KeyCode::PageUp),
            Key::plain(KeyCode::PageDown),
            Key::plain(KeyCode::Backspace),
            Key::plain(KeyCode::Tab),
            Key::plain(KeyCode::F(1)),
            Key::plain(KeyCode::F(3)),
            Key::alt('t'),
            Key::alt('o'),
            Key::ctrl('o'),
            Key::ctrl('e'),
            Key::ctrl('r'),
            Key::char('@'),
            Key::char('f'),
            Key::char('x'),
        ];
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        for _ in 0..64 {
            let mut tour = Tour::new("vim");
            for _ in 0..200 {
                state ^= state.wrapping_shl(13);
                state ^= state.wrapping_shr(7);
                state ^= state.wrapping_shl(17);
                let len = u64::try_from(keys.len()).unwrap();
                let index = usize::try_from(state.wrapping_rem(len)).unwrap();
                if tour.handle_key(keys[index]) != TourOutcome::Continue {
                    break;
                }
                let len = match tour.stage() {
                    Stage::StageTask => tour.task_matches().len().max(1),
                    Stage::PrepareEdit => tour.tokens().len(),
                    Stage::FilterFailed => tour.history_matches().len().max(1),
                    _ => usize::MAX,
                };
                assert!(
                    tour.selected() < len,
                    "{:?} {}",
                    tour.stage(),
                    tour.selected()
                );
            }
        }
    }

    #[test]
    fn sample_data_is_wired_to_real_engines() {
        let tour = Tour::new("vim");
        let kinds: Vec<_> = tour.tokens().iter().map(|t| t.kind).collect();
        assert!(kinds.contains(&OutputTokenKind::Location), "{kinds:?}");
        assert!(kinds.contains(&OutputTokenKind::HexId), "{kinds:?}");
        let (name, summary, examples) = info_sample();
        assert_eq!(name, "tar");
        assert!(summary.to_lowercase().contains("archive"), "{summary}");
        assert!(examples.iter().all(|example| example.starts_with("tar ")));
        let guide = plain_guide();
        for lesson in Lesson::ALL {
            assert!(guide.contains(lesson.keys()), "{guide}");
        }
    }
}
