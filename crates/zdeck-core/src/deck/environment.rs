//! Live host environment updates: the output editor and external commands.
//!
//! The host resolves both outside the reducer, from the shell's `$PATH`,
//! `$VISUAL`, and `$EDITOR`, so a freshly installed tool becomes usable at the
//! next prompt without restarting `zdeck`.

use super::Deck;
use crate::complete;
use crate::proto::{
    CursorContext, CursorPositionKind, Effect, Mode, QueryKind, QueryRequest, SourceId,
};

impl Deck {
    /// Switches the editor offered for file locations in command output.
    pub(super) fn on_output_editor(&mut self, editor: String, effects: &mut Vec<Effect>) {
        if self.config.output_editor == editor {
            return;
        }
        self.config.output_editor = editor;
        self.redraw_if_prompt(effects);
    }

    /// Replaces the known external commands after a background `$PATH` scan.
    ///
    /// An empty scan is ignored: an unreadable `$PATH` must not mark every
    /// command on the line as unknown. Redrawing recomputes command validity.
    pub(super) fn on_external_commands(
        &mut self,
        mut commands: Vec<String>,
        effects: &mut Vec<Effect>,
    ) {
        commands.retain(|name| !name.is_empty());
        commands.sort_unstable();
        commands.dedup();
        if commands.is_empty() || commands == self.names.commands {
            return;
        }
        self.names.commands = commands;
        self.refresh_command_completions(effects);
        self.redraw_if_prompt(effects);
    }

    /// Brings command-position completions in line with `names.commands`.
    ///
    /// Commands that disappeared leave the menu at once. New ones come from the
    /// `PATH` provider, which also knows their directory and description; its
    /// reply merges into the current menu.
    fn refresh_command_completions(&mut self, effects: &mut Vec<Effect>) {
        // A closed menu that still holds rows was dismissed; leave it closed.
        let dismissed = !self.menu.is_open() && !self.menu.items().is_empty();
        if self.session.mode() != Mode::Prompt || self.overlay.is_some() || dismissed {
            return;
        }
        let Some(context) = self
            .completion_ctx
            .clone()
            .filter(|ctx| ctx.position_kind == CursorPositionKind::CommandPosition)
        else {
            return;
        };
        self.drop_missing_commands(&context);
        self.generation = self.generation.next();
        effects.push(Effect::CancelQueries {
            before: self.generation,
        });
        effects.push(Effect::StartQuery(QueryRequest {
            generation: self.generation,
            source: SourceId::PathCommands,
            kind: QueryKind::Complete {
                context,
                cwd: self.last_meta.cwd.clone(),
                explicit: false,
            },
        }));
    }

    /// Removes `PATH` candidates whose command is no longer installed.
    fn drop_missing_commands(&mut self, context: &CursorContext) {
        let commands = &self.names.commands;
        let raw = self.raw_candidates.materialize(&self.menu);
        let before = raw.len();
        raw.retain(|candidate| {
            candidate.source != SourceId::PathCommands
                || commands.binary_search(&candidate.display).is_ok()
        });
        if raw.len() == before {
            return;
        }
        let ranked = complete::merge_and_rank(raw, &context.current_word, &context.position_kind);
        self.menu.update_candidates(ranked, self.max_rows());
    }
}
