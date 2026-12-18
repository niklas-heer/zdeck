//! Completion menu: triggering providers, merging candidates, Tab
//! behavior, acceptance with quoting, and the info panel query.

use std::collections::HashSet;

use super::{Deck, InfoKey};
use crate::complete;
use crate::proto::{
    Action, Candidate, CandidateKind, CursorContext, CursorPositionKind, Effect, PackageQuery,
    QueryKind, QueryRequest, QuoteState, ShellRequest, SourceId, Suffix, TimerId,
};
use crate::{info, syntax};

/// After an edit, the menu already owns the surviving candidates. Only copy
/// them if a reply actually arrives before the next debounced request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CandidateBatch(Option<Vec<Candidate>>);

impl CandidateBatch {
    pub(super) const fn new() -> Self {
        Self(Some(Vec::new()))
    }

    pub(super) fn clear(&mut self) {
        *self = Self::new();
    }

    pub(super) fn use_menu(&mut self) {
        self.0 = None;
    }

    pub(super) fn materialize(&mut self, menu: &crate::menu::MenuState) -> &mut Vec<Candidate> {
        self.0
            .get_or_insert_with(|| menu.items().iter().map(|r| r.candidate.clone()).collect())
    }
}

impl Deck {
    /// Merges a provider batch for the current generation into the menu.
    pub(super) fn merge_candidates(
        &mut self,
        mut items: Vec<Candidate>,
        effects: &mut Vec<Effect>,
    ) {
        if self.package_query_active {
            // A shell or external answer may still arrive for a word that only
            // turned out to be a package once the aliases were known.
            items.retain(|item| {
                matches!(
                    item.source,
                    SourceId::Packages | SourceId::Plugin | SourceId::Builtin
                ) && is_insertable(item)
            });
        }
        if self.overlay.is_some() || items.is_empty() {
            return;
        }
        let Some(ctx) = self.completion_ctx.as_ref() else {
            return;
        };
        items.retain(|item| item.source != SourceId::Discovery || discovery_fits(item, ctx));
        if items.is_empty() {
            return;
        }
        match ctx.position_kind {
            CursorPositionKind::CommandPosition => enrich_command_candidates(&mut items),
            CursorPositionKind::FlagName | CursorPositionKind::SubcommandOrArg => {
                info::complete::enrich(ctx, &self.names, &mut items);
            }
            _ => {}
        }
        let raw = self.raw_candidates.materialize(&self.menu);
        if raw.is_empty() {
            *raw = items;
        } else {
            raw.extend(items);
        }
        self.show_raw_candidates(effects);
    }

    /// Applies the package catalog's answer for the current word, replacing
    /// every earlier package row. Without any match the menu closes, so rows
    /// for a previous spelling never linger.
    pub(super) fn on_package_candidates(
        &mut self,
        mut items: Vec<Candidate>,
        truncated: bool,
        effects: &mut Vec<Effect>,
    ) {
        if !self.package_query_active || self.overlay.is_some() {
            return;
        }
        self.package_query_pending = false;
        self.package_results_truncated = truncated;
        items.retain(|item| complete::is_safe_package_name(&item.value));
        let raw = self.raw_candidates.materialize(&self.menu);
        raw.retain(|item| item.source != SourceId::Packages);
        raw.extend(items);
        self.show_raw_candidates(effects);
    }

    /// Settles a failed catalog search: plugin rows complete as usual, while
    /// package rows left from an earlier answer count as an incomplete list.
    pub(super) fn on_package_error(&mut self) {
        if self.package_query_active {
            self.package_query_pending = false;
            self.package_results_truncated = self
                .menu
                .items()
                .iter()
                .any(|row| row.candidate.source == SourceId::Packages);
        }
    }

    /// Ranks every raw candidate for the current word and shows the result.
    fn show_raw_candidates(&mut self, effects: &mut Vec<Effect>) {
        let Some(ctx) = self.completion_ctx.as_ref() else {
            return;
        };
        let raw = self.raw_candidates.materialize(&self.menu);
        let ranked = if ctx.position_kind == CursorPositionKind::FlagName {
            rank_flag_candidates(raw, &ctx.current_word, &ctx.position_kind)
        } else {
            complete::merge_and_rank(raw, &ctx.current_word, &ctx.position_kind)
        };
        if self.menu.is_open() {
            self.menu.update_candidates(ranked, self.max_rows());
        } else {
            self.menu.open_with(ranked, false);
        }
        self.redraw(effects);
    }

