//! Interactive overlay state for the drawer pickers.
//!
//! The pickers are Atuin history (`Ctrl-R`), directory jump (`Alt-C`, built-in recent
//! directories merged with optional Zoxide entries), the fuzzy
//! file picker (`Ctrl-T`), the live-preview theme picker (`F2`), and the last-output
//! token picker (`Alt-O` / `Ctrl-O`).
//!
//! Provider entries are stored exactly as received. Every query edit re-ranks them with the
//! shared fuzzy [`matcher`] so the list reacts before any asynchronous provider reply.
//! Selection and the scroll window are expressed in visible-row indices, so navigation
//! never touches the raw entries.
//!
//! Once the user moves the selection, it follows the selected row by identity (command,
//! path, or theme name) when late provider replies or streamed file batches re-rank the
//! list. Until then the selection stays pinned to the best match at the top.

pub mod directories;
mod file_index;
mod filter;
mod history_query;
pub mod matcher;
mod shell;
mod view;

use std::cmp::Ordering;
use std::collections::BTreeSet;

use crate::output::quote_literal_word;
use crate::proto::{
    ByteSpan, DirectoryEntry, FileEntry, Generation, HistoryEntry, HistoryExit, OutputToken,
    OverlayKind, PendingTrustPlugin, ProjectTask, TrustDecision,
};
use matcher::OverlayMatcher;

pub use history_query::{
    Admission, HISTORY_FILTERS, HistoryPlace, HistoryQuery, filters_starting_with,
};
pub(crate) use shell::cd_command;
pub use shell::{FileSeed, file_seed, quote_for_insert, quote_word};

use crate::WorkspacePage;

/// Only navigation and display actions belong here. Selecting a shortcut
/// must never submit a line or replace a draft.
const ACTIONS: &[(&str, &str, &str, crate::Action)] = &[
    (
        "Find project tasks",
        "F3 / Alt-T",
        "run build scripts make mise just",
        crate::Action::OpenTasksOverlay,
    ),
    (
        "Search command history",
        "Ctrl-R",
        "recall previous",
        crate::Action::OpenHistoryOverlay,
    ),
    (
        "Find failed commands",
        "Ctrl-R @failed",
        "retry errors history",
        crate::Action::OpenFailedHistory,
    ),
    (
        "Jump to a directory",
        "Alt-C",
        "cd recent folders paths",
        crate::Action::OpenDirectoryOverlay,
    ),
    (
        "Search files",
        "Ctrl-T",
        "find insert paths",
        crate::Action::OpenFilesOverlay,
    ),
    (
        "Reuse output or edit a location",
        "Ctrl-O / Alt-O",
        "error editor line git",
        crate::Action::OpenOutputOverlay,
    ),
    (
        "Change theme or status bar",
        "F2",
        "settings appearance colors prompt",
        crate::Action::OpenThemeOverlay,
    ),
    (
        "Edit command examples",
        "Alt-X",
        "fill arguments placeholders",
        crate::Action::OpenExamples,
    ),
    (
        "Toggle command help and examples",
        "F1",
        "info panel flags",
        crate::Action::ToggleInfoPanel,
    ),
    (
        "Suggest next commands",
        "This session",
        "help fix typo recovery workflow suggest here",
        crate::Action::OpenSuggestions,
    ),
    (
        "Review repository plugins",
        "Alt-P",
        "trust morrow",
        crate::Action::OpenTrustOverlay,
    ),
    (
        "Project overview",
        "Tasks and tools",
        "overview readme setup repository",
        crate::Action::Workspace(WorkspacePage::Project),
    ),
    (
        "Ask local AI",
        "Offline",
        "assistant explain troubleshoot natural language",
        crate::Action::Workspace(WorkspacePage::Ask),
    ),
    (
        "Search past output",
        "Alt-H",
        "runs logs pin archive",
        crate::Action::Workspace(WorkspacePage::Runs),
    ),
    (
        "Compare two runs",
        "Line changes",
        "diff output tests",
        crate::Action::Workspace(WorkspacePage::Compare),
    ),
    (
        "Problems from last failure",
        "Locations",
        "diagnostics errors compiler",
        crate::Action::Workspace(WorkspacePage::Problems),
    ),
    (
        "Retry last failure",
        "Alt-R",
        "rerun build",
        crate::Action::Workspace(WorkspacePage::Retry),
    ),
    (
        "Git changes and branches",
        "Preview",
        "diff branch status stage unstage switch checkout",
        crate::Action::Workspace(WorkspacePage::Git),
    ),
    (
        "Browse extensions",
        "Offline",
        "registry bundles plugins install morrow",
        crate::Action::Workspace(WorkspacePage::Extensions),
    ),
    (
        "Background jobs",
        "Logs",
        "processes output stop running",
        crate::Action::Workspace(WorkspacePage::Jobs),
    ),
    (
        "Saved workflows and sessions",
        "Edit",
        "resume templates parameters",
        crate::Action::Workspace(WorkspacePage::Workflows),
    ),
    (
        "Saved output",
        "On disk",
        "snapshots",
        crate::Action::Workspace(WorkspacePage::Saved),
    ),
    (
        "Toggle focus mode",
        "Distraction free",
        "quiet minimal",
        crate::Action::ToggleFocus,
    ),
];

/// Result of accepting the highlighted overlay row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayAccept {
    /// Follow a built-in shortcut, optionally starting a filtered search.
    Navigate(crate::Action),
    /// Replace the editor buffer with this text without submitting it.
    ReplaceBuffer(String),
    /// Submit this command line to the persistent Zsh session.
    SubmitCommand(String),
    /// Insert this shell-quoted text at the editor cursor without submitting it.
    InsertAtCursor(String),
    /// Replace `span` of the editor buffer (the seed word) with this shell-quoted text.
    ReplaceSpan {
        /// Byte span of the editor buffer to replace.
        span: ByteSpan,
        /// Replacement text, already shell-quoted.
        text: String,
    },
    /// Apply and persist the named theme.
    CommitTheme(String),
    /// Apply a trust decision to a pending repository plugin (never submits).
    ResolveTrust {
        /// Pending plugin identifier.
        id: String,
        /// Chosen decision.
        decision: TrustDecision,
    },
}

