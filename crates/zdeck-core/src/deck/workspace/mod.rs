//! On-demand inspection. A host reply belongs to one open picker, directory
//! and selection. No disk reads, process launches or clocks live here.
pub(super) mod patterns;
mod runs;
use super::Deck;
use crate::overlay::OverlayState;
use crate::{
    Effect, Generation, Mode, OverlayKind, OverlayView, ProjectTask, Role, StyledSpan,
    WorkspacePage as Page,
};
pub use runs::SavedOutput;

/// Host work needed by the visible pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectKind {
    /// Nearest Git root for contextual history ranking.
    HistoryRoot,
    /// Directory facts, workflows, saved output, or Git.
    Page(Page),
    /// Only filtered display text reaches a parser.
    Problems { output: SavedOutput, editor: String },
    /// Relative file under an established walk root.
    File { root: String, relative: String },
    /// A natural language question or redacted context of a recent failure.
    Ask { query: String, context: String },
}

/// Stamp for stale reply rejection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InspectRequest {
    generation: Generation,
    /// Shell directory, never inferred from the editor text.
    pub cwd: String,
    /// Work item.
    pub kind: InspectKind,
}

/// Worker result, always delivered with the original request.
#[derive(Debug)]
pub enum InspectData {
    /// Empty when no repository was found.
    HistoryRoot(String),
    /// Rows and associated parameter forms from one saved-state read.
    Workflows(Vec<ProjectTask>, Vec<(String, super::CommandForm)>),
    /// Plain rows with optional previews.
    Rows(Vec<ProjectTask>),
    /// Terminal-safe highlighted lines.
    File(Vec<Vec<StyledSpan>>),
}

/// One staged editor command. Resume only if the submitted draft still matches.
#[derive(Clone, Debug)]
pub(super) struct EditorVisit {
    pub id: u64,
    pub token: Option<String>,
    pub command: String,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Workspace {
    pub form: Option<super::forms::Editing>,
    pub forms: Vec<(String, super::CommandForm)>,
    pub picker_title: Option<&'static str>,
    pub copy_hint: Option<&'static str>,
    pub job_notice: Option<String>,
    pub archive: runs::Archive,
    pub quiet: bool,
    pub transitions: bool,
    pub accent_steps: u8,
    pub root: String,
    pub private: bool,
    pub exclude: Vec<String>,
    pub prepared: Option<EditorVisit>,
    pub resumed: Option<EditorVisit>,
    pub output_id: Option<u64>,
    pub detail: Vec<String>,
    lines: Vec<u64>,
    pub extras: Vec<ProjectTask>,
    file: Option<(InspectRequest, Vec<Vec<StyledSpan>>)>,
    pending_save: Option<SavedOutput>,
    problems: Option<SavedOutput>,
    notice: Option<String>,
    summary: Option<String>,
}

fn row(command: &str, description: &str) -> ProjectTask {
    ProjectTask {
        command: command.into(),
        description: Some(description.into()),
        preview: None,
        workspace: None,
    }
}

impl Deck {
    /// Enable two short settlement frames on truecolor terminals.
    pub const fn set_picker_transitions(&mut self, enabled: bool) {
        self.workspace.transitions = enabled;
    }

    /// Apply user exclusions to additional captures independently of the
    /// history writer. Private sessions keep only the original one-shot picker.
    pub fn configure_workspace(&mut self, private: bool, exclude: Vec<String>) {
        self.workspace.private = private;
        self.workspace.exclude = exclude;
    }