    pub(super) fn navigate_menu(&mut self, action: &Action) {
        let max = self.max_rows();
        match action {
            Action::MenuNext => self.menu.select_next(max),
            Action::MenuPrev => self.menu.select_prev(max),
            Action::MenuPageDown => self.menu.page_down(max),
            Action::MenuPageUp => self.menu.page_up(max),
            _ => {}
        }
    }

    /// Tab: the first press per generation always asks live Zsh completion,
    /// even when the speculative menu is already open. Package names are the
    /// exception: only the package catalog and plugins complete them.
    pub(super) fn tab_complete(&mut self, effects: &mut Vec<Effect>) {
        if !self.menu.is_open() {
            self.start_completion(true, effects);
            return;
        }
        if self.package_query_active {
            // Never ask the shell about packages: its completion can run the
            // package manager. An unanswered or truncated search may hide other
            // matches, so nothing is inserted on its evidence.
            if self.package_query_pending {
                if self.last_package_query_gen != Some(self.generation) {
                    // After an edit (for example in quiet focus mode or before
                    // debounce fires), explicitly refresh the catalog query.
                    self.start_completion(true, effects);
                }
                self.menu.select_next(self.max_rows());
                self.redraw(effects);
                return;
            }
            if self.package_results_truncated {
                self.menu.select_next(self.max_rows());
                self.redraw(effects);
                return;
            }
        } else if self.last_zsh_complete_gen != Some(self.generation) {
            // Keep the buffer unchanged so Zsh's answer (same generation)
            // merges into this menu; the next Tab inserts or accepts.
            self.send_zsh_complete(effects);
            self.menu.select_next(self.max_rows());
            self.redraw(effects);
            return;
        }
        if let [only] = self.menu.items() {
            let candidate = only.candidate.clone();
            self.accept_candidate(&candidate, effects);
            return;
        }
        let ctx = syntax::cursor_context(self.editor.text(), self.editor.cursor());
        let lcp = complete::longest_common_prefix(self.menu.items());
        if lcp.len() > ctx.current_word.len() && lcp.starts_with(&ctx.current_word) {
            let insert = quote_for_insert(ctx.in_quotes, &lcp, Suffix::None);
            self.editor.replace_span(ctx.replace_span, &insert);
            self.on_buffer_changed(effects);
            return;
        }
        self.menu.select_next(self.max_rows());
        self.redraw(effects);
    }

