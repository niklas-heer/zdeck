//! View assembly: viewport redraws, status line, drawer, and the cached
//! render-ready view model.

use super::Deck;
use crate::complete::RankedCandidate;
use crate::proto::{CommandInfoData, DrawerView, Effect, Mode, PresentOp, StatusView};
use crate::{info, syntax, view};

impl Deck {
    // ------------------------------------------------------------------
    // Rendering
    // ------------------------------------------------------------------

    /// Install host data only at the prompt for which it was sampled. Ticks
    /// do not advance the editor generation or restart completion.
    pub fn update_status(
        &mut self,
        seq: crate::Seq,
        cwd: &str,
        segments: Vec<crate::StatusSegment>,
        effects: &mut Vec<Effect>,
    ) {
        if self.mode() != Mode::Prompt
            || self.last_meta.seq != seq
            || self.last_meta.cwd != cwd
            || self.config.status_bar.position == crate::StatusPosition::Hidden
            || self.status_segments == segments
        {
            return;
        }
        self.status_segments = segments;
        self.view_cache
            .status
            .bar
            .segments
            .clone_from(&self.status_segments);
        if self.viewport_height.is_some() {
            effects.push(Effect::Present(PresentOp::Draw));
        }
    }

    pub(super) fn max_rows(&self) -> usize {
        usize::from(self.config.max_menu_rows.max(1))
    }

    pub(super) fn redraw_if_prompt(&mut self, effects: &mut Vec<Effect>) {
        if self.session.mode() == Mode::Prompt {
            self.redraw(effects);
        }
    }

    /// Rebuilds the view, grows the viewport when needed, and draws.
    pub(super) fn redraw(&mut self, effects: &mut Vec<Effect>) {
        let before = self.view_cache.status.bar.position;
        self.refresh_view();
        let Some(current) = self.viewport_height else {
            return;
        };
        let desired = self.view_cache.desired_height;
        // Preserve the classic grow-only viewport. A bottom line must
        // follow the drawer as it closes, and hidden bars release their row.
        let top = crate::StatusPosition::Top;
        let flexible = before != top || self.view_cache.status.bar.position != top;
        if desired > current || (flexible && desired < current) {
            effects.push(Effect::Present(PresentOp::Grow { height: desired }));
            self.viewport_height = Some(desired);
        }
        effects.push(Effect::Present(PresentOp::Draw));
    }

    pub(super) fn refresh_view(&mut self) {
        self.refresh_risk();
        let status = self.status_view();
        let text = self.editor.text();
        let spans = syntax::highlight_with_names_at(text, self.editor.cursor(), &self.names);
        let ghost = if self.ghost_hidden() {
            None
        } else {
            self.ghost.suffix_for(text).map(str::to_owned)
        };
        let editor = view::build_editor_view(
            &self.editor,
            &spans,
            ghost,
            self.last_exit != 0,
            self.config.max_editor_lines,
        );
        let drawer = self.drawer_view();
        self.view_cache = view::build_view_model(
            self.session.mode(),
            self.size,
            status,
            editor,
            drawer,
            &self.config,
        );
    }

    pub(super) fn status_view(&self) -> StatusView {
        let mut bar = self.config.status_bar.clone();
        if self.workspace.quiet {
            bar.position = crate::StatusPosition::Hidden;
        }
        bar.fill_empty_lanes();
        bar.segments.clone_from(&self.status_segments);
        StatusView {
            bar,
            cwd: view::shorten_cwd_with_alias(
                &self.last_meta.cwd,
                self.config.home.as_deref(),
                self.config.physical_home.as_deref(),
            ),
            git: self.git.clone(),
            last_exit: self.last_exit,
            last_signal: view::signal_name(self.last_exit).map(str::to_owned),
            duration_label: self
                .last_duration_ms
                .and_then(|ms| view::format_duration(ms, self.config.duration_threshold_ms)),
            jobs: self.last_meta.jobs,
            venv: self.last_meta.venv.clone(),
            is_ssh: self.config.is_ssh,
            risk: if self.config.guardrails
                && let Some(task) = self.highlighted_task()
            {
                crate::xray::highest_severity(&crate::xray::analyze_risk(
                    &task.script,
                    &self.names,
                    self.git.as_ref(),
                ))
                .max(task.hidden_risk)
            } else {
                crate::xray::highest_severity(self.xray.risk())
            },
            plugin_badge: self.plugin_badge(),
            shortcut_hint: self
                .prompt_hint()
                .or_else(|| self.shortcut_hint().map(str::to_owned)),
        }
    }

