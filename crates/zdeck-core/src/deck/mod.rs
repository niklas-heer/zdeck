//! Top-level sans-I/O `Deck` state machine orchestrating all core subsystems.
//!
//! [`Deck::handle`] is the single reducer: every stdin chunk, PTY chunk,
//! shell frame, timer, signal, and provider reply goes in as an [`Event`],
//! and every side effect comes out as an [`Effect`]. The lifecycle is
//!
//! ```text
//! Booting ─end─▶ Syncing ─ready+sync, CPR─▶ Prompt ─Enter─▶ Submitting ─start─▶ Running
//!    │              ▲                          ▲              │  │                 │
//!    │              └───────────end────────────┼──────────────┘  └─cont─▶ Prompt   │
//!    │              └──────────────────────────┴──────────────end──────────────────┘
//!    └─boot timeout─▶ Degraded (transparent passthrough forever)
//! ```

#[derive(Debug, Clone, Default)]
struct ShortcutHints {
    actions_discovered: bool,
    tasks_discovered: bool,
    output_hint: bool,
}

mod completion;
mod dirs;
mod environment;
pub use completion::quote_for_insert as completion_insert;
mod forms;
pub use forms::CommandForm;
mod lifecycle;
mod overlay;
mod plugins;
mod practice;
pub use practice::Practice;
mod prompt;
mod query;
mod recall;
mod render;
mod suggestions;
mod workspace;
pub use workspace::{InspectData, InspectKind, InspectRequest, SavedOutput};
mod xray;

use std::collections::VecDeque;

use crate::editor::Editor;
use crate::input::InputDecoder;
use crate::menu::{GhostState, MenuState};
use crate::output::OutputCapture;
use crate::overlay::OverlayState;
use crate::proto::{
    CommandInfoData, CursorContext, CursorPos, DeckConfig, Effect, Event, Generation,
    GitStatusInfo, InputEvent, Mode, PendingTrustPlugin, Seq, ShellMeta, ShellNames, Size,
    StyledLine, TerminalModes, TimerId, ViewModel,
};
use crate::recall::RecallState;
use crate::session::{ColumnTracker, LocalHistory, Session};
use crate::term::{PromptTextFilter, PtyScanner};
use crate::view;
use xray::XRayState;

/// Query the outer terminal for the cursor position.
const CURSOR_POSITION_REQUEST: &[u8] = b"\x1b[6n";
/// Enable bracketed paste on the outer terminal.
const BRACKETED_PASTE_ON: &[u8] = b"\x1b[?2004h";
/// Disable bracketed paste on the outer terminal.
const BRACKETED_PASTE_OFF: &[u8] = b"\x1b[?2004l";
/// Clear the screen and home the cursor.
const CLEAR_SCREEN: &[u8] = b"\x1b[2J\x1b[H";
/// Marks a command output that did not end in a newline, then moves to a fresh line.
const PARTIAL_LINE_FIX: &[u8] = b"\x1b[7m%\x1b[27m\r\n";
/// Exit code reported when `SIGTERM` stops `zdeck`.
const EXIT_SIGTERM: i32 = 143;
/// Exit code reported when `SIGHUP` stops `zdeck`.
const EXIT_SIGHUP: i32 = 129;
/// Number of history rows requested for the `Ctrl-R` overlay.
const HISTORY_SEARCH_LIMIT: usize = 200;
/// Number of directories requested for the `Alt-C` overlay.
const DIRECTORY_LIMIT: usize = 100;
/// Maximum number of paths requested for the `Ctrl-T` file walk.
const FILE_WALK_LIMIT: usize = 10_000;
/// Number of recent Zsh history lines requested once at boot.
const HISTORY_SEED_LIMIT: usize = 500;
/// `Ctrl-C` byte forwarded to Zsh while a submitted line is still pending.
const CTRL_C: u8 = 0x03;

/// Command plus subcommands that a [`CommandInfoData`] reply describes.
type InfoKey = (Option<String>, Vec<String>);