    /// Starts every completion provider for the current cursor context.
    pub(super) fn start_completion(&mut self, explicit: bool, effects: &mut Vec<Effect>) {
        if self.workspace.quiet && !explicit {
            return;
        }
        let ctx = syntax::cursor_context(self.editor.text(), self.editor.cursor());
        effects.push(Effect::CancelTimer(TimerId::COMPLETION_DEBOUNCE));
        self.raw_candidates.clear();
        self.reset_package_query();
        if let Some(query) = complete::detect_package_query(&ctx, &self.names) {
            self.start_package_completion(ctx, query, explicit, effects);
            return;
        }
        let cwd = self.last_meta.cwd.clone();
        let mut sources = vec![SourceId::Filesystem, SourceId::PathCommands];
        if self.names_pending() {
            // Defer external tool lookups (Carapace, plugins, Zoxide, Cobra) until
            // the matching `Names` frame arrives so a new `cwd` never runs against
            // a previous repository's `$PATH`.
            self.deferred_completion = Some((self.generation, explicit));
        } else {
            self.deferred_completion = None;
            sources.push(SourceId::Carapace);
            if self.config.plugins_enabled {
                sources.push(SourceId::Plugin);
            }
            if ctx.position_kind == CursorPositionKind::DirectoryArg {
                sources.push(SourceId::Zoxide);
            }
            // Cobra runs the command binary itself, so only an explicit Tab on an
            // argument of a real external command may probe it.
            if explicit && self.cobra_applies(&ctx) {
                sources.push(SourceId::Cobra);
            }
        }
        for source in sources {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source,
                kind: QueryKind::Complete {
                    context: ctx.clone(),
                    cwd: cwd.clone(),
                    explicit,
                },
            }));
        }
        if self.deferred_completion.is_none() {
            self.push_discovery_completion(&ctx, explicit, effects);
        }
        if explicit {
            self.send_zsh_complete(effects);
        }
        let builtins = if ctx.position_kind == CursorPositionKind::CommandPosition {
            self.name_candidates()
        } else {
            info::complete::builtin_candidates_with_names(&ctx, &self.names)
        };
        self.completion_ctx = Some(ctx);
        self.merge_candidates(builtins, effects);
    }

    /// Completes a package name from the package catalog and plugins only.
    ///
    /// Paths, shell completion, and spec engines would bury or delay the
    /// catalog's answer, so none of them run.
    fn start_package_completion(
        &mut self,
        ctx: CursorContext,
        query: PackageQuery,
        explicit: bool,
        effects: &mut Vec<Effect>,
    ) {
        self.package_query_active = true;
        self.package_query_pending = true;
        self.last_package_query_gen = Some(self.generation);
        if self.names_pending() {
            // Aliases and `$PATH` may be about to change which manager runs.
            self.deferred_completion = Some((self.generation, explicit));
        } else {
            self.deferred_completion = None;
            self.query_packages(&ctx, query, explicit, effects);
        }
        self.completion_ctx = Some(ctx);
    }

    /// Dispatches the catalog search and the plugins for one package word.
    fn query_packages(
        &self,
        ctx: &CursorContext,
        query: PackageQuery,
        explicit: bool,
        effects: &mut Vec<Effect>,
    ) {
        effects.push(Effect::StartQuery(QueryRequest {
            generation: self.generation,
            source: SourceId::Packages,
            kind: QueryKind::Packages(query),
        }));
        if self.config.plugins_enabled {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source: SourceId::Plugin,
                kind: QueryKind::Complete {
                    context: ctx.clone(),
                    cwd: self.last_meta.cwd.clone(),
                    explicit,
                },
            }));
        }
    }

    /// Forgets the package search of the previous completion word.
    pub(super) const fn reset_package_query(&mut self) {
        self.package_query_active = false;
        self.package_query_pending = false;
        self.package_results_truncated = false;
        self.last_package_query_gen = None;
    }

    /// Refilters the open menu after an edit, or closes it when the edit moved
    /// to or from a package word its rows do not belong to.
    pub(super) fn refilter_menu(&mut self, ctx: CursorContext) {
        let package = complete::detect_package_query(&ctx, &self.names).is_some();
        if package || self.package_query_active {
            let same_word = self.completion_ctx.as_ref().is_some_and(|old| {
                old.word_index == ctx.word_index && old.replace_span.start == ctx.replace_span.start
            });
            if !(package && self.package_query_active && same_word) {
                self.menu.close();
                self.raw_candidates.clear();
                self.completion_ctx = None;
                self.reset_package_query();
                return;
            }
            // The catalog has not seen this spelling yet, so a single local
            // match proves nothing.
            self.package_query_pending = true;
        }
        self.menu
            .refilter(&ctx.current_word, &ctx.position_kind, self.max_rows());
        self.raw_candidates.use_menu();
        self.completion_ctx = Some(ctx);
    }

    /// Whether a Cobra `__complete` probe may run for `ctx`: the cursor is on
    /// an argument and the command word is not a shell function, alias, or
    /// builtin (which would never reach a Cobra binary).
    fn cobra_applies(&self, ctx: &CursorContext) -> bool {
        if ctx.word_index < 1 {
            return false;
        }
        let Some(command) = ctx.command.as_deref() else {
            return false;
        };
        let names = &self.names;
        ![&names.functions, &names.aliases, &names.builtins]
            .iter()
            .any(|list| list.iter().any(|name| name == command))
    }

    /// Asks live Zsh completion for the current buffer and generation.
    pub(super) fn send_zsh_complete(&mut self, effects: &mut Vec<Effect>) {
        self.last_zsh_complete_gen = Some(self.generation);
        effects.push(Effect::SendShell(ShellRequest::Complete {
            generation: self.generation,
            buffer: self.editor.text().to_owned(),
            cursor: self.editor.cursor(),
        }));
    }

    /// Synthesizes command-position candidates from live shell names.
    pub(super) fn name_candidates(&self) -> Vec<Candidate> {
        let mut out = Vec::with_capacity(
            self.names
                .aliases
                .len()
                .saturating_add(self.names.functions.len())
                .saturating_add(self.names.builtins.len()),
        );
        for name in &self.names.aliases {
            let description = self
                .names
                .alias_values
                .get(name)
                .filter(|body| !body.is_empty())
                .map(|body| format!("→ {body}"));
            out.push(Candidate {
                value: name.clone(),
                display: name.clone(),
                description,
                tag: Some("aliases".to_owned()),
                kind: CandidateKind::Alias,
                source: SourceId::Builtin,
                weight: None,
                suffix: Suffix::Space,
            });
        }
        for name in &self.names.functions {
            out.push(Candidate {
                value: name.clone(),
                display: name.clone(),
                description: None,
                tag: Some("functions".to_owned()),
                kind: CandidateKind::Function,
                source: SourceId::Builtin,
                weight: None,
                suffix: Suffix::Space,
            });
        }
        for name in &self.names.builtins {
            let description = info::builtin::lookup(name)
                .map(|spec| spec.summary)
                .or_else(|| info::builtin::builtin_summary(name))
                .map(str::to_owned);
            out.push(Candidate {
                value: name.clone(),
                display: name.clone(),
                description,
                tag: Some("builtins".to_owned()),
                kind: CandidateKind::Builtin,
                source: SourceId::Builtin,
                weight: None,
                suffix: Suffix::Space,
            });
        }
        out
    }

    pub(super) fn start_info_query(&mut self, effects: &mut Vec<Effect>) {
        if !self.show_info {
            return;
        }
        let Some(ctx) = self.completion_ctx.as_ref() else {
            return;
        };
        let key = info_key(ctx);
        let (Some(command), subcommands) = key.clone() else {
            return;
        };
        let flag = info_flag(ctx);
        let discovery = (!self.names_pending() && !self.package_query_active)
            .then(|| self.discovery_info_request(ctx, flag.clone()))
            .flatten();
        self.info_query = Some((self.generation, key));
        let kind = QueryKind::CommandInfo {
            command,
            subcommands,
            flag,
        };
        if !self.names_pending() && !self.package_query_active {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source: SourceId::Carapace,
                kind: kind.clone(),
            }));
        }
        if let Some(request) = discovery {
            effects.push(Effect::StartQuery(request));
        }
        if self.config.command_knowledge {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source: SourceId::CommandKnowledge,
                kind,
            }));
        }
    }

    /// Dispatches external completion queries that waited for a pending `Names` frame.
    pub(super) fn flush_deferred_completion(&mut self, effects: &mut Vec<Effect>) {
        let Some((generation, explicit)) = self.deferred_completion.take() else {
            return;
        };
        if generation != self.generation
            || self.session.mode() != crate::proto::Mode::Prompt
            || self.overlay.is_some()
        {
            return;
        }
        let Some(ctx) = self.completion_ctx.clone() else {
            return;
        };
        let package = complete::detect_package_query(&ctx, &self.names);
        if package.is_some() != self.package_query_active {
            // The new aliases changed what this word completes: start over.
            self.menu.close();
            self.start_completion(explicit, effects);
            self.start_info_query(effects);
            self.redraw(effects);
            return;
        }
        if let Some(query) = package {
            self.query_packages(&ctx, query, explicit, effects);
            self.start_info_query(effects);
            return;
        }
        let cwd = self.last_meta.cwd.clone();
        let mut sources = vec![SourceId::Carapace];
        if self.config.plugins_enabled {
            sources.push(SourceId::Plugin);
        }
        if ctx.position_kind == CursorPositionKind::DirectoryArg {
            sources.push(SourceId::Zoxide);
        }
        if explicit && self.cobra_applies(&ctx) {
            sources.push(SourceId::Cobra);
        }
        for source in sources {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source,
                kind: QueryKind::Complete {
                    context: ctx.clone(),
                    cwd: cwd.clone(),
                    explicit,
                },
            }));
        }
        self.push_discovery_completion(&ctx, explicit, effects);
        self.start_info_query(effects);
    }

    /// Asks Discovery for the subcommands and flags of the command at `ctx`,
    /// when it is a plain installed command without a curated spec.
    ///
    /// The caller decides whether `$PATH` is settled (no pending `Names`).
    fn push_discovery_completion(
        &self,
        ctx: &CursorContext,
        explicit: bool,
        effects: &mut Vec<Effect>,
    ) {
        if !matches!(
            ctx.position_kind,
            CursorPositionKind::SubcommandOrArg | CursorPositionKind::FlagName
        ) {
            return;
        }
        let Some(context) = self.discovery_context(ctx) else {
            return;
        };
        effects.push(Effect::StartQuery(QueryRequest {
            generation: self.generation,
            source: SourceId::Discovery,
            kind: QueryKind::Complete {
                context,
                cwd: self.last_meta.cwd.clone(),
                explicit,
            },
        }));
    }

    /// Builds the Discovery `CommandInfo` request for `ctx`, if it applies.
    fn discovery_info_request(
        &self,
        ctx: &CursorContext,
        flag: Option<String>,
    ) -> Option<QueryRequest> {
        let context = self.discovery_context(ctx)?;
        let (Some(command), subcommands) = info_key(&context) else {
            return None;
        };
        Some(QueryRequest {
            generation: self.generation,
            source: SourceId::Discovery,
            kind: QueryKind::CommandInfo {
                command,
                subcommands,
                flag,
            },
        })
    }

    /// Starts Discovery for the open completion once `name` turned out to be
    /// installed, so a command found mid-line gains its subcommands at once.
    pub(super) fn start_discovery_for_learned(&self, name: &str, effects: &mut Vec<Effect>) {
        if self.session.mode() != crate::proto::Mode::Prompt
            || self.overlay.is_some()
            || self.names_pending()
            || self.package_query_active
            || self.deferred_completion.is_some()
        {
            return;
        }
        let Some(ctx) = self.completion_ctx.as_ref() else {
            return;
        };
        if self
            .discovery_context(ctx)
            .is_none_or(|context| context.command.as_deref() != Some(name))
        {
            return;
        }
        self.push_discovery_completion(ctx, false, effects);
        if self.show_info
            && self
                .info_query
                .as_ref()
                .is_some_and(|(asked, _)| *asked == self.generation)
            && let Some(request) = self.discovery_info_request(ctx, info_flag(ctx))
        {
            effects.push(Effect::StartQuery(request));
        }
    }

    /// The context Discovery sees for `ctx`: the real command first, behind
    /// precommand wrappers and a simple alias.
    ///
    /// `None` unless discovery is enabled, the cursor is past the command word,
    /// and that command is a plain installed external command without a
    /// curated built-in spec (those are richer than any `--help` parse).
    pub(super) fn discovery_context(&self, ctx: &CursorContext) -> Option<CursorContext> {
        if !self.config.command_discovery {
            return None;
        }
        let start = info::argv::command_start(&ctx.words)?;
        if start.redirected || start.index >= ctx.word_index {
            return None;
        }
        let typed = ctx.words.get(start.index)?;
        let expansion = self.alias_expansion(typed);
        let mut words = expansion.clone().unwrap_or_else(|| vec![typed.clone()]);
        let command = words.first()?.clone();
        let names = &self.names;
        let shadowed = |list: &[String]| list.contains(&command);
        let alias_ok = expansion.is_some() && command == *typed;
        if command.contains('/')
            || names.commands.binary_search(&command).is_err()
            || shadowed(&names.functions)
            || shadowed(&names.builtins)
            || (shadowed(&names.aliases) && !alias_ok)
            || info::builtin::lookup(&command).is_some()
        {
            return None;
        }
        let replaced = words.len();
        words.extend(
            ctx.words
                .iter()
                .skip(start.index.saturating_add(1))
                .cloned(),
        );
        let word_index = ctx
            .word_index
            .saturating_sub(start.index)
            .saturating_sub(1)
            .saturating_add(replaced);
        Some(CursorContext {
            command: Some(command),
            words,
            word_index,
            ..ctx.clone()
        })
    }

    /// Words of a simple alias body (`k` → `kubectl`, `gst` → `git status`).
    ///
    /// Bodies with quotes, expansions, or operators are left alone: only the
    /// shell can tell what they run.
    fn alias_expansion(&self, word: &str) -> Option<Vec<String>> {
        if !self.names.aliases.iter().any(|alias| alias == word) {
            return None;
        }
        let body = self.names.alias_values.get(word)?;
        let simple = body.chars().all(|ch| {
            ch.is_alphanumeric()
                || ch == ' '
                || matches!(ch, '-' | '_' | '.' | '=' | ':' | ',' | '+' | '@' | '%')
        });
        if !simple {
            return None;
        }
        let words: Vec<String> = body.split_whitespace().map(str::to_owned).collect();
        (!words.is_empty()).then_some(words)
    }

    pub(super) fn accept_selected(&mut self, effects: &mut Vec<Effect>) {
        let Some(candidate) = self
            .menu
            .selected_candidate()
            .map(|ranked| ranked.candidate.clone())
        else {
            self.menu.close();
            self.redraw(effects);
            return;
        };
        self.accept_candidate(&candidate, effects);
    }

    /// Replaces the word under the cursor with `candidate` plus its suffix. Never submits.
    ///
    /// Inside an open quote the opening quote is preserved and the value is
    /// escaped for that quote kind; the quote is closed before a trailing
    /// space and kept open after a directory slash. A menu whose word no
    /// longer matches the buffer is closed without inserting.
    pub(super) fn accept_candidate(&mut self, candidate: &Candidate, effects: &mut Vec<Effect>) {
        let ctx = syntax::cursor_context(self.editor.text(), self.editor.cursor());
        self.menu.close();
        if self
            .completion_ctx
            .as_ref()
            .is_some_and(|stored| stored.replace_span != ctx.replace_span)
        {
            self.raw_candidates.clear();
            self.completion_ctx = None;
            self.redraw(effects);
            return;
        }
        if !is_insertable(candidate) {
            self.redraw(effects);
            return;
        }
        // A command offered from `PATH` exists, whatever the last scan said.
        if matches!(
            ctx.position_kind,
            CursorPositionKind::CommandPosition | CursorPositionKind::Empty
        ) && (candidate.source == SourceId::PathCommands
            || matches!(
                candidate.kind,
                CandidateKind::Command | CandidateKind::UserCommand
            ))
        {
            self.learn_command(&candidate.value);
        }
        let replacement = quote_for_insert(ctx.in_quotes, &candidate.value, candidate.suffix);
        self.editor.replace_span(ctx.replace_span, &replacement);
        self.on_buffer_changed(effects);
    }
}