    pub(super) fn open_workspace(&mut self, page: Page, effects: &mut Vec<Effect>) {
        if page == Page::Project {
            self.open_overlay(OverlayKind::Tasks, effects);
            if let Some(overlay) = self
                .overlay
                .as_mut()
                .filter(|o| o.kind() == OverlayKind::Tasks)
            {
                overlay.page = Some(page);
                self.redraw(effects);
            }
            return;
        }
        if !self.prepare_overlay(effects) {
            return;
        }
        let mut picker = OverlayState::new(OverlayKind::Suggestions);
        picker.page = Some(page);
        let cwd = &self.last_meta.cwd;
        let archive = &self.workspace.archive;
        let disabled = self.workspace.private || !self.config.output_capture;
        match page {
            Page::Runs | Page::Compare | Page::Saved | Page::Retry | Page::Problems if disabled => {
                picker.set_empty_hint(Some(
                    "Output history unavailable in private mode or with capture off".into(),
                ));
            }
            Page::Runs => {
                let (rows, ids) = archive.rows(cwd);
                self.workspace.lines = ids;
                let capped = rows.len() >= 4096;
                picker.set_tasks(rows, capped);
                picker.set_empty_hint(Some(
                    "No matching output here · Alt-H searches this session".into(),
                ));
            }
            Page::Compare => {
                let (rows, summary) = archive.comparison(cwd);
                let capped = rows.len() >= 4096;
                picker.set_tasks(rows, capped);
                picker.set_empty_hint(Some(summary.clone()));
                self.workspace.summary = Some(summary);
            }
            Page::Problems => {
                if let Some(run) = archive.failed(cwd) {
                    self.workspace.output_id = Some(run.id);
                    self.workspace.problems = Some(run.snapshot());
                    picker.wait_for_rows();
                } else {
                    picker.set_empty_hint(Some("No failed run in this directory".into()));
                }
            }
            Page::Retry => {
                let tasks = archive
                    .failed(cwd)
                    .map(|r| row(&r.command, "Review before running"))
                    .into_iter()
                    .collect();
                picker.set_tasks(tasks, false);
                picker.set_empty_hint(Some("No failed command to retry here".into()));
            }
            Page::Ask
            | Page::Saved
            | Page::Extensions
            | Page::Jobs
            | Page::Git
            | Page::Workflows => picker.wait_for_rows(),
            Page::Project => return,
        }
        self.overlay = Some(picker);
        self.bump_generation(effects);
        self.redraw(effects);
    }

    pub(super) fn retry(&mut self, effects: &mut Vec<Effect>) {
        // Inside Output or Problems, Alt-R recalls the failure, never edits
        // the hidden draft.
        if self.overlay.is_none() && self.fix_command() {
            self.on_buffer_changed(effects);
            return;
        }
        let Some(command) = self
            .workspace
            .archive
            .failed(&self.last_meta.cwd)
            .map(|r| r.command.clone())
        else {
            self.open_workspace(Page::Retry, effects);
            return;
        };
        self.close_overlay(effects, false);
        self.menu.close();
        self.editor.set_text(command);
        self.on_buffer_changed(effects);
    }

    /// Replaces a mistyped command word with its suggestion, keeping the
    /// cursor on the same character. Returns whether the line changed.
    fn fix_command(&mut self) -> bool {
        let Some(fix) = self.command_fix() else {
            return false;
        };
        let cursor = self.editor.cursor();
        if !self.editor.replace_span(fix.span, &fix.suggestion) {
            return false;
        }
        let target = if cursor >= fix.span.end {
            cursor
                .saturating_sub(fix.span.end)
                .saturating_add(fix.span.start)
                .saturating_add(fix.suggestion.len())
        } else if cursor > fix.span.start {
            fix.span.start.saturating_add(fix.suggestion.len())
        } else {
            cursor
        };
        self.editor.set_cursor(target);
        true
    }

    pub(super) fn select_run(&mut self, action: &crate::Action, effects: &mut Vec<Effect>) {
        let Some(overlay) = self.overlay.as_ref() else {
            return;
        };
        let Some(id) = overlay
            .selected_raw()
            .and_then(|i| self.workspace.lines.get(i))
            .copied()
        else {
            return;
        };
        let Some(run) = self.workspace.archive.get(id) else {
            return;
        };
        match action {
            crate::Action::PinOutput => {
                let pin = &mut self.workspace.archive.pin;
                *pin = (*pin != Some(id)).then_some(id);
                let query = overlay.query().to_owned();
                self.open_workspace(Page::Runs, effects);
                if let Some(overlay) = self.overlay.as_mut() {
                    overlay.insert_str(&query);
                }
            }
            crate::Action::SaveOutput => {
                self.workspace.pending_save = Some(run.snapshot());
                self.workspace.notice = Some("Saving this run…".into());
            }
            _ => {
                let lines = run.capture.safe_lines();
                let extraction = crate::output::scan_output(lines.join("\n").as_bytes());
                let hint = extraction.empty_hint().map(str::to_owned);
                let mut picker = OverlayState::output(
                    extraction.tokens,
                    run.capture.is_truncated() || extraction.token_limit_reached,
                    hint,
                );
                if run.exit != 0 {
                    picker.focus_location();
                }
                if let Some(line) = overlay.selected_key()
                    && let Some(token) = crate::output::scan_output(line.as_bytes()).tokens.first()
                {
                    picker.select_value(&token.value);
                }
                self.workspace.detail = lines;
                self.workspace.output_id = run.retry_id();
                self.overlay = Some(picker);
                self.bump_generation(effects);
            }
        }
        self.redraw(effects);
    }