    /// A one-key notice, or "did you mean git? Alt-R" while the line has a
    /// mistyped command.
    fn prompt_hint(&self) -> Option<String> {
        if self.session.mode() != Mode::Prompt
            || self.overlay.is_some()
            || self.recall.is_some()
            || self.menu.is_open()
        {
            return None;
        }
        if let Some(notice) = self.prompt_notice {
            return Some(notice.to_owned());
        }
        let fix = self.command_fix()?;
        Some(format!("did you mean {}? Alt-R", fix.suggestion))
    }

    /// The fix for the first mistyped command on the line, if any.
    ///
    /// A word the cursor is still on counts as typed only once it can no
    /// longer become a known name. Among equally close names, the one that
    /// starts the most history entries wins.
    pub(super) fn command_fix(&self) -> Option<syntax::CommandFix> {
        let text = self.editor.text();
        if text.is_empty() {
            return None;
        }
        let (span, typed) =
            syntax::first_unknown_command(text, Some(self.editor.cursor()), &self.names)?;
        let entries = self.history.entries();
        let mut cache = self.typo_cache.borrow_mut();
        let suggestion = match cache.as_ref() {
            Some(hit) if hit.word == typed && hit.history_len == entries.len() => {
                hit.suggestion.clone()
            }
            _ => {
                let suggestion = syntax::suggest_command(&self.names, &typed, |name| {
                    entries
                        .iter()
                        .filter(|line| line.split_whitespace().next() == Some(name))
                        .count()
                });
                *cache = Some(super::TypoCache {
                    word: typed.clone(),
                    history_len: entries.len(),
                    suggestion: suggestion.clone(),
                });
                suggestion
            }
        }?;
        Some(syntax::CommandFix {
            span,
            typed,
            suggestion,
        })
    }

    fn shortcut_hint(&self) -> Option<&str> {
        if self.session.mode() != Mode::Prompt
            || !self.editor.is_empty()
            || self.overlay.is_some()
            || self.recall.is_some()
            || self.menu.is_open()
            || self.size.rows < view::MIN_ROWS_FOR_DRAWER
        {
            return None;
        }
        if let Some(notice) = self.workspace.job_notice.as_deref() {
            return Some(notice);
        }
        if let Some(visit) = &self.workspace.resumed
            && self
                .workspace
                .archive
                .failed(&self.last_meta.cwd)
                .is_some_and(|run| run.id == visit.id)
        {
            return Some(if visit.token.is_some() {
                "Alt-O errors · Alt-R retry"
            } else {
                "F4 problems · Alt-R retry"
            });
        }
        // Compiler diagnostics already have a direct path to the failing line.
        if self.last_exit != 101 && self.recovery().is_some() {
            return Some(if self.hints.output_hint {
                "F4 help · Alt-O output"
            } else {
                "F4 help"
            });
        }
        if self.hints.output_hint {
            return Some("Alt-O output");
        }
        (self.config.task_picker_enabled
            && !self.hints.tasks_discovered
            && self.task_manifest_cwd.as_deref() == Some(self.last_meta.cwd.as_str()))
        .then_some("Alt-T tasks")
        .or_else(|| {
            (!self.hints.actions_discovered && self.last_duration_ms.is_none())
                .then_some("F4 actions")
        })
    }

    pub(super) fn drawer_view(&self) -> DrawerView {
        let max = self.max_rows();
        if let Some(overlay) = &self.overlay {
            let mut view = overlay.to_view(max);
            if overlay.kind() == crate::OverlayKind::Themes {
                view.footer_hint = Some(format!(
                    "Tab bar · {} · Enter apply · Esc revert",
                    self.config.status_bar.position.name()
                ));
            }
            if self.config.xray_preview
                && let Some(task) = self.highlighted_task()
                && let Some(hint) = task_footer(task, self.size.cols)
            {
                view.footer_hint = Some(hint);
            }
            if let Some(command) = self.output_command() {
                let tool = command.split_whitespace().next().unwrap_or_default();
                let action = if tool == "git" { "git show" } else { tool };
                view.footer_hint = Some(if self.size.cols < 60 {
                    format!("Enter insert · Ctrl-E {action}")
                } else {
                    format!("Enter insert · Ctrl-E {action} · Tab mark · Esc cancel")
                });
            } else if overlay.kind() == crate::OverlayKind::Output
                && self.config.output_editor.is_empty()
                && overlay.selected_output().is_some_and(|token| {
                    matches!(
                        token.kind,
                        crate::OutputTokenKind::Location | crate::OutputTokenKind::Path
                    )
                })
            {
                view.footer_hint = Some(if self.size.cols < 64 {
                    "Enter insert · no editor (set $EDITOR)".to_owned()
                } else {
                    "Enter insert · no editor found (set $EDITOR) · Esc cancel".to_owned()
                });
            }
            if view.empty_hint.is_none() {
                view.empty_hint.clone_from(&self.overlay_empty_hint);
            }
            self.workspace.decorate(overlay, &mut view);
            return DrawerView::Overlay(view);
        }
        if let Some(recall) = &self.recall {
            return DrawerView::Recall(recall.to_view(max));
        }
        let info = if self.show_info
            && (!self.workspace.quiet || !self.xray.risk().is_empty())
            && !self.editor.is_empty()
        {
            let ctx = syntax::cursor_context(self.editor.text(), self.editor.cursor());
            let selected = self
                .menu
                .selected_candidate()
                .map(|ranked: &RankedCandidate| &ranked.candidate);
            let merged = self.merged_info_data();
            let mut view = info::build_info_view(&ctx, selected, merged.as_ref());
            if let Some(view) = view.as_mut()
                && view.expected_arg.is_none()
                && ctx.position_kind == crate::proto::CursorPositionKind::SubcommandOrArg
            {
                view.expected_arg = self.learned_subcommands_hint();
            }
            self.with_xray(view)
        } else {
            None
        };
        if self.menu.is_open() {
            DrawerView::Completion {
                menu: self.menu.to_view(max),
                info,
            }
        } else {
            info.map_or(DrawerView::None, DrawerView::InfoOnly)
        }
    }

