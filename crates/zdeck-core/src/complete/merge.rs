//! Order-independent deduplication and metadata merging of provider candidates.
//!
//! Candidates sharing the same `(value, kind)` key are folded into one. Every
//! merged field is the maximum of the whole duplicate group under a total
//! order that includes the field value itself, so the result is a pure
//! function of the group's multiset. Merging is therefore commutative and
//! associative over provider replies: any arrival order or batching of the
//! raw replies yields the same merged candidate. Callers accumulate raw
//! replies and re-merge them; merging an already merged list is idempotent.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use crate::proto::{Candidate, CandidateKind, SourceId, Suffix};

use super::rank::source_priority;
use crate::proto::CursorPositionKind;

/// Rank of a provider as a metadata source (lower is richer).
///
/// Carapace ships curated specs with the best descriptions, so it wins
/// descriptions, display labels, and tags whenever it provides one.
const fn metadata_rank(source: SourceId) -> u8 {
    match source {
        SourceId::Plugin => 0,
        SourceId::Carapace => 1,
        SourceId::Zsh => 2,
        SourceId::Builtin => 3,
        SourceId::Zoxide => 4,
        SourceId::PathCommands => 5,
        SourceId::Filesystem => 6,
        SourceId::Atuin => 7,
        SourceId::Git => 8,
        SourceId::Cobra => 9,
        SourceId::Files => 10,
        SourceId::XRay => 11,
        SourceId::CommandKnowledge => 12,
    }
}

/// Specificity of an acceptance suffix (higher is more specific).
const fn suffix_specificity(suffix: Suffix) -> u8 {
    match suffix {
        Suffix::None => 0,
        Suffix::Space => 1,
        Suffix::Equals => 2,
        Suffix::Slash => 3,
    }
}

/// Returns the text when it is present and non-empty.
fn non_empty(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|value| !value.is_empty())
}

