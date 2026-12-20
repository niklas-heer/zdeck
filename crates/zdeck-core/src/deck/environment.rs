//! Live host environment updates: the output editor and external commands.
//!
//! The host resolves both outside the reducer, from the shell's `$PATH`,
//! `$VISUAL`, and `$EDITOR`, so a freshly installed tool becomes usable at the
//! next prompt without restarting `zdeck`.
//!
//! Known external commands come from three places, kept apart so that no
//! stale source can hide what another one found:
//!
//! - the shell's `names` frame (Zsh's command hash, stale until `rehash`),
//! - the host's last `$PATH` scan, and
//! - commands confirmed one at a time since that scan: a
//!   [`QueryKind::ResolveCommand`] answer, or a command accepted from the
//!   `PATH` menu.
//!
//! [`ShellNames::commands`](crate::ShellNames::commands) is their sorted union.
//! A command word that still looks unknown is asked about once per name and
//! *names epoch* (a new `names` frame or scan starts one), so the line
//! converges to the truth without waiting for the next prompt.

use std::collections::{BTreeMap, BTreeSet};

use super::Deck;
use crate::complete;
use crate::proto::{
    CursorContext, CursorPositionKind, Effect, Generation, Mode, QueryKind, QueryRequest,
    ShellNames, SourceId,
};
use crate::syntax;

/// How often one name may be asked about in one names epoch without an answer.
///
/// The host drops queries of older generations, so an ask made just before a
/// keystroke can vanish; a later pause asks again, but never forever.
const MAX_RESOLVE_ASKS: u8 = 3;

/// Upper bound of names asked about in one pass, for pathological lines.
const MAX_RESOLVE_BATCH: usize = 8;

/// External command names from every source, plus the per-epoch lookup memo.
#[derive(Debug, Clone, Default)]
pub(super) struct CommandSources {
    /// Commands from the shell's last `names` frame, sorted.
    shell: Vec<String>,
    /// Commands from the last host `$PATH` scan, sorted.
    scanned: Vec<String>,
    /// Commands confirmed one by one since the last scan.
    confirmed: BTreeSet<String>,
    /// Names asked about this epoch without an answer yet.
    asked: BTreeMap<String, Ask>,
    /// Names the host could not find on `$PATH` this epoch.
    unresolved: BTreeSet<String>,
    /// Typing generation when the current names epoch started.
    epoch_start: Generation,
    /// Names whose previous-epoch ask used [`Self::epoch_start`] and may still
    /// be answered. Asking them again in that generation would make the stale
    /// answer indistinguishable from the fresh one.
    carried: BTreeSet<String>,
}

/// Lookups of one name in one names epoch.
#[derive(Debug, Clone, Copy)]
struct Ask {
    /// Generation of the first ask this epoch.
    first: Generation,
    /// Generation of the latest ask.
    latest: Generation,
    /// Number of asks.
    count: u8,
}

impl CommandSources {
    /// Starts a new names epoch at `generation`: every unknown word may be
    /// asked about again.
    fn new_epoch(&mut self, generation: Generation) {
        self.carried = std::mem::take(&mut self.asked)
            .into_iter()
            .filter(|(_, ask)| ask.latest == generation)
            .map(|(name, _)| name)
            .collect();
        self.unresolved.clear();
        self.epoch_start = generation;
    }

    /// Whether an answer about `name` for a query of `generation` belongs to
    /// an ask of the current names epoch.
    ///
    /// An answer to an earlier epoch's ask was computed against a `$PATH`
    /// that may no longer apply (a `direnv` directory just left, say).
    fn answers_current_ask(&self, name: &str, generation: Generation) -> bool {
        self.asked
            .get(name)
            .is_some_and(|ask| ask.first <= generation && generation <= ask.latest)
    }

    /// Sorted, deduplicated union of every source.
    fn union(&self) -> Vec<String> {
        let mut all: Vec<String> = self
            .shell
            .iter()
            .chain(&self.scanned)
            .chain(&self.confirmed)
            .cloned()
            .collect();
        all.sort_unstable();
        all.dedup();
        all
    }
}

/// Whether `name` is a plain command word the host can look up on `$PATH`.
fn is_plain_command(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('/')
        && !name.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}

/// Sorts and deduplicates a command list, dropping empty names.
fn normalized(mut commands: Vec<String>) -> Vec<String> {
    commands.retain(|name| !name.is_empty());
    commands.sort_unstable();
    commands.dedup();
    commands
}

impl Deck {
    /// Switches the editor offered for file locations in command output.
    pub(super) fn on_output_editor(&mut self, editor: String, effects: &mut Vec<Effect>) {
        if self.config.output_editor == editor {
            return;
        }
        self.config.output_editor = editor;
        self.redraw_if_prompt(effects);
    }