/// Choices offered for each pending repository plugin, safest first so the
/// default selection is always `Deny`.
pub const TRUST_CHOICES: [TrustDecision; 3] = [
    TrustDecision::Deny,
    TrustDecision::AllowSession,
    TrustDecision::AllowAlways,
];

/// One selectable decision row of the `Trust` overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustRow {
    /// Pending plugin identifier.
    pub id: String,
    /// Decision applied when this row is accepted.
    pub decision: TrustDecision,
    /// Decision label and plugin path.
    pub primary: String,
    /// Short hash, commands, capabilities, and declared reads.
    pub details: String,
}

/// Search command, description, and workspace label without rebuilding strings
/// on every keystroke.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TaskRow {
    task: ProjectTask,
    /// Single-line workspace label when the task belongs to a workspace member.
    workspace: Option<String>,
    /// Single-line command displayed in the picker (with a safe generated
    /// subshell prefix stripped for workspace rows only).
    display_command: String,
    /// Single-line non-blank description, when present.
    description: Option<String>,
    /// Exact text searched by the fuzzy matcher and indexed by `match_indices`.
    searchable: String,
}

impl From<ProjectTask> for TaskRow {
    fn from(task: ProjectTask) -> Self {
        let workspace = task
            .workspace
            .as_deref()
            .map(view::single_line)
            .filter(|text| !text.trim().is_empty());
        let display_source = workspace
            .as_deref()
            .and_then(|_| strip_workspace_subshell(&task.command))
            .unwrap_or(&task.command);
        let display_command = view::single_line(display_source);
        let description = task
            .description
            .as_deref()
            .map(view::single_line)
            .filter(|text| !text.trim().is_empty());
        let mut searchable = display_command.clone();
        if let Some(description) = &description {
            searchable.push(' ');
            searchable.push_str(description);
        }
        if let Some(workspace) = &workspace {
            searchable.push(' ');
            searchable.push_str(workspace);
        }
        Self {
            task,
            workspace,
            display_command,
            description,
            searchable,
        }
    }
}

/// Strips the generated `(builtin cd -- <path> && <cmd>)` subshell wrapper used for
/// workspace tasks, returning `<cmd>` only when the wrapper matches that exact
/// single-path form and `<cmd>` leaves the outer subshell intact.
fn strip_workspace_subshell(command: &str) -> Option<&str> {
    let rest = command.strip_prefix("(builtin cd -- ")?.strip_suffix(')')?;
    let after_path = strip_cd_path(rest)?;
    let inner = after_path.strip_prefix(" && ")?;
    if inner.trim().is_empty() || !has_balanced_subshell_body(inner) {
        return None;
    }
    Some(inner)
}

/// Consumes one plain or single-quoted path word at the start of `rest`.
fn strip_cd_path(rest: &str) -> Option<&str> {
    if let Some(mut quoted) = rest.strip_prefix('\'') {
        let mut non_empty = false;
        loop {
            if let Some(next) = quoted.strip_prefix("'\\''") {
                non_empty = true;
                quoted = next;
            } else if let Some(after) = quoted.strip_prefix('\'') {
                return non_empty.then_some(after);
            } else {
                let mut chars = quoted.chars();
                chars.next()?;
                non_empty = true;
                quoted = chars.as_str();
            }
        }
    }
    let (word, _) = rest.split_once(' ')?;
    if word.is_empty() || !word.chars().all(is_plain_cd_path_char) {
        return None;
    }
    rest.strip_prefix(word)
}

/// Characters allowed in an unquoted `cd -- <path>` word generated by the provider.
const fn is_plain_cd_path_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | '+' | ',' | ':' | '@' | '%')
}

/// Returns `true` when `inner` never closes the enclosing `(` early and leaves
/// no quote or nested subshell open.
fn has_balanced_subshell_body(inner: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut paren_depth: usize = 0;

    for ch in inner.chars() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if in_double {
            if ch == '"' {
                in_double = false;
            }
            continue;
        }
        match ch {
            '\'' => in_single = true,
            '"' => in_double = true,
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => {
                let Some(next) = paren_depth.checked_sub(1) else {
                    return false;
                };
                paren_depth = next;
            }
            _ => {}
        }
    }

    !in_single && !in_double && !escaped && paren_depth == 0
}

/// Pure state for an active interactive search overlay.
///
/// `selected` and `scroll_offset` index into the visible rows, not the raw entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayState {
    kind: OverlayKind,
    // Snapshot when F4 opens. Late provider replies must never move Enter.
    recommendations: Vec<(crate::Action, &'static str)>,
    pub(crate) page: Option<crate::WorkspacePage>,
    query: String,
    history: Vec<HistoryEntry>,
    history_draft_bytes: usize,
    local_records: usize,
    /// Built-in recent directories first, then provider (Zoxide) entries.
    directories: Vec<DirectoryEntry>,
    /// How many leading `directories` come from the built-in visit log.
    recent_directories: usize,
    /// Current directory, never offered as a jump target.
    directory_cwd: String,
    files: Vec<FileEntry>,
    file_index: file_index::FileIndex,
    themes: Vec<(String, String)>,
    /// Tokens from the last command's output, in source order.
    output: Vec<OutputToken>,
    tasks: Vec<TaskRow>,
    /// Selectable decision rows for pending repository plugins.
    trust: Vec<TrustRow>,
    /// Indices into the raw entry list for `kind`, best match first.
    visible: Vec<usize>,
    selected: usize,
    scroll_offset: usize,
    /// Whether the selection follows its row by identity across re-ranking.
    track_selection: bool,
    /// Status shown instead of rows when nothing matches, e.g. `"atuin not installed"`.
    empty_hint: Option<String>,
    /// Generation under which the overlay's provider query was issued.
    open_generation: Generation,
    /// Whether the provider is still streaming entries.
    loading: bool,
    /// Whether the provider stopped early at its entry limit.
    truncated: bool,
    /// Paths (`Files`) or token values (`Output`) marked for multi-select, kept
    /// across refiltering.
    marked: BTreeSet<String>,
    /// Prefix joined to every accepted file path (the seed's walk root as typed).
    path_prefix: String,
    /// Editor span replaced on accept, when the overlay was seeded from a word.
    replace_span: Option<ByteSpan>,
    /// Shell working directory that `@here` and `@below` compare against.
    history_cwd: String,
    pub(crate) history_root: Option<String>,
    /// The `History` query split into search text and `@` filters.
    history_query: HistoryQuery,
    /// History records hidden only because they lack filtered metadata.
    history_unknown: usize,
    /// Search text and filters of the last provider request, to skip
    /// re-queries when only a pending `@` word changed.
    history_sent: Option<(String, HistoryPlace, HistoryExit)>,
    /// `Actions` key column per catalog row, with user aliases appended.
    /// Empty means the built-in column.
    action_keys: Vec<String>,
}