    /// Tells how many subcommands the command's own `--help` listed, while
    /// the menu offers them, so they are easy to discover.
    fn learned_subcommands_hint(&self) -> Option<String> {
        if !self.menu.is_open() {
            return None;
        }
        let count = self
            .menu
            .items()
            .iter()
            .filter(|row| {
                row.candidate.source == crate::proto::SourceId::Discovery
                    && row.candidate.kind == crate::proto::CandidateKind::Subcommand
            })
            .count();
        match count {
            0 => None,
            1 => Some("1 subcommand".to_owned()),
            _ => Some(format!("{count} subcommands")),
        }
    }

    /// Merges live Carapace metadata (authoritative for subcommands and flags),
    /// what the command's own `--help` taught Discovery, and local command
    /// knowledge (top-level summary, `tldr` examples, and path provenance).
    ///
    /// Each text field comes from the first source that has it, in that order;
    /// examples from every source are ranked together.
    pub(super) fn merged_info_data(&self) -> Option<CommandInfoData> {
        let sources: Vec<&CommandInfoData> = [
            &self.carapace_info,
            &self.discovery_info,
            &self.knowledge_info,
        ]
        .into_iter()
        .filter_map(|info| info.as_ref().map(|(_, data)| data))
        .collect();
        match sources.as_slice() {
            [] => None,
            [only] => Some((*only).clone()),
            many => Some(CommandInfoData {
                synopsis: first_text(many, |data| &data.synopsis),
                summary: first_text(many, |data| &data.summary),
                active_flag: many.iter().find_map(|data| data.active_flag.clone()),
                expected_arg: many.iter().find_map(|data| data.expected_arg.clone()),
                // Rank every source together. A generic example from one
                // provider must not hide an exact flag match from another.
                examples: many
                    .iter()
                    .flat_map(|data| data.examples.iter().cloned())
                    .collect(),
            }),
        }
    }
}

/// The first non-empty text of `field` across `sources`, or an empty string.
fn first_text(sources: &[&CommandInfoData], field: impl Fn(&CommandInfoData) -> &String) -> String {
    sources
        .iter()
        .map(|data| field(data))
        .find(|text| !text.is_empty())
        .cloned()
        .unwrap_or_default()
}

/// Show the first declared line and make additional steps visible even on a
/// narrow terminal. Leave room for the drawer border and surrounding padding.
fn task_footer(preview: &crate::TaskPreview, cols: u16) -> Option<String> {
    use unicode_width::UnicodeWidthStr;
    if let Some(reason) = preview.boundary() {
        return Some(format!(
            "Partial · {} · {reason} · Enter edit",
            preview.source
        ));
    }
    let mut lines = preview.script.lines();
    let first = lines.next()?;
    let count = lines.count();
    let suffix = if count == 0 {
        String::new()
    } else {
        format!("  +{count} more")
    };
    let width = usize::from(cols.saturating_sub(6)).saturating_sub(suffix.width());
    if width < 26 {
        return None;
    }
    let mut hint = format!("Enter edit · {first}");
    if hint.width() > width {
        hint = hint.chars().take(width).collect();
        while hint.width() >= width {
            hint.pop();
        }
        hint.push('…');
    }
    hint.push_str(&suffix);
    Some(hint)
}
