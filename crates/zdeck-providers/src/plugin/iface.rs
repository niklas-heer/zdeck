//! Canonical `zdeck` Morrow host interface and typed conversions over the
//! generated `morrow bindgen --mode stepped` contract ([`super::bindings`]).
//!
//! The canonical interface source (`ZDECK_INTERFACE`) is re-exported directly
//! from `bindings::INTERFACE_SOURCE` so the embedded `.mr` source and generated
//! Rust contract can never drift.

use zdeck_core::{Candidate, CandidateKind, CursorContext, SourceId, Suffix};

use super::bindings;

/// Module name exposed to Morrow completer plugins.
pub const ZDECK_MODULE: &str = "zdeck";

/// Exported entry point every completer plugin must define.
pub const COMPLETE_EXPORT: &str = "complete";

/// Optional static `pub const` name declaring the commands a plugin handles.
pub const COMMANDS_CONST: &str = "COMMANDS";

/// Embedded Morrow source for the `zdeck` host interface module, generated
/// directly by `morrow bindgen` so interface and bindings never drift.
pub const ZDECK_INTERFACE: &str = bindings::INTERFACE_SOURCE;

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
