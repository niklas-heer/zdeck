//! Order-independent deduplication and metadata merging of provider candidates.
//!
//! Candidates sharing the same `(value, kind)` key are folded into one. Every
//! merged field is the maximum of the whole duplicate group under a total
//! order that includes the field value itself, so the result is a pure
//! function of the group's multiset. Merging is therefore commutative and
//! associative over provider replies: any arrival order or batching of the
//! raw replies yields the same merged candidate. Callers accumulate raw
//! replies and re-merge them; merging an already merged list is idempotent.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, DefaultHasher};

use crate::proto::{Candidate, CandidateKind, SourceId, Suffix};

use super::rank::PositionBucket;

// Keep deduplication independent of process randomness. Final ranking
// compares all distinct keys, so it never depends on map iteration order.
pub type GroupHasher = BuildHasherDefault<DefaultHasher>;

/// Rank of a provider as a metadata source (lower is richer).
///
/// Carapace ships curated specs with the best descriptions, so it wins
/// descriptions, display labels, and tags whenever it provides one. Discovery
/// read the command's own `--help`, which describes it better than shell
/// completion functions written by third parties.
#[inline]
const fn metadata_rank(source: SourceId) -> u8 {
    match source {
        SourceId::Plugin => 0,
        SourceId::Packages => 1,
        SourceId::Carapace => 2,
        SourceId::Discovery => 3,
        SourceId::Zsh => 4,
        SourceId::Builtin => 5,
        SourceId::Zoxide => 6,
        SourceId::PathCommands => 7,
        SourceId::Filesystem => 8,
        SourceId::Atuin => 9,
        SourceId::Git => 10,
        SourceId::Cobra => 11,
        SourceId::Files => 12,
        SourceId::XRay => 13,
        SourceId::CommandKnowledge => 14,
    }
}

/// Specificity of an acceptance suffix (higher is more specific).
#[inline]
const fn suffix_specificity(suffix: Suffix) -> u8 {
    match suffix {
        Suffix::None => 0,
        Suffix::Space => 1,
        Suffix::Equals => 2,
        Suffix::Slash => 3,
    }
}

/// Returns the text when it is present and non-empty.
#[inline]
fn non_empty(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|value| !value.is_empty())
}

/// Deduplication bucket for candidate kinds.
///
/// `UserCommand` is a more specific `Command` (same executable, classified from
/// its `$HOME` directory on `PATH`), so both coalesce into one bucket when a
/// provider like Zsh reports the same executable as `Command`. A `Package` is
/// likewise a more specific `Value`.
#[inline]
pub const fn dedup_kind(kind: CandidateKind) -> CandidateKind {
    match kind {
        CandidateKind::UserCommand => CandidateKind::Command,
        CandidateKind::Package => CandidateKind::Value,
        other => other,
    }
}

/// Specificity of a kind inside its dedup bucket (higher wins).
#[inline]
const fn kind_specificity(kind: CandidateKind) -> u8 {
    match kind {
        CandidateKind::UserCommand | CandidateKind::Package => 1,
        _ => 0,
    }
}