/// Complete deterministic sans-I/O state machine for `zdeck`.
#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
pub struct Deck {
    config: DeckConfig,
    size: Size,
    session: Session,
    view_cache: ViewModel,
    scanner: PtyScanner,
    prompt_filter: PromptTextFilter,
    column: ColumnTracker,
    decoder: InputDecoder,
    pending_events: VecDeque<InputEvent>,
    editor: Editor,
    menu: MenuState,
    ghost: GhostState,
    overlay: Option<OverlayState>,
    bar_before_preview: Option<crate::StatusPosition>,
    status_segments: Vec<crate::StatusSegment>,
    recall: Option<RecallState>,
    history: LocalHistory,
    recent_dirs: Vec<String>,
    runs: std::collections::VecDeque<crate::HistoryEntry>,
    completed_history: Option<crate::HistoryEntry>,
    generation: Generation,
    completion_ctx: Option<CursorContext>,
    raw_candidates: completion::CandidateBatch,
    carapace_info: Option<(InfoKey, CommandInfoData)>,
    knowledge_info: Option<(InfoKey, CommandInfoData)>,
    /// Command info learned from the command's own `--help`.
    discovery_info: Option<(InfoKey, CommandInfoData)>,
    info_query: Option<(Generation, InfoKey)>,
    show_info: bool,
    last_meta: ShellMeta,
    names: ShellNames,
    /// Sources of `names.commands` and the unknown-command lookup memo.
    commands: environment::CommandSources,
    /// One-key confirmation such as "Copied to the terminal clipboard",
    /// cleared by the next prompt key.
    prompt_notice: Option<&'static str>,
    /// Directories for `Alt-Left` and `Alt-Right`.
    dirs: dirs::DirHistory,
    /// The last "did you mean" answer. Cleared whenever `names` or the
    /// history changes, since history breaks ties between names.
    typo_cache: std::cell::RefCell<Option<TypoCache>>,
    git: Option<GitStatusInfo>,
    last_exit: i32,
    last_duration_ms: Option<u64>,
    pending_inserts: Vec<StyledLine>,
    viewport_height: Option<u16>,
    cursor_anchor: Option<CursorPos>,
    last_end_seq: Option<Seq>,
    osc7_sent: Option<(Seq, String)>,
    git_queried: Option<(Seq, String)>,
    git_generation: Generation,
    last_zsh_complete_gen: Option<Generation>,
    /// External completion query deferred while a `Names` update is in flight.
    deferred_completion: Option<(Generation, bool)>,
    /// Whether the current completion word is a system package name.
    package_query_active: bool,
    /// Whether the package catalog has yet to answer for the current word.
    package_query_pending: bool,
    /// Whether the catalog matched more packages than the menu holds.
    package_results_truncated: bool,
    /// Generation for which a package catalog query was last dispatched.
    last_package_query_gen: Option<Generation>,
    overlay_empty_hint: Option<String>,
    /// Raw output of the last foreground command, for the `Alt-O` picker.
    output: OutputCapture,
    workspace: workspace::Workspace,
    hints: ShortcutHints,
    /// A background probe may finish after another directory change.
    task_manifest_cwd: Option<String>,
    /// Repository plugins awaiting review via `Alt-P` (never auto-opened).
    pending_trust: Vec<PendingTrustPlugin>,
    /// Sanitized plugin reload or discovery notices from the host.
    plugin_notices: Vec<String>,
    /// Working directory of the last [`Effect::SyncPlugins`].
    plugins_synced_cwd: Option<String>,
    /// Advisory X-Ray risk diagnostics and live glob/variable previews.
    xray: XRayState,
}

/// A cached "did you mean" answer for one mistyped command word.
#[derive(Debug, Clone)]
struct TypoCache {
    word: String,
    suggestion: Option<String>,
}