/// Whether accepting `candidate` inserts only text that is safe unquoted.
///
/// Package names come from remote catalogs, so one that could change the
/// command line is never inserted.
fn is_insertable(candidate: &Candidate) -> bool {
    candidate.kind != CandidateKind::Package || complete::is_safe_package_name(&candidate.value)
}

/// Flag the info panel describes at `ctx`, if the cursor is on one or its value.
fn info_flag(ctx: &CursorContext) -> Option<String> {
    match &ctx.position_kind {
        CursorPositionKind::FlagValue { flag } => Some(flag.clone()),
        CursorPositionKind::FlagName => ctx.current_word.split('=').next().map(str::to_owned),
        _ => None,
    }
}

/// Whether a Discovery candidate suits the word being completed: flags only
/// once the word starts with `-`, subcommands only while it does not look
/// like a flag or a path.
fn discovery_fits(candidate: &Candidate, ctx: &CursorContext) -> bool {
    let word = ctx.current_word.as_str();
    let flag_word = word.starts_with('-');
    let path_word = word.contains('/') || word.starts_with('.') || word.starts_with('~');
    match candidate.kind {
        CandidateKind::Flag => flag_word,
        _ => !flag_word && !path_word,
    }
}

/// Command and subcommands describing the info panel's subject at `ctx`.
pub(super) fn info_key(ctx: &CursorContext) -> InfoKey {
    let subcommands = ctx
        .words
        .iter()
        .skip(1)
        .take(ctx.word_index.saturating_sub(1))
        .filter(|word| !word.starts_with('-'))
        .cloned()
        .collect();
    (ctx.command.clone(), subcommands)
}

