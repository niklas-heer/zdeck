//! Provider query routing: reply dispatch, error handling, generation
//! cancellation, and ghost suggestion replies.

use super::Deck;
use crate::overlay::OverlayState;
use crate::proto::{
    Effect, Generation, Mode, OverlayKind, ProjectTask, QueryData, QueryError, QueryReply, SourceId,
};

impl Deck {
    // ------------------------------------------------------------------
    // Provider replies
    // ------------------------------------------------------------------

    pub(super) fn on_query(&mut self, reply: QueryReply, effects: &mut Vec<Effect>) {
        if reply.source == SourceId::Git && reply.generation < self.git_generation {
            return;
        }
        let data = match reply.outcome {
            Ok(data) => data,
            Err(error) => {
                self.on_query_error(reply.generation, reply.source, &error, effects);
                return;
            }
        };
        let Some(data) = self.on_ungated_reply(reply.generation, data, effects) else {
            return;
        };
        if reply.generation != self.generation || self.session.mode() != Mode::Prompt {
            return;
        }
        match data {
            QueryData::Candidates(items) => self.merge_candidates(items, effects),
            QueryData::Ghost(suggestion) => {
                self.ghost.set_suggestion(self.editor.text(), suggestion);
                self.redraw(effects);
            }
            QueryData::History(entries) => {
                match self.overlay.as_mut() {
                    Some(overlay) if overlay.kind() == OverlayKind::History => {
                        overlay.update_remote_history(entries);
                    }
                    Some(_) => return,
                    None => {
                        let text = self.editor.text();
                        let suggestion = entries
                            .into_iter()
                            .next()
                            .map(|entry| entry.command)
                            .or_else(|| self.history.latest_with_prefix(text).map(str::to_owned));
                        self.ghost.set_suggestion(text, suggestion);
                    }
                }
                self.redraw(effects);
            }
            QueryData::TaskPreview { cwd, task } => {
                if reply.source == SourceId::Plugin
                    && self.overlay.is_none()
                    && cwd == self.last_meta.cwd
                    && let Some(task) = task
                    && task.command == self.editor.text().trim_end()
                {
                    self.xray.set_task(Some(task));
                    self.redraw(effects);
                }
            }
            QueryData::ProjectTasks { entries, truncated } => {
                if reply.source == SourceId::Plugin {
                    self.on_project_tasks(entries, truncated, effects);
                }
            }
            QueryData::Directories(entries) => {
                if let Some(overlay) = self
                    .overlay
                    .as_mut()
                    .filter(|overlay| overlay.kind() == OverlayKind::Directory)
                {
                    overlay.set_directories(entries);
                    self.redraw(effects);
                }
            }
            QueryData::CommandInfo(data) => {
                self.on_command_info(reply.source, reply.generation, data, effects);
            }
            QueryData::Preview(previews) => {
                self.on_glob_previews(reply.generation, previews, effects);
            }
            QueryData::PackageCandidates { items, truncated } => {
                self.on_package_candidates(items, truncated, effects);
            }
            QueryData::GitStatus(_)
            | QueryData::Files { .. }
            | QueryData::CommandResolved { .. } => {}
        }
    }

    /// Handles replies that are not bound to the typing generation; returns
    /// every other reply for the generation-checked dispatch.
    fn on_ungated_reply(
        &mut self,
        generation: Generation,
        data: QueryData,
        effects: &mut Vec<Effect>,
    ) -> Option<QueryData> {
        match data {
            QueryData::GitStatus(info) => {
                self.git = info;
                self.redraw_if_prompt(effects);
                None
            }
            // Whether a command is installed does not depend on what was typed
            // since the question; the epoch check lives in the handler.
            QueryData::CommandResolved { name, path } => {
                self.on_command_resolved(generation, name, path.is_some(), effects);
                None
            }
            // File batches match the picker's open generation and recall
            // enrichment matches recall's, so both bypass the live-generation
            // check: local filtering and stepping never drop them.
            QueryData::Files {
                entries,
                done,
                truncated,
            } => {
                self.on_files_reply(generation, entries, done, truncated, effects);
                None
            }
            QueryData::History(entries) if self.is_recall_open() => {
                self.on_recall_reply(generation, entries, effects);
                None
            }
            other => Some(other),
        }
    }