impl Deck {
    /// Creates a new `Deck` instance starting in [`Mode::Booting`].
    #[must_use]
    pub fn new(config: DeckConfig, size: Size) -> Self {
        let session = Session::new();
        let view_cache = view::empty_view(session.mode(), size, &config);
        let scanner = PtyScanner::new(config.session_nonce.clone());
        let show_info = config.show_info_panel;
        let output = OutputCapture::new(config.output_capture_bytes);
        Self {
            config,
            size,
            session,
            view_cache,
            scanner,
            prompt_filter: PromptTextFilter::new(),
            column: ColumnTracker::new(),
            decoder: InputDecoder::new(),
            pending_events: VecDeque::new(),
            editor: Editor::new(),
            menu: MenuState::new(),
            ghost: GhostState::new(),
            overlay: None,
            bar_before_preview: None,
            status_segments: Vec::new(),
            recall: None,
            history: LocalHistory::new(),
            recent_dirs: Vec::new(),
            runs: std::collections::VecDeque::new(),
            completed_history: None,
            generation: Generation::default(),
            completion_ctx: None,
            raw_candidates: completion::CandidateBatch::new(),
            carapace_info: None,
            knowledge_info: None,
            discovery_info: None,
            info_query: None,
            show_info,
            last_meta: ShellMeta::default(),
            names: ShellNames::default(),
            commands: environment::CommandSources::default(),
            typo_cache: std::cell::RefCell::new(None),
            prompt_notice: None,
            dirs: dirs::DirHistory::default(),
            git: None,
            last_exit: 0,
            last_duration_ms: None,
            pending_inserts: Vec::new(),
            viewport_height: None,
            cursor_anchor: None,
            last_end_seq: None,
            osc7_sent: None,
            git_queried: None,
            git_generation: Generation::default(),
            last_zsh_complete_gen: None,
            deferred_completion: None,
            package_query_active: false,
            package_query_pending: false,
            package_results_truncated: false,
            last_package_query_gen: None,
            overlay_empty_hint: None,
            output,
            hints: ShortcutHints::default(),
            workspace: workspace::Workspace::default(),
            task_manifest_cwd: None,
            pending_trust: Vec::new(),
            plugin_notices: Vec::new(),
            plugins_synced_cwd: None,
            xray: XRayState::default(),
        }
    }

    /// Arms the boot timer. Calling it is optional: the first event arms it lazily.
    pub fn start(&mut self, effects: &mut Vec<Effect>) {
        if self.session.boot_timer_started || self.session.mode() != Mode::Booting {
            return;
        }
        self.session.boot_timer_started = true;
        self.session.boot_timer_armed = true;
        effects.push(Effect::SetTimer {
            id: TimerId::BOOT_TIMEOUT,
            after: self.config.boot_timeout,
        });
    }