    /// Installs the shell's symbol tables from a `names` frame.
    ///
    /// The frame's command list only replaces the shell's own share: commands a
    /// scan or a lookup found stay known. A changed `$PATH` makes the previous
    /// scan meaningless, so it is dropped until the host rescans.
    pub(super) fn install_names(&mut self, mut names: ShellNames) {
        if self.names.path.is_some() && names.path != self.names.path {
            self.commands.scanned.clear();
            self.commands.confirmed.clear();
        }
        self.commands.shell = normalized(std::mem::take(&mut names.commands));
        names.commands = std::mem::take(&mut self.names.commands);
        self.names = names;
        self.typo_cache.take();
        self.rebuild_commands();
        self.commands.new_epoch(self.generation);
    }

    /// Replaces the scanned external commands after a background `$PATH` scan.
    ///
    /// An empty scan is ignored: an unreadable `$PATH` must not mark every
    /// command on the line as unknown. Redrawing recomputes command validity.
    pub(super) fn on_external_commands(
        &mut self,
        commands: Vec<String>,
        effects: &mut Vec<Effect>,
    ) {
        let commands = normalized(commands);
        if commands.is_empty() || commands == self.commands.scanned {
            return;
        }
        self.commands.scanned = commands;
        // The scan saw the live `$PATH`, so earlier one-off confirmations are
        // either in it or gone.
        self.commands.confirmed.clear();
        self.commands.new_epoch(self.generation);
        if !self.rebuild_commands() {
            return;
        }
        self.refresh_command_completions(effects);
        self.redraw_if_prompt(effects);
        self.resolve_unknown_commands(effects);
    }

    /// Recomputes `names.commands` from every source; returns whether it changed.
    fn rebuild_commands(&mut self) -> bool {
        let union = self.commands.union();
        if union == self.names.commands {
            return false;
        }
        self.names.commands = union;
        self.typo_cache.take();
        true
    }

    /// Marks `name` as an installed external command; returns whether it was new.
    pub(super) fn learn_command(&mut self, name: &str) -> bool {
        if !is_plain_command(name)
            || self
                .names
                .commands
                .binary_search_by(|known| known.as_str().cmp(name))
                .is_ok()
        {
            return false;
        }
        self.commands.confirmed.insert(name.to_owned());
        self.commands.asked.remove(name);
        self.commands.unresolved.remove(name);
        self.rebuild_commands()
    }

    /// Asks the host about every command word on the line that looks unknown.
    ///
    /// Each name is asked at most once per names epoch while its answer can
    /// still arrive; a lost answer (the host drops queries of older
    /// generations) allows a few more asks at later pauses.
    pub(super) fn resolve_unknown_commands(&mut self, effects: &mut Vec<Effect>) {
        if self.session.mode() != Mode::Prompt || self.overlay.is_some() || self.editor.is_empty() {
            return;
        }
        let unknown =
            syntax::unknown_commands(self.editor.text(), Some(self.editor.cursor()), &self.names);
        let generation = self.generation;
        for name in unknown
            .into_iter()
            .filter(|name| is_plain_command(name))
            .take(MAX_RESOLVE_BATCH)
        {
            if self.commands.unresolved.contains(&name)
                || (generation == self.commands.epoch_start
                    && self.commands.carried.contains(&name))
            {
                continue;
            }
            let ask = match self.commands.asked.get(&name) {
                Some(ask) if ask.latest == generation || ask.count >= MAX_RESOLVE_ASKS => continue,
                Some(&ask) => Ask {
                    latest: generation,
                    count: ask.count.saturating_add(1),
                    ..ask
                },
                None => Ask {
                    first: generation,
                    latest: generation,
                    count: 1,
                },
            };
            self.commands.asked.insert(name.clone(), ask);
            effects.push(Effect::StartQuery(QueryRequest {
                generation,
                source: SourceId::PathCommands,
                kind: QueryKind::ResolveCommand { name },
            }));
        }
    }

    /// Applies the host's answer to [`QueryKind::ResolveCommand`] asked in
    /// `generation`.
    ///
    /// Not tied to the live typing generation: a command is installed or not,
    /// whatever the user typed since. It is tied to the names epoch, though:
    /// only an answer to an ask still open in this epoch counts, so a lookup
    /// against a `$PATH` that has since changed cannot mark a command valid.
    pub(super) fn on_command_resolved(
        &mut self,
        generation: Generation,
        name: String,
        found: bool,
        effects: &mut Vec<Effect>,
    ) {
        if !self.commands.answers_current_ask(&name, generation) {
            return;
        }
        if !found {
            self.commands.asked.remove(&name);
            self.commands.unresolved.insert(name);
            return;
        }
        if !self.learn_command(&name) {
            return;
        }
        self.start_discovery_for_learned(&name, effects);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_commands_exclude_paths_and_blanks() {
        assert!(is_plain_command("cursor-agent"));
        assert!(!is_plain_command(""));
        assert!(!is_plain_command("./run"));
        assert!(!is_plain_command("a b"));
        assert!(!is_plain_command("a\u{7}"));
    }

    #[test]
    fn union_is_sorted_and_deduplicated() {
        let sources = CommandSources {
            shell: vec!["git".into(), "zsh".into()],
            scanned: vec!["agent".into(), "git".into()],
            confirmed: BTreeSet::from(["cursor-agent".to_owned()]),
            ..CommandSources::default()
        };
        assert_eq!(sources.union(), ["agent", "cursor-agent", "git", "zsh"]);
    }
}