/// Borrowed accumulator for a duplicate group of two or more candidates.
///
/// Every field is maintained via a commutative, associative fold under a total
/// order, producing the exact same result as folding the whole group at once.
pub struct MergedFields<'a> {
    value: &'a str,
    best_display: Option<(u8, &'a str)>,
    best_description: Option<(u8, &'a str)>,
    best_tag: Option<(u8, &'a str)>,
    kind: CandidateKind,
    source_prio: u8,
    source: SourceId,
    weight: Option<u32>,
    suffix: Suffix,
}

impl<'a> MergedFields<'a> {
    fn from_single(candidate: &'a Candidate, bucket: PositionBucket) -> Self {
        let rank = metadata_rank(candidate.source);
        let best_display =
            (!candidate.display.is_empty()).then_some((rank, candidate.display.as_str()));
        let best_description = non_empty(candidate.description.as_ref()).map(|text| (rank, text));
        let best_tag = non_empty(candidate.tag.as_ref()).map(|text| (rank, text));
        Self {
            value: candidate.value.as_str(),
            best_display,
            best_description,
            best_tag,
            kind: candidate.kind,
            source_prio: bucket.source_priority(candidate.source),
            source: candidate.source,
            weight: candidate.weight,
            suffix: candidate.suffix,
        }
    }

    fn fold(&mut self, candidate: &'a Candidate, bucket: PositionBucket) {
        if (kind_specificity(candidate.kind), candidate.kind)
            > (kind_specificity(self.kind), self.kind)
        {
            self.kind = candidate.kind;
        }
        let prio = bucket.source_priority(candidate.source);
        if (prio, candidate.source) < (self.source_prio, self.source) {
            self.source_prio = prio;
            self.source = candidate.source;
        }
        if candidate.weight > self.weight {
            self.weight = candidate.weight;
        }
        if (suffix_specificity(candidate.suffix), candidate.suffix)
            > (suffix_specificity(self.suffix), self.suffix)
        {
            self.suffix = candidate.suffix;
        }
        let rank = metadata_rank(candidate.source);
        if !candidate.display.is_empty() {
            let key = (rank, candidate.display.as_str());
            if self.best_display.is_none_or(|cur| key < cur) {
                self.best_display = Some(key);
            }
        }
        if let Some(text) = non_empty(candidate.description.as_ref()) {
            let key = (rank, text);
            if self.best_description.is_none_or(|cur| key < cur) {
                self.best_description = Some(key);
            }
        }
        if let Some(text) = non_empty(candidate.tag.as_ref()) {
            let key = (rank, text);
            if self.best_tag.is_none_or(|cur| key < cur) {
                self.best_tag = Some(key);
            }
        }
    }

    #[inline]
    fn display(&self) -> &'a str {
        self.best_display.map_or(self.value, |(_, text)| text)
    }

    #[inline]
    fn description(&self) -> Option<&'a str> {
        self.best_description.map(|(_, text)| text)
    }

    #[inline]
    fn tag(&self) -> Option<&'a str> {
        self.best_tag.map(|(_, text)| text)
    }

    fn into_owned(self) -> Candidate {
        Candidate {
            value: self.value.to_owned(),
            display: self.display().to_owned(),
            description: self.description().map(str::to_owned),
            tag: self.tag().map(str::to_owned),
            kind: self.kind,
            source: self.source,
            weight: self.weight,
            suffix: self.suffix,
        }
    }
}

/// Zero-copy representation of a deduplicated candidate prior to materialization.
///
/// Unique candidates stay as a bare pointer (`Single`), avoiding metadata
/// comparison and allocation until a duplicate actually collides on the key.
pub enum MergedCandidate<'a> {
    Single(&'a Candidate),
    Merged(Box<MergedFields<'a>>),
}

impl<'a> MergedCandidate<'a> {
    /// Folds another candidate from the same `(value, dedup_kind)` bucket.
    #[inline]
    pub fn fold(&mut self, candidate: &'a Candidate, bucket: PositionBucket) {
        match self {
            Self::Single(first) => {
                let mut fields = MergedFields::from_single(first, bucket);
                fields.fold(candidate, bucket);
                *self = Self::Merged(Box::new(fields));
            }
            Self::Merged(fields) => fields.fold(candidate, bucket),
        }
    }

    #[inline]
    #[must_use]
    pub fn value(&self) -> &'a str {
        match self {
            Self::Single(c) => c.value.as_str(),
            Self::Merged(m) => m.value,
        }
    }

    #[inline]
    #[must_use]
    pub fn display(&self) -> &'a str {
        match self {
            Self::Single(c) => {
                if c.display.is_empty() {
                    c.value.as_str()
                } else {
                    c.display.as_str()
                }
            }
            Self::Merged(m) => m.display(),
        }
    }

    #[inline]
    #[must_use]
    pub const fn kind(&self) -> CandidateKind {
        match self {
            Self::Single(c) => c.kind,
            Self::Merged(m) => m.kind,
        }
    }

    #[inline]
    #[must_use]
    pub const fn source(&self) -> SourceId {
        match self {
            Self::Single(c) => c.source,
            Self::Merged(m) => m.source,
        }
    }

    #[inline]
    #[must_use]
    pub const fn weight(&self) -> Option<u32> {
        match self {
            Self::Single(c) => c.weight,
            Self::Merged(m) => m.weight,
        }
    }

    /// Materializes an owned [`Candidate`], normalizing empty metadata fields.
    #[must_use]
    pub fn into_owned(self) -> Candidate {
        match self {
            Self::Single(c) => Candidate {
                value: c.value.clone(),
                display: if c.display.is_empty() {
                    c.value.clone()
                } else {
                    c.display.clone()
                },
                description: non_empty(c.description.as_ref()).map(str::to_owned),
                tag: non_empty(c.tag.as_ref()).map(str::to_owned),
                kind: c.kind,
                source: c.source,
                weight: c.weight,
                suffix: c.suffix,
            },
            Self::Merged(m) => m.into_owned(),
        }
    }
}

