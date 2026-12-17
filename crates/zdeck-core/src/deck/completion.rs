//! Completion menu: triggering providers, merging candidates, Tab
//! behavior, acceptance with quoting, and the info panel query.

use std::collections::HashSet;

use super::{Deck, InfoKey};
use crate::complete;
use crate::proto::{
    Action, Candidate, CandidateKind, CursorContext, CursorPositionKind, Effect, QueryKind,
    QueryRequest, QuoteState, ShellRequest, SourceId, Suffix, TimerId,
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
        if self.overlay.is_some() || items.is_empty() {
            return;
        }
        let Some(ctx) = self.completion_ctx.as_ref() else {
            return;
        };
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
    /// even when the speculative menu is already open.
    pub(super) fn tab_complete(&mut self, effects: &mut Vec<Effect>) {
        if !self.menu.is_open() {
            self.start_completion(true, effects);
            return;
        }
        if self.last_zsh_complete_gen != Some(self.generation) {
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
        let flag = match &ctx.position_kind {
            CursorPositionKind::FlagValue { flag } => Some(flag.clone()),
            CursorPositionKind::FlagName => ctx.current_word.split('=').next().map(str::to_owned),
            _ => None,
        };
        self.info_query = Some((self.generation, key));
        let kind = QueryKind::CommandInfo {
            command,
            subcommands,
            flag,
        };
        if !self.names_pending() {
            effects.push(Effect::StartQuery(QueryRequest {
                generation: self.generation,
                source: SourceId::Carapace,
                kind: kind.clone(),
            }));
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
        self.start_info_query(effects);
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
        let replacement = quote_for_insert(ctx.in_quotes, &candidate.value, candidate.suffix);
        self.editor.replace_span(ctx.replace_span, &replacement);
        self.on_buffer_changed(effects);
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