impl OverlayState {
    /// Creates an empty overlay of the given kind.
    #[must_use]
    pub const fn new(kind: OverlayKind) -> Self {
        Self {
            kind,
            page: None,
            recommendations: Vec::new(),
            query: String::new(),
            history: Vec::new(),
            history_draft_bytes: 0,
            local_records: 0,
            directories: Vec::new(),
            recent_directories: 0,
            directory_cwd: String::new(),
            files: Vec::new(),
            file_index: file_index::FileIndex::new(),
            themes: Vec::new(),
            output: Vec::new(),
            tasks: Vec::new(),
            trust: Vec::new(),
            visible: Vec::new(),
            selected: 0,
            scroll_offset: 0,
            track_selection: false,
            empty_hint: None,
            open_generation: Generation(0),
            loading: false,
            truncated: false,
            marked: BTreeSet::new(),
            path_prefix: String::new(),
            replace_span: None,
            history_cwd: String::new(),
            history_root: None,
            history_query: HistoryQuery {
                text: String::new(),
                place: HistoryPlace::Anywhere,
                exit: HistoryExit::Any,
                longer: None,
                shorter: None,
                pending: None,
            },
            history_unknown: 0,
            history_sent: None,
            action_keys: Vec::new(),
        }
    }

    /// Records the current search text and filters as sent to the provider.
    ///
    /// Returns `false` when they equal the previous request, so the caller can
    /// keep the in-flight reply instead of re-querying.
    pub(crate) fn note_history_request(&mut self) -> bool {
        let query = &self.history_query;
        let request = (query.text.clone(), query.place, query.exit);
        if self.history_sent.as_ref() == Some(&request) {
            return false;
        }
        self.history_sent = Some(request);
        true
    }

    /// Sets the directory `@here` and `@below` compare against and re-filters.
    ///
    /// ```
    /// use zdeck_core::{HistoryEntry, OverlayKind};
    /// use zdeck_core::overlay::OverlayState;
    ///
    /// let run = |command: &str, cwd: &str, exit: i32| HistoryEntry {
    ///     command: command.into(),
    ///     cwd: Some(cwd.into()),
    ///     exit_code: Some(exit),
    ///     duration_ms: None,
    ///     age_secs: None,
    /// };
    /// let mut overlay = OverlayState::new(OverlayKind::History);
    /// overlay.set_history_cwd("/repo");
    /// overlay.set_history(vec![run("make", "/repo", 2), run("make", "/tmp", 2), run("ls", "/repo", 0)]);
    /// overlay.insert_str("@here @failed");
    /// assert_eq!(overlay.visible_count(), 1);
    /// ```
    pub fn set_history_cwd(&mut self, cwd: &str) {
        if self.history_cwd != cwd {
            cwd.clone_into(&mut self.history_cwd);
            self.history_root = None;
            self.history_sent = None;
            let anchor = self.anchor();
            self.refresh_from(anchor);
        }
    }

    pub(crate) fn set_history_root(&mut self, root: String) {
        self.history_root = Some(root);
        self.refresh_from(self.anchor());
    }

    /// Returns the `History` query split into search text and `@` filters.
    #[must_use]
    pub const fn history_query(&self) -> &HistoryQuery {
        &self.history_query
    }

    /// Returns how many history records the active filters hid only because
    /// they lack a recorded directory or exit status.
    #[must_use]
    pub const fn history_unknown(&self) -> usize {
        self.history_unknown
    }

    /// Creates a `Files` overlay awaiting the walk started under `open_generation`.
    ///
    /// With a `seed`, accepted paths are prefixed with the seed's root and replace
    /// the seed's span, and the seed's query becomes the initial filter.
    ///
    /// ```
    /// use zdeck_core::overlay::{OverlayAccept, OverlayState, file_seed};
    /// use zdeck_core::proto::{FileEntry, Generation};
    ///
    /// let seed = file_seed("vim src/ma", 10);
    /// let mut overlay = OverlayState::files(Generation(3), seed.as_ref());
    /// assert_eq!(overlay.query(), "ma");
    /// overlay.append_files(vec![FileEntry { path: "main.rs".into(), is_dir: false }], true, false);
    /// assert!(matches!(
    ///     overlay.accept(),
    ///     Some(OverlayAccept::ReplaceSpan { text, .. }) if text == "src/main.rs"
    /// ));
    /// ```
    #[must_use]
    pub fn files(open_generation: Generation, seed: Option<&FileSeed>) -> Self {
        let mut overlay = Self::new(OverlayKind::Files);
        overlay.open_generation = open_generation;
        overlay.loading = true;
        if let Some(seed) = seed {
            overlay.path_prefix.clone_from(&seed.root);
            overlay.replace_span = Some(seed.span);
            overlay.insert_str(&seed.query);
        }
        overlay
    }

