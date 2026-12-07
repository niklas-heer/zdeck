//! Canonical `zdeck` Morrow host interface and typed conversions over the
//! generated `morrow bindgen` contract ([`super::bindings`]).
//!
//! Plugins `import zdeck` and export `pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate>`.
//! Plugins may also declare `pub const COMMANDS: List<String> = ["git"]` so `zdeck`
//! can route completions in `O(1)` without launching the VM for unrelated commands.

use zdeck_core::{Candidate, CandidateKind, CursorContext, SourceId, Suffix};

use super::bindings;

/// Module name exposed to Morrow completer plugins.
pub const ZDECK_MODULE: &str = "zdeck";

/// Exported entry point every completer plugin must define.
pub const COMPLETE_EXPORT: &str = "complete";

/// Optional static `pub const` name declaring the commands a plugin handles.
pub const COMMANDS_CONST: &str = "COMMANDS";

/// Embedded Morrow source for the `zdeck` host interface module.
pub const ZDECK_INTERFACE: &str = "\
/// Host interface for zdeck, a shell completion engine that loads Morrow completer plugins.
///
/// The host implements every `extern fn` below and calls a plugin's `pub fn complete`.

/// What a completion candidate inserts.
pub enum Kind {
    Subcommand,
    Flag,
    Branch,
    File,
}

/// One row in the completion menu. Higher `weight` sorts first.
pub record Candidate {
    value: String,
    description: Option<String>,
    kind: Kind,
    weight: Int = 0,
}

/// The command line being completed.
pub record Context {
    words: List<String>,
    current: String,
    cwd: String,
}

/// Local branch names of the Git repository at `cwd`, most recently used first.
pub extern fn git_branches(cwd: String) -> List<String>

/// Remote names configured for the Git repository at `cwd`.
pub extern fn git_remotes(cwd: String) -> List<String>

/// Value of environment variable `name`, if the host chooses to expose it.
pub extern fn env(name: String) -> Option<String>
";

/// Converts a `zdeck` [`CursorContext`] and working directory into a typed Morrow [`bindings::Context`].
///
/// `words` carries the completed tokens strictly preceding the word under the cursor
/// (`context.words[..context.word_index]`), matching `zdeck.mr`'s contract.
#[must_use]
pub fn to_morrow_context(context: &CursorContext, cwd: &str) -> bindings::Context {
    let words = context
        .words
        .get(..context.word_index)
        .unwrap_or_default()
        .to_vec();
    bindings::Context {
        words,
        current: context.current_word.clone(),
        cwd: cwd.to_owned(),
    }
}

/// Converts typed Morrow [`bindings::Candidate`] rows into `zdeck_core::Candidate` rows.
///
/// Empty `value` rows are dropped and at most `max_candidates` rows are returned.
#[must_use]
pub fn from_morrow_candidates(
    rows: Vec<bindings::Candidate>,
    max_candidates: usize,
) -> Vec<Candidate> {
    let mut out = Vec::with_capacity(rows.len().min(max_candidates));
    for row in rows.into_iter().take(max_candidates) {
        if row.value.is_empty() {
            continue;
        }
        let description = row
            .description
            .map(|desc| desc.trim().to_owned())
            .filter(|desc| !desc.is_empty());
        let kind = match row.kind {
            bindings::Kind::Subcommand => CandidateKind::Subcommand,
            bindings::Kind::Flag => CandidateKind::Flag,
            bindings::Kind::Branch => CandidateKind::Branch,
            bindings::Kind::File => CandidateKind::File,
        };
        let weight = if row.weight > 0 {
            Some(u32::try_from(row.weight).unwrap_or(u32::MAX))
        } else {
            None
        };
        let suffix = if row.value.ends_with('/') || row.value.ends_with('=') {
            Suffix::None
        } else {
            Suffix::Space
        };
        out.push(Candidate {
            display: row.value.clone(),
            value: row.value,
            description,
            tag: None,
            kind,
            source: SourceId::Plugin,
            weight,
            suffix,
        });
    }
    out
}