/// Picks the richest optional text field across a duplicate group.
///
/// Preference: present and non-empty, then richest metadata source, then the
/// lexicographically smallest text as a deterministic tiebreak.
fn pick_text<'a>(
    group: &[&'a Candidate],
    field: impl Fn(&'a Candidate) -> Option<&'a String>,
) -> Option<String> {
    group
        .iter()
        .filter_map(|candidate| {
            non_empty(field(candidate)).map(|text| (metadata_rank(candidate.source), text))
        })
        .min()
        .map(|(_, text)| text.to_owned())
}

/// Picks the display label across a duplicate group.
fn pick_display(group: &[&Candidate], value: &str) -> String {
    group
        .iter()
        .map(|candidate| {
            (
                Reverse(!candidate.display.is_empty()),
                metadata_rank(candidate.source),
                candidate.display.as_str(),
            )
        })
        .min()
        .map_or(
            value,
            |(Reverse(present), _, display)| {
                if present { display } else { value }
            },
        )
        .to_owned()
}

/// Deduplication bucket for candidate kinds.
///
/// `UserCommand` is a more specific `Command` (same executable, classified from
/// its `$HOME` directory on `PATH`), so both coalesce into one bucket when a
/// provider like Zsh reports the same executable as `Command`.
const fn dedup_kind(kind: CandidateKind) -> CandidateKind {
    match kind {
        CandidateKind::UserCommand => CandidateKind::Command,
        other => other,
    }
}

/// Specificity of a kind inside its dedup bucket (higher wins).
const fn kind_specificity(kind: CandidateKind) -> u8 {
    match kind {
        CandidateKind::UserCommand => 1,
        _ => 0,
    }
}

/// Folds a non-empty duplicate group into a single merged candidate.
fn merge_group(
    value: &str,
    bucket_kind: CandidateKind,
    group: &[&Candidate],
    position: &CursorPositionKind,
) -> Option<Candidate> {
    let kind = group
        .iter()
        .map(|candidate| (kind_specificity(candidate.kind), candidate.kind))
        .max()
        .map_or(bucket_kind, |(_, kind)| kind);
    let source = group
        .iter()
        .map(|candidate| {
            (
                source_priority(position, candidate.source),
                candidate.source,
            )
        })
        .min()
        .map(|(_, source)| source)?;
    let weight = group.iter().filter_map(|candidate| candidate.weight).max();
    let suffix = group
        .iter()
        .map(|candidate| (suffix_specificity(candidate.suffix), candidate.suffix))
        .max()
        .map_or(Suffix::None, |(_, suffix)| suffix);

    Some(Candidate {
        value: value.to_owned(),
        display: pick_display(group, value),
        description: pick_text(group, |candidate| candidate.description.as_ref()),
        tag: pick_text(group, |candidate| candidate.tag.as_ref()),
        kind,
        source,
        weight,
        suffix,
    })
}

/// Deduplicates candidates by `(value, dedup_kind(kind))` and merges their metadata.
///
/// The merged `source` is the provider with the best priority for `position`,
/// so ranking reflects the most relevant provider that offered the candidate.
/// The output is ordered by `(value, dedup_kind)` and is independent of input order.
pub fn merge_candidates(candidates: &[Candidate], position: &CursorPositionKind) -> Vec<Candidate> {
    let mut groups: BTreeMap<(&str, CandidateKind), Vec<&Candidate>> = BTreeMap::new();
    for candidate in candidates {
        groups
            .entry((candidate.value.as_str(), dedup_kind(candidate.kind)))
            .or_default()
            .push(candidate);
    }
    groups
        .into_iter()
        .filter_map(|((value, kind), group)| merge_group(value, kind, &group, position))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(value: &str, source: SourceId) -> Candidate {
        Candidate {
            value: value.into(),
            display: value.into(),
            description: None,
            tag: None,
            kind: CandidateKind::Flag,
            source,
            weight: None,
            suffix: Suffix::None,
        }
    }

    #[test]
    fn carapace_description_wins_in_either_order() {
        let mut zsh = candidate("--all", SourceId::Zsh);
        zsh.description = Some("zsh says all".into());
        let mut carapace = candidate("--all", SourceId::Carapace);
        carapace.description = Some("show all entries".into());

        let position = CursorPositionKind::FlagName;
        let forward = merge_candidates(&[zsh.clone(), carapace.clone()], &position);
        let backward = merge_candidates(&[carapace, zsh], &position);

        assert_eq!(forward, backward);
        assert_eq!(forward.len(), 1);
        assert_eq!(forward[0].description.as_deref(), Some("show all entries"));
    }

    #[test]
    fn empty_metadata_never_overrides_present_metadata() {
        let mut carapace = candidate("main", SourceId::Carapace);
        carapace.description = Some(String::new());
        carapace.tag = Some(String::new());
        let mut zsh = candidate("main", SourceId::Zsh);
        zsh.description = Some("default branch".into());
        zsh.tag = Some("branches".into());
        zsh.weight = Some(3);
        let mut fs = candidate("main", SourceId::Filesystem);
        fs.weight = Some(9);
        fs.suffix = Suffix::Space;
        let mut git = candidate("main", SourceId::Git);
        git.suffix = Suffix::Slash;

        let merged = merge_candidates(
            &[carapace, zsh, fs, git],
            &CursorPositionKind::SubcommandOrArg,
        );

        assert_eq!(merged.len(), 1);
        let merged = &merged[0];
        assert_eq!(merged.description.as_deref(), Some("default branch"));
        assert_eq!(merged.tag.as_deref(), Some("branches"));
        assert_eq!(merged.weight, Some(9));
        assert_eq!(merged.suffix, Suffix::Slash);
        assert_eq!(merged.source, SourceId::Carapace);
    }

    #[test]
    fn different_kinds_stay_separate() {
        let mut dir = candidate("src", SourceId::Filesystem);
        dir.kind = CandidateKind::Directory;
        let value = candidate("src", SourceId::Zsh);
        let merged = merge_candidates(&[dir, value], &CursorPositionKind::SubcommandOrArg);
        assert_eq!(merged.len(), 2);
    }

    #[test]
    fn merging_is_idempotent() {
        let mut a = candidate("x", SourceId::Zsh);
        a.description = Some("zsh".into());
        a.weight = Some(1);
        let mut b = candidate("x", SourceId::Carapace);
        b.tag = Some("flags".into());
        let mut c = candidate("x", SourceId::Builtin);
        c.description = Some("builtin".into());
        c.suffix = Suffix::Equals;
        c.weight = Some(5);

        let position = CursorPositionKind::FlagName;
        let once = merge_candidates(&[a, b, c], &position);
        let twice = merge_candidates(&once, &position);

        assert_eq!(once, twice);
        assert_eq!(once[0].description.as_deref(), Some("zsh"));
        assert_eq!(once[0].tag.as_deref(), Some("flags"));
        assert_eq!(once[0].weight, Some(5));
        assert_eq!(once[0].suffix, Suffix::Equals);
    }

    #[test]
    fn user_command_and_command_coalesce_to_user_command_in_either_order() {
        let mut user = candidate("cargo", SourceId::PathCommands);
        user.kind = CandidateKind::UserCommand;
        user.tag = Some("user commands".into());

        let mut zsh = candidate("cargo", SourceId::Zsh);
        zsh.kind = CandidateKind::Command;
        zsh.description = Some("Rust package manager".into());

        let position = CursorPositionKind::CommandPosition;
        let forward = merge_candidates(&[user.clone(), zsh.clone()], &position);
        let backward = merge_candidates(&[zsh, user], &position);

        assert_eq!(forward, backward);
        assert_eq!(forward.len(), 1);
        assert_eq!(forward[0].kind, CandidateKind::UserCommand);
        assert_eq!(
            forward[0].description.as_deref(),
            Some("Rust package manager")
        );
    }
}