/// Deduplicates borrowed candidates into a zero-copy map keyed by `(value, dedup_kind)`.
pub fn merge_borrowed<'a>(
    candidates: impl IntoIterator<Item = &'a Candidate>,
    capacity_hint: usize,
    bucket: PositionBucket,
) -> HashMap<(&'a str, CandidateKind), MergedCandidate<'a>, GroupHasher> {
    let mut groups: HashMap<(&'a str, CandidateKind), MergedCandidate<'a>, GroupHasher> =
        HashMap::with_capacity_and_hasher(capacity_hint, GroupHasher::default());
    for candidate in candidates {
        let key = (candidate.value.as_str(), dedup_kind(candidate.kind));
        groups
            .entry(key)
            .and_modify(|existing| existing.fold(candidate, bucket))
            .or_insert(MergedCandidate::Single(candidate));
    }
    groups
}

/// Deduplicates candidates by `(value, dedup_kind(kind))` and merges their metadata.
///
/// The merged `source` is the provider with the best priority for `position`,
/// so ranking reflects the most relevant provider that offered the candidate.
/// The output is ordered by `(value, dedup_kind)` and is independent of input order.
#[cfg(test)]
pub fn merge_candidates(
    candidates: &[Candidate],
    position: &crate::proto::CursorPositionKind,
) -> Vec<Candidate> {
    let bucket = PositionBucket::from_position(position);
    let mut entries: Vec<_> = merge_borrowed(candidates.iter(), candidates.len(), bucket)
        .into_iter()
        .collect();
    entries.sort_unstable_by_key(|(key, _)| *key);
    entries
        .into_iter()
        .map(|(_, merged)| merged.into_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::CursorPositionKind;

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

    #[test]
    fn package_and_value_coalesce_to_package_in_either_order() {
        let mut package = candidate("ripgrep", SourceId::Packages);
        package.kind = CandidateKind::Package;
        package.description = Some("Fast line-oriented search".into());
        let mut value = candidate("ripgrep", SourceId::Zsh);
        value.kind = CandidateKind::Value;
        value.description = Some("from zsh".into());

        let position = CursorPositionKind::SubcommandOrArg;
        let forward = merge_candidates(&[package.clone(), value.clone()], &position);
        let backward = merge_candidates(&[value, package], &position);

        assert_eq!(forward, backward);
        assert_eq!(forward.len(), 1);
        assert_eq!(forward[0].kind, CandidateKind::Package);
        assert_eq!(forward[0].source, SourceId::Packages);
        assert_eq!(
            forward[0].description.as_deref(),
            Some("Fast line-oriented search")
        );
    }
}