    pub(crate) fn actions(
        recommendations: Vec<(crate::Action, &'static str)>,
        aliases: &crate::keymap::KeyAliases,
    ) -> Self {
        let mut overlay = Self::new(OverlayKind::Actions);
        overlay.recommendations = recommendations;
        if !aliases.is_empty() {
            overlay.action_keys = ACTIONS
                .iter()
                .map(|(_, keys, _, action)| {
                    if *action == crate::Action::OpenExamples
                        && aliases.lookup(&crate::Key::alt('x')).is_some()
                    {
                        return "Edit".into();
                    }
                    let extra = aliases.labels_for(action);
                    if extra.is_empty() {
                        (*keys).to_owned()
                    } else {
                        format!("{keys} / {}", extra.join(" / "))
                    }
                })
                .collect();
        }
        overlay.refresh();
        overlay
    }

    fn recommendation(&self, raw: usize) -> Option<(usize, &'static str)> {
        let action = &ACTIONS.get(raw)?.3;
        self.recommendations
            .iter()
            .enumerate()
            .find_map(|(rank, (candidate, why))| (candidate == action).then_some((rank, *why)))
    }

    /// Returns the effective key column of `Actions` row `raw`.
    pub(crate) fn action_keys(&self, raw: usize) -> &str {
        self.action_keys
            .get(raw)
            .map(String::as_str)
            .or_else(|| ACTIONS.get(raw).map(|(_, keys, ..)| *keys))
            .unwrap_or_default()
    }

    /// Returns whether `action` is offered by the `F4` action list.
    ///
    /// The list holds only navigation and display actions, so membership is
    /// the safety contract for user key aliases.
    #[must_use]
    pub fn is_catalog_action(action: &crate::Action) -> bool {
        ACTIONS.iter().any(|(_, _, _, listed)| listed == action)
    }

    /// Creates a `Themes` overlay listing `(name, subtitle)` pairs with `active` preselected.
    #[must_use]
    pub fn themes(themes: &[(String, String)], active: &str) -> Self {
        let mut overlay = Self::new(OverlayKind::Themes);
        overlay.themes = themes.to_vec();
        overlay.refresh();
        if let Some(position) = overlay
            .visible
            .iter()
            .position(|&raw| overlay.key(raw) == Some(active))
        {
            overlay.selected = position;
            overlay.scroll_offset = position;
            overlay.track_selection = true;
        }
        overlay
    }

    /// Creates an `Output` overlay listing `tokens` in source order.
    ///
    /// `truncated` reports that the capture or the token list was cut short;
    /// `empty_hint` explains an empty list.
    ///
    /// ```
    /// use zdeck_core::overlay::{OverlayAccept, OverlayState};
    /// use zdeck_core::proto::{OutputToken, OutputTokenKind};
    ///
    /// let token = |value: &str| OutputToken { kind: OutputTokenKind::Path, value: value.into() };
    /// let mut overlay = OverlayState::output(vec![token("b/x"), token("a b/y")], false, None);
    /// overlay.toggle_mark(10);
    /// overlay.toggle_mark(10);
    /// assert_eq!(overlay.accept(), Some(OverlayAccept::InsertAtCursor("b/x 'a b/y'".into())));
    /// ```
    #[must_use]
    pub fn output(tokens: Vec<OutputToken>, truncated: bool, empty_hint: Option<String>) -> Self {
        let mut overlay = Self::new(OverlayKind::Output);
        overlay.output = tokens;
        overlay.truncated = truncated;
        overlay.set_empty_hint(empty_hint);
        overlay.refresh();
        overlay
    }

    /// Creates a `Tasks` overlay awaiting discovery when `enabled`, or showing
    /// an enablement hint otherwise.
    ///
    /// Task searches keep the current draft intact until an explicit selection.
    #[must_use]
    pub fn tasks(enabled: bool) -> Self {
        let mut overlay = Self::new(OverlayKind::Tasks);
        overlay.loading = enabled;
        if !enabled {
            overlay.empty_hint = Some("Enable built-in plugins to search project tasks".into());
        }
        overlay
    }

    /// Replaces the project tasks and re-ranks, keeping a moved selection by command identity.
    pub fn set_tasks(&mut self, tasks: Vec<ProjectTask>, truncated: bool) {
        let anchor = self.anchor();
        self.loading = false;
        self.truncated = truncated;
        self.empty_hint = tasks
            .is_empty()
            .then(|| "No project tasks found here · try another directory".into());
        self.tasks = tasks.into_iter().map(TaskRow::from).collect();
        self.refresh_from(anchor);
    }

    pub(crate) fn wait_for_rows(&mut self) {
        self.set_tasks(Vec::new(), false);
        self.empty_hint = None;
        self.loading = true;
    }

    pub(crate) fn prepend_tasks(&mut self, extra: &[ProjectTask]) {
        // New overview rows can arrive after tasks. Keep the command the user sees.
        self.track_selection = self.selected_key().is_some();
        let tasks = extra
            .iter()
            .cloned()
            .chain(self.tasks.iter().map(|r| r.task.clone()))
            .collect();
        self.set_tasks(tasks, self.truncated);
    }

    pub(crate) fn selected_raw(&self) -> Option<usize> {
        self.visible.get(self.selected).copied()
    }

    pub(crate) fn selected_file(&self) -> Option<&str> {
        let file = self.files.get(self.selected_raw()?)?;
        (!file.is_dir).then_some(&file.path)
    }

    pub(crate) fn select_value(&mut self, key: &str) {
        if let Some(position) = self.visible.iter().position(|&i| self.key(i) == Some(key)) {
            self.selected = position;
            self.scroll_offset = position;
        }
    }

    pub(crate) fn selected_task(&self) -> Option<&ProjectTask> {
        self.tasks
            .get(*self.visible.get(self.selected)?)
            .map(|row| &row.task)
    }

    /// The output action applies only to one explicit, unmarked selection.
    pub(crate) fn selected_output(&self) -> Option<&OutputToken> {
        if self.kind != OverlayKind::Output || !self.marked.is_empty() {
            return None;
        }
        self.output.get(*self.visible.get(self.selected)?)
    }

    /// Focus the first diagnostic while preserving source order for multi-select.
    pub(crate) fn focus_location(&mut self) {
        if let Some(index) = self
            .output
            .iter()
            .position(|token| token.kind == crate::OutputTokenKind::Location)
        {
            self.selected = index;
            self.scroll_offset = index;
        }
    }

    /// Creates a `Trust` overlay offering [`TRUST_CHOICES`] for each pending
    /// plugin, with the first plugin's `Deny` row selected.
    ///
    /// ```
    /// use zdeck_core::overlay::{OverlayAccept, OverlayState};
    /// use zdeck_core::{PendingTrustPlugin, TrustDecision};
    ///
    /// let pending = PendingTrustPlugin {
    ///     id: "repo::.zdeck/plugins/a.mr::00".into(),
    ///     repo_root: "/repo".into(),
    ///     rel_path: ".zdeck/plugins/a.mr".into(),
    ///     source_sha256: "00".into(),
    ///     commands: vec!["a".into()],
    ///     capabilities: Vec::new(),
    ///     reads: Vec::new(),
    ///     permission_diff: None,
    /// };
    /// let overlay = OverlayState::trust(&[pending]);
    /// assert!(matches!(
    ///     overlay.accept(),
    ///     Some(OverlayAccept::ResolveTrust { decision: TrustDecision::Deny, .. })
    /// ));
    /// ```
    #[must_use]
    pub fn trust(pending: &[PendingTrustPlugin]) -> Self {
        let mut overlay = Self::new(OverlayKind::Trust);
        overlay.trust = pending
            .iter()
            .flat_map(|plugin| {
                let details = trust_details(plugin);
                TRUST_CHOICES.iter().map(move |&decision| TrustRow {
                    id: plugin.id.clone(),
                    decision,
                    primary: format!("{} · {}", trust_label(decision), plugin.rel_path),
                    details: details.clone(),
                })
            })
            .collect();
        overlay.refresh();
        overlay
    }

    /// Returns the `Trust` overlay's decision rows.
    #[must_use]
    pub fn trust_rows(&self) -> &[TrustRow] {
        &self.trust
    }
    /// Returns the overlay kind.
    #[must_use]
    pub const fn kind(&self) -> OverlayKind {
        self.kind
    }

    /// Returns the current search query.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Returns the index of the selected row within the visible rows.
    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// Returns the first visible row index shown in the scroll window.
    #[must_use]
    pub const fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    /// Returns the number of rows that match the current query.
    #[must_use]
    pub const fn visible_count(&self) -> usize {
        self.visible.len()
    }

    /// Returns raw indices of matching rows, best match first.
    #[must_use]
    pub fn visible_indices(&self) -> &[usize] {
        &self.visible
    }

    /// Returns the generation under which the overlay's provider query was issued.
    ///
    /// Streamed `Files` batches are matched against this value, not the live
    /// typing generation, so local filtering never orphans the walk.
    #[must_use]
    pub const fn open_generation(&self) -> Generation {
        self.open_generation
    }

    /// Returns whether the provider is still streaming entries.
    #[must_use]
    pub const fn is_loading(&self) -> bool {
        self.loading
    }

    /// Returns whether the provider stopped early at its entry limit.
    #[must_use]
    pub const fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// Stops the loading indicator, for example after a provider error.
    pub const fn finish_loading(&mut self) {
        self.loading = false;
    }

    /// Returns the paths marked for multi-select, in lexicographic order.
    #[must_use]
    pub const fn marked(&self) -> &BTreeSet<String> {
        &self.marked
    }

    /// Returns the editor span replaced on accept, when the overlay was seeded.
    #[must_use]
    pub const fn replace_span(&self) -> Option<ByteSpan> {
        self.replace_span
    }

    /// Returns the hint shown when no row matches, if one is set.
    #[must_use]
    pub fn empty_hint(&self) -> Option<&str> {
        self.empty_hint.as_deref()
    }

    /// Sets or clears the hint shown when no row matches.
    ///
    /// Use it to explain an empty list, for example a missing provider or a
    /// provider error. An empty string clears the hint.
    ///
    /// ```
    /// use zdeck_core::OverlayKind;
    /// use zdeck_core::overlay::OverlayState;
    ///
    /// let mut overlay = OverlayState::new(OverlayKind::History);
    /// overlay.set_empty_hint(Some("atuin not installed".into()));
    /// assert_eq!(overlay.to_view(5).empty_hint.as_deref(), Some("atuin not installed"));
    /// ```
    pub fn set_empty_hint(&mut self, hint: Option<String>) {
        self.empty_hint = hint.filter(|text| !text.is_empty());
    }

    /// Returns all history entries received from the provider.
    #[must_use]
    pub fn history_entries(&self) -> &[HistoryEntry] {
        &self.history
    }

    /// Returns all directory entries received from the provider.
    #[must_use]
    pub fn directory_entries(&self) -> &[DirectoryEntry] {
        &self.directories
    }

    /// Returns all file entries streamed so far.
    #[must_use]
    pub fn file_entries(&self) -> &[FileEntry] {
        &self.files
    }

    /// Returns all `(name, subtitle)` theme pairs.
    #[must_use]
    pub fn theme_entries(&self) -> &[(String, String)] {
        &self.themes
    }

    /// Returns all output tokens, in source order.
    #[must_use]
    pub fn output_tokens(&self) -> &[OutputToken] {
        &self.output
    }

    /// Returns the identity of the selected row: command, path, theme name, or token.
    #[must_use]
    pub fn selected_key(&self) -> Option<&str> {
        self.visible
            .get(self.selected)
            .and_then(|&raw| self.key(raw))
    }

    /// Returns the selected theme name, or `None` outside the `Themes` overlay.
    #[must_use]
    pub fn selected_theme(&self) -> Option<&str> {
        if self.kind == OverlayKind::Themes {
            self.selected_key()
        } else {
            None
        }
    }

    /// Appends a character to the query and refilters.
    pub fn insert_char(&mut self, ch: char) {
        self.query.push(ch);
        self.on_query_changed();
    }

    /// Appends text to the query and refilters. Empty input is a no-op.
    pub fn insert_str(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.query.push_str(s);
        self.on_query_changed();
    }

    /// Removes the last query character. Returns `false` when the query was already empty.
    pub fn backspace(&mut self) -> bool {
        if self.query.pop().is_some() {
            self.on_query_changed();
            true
        } else {
            false
        }
    }

    /// Clears the query. Returns `false` when the query was already empty.
    pub fn clear_query(&mut self) -> bool {
        if self.query.is_empty() {
            return false;
        }
        self.query.clear();
        self.on_query_changed();
        true
    }

    pub(crate) fn seed_history(&mut self, draft: &str, entries: Vec<HistoryEntry>) {
        self.history_draft_bytes = draft.len();
        self.local_records = entries.len();
        self.history = entries;
        draft.clone_into(&mut self.query);
        self.on_query_changed();
    }

    pub(crate) fn update_remote_history(&mut self, entries: Vec<HistoryEntry>) {
        let anchor = self.anchor();
        self.history.truncate(self.local_records);
        // Keep commands recorded in this session. Once Atuin answers,
        // its metadata replaces the bare shell-history fallback.
        if self.history_query.is_filtered() || !entries.is_empty() {
            self.history
                .retain(|row| row.cwd.is_some() || row.exit_code.is_some());
            self.local_records = self.history.len();
        }
        self.history.extend(entries);
        self.refresh_from(anchor);
    }

    /// Replaces the history entries and re-ranks, keeping the selection by identity.
    pub fn set_history(&mut self, entries: Vec<HistoryEntry>) {
        let anchor = self.anchor();
        self.local_records = 0;
        self.history = entries;
        self.refresh_from(anchor);
    }

    /// Replaces the provider (Zoxide) directory entries and re-ranks, keeping
    /// the selection by identity.
    ///
    /// Built-in recent directories stay first; provider entries that repeat
    /// one of them or the current directory are dropped.
    pub fn set_directories(&mut self, entries: Vec<DirectoryEntry>) {
        let anchor = self.anchor();
        let recent = self
            .directories
            .get(..self.recent_directories)
            .map(<[DirectoryEntry]>::to_vec)
            .unwrap_or_default();
        let (merged, recent_len) = directories::merge(recent, entries, &self.directory_cwd);
        self.directories = merged;
        self.recent_directories = recent_len;
        self.refresh_from(anchor);
    }

    /// Shows the built-in recent directories for the `Alt-C` overlay at once,
    /// without waiting for Zoxide, and remembers `cwd` so it is never listed.
    ///
    /// Provider entries already received are kept after the recent ones.
    ///
    /// ```
    /// use zdeck_core::overlay::OverlayState;
    /// use zdeck_core::proto::{DirectoryEntry, OverlayKind};
    ///
    /// let dir = |path: &str| DirectoryEntry { path: path.into(), score_millis: 1 };
    /// let mut overlay = OverlayState::new(OverlayKind::Directory);
    /// overlay.set_recent_directories(vec![dir("/srv/app"), dir("/here")], "/here");
    /// overlay.set_directories(vec![dir("/srv/app"), dir("/opt")]);
    /// let paths: Vec<&str> = overlay.directory_entries().iter().map(|e| e.path.as_str()).collect();
    /// assert_eq!(paths, ["/srv/app", "/opt"]);
    /// ```
    pub fn set_recent_directories(&mut self, recent: Vec<DirectoryEntry>, cwd: &str) {
        let anchor = self.anchor();
        cwd.clone_into(&mut self.directory_cwd);
        let provider = self
            .directories
            .split_off(self.recent_directories.min(self.directories.len()));
        let (merged, recent_len) = directories::merge(recent, provider, &self.directory_cwd);
        self.directories = merged;
        self.recent_directories = recent_len;
        self.refresh_from(anchor);
    }

    /// Returns whether directory entry `raw` comes from the built-in visit log.
    #[must_use]
    pub const fn is_recent_directory(&self, raw: usize) -> bool {
        raw < self.recent_directories
    }

    /// Appends one streamed batch of the file walk and re-ranks, keeping the selection.
    ///
    /// `done` stops the loading indicator; `truncated` latches once any batch reports it.
    pub fn append_files(&mut self, entries: Vec<FileEntry>, done: bool, truncated: bool) {
        let anchor = self.anchor();
        let old_len = self.files.len();
        self.files.extend(entries);
        self.loading = !done;
        self.truncated |= truncated;
        if self.kind == OverlayKind::Files {
            let query = if self.page == Some(crate::WorkspacePage::Ask) {
                ""
            } else {
                self.query.as_str()
            };
            self.file_index
                .on_files_appended(&self.files, old_len, query, &mut self.visible);
            self.apply_anchor_and_clamp(anchor);
        } else {
            self.refresh_from(anchor);
        }
    }

    /// Toggles the mark on the selected file or token and moves the selection down
    /// one row, like fzf's `Tab`. The selection stops at the last row instead of wrapping.
    ///
    /// Returns `false` outside the `Files` and `Output` overlays or when no row is selected.
    pub fn toggle_mark(&mut self, max_visible: usize) -> bool {
        if !matches!(self.kind, OverlayKind::Files | OverlayKind::Output) {
            return false;
        }
        let Some(path) = self.selected_key().map(str::to_owned) else {
            return false;
        };
        if !self.marked.remove(&path) {
            self.marked.insert(path);
        }
        self.selected = self
            .selected
            .saturating_add(1)
            .min(self.visible.len().saturating_sub(1));
        self.track_selection = true;
        self.sync_scroll(max_visible);
        true
    }

    /// Moves the selection down one row, wrapping from the last row to the first.
    ///
    /// `max_visible` is the number of rows the viewport can show.
    pub fn select_next(&mut self, max_visible: usize) {
        let len = self.visible.len();
        if len == 0 {
            return;
        }
        self.selected = self
            .selected
            .saturating_add(1)
            .checked_rem(len)
            .unwrap_or(0);
        self.track_selection = true;
        self.sync_scroll(max_visible);
    }

    /// Moves the selection up one row, wrapping from the first row to the last.
    pub fn select_prev(&mut self, max_visible: usize) {
        let len = self.visible.len();
        if len == 0 {
            return;
        }
        self.selected = self
            .selected
            .checked_sub(1)
            .unwrap_or_else(|| len.saturating_sub(1));
        self.track_selection = true;
        self.sync_scroll(max_visible);
    }

    /// Moves the selection down by one page, clamping at the last row.
    pub fn page_down(&mut self, max_visible: usize) {
        let len = self.visible.len();
        if len == 0 {
            return;
        }
        let step = max_visible.max(1);
        self.selected = self
            .selected
            .saturating_add(step)
            .min(len.saturating_sub(1));
        self.track_selection = true;
        self.sync_scroll(max_visible);
    }

    /// Moves the selection up by one page, clamping at the first row.
    pub fn page_up(&mut self, max_visible: usize) {
        if self.visible.is_empty() {
            return;
        }
        let step = max_visible.max(1);
        self.selected = self.selected.saturating_sub(step);
        self.track_selection = true;
        self.sync_scroll(max_visible);
    }

    /// Returns the action for the highlighted row, or `None` when nothing can be accepted.
    ///
    /// A directory whose path contains control characters yields `None`, because
    /// submitting it would split the command across several lines. In the `Files`
    /// and `Output` overlays, marked rows win over the highlighted row; values that
    /// cannot be quoted safely are skipped. Marked output tokens are inserted in
    /// the order they appeared in the output.
    #[must_use]
    pub fn accept(&self) -> Option<OverlayAccept> {
        if matches!(
            self.page,
            Some(WorkspacePage::Compare | WorkspacePage::Runs | WorkspacePage::Saved)
        ) {
            return None;
        }
        match self.kind {
            OverlayKind::Files => return self.accept_files(),
            OverlayKind::Output => return self.accept_output(),
            OverlayKind::History
            | OverlayKind::Directory
            | OverlayKind::Themes
            | OverlayKind::Actions
            | OverlayKind::Tasks
            | OverlayKind::Suggestions
            | OverlayKind::Trust => {}
        }
        let raw = *self.visible.get(self.selected)?;
        match self.kind {
            OverlayKind::History => self
                .history
                .get(raw)
                .map(|entry| OverlayAccept::ReplaceBuffer(entry.command.clone())),
            OverlayKind::Tasks | OverlayKind::Suggestions => self
                .tasks
                .get(raw)
                .map(|row| OverlayAccept::ReplaceBuffer(row.task.command.clone())),
            OverlayKind::Directory => {
                let entry = self.directories.get(raw)?;
                shell::cd_command(&entry.path).map(OverlayAccept::SubmitCommand)
            }
            OverlayKind::Actions => ACTIONS
                .get(raw)
                .map(|(_, _, _, action)| OverlayAccept::Navigate(action.clone())),
            OverlayKind::Themes => self
                .themes
                .get(raw)
                .map(|(name, _)| OverlayAccept::CommitTheme(name.clone())),
            OverlayKind::Trust => self.trust.get(raw).map(|row| OverlayAccept::ResolveTrust {
                id: row.id.clone(),
                decision: row.decision,
            }),
            OverlayKind::Files | OverlayKind::Output => None,
        }
    }

    /// Inserts the marked tokens in source order, or the highlighted token, as
    /// literal shell words.
    fn accept_output(&self) -> Option<OverlayAccept> {
        let words: Vec<String> = if self.marked.is_empty() {
            vec![quote_literal_word(self.selected_key()?)?]
        } else {
            self.output
                .iter()
                .filter(|token| self.marked.contains(&token.value))
                .filter_map(|token| quote_literal_word(&token.value))
                .collect()
        };
        if words.is_empty() {
            return None;
        }
        Some(OverlayAccept::InsertAtCursor(words.join(" ")))
    }

    fn accept_files(&self) -> Option<OverlayAccept> {
        let quote = |path: &str| quote_for_insert(&format!("{}{path}", self.path_prefix));
        let words: Vec<String> = if self.marked.is_empty() {
            vec![quote(self.selected_key()?)?]
        } else {
            self.marked.iter().filter_map(|path| quote(path)).collect()
        };
        if words.is_empty() {
            return None;
        }
        let text = words.join(" ");
        Some(match self.replace_span {
            Some(span) => OverlayAccept::ReplaceSpan { span, text },
            None => OverlayAccept::InsertAtCursor(text),
        })
    }

    /// Returns the identity of raw entry `raw`: command, path, theme name, or token.
    fn key(&self, raw: usize) -> Option<&str> {
        match self.kind {
            OverlayKind::History => self.history.get(raw).map(|entry| entry.command.as_str()),
            OverlayKind::Directory => self.directories.get(raw).map(|entry| entry.path.as_str()),
            OverlayKind::Files => self.files.get(raw).map(|entry| entry.path.as_str()),
            OverlayKind::Actions => ACTIONS.get(raw).map(|(name, ..)| *name),
            OverlayKind::Themes => self.themes.get(raw).map(|(name, _)| name.as_str()),
            OverlayKind::Output => self.output.get(raw).map(|token| token.value.as_str()),
            OverlayKind::Tasks | OverlayKind::Suggestions => {
                self.tasks.get(raw).map(|row| row.task.command.as_str())
            }
            OverlayKind::Trust => None,
        }
    }

    /// Builds a matcher for the current query, tuned for paths where rows are paths.
    fn matcher(&self) -> OverlayMatcher {
        if self.page == Some(crate::WorkspacePage::Ask) {
            return OverlayMatcher::new("");
        }
        match self.kind {
            OverlayKind::Directory | OverlayKind::Files => OverlayMatcher::for_paths(&self.query),
            OverlayKind::History => OverlayMatcher::new(&self.history_query.text),
            OverlayKind::Actions
            | OverlayKind::Themes
            | OverlayKind::Tasks
            | OverlayKind::Suggestions
            | OverlayKind::Output
            | OverlayKind::Trust => OverlayMatcher::new(&self.query),
        }
    }

    // Filter before deduplication to keep the newest *matching* run.
    // Score each line once and keep raw order for ties and empty searches.
    fn rank_history(&mut self, matcher: &mut OverlayMatcher) -> Vec<usize> {
        let mut seen = std::collections::HashSet::new();
        let mut unknown = std::collections::HashSet::new();
        let mut ranked = Vec::new();
        let root = self.history_root.as_deref().filter(|s| !s.is_empty());
        for (raw, entry) in self.history.iter().enumerate() {
            let key = entry.command.as_str();
            if seen.contains(key) {
                continue;
            }
            let Some(score) = matcher.score_text(key) else {
                continue;
            };
            match self.history_query.admit(entry, &self.history_cwd) {
                Admission::Match => {
                    seen.insert(key);
                }
                Admission::Unknown => {
                    unknown.insert(key);
                    continue;
                }
                Admission::Reject => continue,
            }
            let bonus = if matcher.is_empty()
                || self.history_cwd.is_empty()
                || entry.exit_code != Some(0)
            {
                0
            } else {
                match entry.cwd.as_deref() {
                    Some(dir) if dir == self.history_cwd => 24,
                    Some(dir) if root.is_some_and(|r| std::path::Path::new(dir).starts_with(r)) => {
                        14
                    }
                    _ => 0,
                }
            };
            ranked.push((std::cmp::Reverse(score.saturating_add(bonus)), raw));
        }
        self.history_unknown = unknown.difference(&seen).count();
        ranked.sort_unstable();
        ranked.into_iter().map(|(_, raw)| raw).collect()
    }

    /// Ranks every raw entry: best score first, then the kind's tie-break.
    ///
    /// Ties fall back to recency for history (earlier is newer), built-in recent
    /// directories then Zoxide frecency for directories (whose own name matching
    /// the query earns a bonus), shorter-then-lexicographic paths for files, and registry
    /// order for themes and source order for output tokens.
    fn ranked(&mut self) -> Vec<usize> {
        let mut matcher = self.matcher();
        match self.kind {
            OverlayKind::History => self.rank_history(&mut matcher),
            OverlayKind::Directory => {
                directories::rank(&mut matcher, &self.directories, self.recent_directories)
            }
            OverlayKind::Files => filter::rank(
                &mut matcher,
                self.files.iter().map(|entry| entry.path.as_str()),
                |a, b| {
                    let path = |raw: usize| self.files.get(raw).map(|e| e.path.as_str());
                    let len = |raw: usize| path(raw).map(str::len);
                    len(a).cmp(&len(b)).then_with(|| path(a).cmp(&path(b)))
                },
            ),
            OverlayKind::Actions => {
                let labels: Vec<_> = ACTIONS
                    .iter()
                    .enumerate()
                    .map(|(raw, (name, _, words, _))| {
                        format!("{name} {} {words}", self.action_keys(raw))
                    })
                    .collect();
                let mut ranked =
                    filter::rank(&mut matcher, labels.iter().map(String::as_str), |_, _| {
                        Ordering::Equal
                    });
                if self.query.is_empty() && !self.recommendations.is_empty() {
                    ranked.sort_by_key(|&raw| self.recommendation(raw).map_or(usize::MAX, |r| r.0));
                }
                ranked
            }
            OverlayKind::Themes => filter::rank(
                &mut matcher,
                self.themes.iter().map(|(name, _)| name.as_str()),
                |_, _| Ordering::Equal,
            ),
            OverlayKind::Tasks | OverlayKind::Suggestions => filter::rank(
                &mut matcher,
                self.tasks.iter().map(|row| row.searchable.as_str()),
                |_, _| Ordering::Equal,
            ),
            OverlayKind::Output => filter::rank(
                &mut matcher,
                self.output.iter().map(|token| token.value.as_str()),
                |_, _| Ordering::Equal,
            ),
            // Trust rows keep their safest-first order and ignore the query.
            OverlayKind::Trust => (0..self.trust.len()).collect(),
        }
    }

    fn on_query_changed(&mut self) {
        if self.kind == OverlayKind::History {
            self.history_draft_bytes = self.history_draft_bytes.min(self.query.len());
            self.history_query = HistoryQuery::parse_after(&self.query, self.history_draft_bytes);
        }
        self.selected = 0;
        self.scroll_offset = 0;
        self.track_selection = false;
        self.refresh();
    }

    /// Returns the selected row's identity when the selection follows it.
    ///
    /// Capture it before replacing entries: raw indices change meaning afterwards.
    fn anchor(&self) -> Option<String> {
        if self.track_selection {
            self.selected_key().map(str::to_owned)
        } else {
            None
        }
    }

    fn refresh(&mut self) {
        self.refresh_from(None);
    }

    /// Re-ranks the rows, then moves the selection onto `anchor` when it is still visible.
    fn refresh_from(&mut self, anchor: Option<String>) {
        if self.kind == OverlayKind::Files {
            let query = if self.page == Some(crate::WorkspacePage::Ask) {
                ""
            } else {
                self.query.as_str()
            };
            self.file_index
                .refilter(&self.files, query, &mut self.visible);
        } else {
            self.visible = self.ranked();
        }
        self.apply_anchor_and_clamp(anchor);
    }

    fn apply_anchor_and_clamp(&mut self, anchor: Option<String>) {
        if let Some(position) = anchor.and_then(|anchor| {
            self.visible
                .iter()
                .position(|&raw| self.key(raw) == Some(anchor.as_str()))
        }) {
            self.selected = position;
        }

        let len = self.visible.len();
        if len == 0 {
            self.selected = 0;
            self.scroll_offset = 0;
        } else {
            self.selected = self.selected.min(len.saturating_sub(1));
            self.scroll_offset = self.scroll_offset.min(self.selected);
        }
    }

    fn sync_scroll(&mut self, max_visible: usize) {
        self.scroll_offset = view::window_start(
            self.scroll_offset,
            self.selected,
            self.visible.len(),
            max_visible,
        );
    }
}

/// Human label of a trust decision row.
#[must_use]
pub const fn trust_label(decision: TrustDecision) -> &'static str {
    match decision {
        TrustDecision::Deny => "Deny",
        TrustDecision::AllowSession => "Allow this session",
        TrustDecision::AllowAlways => "Always allow this version",
    }
}

/// Number of leading hex digits shown for a plugin's source hash.
const TRUST_SHORT_HASH: usize = 12;

/// One-line audit summary: capabilities and reads first (never clipped at 80 cols),
/// followed by commands and short hash.
fn trust_details(plugin: &PendingTrustPlugin) -> String {
    let list = |items: &[String]| {
        if items.is_empty() {
            String::from("none")
        } else {
            items.join(",")
        }
    };
    let hash = plugin
        .source_sha256
        .get(..TRUST_SHORT_HASH)
        .unwrap_or(&plugin.source_sha256);
    let base = format!(
        "caps {} · reads {} · cmds {} · sha {hash}",
        list(&plugin.capabilities),
        list(&plugin.reads),
        list(&plugin.commands),
    );
    match plugin
        .permission_diff
        .as_deref()
        .filter(|diff| !diff.is_empty())
    {
        Some(diff) => format!("diff {diff} · {base}"),
        None => base,
    }
}