    /// Take a single explicit export. Pinning does not use this path.
    pub const fn take_output_save(&mut self) -> Option<SavedOutput> {
        self.workspace.pending_save.take()
    }

    /// Report a host save result to the original picker only.
    pub fn output_saved(&mut self, generation: Generation, ok: bool, effects: &mut Vec<Effect>) {
        if self.generation == generation
            && self.overlay.as_ref().and_then(|o| o.page) == Some(Page::Runs)
        {
            self.workspace.notice = Some(
                if ok {
                    "Saved locally · F4 saved output"
                } else {
                    "Could not save snapshot"
                }
                .into(),
            );
            self.redraw_if_prompt(effects);
        }
    }

    /// The host coalesces rapid selection changes on a single worker.
    #[must_use]
    pub fn inspection(&self) -> Option<InspectRequest> {
        let overlay = self.overlay.as_ref()?;
        if self.mode() != Mode::Prompt {
            return None;
        }
        let kind = match overlay.page {
            Some(Page::Problems) if overlay.is_loading() => InspectKind::Problems {
                output: self.workspace.problems.clone()?,
                editor: self.config.output_editor.clone(),
            },
            Some(Page::Ask) if overlay.is_loading() => {
                let query = overlay.query().to_owned();
                let context = if query.is_empty() {
                    self.workspace
                        .archive
                        .failed(&self.last_meta.cwd)
                        .map(|run| {
                            let lines = run.capture.safe_lines();
                            lines
                                .iter()
                                .rev()
                                .take(24)
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                InspectKind::Ask { query, context }
            }
            Some(
                page @ (Page::Extensions | Page::Jobs | Page::Git | Page::Workflows | Page::Saved),
            ) if overlay.is_loading() => InspectKind::Page(page),
            Some(Page::Project) if self.workspace.extras.is_empty() => {
                InspectKind::Page(Page::Project)
            }
            None if overlay.kind() == OverlayKind::History && overlay.history_root.is_none() => {
                InspectKind::HistoryRoot
            }
            None if overlay.kind() == OverlayKind::Files && self.size.cols >= 72 => {
                InspectKind::File {
                    root: self.workspace.root.clone(),
                    relative: overlay.selected_file()?.to_owned(),
                }
            }
            _ => return None,
        };
        Some(InspectRequest {
            kind,
            generation: self.generation,
            cwd: self.last_meta.cwd.clone(),
        })
    }

    /// The request must still match both the overlay and its current selection.
    pub fn inspected(
        &mut self,
        request: InspectRequest,
        data: InspectData,
        effects: &mut Vec<Effect>,
    ) {
        if self.inspection().as_ref() != Some(&request) {
            return;
        }
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        match data {
            InspectData::Workflows(mut rows, forms) => {
                if !self.workspace.private {
                    let proposed = patterns::discover(
                        self.history.records(),
                        &self.last_meta.cwd,
                        &self.workspace.exclude,
                    );
                    rows.extend(
                        proposed
                            .into_iter()
                            .filter(|task| !forms.iter().any(|(key, _)| key == &task.command)),
                    );
                }
                self.workspace.forms = forms;
                overlay.set_tasks(rows, false);
                overlay.set_empty_hint(Some(
                    "No workflows here · zdeck workflow save NAME 'command'".into(),
                ));
            }
            InspectData::HistoryRoot(root) => overlay.set_history_root(root),
            InspectData::File(lines) => self.workspace.file = Some((request, lines)),
            InspectData::Rows(mut rows) => {
                if overlay.page == Some(Page::Project) {
                    if let Some(git) = &self.git {
                        rows.insert(
                            0,
                            row(
                                "git status --short --branch",
                                &format!(
                                    "{} · {} staged · {} changed · {} new",
                                    git.branch, git.staged, git.unstaged, git.untracked
                                ),
                            ),
                        );
                    }
                    if !self.workspace.private
                        && let Some(last) = self.runs.iter().rev().find(|r| {
                            r.cwd.as_ref() == Some(&self.last_meta.cwd)
                                && runs::eligible(r, &self.workspace.exclude)
                        })
                    {
                        rows.push(row(
                            &last.command,
                            &format!(
                                "Last run here · exit {}",
                                last.exit_code.unwrap_or_default()
                            ),
                        ));
                    }
                    rows.push(row("zdeck project", "Full project overview"));
                    self.workspace.extras = rows;
                    if overlay.is_loading() {
                        return;
                    }
                    overlay.prepend_tasks(&self.workspace.extras);
                } else {
                    let hint = match overlay.page {
                        Some(Page::Ask) if overlay.query().is_empty() => {
                            "Describe a task, e.g. list hidden files"
                        }
                        Some(Page::Ask) => "No confident match · try different words",
                        Some(Page::Problems) => {
                            "No source locations found · Alt-R to retry at the prompt"
                        }
                        Some(Page::Jobs) => "No jobs here · start one with zdeck jobs run",
                        Some(Page::Extensions) => "No matching bundles · zdeck plugins browse",
                        Some(Page::Git) => "No Git changes or branches found here",
                        Some(Page::Workflows) => {
                            "No saved workflows here · zdeck workflow save NAME 'command'"
                        }
                        _ => "No saved output here · Alt-S in Alt-H saves one run",
                    };
                    overlay.set_tasks(rows, false);
                    overlay.set_empty_hint(Some(hint.into()));
                    if overlay.page == Some(Page::Problems)
                        && let Some(visit) = &self.workspace.resumed
                        && self.workspace.output_id == Some(visit.id)
                    {
                        overlay.select_value(&visit.command);
                    }
                }
            }
        }
        self.redraw(effects);
    }
}

impl Workspace {
    pub fn reset_picker(&mut self) {
        self.form = None;
        self.forms.clear();
        self.picker_title = None;
        self.copy_hint = None;
        self.accent_steps = 0;
        self.file = None;
        self.output_id = None;
        self.lines.clear();
        self.detail.clear();
        self.problems = None;
        self.extras.clear();
        self.notice = None;
        self.summary = None;
    }

    pub fn prepare_editor(&mut self, command: &str, token: Option<String>) {
        self.prepared = self.output_id.and_then(|id| {
            let run = self.archive.get(id)?;
            // A diagnostic without a path may offer the original command.
            // That is a retry and must be recorded like any other rerun.
            if run.command == command {
                return None;
            }
            Some(EditorVisit {
                id,
                token,
                command: command.to_owned(),
            })
        });
    }

    pub fn prepare_problem(&mut self, command: &str, description: Option<&str>, editor: &str) {
        let token = description.and_then(|line| {
            crate::output::scan_output(line.as_bytes())
                .tokens
                .into_iter()
                .find(|token| {
                    crate::output::action_command(token, editor).as_deref() == Some(command)
                })
                .map(|token| token.value)
        });
        self.prepare_editor(command, token);
    }

    pub fn record(&mut self, entry: &crate::HistoryEntry, output: &crate::output::OutputCapture) {
        self.resumed = self
            .prepared
            .take()
            .filter(|visit| visit.command == entry.command);
        if self.resumed.is_some() {
            return;
        }
        if !self.private && runs::eligible(entry, &self.exclude) {
            self.archive.record(entry, output);
        }
    }

    pub fn decorate(&self, overlay: &OverlayState, view: &mut OverlayView) {
        view.accent_steps = self.accent_steps;
        if let Some(form) = &self.form {
            form.decorate(view);
            return;
        }
        if let Some(title) = self.picker_title {
            view.title = Some(title.into());
            view.footer_hint = Some("Enter edit · Esc cancel".into());
        }
        if let Some(page) = overlay.page {
            let (title, footer) = match page {
                Page::Ask => ("Ask local AI", "Type a question · Enter edit · Esc cancel"),
                Page::Runs => (
                    "Past output",
                    "Enter tokens · Alt-P pin · Alt-S save · Esc close",
                ),
                Page::Compare => (
                    "Compare runs",
                    self.summary.as_deref().unwrap_or("Esc close"),
                ),
                Page::Saved => ("Saved output", "Read only · Esc close"),
                Page::Problems => (
                    "Problems",
                    "Enter prepare command · Alt-R retry · Esc cancel",
                ),
                Page::Retry => ("Retry", "Enter edit · Esc cancel"),
                Page::Extensions => ("Extensions · offline", "Enter prepare install · Esc cancel"),
                Page::Jobs => ("Background jobs", "Enter edit · Esc cancel"),
                Page::Git => ("Git changes and branches", "Enter edit · Esc cancel"),
                Page::Project => ("Project overview", "Enter edit · Esc cancel"),
                Page::Workflows => (
                    "Workflows and sessions",
                    if overlay
                        .selected_task()
                        .is_some_and(|t| t.workspace.as_deref() == Some(patterns::BADGE))
                    {
                        "Enter edit · Alt-S prepare save · Esc cancel"
                    } else {
                        "Enter edit · Esc cancel"
                    },
                ),
            };
            view.title = Some(title.into());
            view.footer_hint = Some(self.notice.as_deref().unwrap_or(footer).to_owned());
        }
        if overlay.kind() == OverlayKind::Files {
            if let Some((request, lines)) = &self.file
                && let InspectKind::File { relative, .. } = &request.kind
                && overlay.selected_file() == Some(relative)
            {
                view.preview.clone_from(lines);
            }
        } else if let Some(task) = overlay.selected_task()
            && matches!(
                overlay.page,
                Some(Page::Extensions | Page::Jobs | Page::Git | Page::Saved | Page::Workflows)
            )
            && let Some(preview) = &task.preview
        {
            view.preview = std::iter::once(vec![StyledSpan::new(
                preview.source.clone(),
                Role::MenuHeader,
            )])
            .chain(preview.script.lines().take(40).map(|line| {
                let style = if line.starts_with('+') {
                    Role::StatusExitOk
                } else if line.starts_with('-') {
                    Role::StatusExitError
                } else {
                    Role::Default
                };
                vec![StyledSpan::new(line.to_owned(), style)]
            }))
            .collect();
        } else if overlay.kind() == OverlayKind::Output {
            self.decorate_output(overlay, view);
        }
    }

    fn decorate_output(&self, overlay: &OverlayState, view: &mut OverlayView) {
        if let Some(key) = overlay.selected_key()
            && let Some(index) = self.detail.iter().position(|line| line.contains(key))
        {
            let start = index.saturating_sub(1);
            view.preview = self
                .detail
                .iter()
                .enumerate()
                .skip(start)
                .take(6)
                .map(|(i, line)| {
                    vec![StyledSpan::new(
                        line.clone(),
                        if i == index {
                            Role::MenuHeader
                        } else {
                            Role::MenuDescription
                        },
                    )]
                })
                .collect();
        }
        if let Some(token) = overlay.selected_output() {
            let footer = view
                .footer_hint
                .get_or_insert_with(|| "Enter insert".into());
            match token.kind {
                crate::OutputTokenKind::Url
                    if token.value.starts_with("http://")
                        || token.value.starts_with("https://") =>
                {
                    footer.push_str(" · Ctrl-B browser");
                }
                crate::OutputTokenKind::Path => footer.push_str(" · Ctrl-D cd"),
                _ => {}
            }
            if !self.private {
                footer.push_str(" · Ctrl-Y copy");
            }
        }
        if self.output_id.is_some()
            && let Some(footer) = &mut view.footer_hint
        {
            footer.push_str(" · Alt-R retry");
        }
        if let Some(hint) = self.copy_hint {
            view.footer_hint = Some(hint.to_owned());
        }
    }
}

impl Deck {
    /// Suppress background notices and their filesystem reads for private or hidden sessions.
    #[must_use]
    pub fn job_notices_enabled(&self) -> bool {
        !self.workspace.private && self.config.status_bar.position != crate::StatusPosition::Hidden
    }

    /// Job IDs are global to this user. Keep a late notice for the next prompt.
    pub fn job_notice(&mut self, text: &str, effects: &mut Vec<Effect>) {
        if self.job_notices_enabled()
            && !text.is_empty()
            && !text
                .chars()
                .any(|c| c.is_control() || crate::output::is_invisible(c))
        {
            self.workspace.job_notice = Some(text.chars().take(128).collect());
            self.redraw_if_prompt(effects);
        }
    }
}