/// Fills missing command-position descriptions from built-in specs and summaries.
fn enrich_command_candidates(items: &mut [Candidate]) {
    for candidate in items {
        if candidate.description.is_none()
            && matches!(
                candidate.kind,
                CandidateKind::Command | CandidateKind::UserCommand | CandidateKind::Builtin
            )
            && let Some(summary) = info::builtin::lookup(&candidate.value)
                .map(|spec| spec.summary)
                .or_else(|| {
                    (candidate.kind == CandidateKind::Builtin)
                        .then(|| info::builtin::builtin_summary(&candidate.value))
                        .flatten()
                })
        {
            candidate.description = Some(summary.to_owned());
        }
    }
}

/// Ranks flag candidates while dropping a built-in `--flag` when a real
/// provider already supplied `--flag=` (trailing `=` baked into `value`),
/// keeping deduplication order-independent across providers without cloning
/// the raw candidate list.
fn rank_flag_candidates(
    raw: &[Candidate],
    query: &str,
    position: &CursorPositionKind,
) -> Vec<complete::RankedCandidate> {
    let has_builtin_flag = raw
        .iter()
        .any(|cand| cand.source == SourceId::Builtin && cand.kind == CandidateKind::Flag);
    if !has_builtin_flag {
        return complete::merge_and_rank(raw, query, position);
    }
    let mut real_with_eq: HashSet<&str, complete::GroupHasher> = HashSet::default();
    for cand in raw {
        if cand.source != SourceId::Builtin
            && cand.kind == CandidateKind::Flag
            && let Some(stem) = cand.value.strip_suffix('=')
        {
            real_with_eq.insert(stem);
        }
    }
    if real_with_eq.is_empty() {
        return complete::merge_and_rank(raw, query, position);
    }
    let real_with_eq_ref = &real_with_eq;
    complete::merge_and_rank_refs(
        raw.iter().filter(move |cand| {
            !(cand.source == SourceId::Builtin
                && cand.kind == CandidateKind::Flag
                && real_with_eq_ref.contains(cand.value.as_str()))
        }),
        raw.len(),
        query,
        position,
    )
}