    /// Returns the current session lifecycle mode.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.session.mode()
    }

    /// Returns the current outer terminal size.
    #[must_use]
    pub const fn size(&self) -> Size {
        self.size
    }

    /// Returns the active deck configuration.
    #[must_use]
    pub const fn config(&self) -> &DeckConfig {
        &self.config
    }

    /// Returns the outer cursor position where the current prompt opened, if known.
    #[must_use]
    pub const fn cursor_anchor(&self) -> Option<CursorPos> {
        self.cursor_anchor
    }

    /// Returns the editor buffer text.
    #[must_use]
    pub fn editor_text(&self) -> &str {
        self.editor.text()
    }

    /// Returns the editor cursor byte offset.
    #[must_use]
    pub const fn editor_cursor(&self) -> usize {
        self.editor.cursor()
    }

    /// Returns the current typing generation.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.generation
    }

    /// Returns the most recent shell state report.
    #[must_use]
    pub const fn last_meta(&self) -> &ShellMeta {
        &self.last_meta
    }

    /// Returns the outer terminal modes tracked from PTY output.
    #[must_use]
    pub const fn terminal_modes(&self) -> TerminalModes {
        self.scanner.modes()
    }

    /// Returns whether the completion menu is open.
    #[must_use]
    pub const fn is_menu_open(&self) -> bool {
        self.menu.is_open()
    }

    /// Returns the completion menu state.
    #[must_use]
    pub const fn menu(&self) -> &MenuState {
        &self.menu
    }

    /// Returns the open overlay, if any.
    #[must_use]
    pub const fn overlay(&self) -> Option<&OverlayState> {
        self.overlay.as_ref()
    }

    /// Returns the captured output of the last foreground command.
    #[must_use]
    pub const fn output_capture(&self) -> &OutputCapture {
        &self.output
    }

    /// Returns the open Up-key recall list, if any.
    #[must_use]
    pub const fn recall(&self) -> Option<&RecallState> {
        self.recall.as_ref()
    }

    /// Returns the current ghost suggestion, if any.
    #[must_use]
    pub fn ghost(&self) -> Option<&str> {
        self.ghost.suggestion()
    }

    /// Returns the last submitted command line.
    #[must_use]
    pub fn submitted_text(&self) -> &str {
        &self.session.submitted_text
    }

    /// Restore an explicit session draft on the first prompt, without submitting.
    pub fn restore_draft(&mut self, text: &str) {
        self.session.restore_draft = Some(text.to_owned());
    }

    /// Restores completed runs for explicit history and directory searches.
    /// These never become automatic suggestions or shell history entries.
    pub fn restore_history(&mut self, runs: Vec<crate::HistoryEntry>) {
        for entry in runs {
            if let Some(cwd) = &entry.cwd {
                self.note_directory(cwd);
            }
            self.remember_run(entry);
        }
    }

    fn remember_run(&mut self, entry: crate::HistoryEntry) {
        if self.runs.len() >= crate::session::MAX_LOCAL_HISTORY {
            self.runs.pop_front();
        }
        self.runs.push_back(entry);
    }

    /// Returns a newly completed submission once, for optional host storage.
    pub const fn take_completed_history(&mut self) -> Option<crate::HistoryEntry> {
        self.completed_history.take()
    }

    /// Returns the local session history, oldest first.
    #[must_use]
    pub fn history(&self) -> &[String] {
        self.history.entries()
    }

    /// Returns the duration of the last finished command in milliseconds.
    #[must_use]
    pub const fn last_duration_ms(&self) -> Option<u64> {
        self.last_duration_ms
    }

    /// Returns the last names report from the shell.
    #[must_use]
    pub const fn names(&self) -> &ShellNames {
        &self.names
    }

    /// Returns the `names_stamp` of the last `Names` frame received, if any.
    #[must_use]
    pub const fn names_stamp_received(&self) -> Option<u64> {
        self.session.names_stamp_received
    }

    /// Whether a `Names` update for the current prompt's `names_stamp` has been
    /// requested (or seen in `State`) but not yet received.
    #[must_use]
    pub const fn names_pending(&self) -> bool {
        matches!(self.session.names_stamp_received, Some(received) if received != self.last_meta.names_stamp)
            || (self.session.names_stamp_received.is_none()
                && self.session.names_stamp_requested.is_some())
    }

    /// Returns the current inline viewport height while it is open.
    #[must_use]
    pub const fn viewport_height(&self) -> Option<u16> {
        self.viewport_height
    }

    /// Returns repository plugins awaiting review via `Alt-P`.
    #[must_use]
    pub fn pending_trust(&self) -> &[PendingTrustPlugin] {
        &self.pending_trust
    }

    /// Returns the current render-ready [`ViewModel`] snapshot.
    #[must_use]
    pub const fn view(&self) -> &ViewModel {
        &self.view_cache
    }

    /// Processes an external event and appends resulting side effects to `effects`.
    pub fn handle(&mut self, event: Event, effects: &mut Vec<Effect>) {
        if self.session.mode() == Mode::Exited {
            return;
        }
        if matches!(event, Event::Stdin(_) | Event::Pty(_) | Event::Resize(_)) {
            self.start(effects);
        }
        match event {
            Event::Stdin(bytes) => self.on_stdin(&bytes, effects),
            Event::Pty(bytes) => self.on_pty(&bytes, effects),
            Event::Shell(frame) => self.on_shell(frame, effects),
            Event::Resize(size) => self.on_resize(size, effects),
            Event::Query(reply) => self.on_query(reply, effects),
            Event::Timer(id) => self.on_timer(id, effects),
            Event::Signal(signal) => self.on_signal(signal, effects),
            Event::PtyClosed { exit_code } => self.on_pty_closed(exit_code, effects),
            Event::Plugins(status) => self.on_plugins(status, effects),
            Event::OutputEditor(editor) => self.on_output_editor(editor, effects),
            Event::ExternalCommands(commands) => self.on_external_commands(commands, effects),
        }
        if self.session.mode() == Mode::Prompt {
            self.drain_pending(effects);
        }
        self.refresh_view();
    }
}