    /// Fills the task picker that is still waiting for its project's tasks.
    fn on_project_tasks(
        &mut self,
        entries: Vec<ProjectTask>,
        truncated: bool,
        effects: &mut Vec<Effect>,
    ) {
        let Some(overlay) = self.loading_tasks() else {
            return;
        };
        overlay.set_tasks(entries, truncated);
        if !self.workspace.extras.is_empty()
            && let Some(picker) = &mut self.overlay
        {
            picker.prepend_tasks(&self.workspace.extras);
        }
        self.redraw(effects);
    }

    fn on_command_info(
        &mut self,
        source: SourceId,
        generation: Generation,
        data: Option<crate::CommandInfoData>,
        effects: &mut Vec<Effect>,
    ) {
        let key = self
            .info_query
            .as_ref()
            .filter(|(asked, _)| *asked == generation)
            .map(|(_, key)| key.clone());
        let entry = key.zip(data);
        match source {
            SourceId::CommandKnowledge => self.knowledge_info = entry,
            SourceId::Discovery => self.discovery_info = entry,
            _ => self.carapace_info = entry,
        }
        self.redraw(effects);
    }

    fn loading_tasks(&mut self) -> Option<&mut OverlayState> {
        self.overlay
            .as_mut()
            .filter(|overlay| overlay.kind() == OverlayKind::Tasks && overlay.is_loading())
    }

    /// Applies a provider failure: clears stale Git and info state, shows an
    /// overlay hint for missing tools, and falls back to local ghost text.
    pub(super) fn on_query_error(
        &mut self,
        generation: Generation,
        source: SourceId,
        error: &QueryError,
        effects: &mut Vec<Effect>,
    ) {
        if source == SourceId::Atuin && self.on_recall_error(generation, effects) {
            return;
        }
        match source {
            SourceId::Plugin if generation == self.generation => {
                if let Some(overlay) = self.loading_tasks() {
                    overlay.finish_loading();
                    let hint = if *error == QueryError::Unavailable {
                        "Enable built-in plugins to search project tasks"
                    } else {
                        "Could not load project tasks"
                    };
                    overlay.set_empty_hint(Some(hint.to_owned()));
                    if !self.workspace.extras.is_empty()
                        && let Some(picker) = &mut self.overlay
                    {
                        picker.prepend_tasks(&self.workspace.extras);
                    }
                    self.redraw_if_prompt(effects);
                }
            }
            SourceId::Files => self.on_files_error(generation, effects),
            SourceId::Packages if generation == self.generation => self.on_package_error(),
            SourceId::Git => {
                if self.git.take().is_some() {
                    self.redraw_if_prompt(effects);
                }
            }
            SourceId::Atuin
                if *error == QueryError::Unavailable && generation == self.generation =>
            {
                if self
                    .overlay
                    .as_ref()
                    .is_some_and(|overlay| overlay.kind() == OverlayKind::History)
                {
                    self.overlay_empty_hint =
                        Some("No matching runs · Save history in zdeck settings → Behavior".into());
                    self.redraw_if_prompt(effects);
                } else if self.overlay.is_none() && self.session.mode() == Mode::Prompt {
                    self.local_ghost();
                    self.redraw(effects);
                }
            }
            SourceId::Carapace => {
                let is_info = self
                    .info_query
                    .as_ref()
                    .is_some_and(|(asked, _)| *asked == generation);
                if is_info && generation == self.generation && self.carapace_info.take().is_some() {
                    self.redraw_if_prompt(effects);
                }
            }
            SourceId::CommandKnowledge => {
                let is_info = self
                    .info_query
                    .as_ref()
                    .is_some_and(|(asked, _)| *asked == generation);
                if is_info && generation == self.generation && self.knowledge_info.take().is_some()
                {
                    self.redraw_if_prompt(effects);
                }
            }
            _ => {}
        }
    }

    /// Suggests the newest local history entry extending the buffer.
    pub(super) fn local_ghost(&mut self) {
        let text = self.editor.text();
        let suggestion = self.history.latest_with_prefix(text).map(str::to_owned);
        self.ghost.set_suggestion(text, suggestion);
    }

    pub(super) fn bump_generation(&mut self, effects: &mut Vec<Effect>) {
        self.generation = self.generation.next();
        effects.push(Effect::CancelQueries {
            before: self.generation,
        });
    }
}