/// Builds the text inserted for a completion `value` plus `suffix`.
///
/// Unquoted words insert `value` verbatim. Inside an open quote, the opening
/// quote is kept, the backslash-escaped `value` is re-escaped for that quote
/// kind, and the quote is closed only before a trailing space.
#[must_use]
pub fn quote_for_insert(quote: QuoteState, value: &str, suffix: Suffix) -> String {
    let (open, close) = match quote {
        QuoteState::None => {
            let mut out = value.to_owned();
            match suffix {
                Suffix::Space => out.push(' '),
                Suffix::Slash if !out.ends_with('/') => out.push('/'),
                Suffix::None | Suffix::Slash => {}
                Suffix::Equals => out.push('='),
            }
            return out;
        }
        QuoteState::Single => ("'", "'"),
        QuoteState::Double => ("\"", "\""),
        QuoteState::AnsiC => ("$'", "'"),
    };
    let plain = unescape(value);
    let mut out = String::from(open);
    for ch in plain.chars() {
        match (quote, ch) {
            (QuoteState::Single, '\'') => out.push_str("'\\''"),
            (QuoteState::Double, '"' | '\\' | '$' | '`') | (QuoteState::AnsiC, '\'' | '\\') => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    match suffix {
        Suffix::Space => {
            out.push_str(close);
            out.push(' ');
        }
        Suffix::Slash if !plain.ends_with('/') => out.push('/'),
        Suffix::None | Suffix::Slash => {}
        Suffix::Equals => out.push('='),
    }
    out
}

/// Removes backslash escapes from a completion value.
fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            }
        } else {
            out.push(ch);
        }
    }
    out
}
